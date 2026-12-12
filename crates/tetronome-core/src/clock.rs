//! The master clock.
//!
//! Time is counted in sample frames handed to the audio device, never in
//! milliseconds. Tick numbers and phase are always *derived* from the sample
//! position relative to an anchor, never incremented, so a dropped buffer or a
//! device reset cannot desync them.
//!
//! Because intervals are whole seconds, `samples_per_tick` is an exact integer
//! at any sample rate and there is nothing to accumulate.

/// A whole-second tick interval, 1 through 10 seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Interval(u8);

impl Interval {
    pub const MIN: Interval = Interval(1);
    pub const MAX: Interval = Interval(10);

    pub const fn new(seconds: u8) -> Option<Self> {
        if seconds >= Self::MIN.0 && seconds <= Self::MAX.0 { Some(Self(seconds)) } else { None }
    }

    pub const fn seconds(self) -> u8 {
        self.0
    }

    pub const fn samples_per_tick(self, sample_rate: u32) -> u64 {
        self.0 as u64 * sample_rate as u64
    }
}

impl Default for Interval {
    fn default() -> Self {
        Self::MIN
    }
}

/// Which side of the swing a strike lands on. Left is the louder downbeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strike {
    Left,
    Right,
}

/// One strike of the metronome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tick {
    /// Session-wide index, 0-based and monotonic across stop/start.
    pub index: u64,
    /// Index within the current run; 0 is the strike fired at start.
    pub run_index: u64,
    /// Absolute sample position of the strike.
    pub position: u64,
}

impl Tick {
    /// The first strike after start is always [`Strike::Left`].
    pub fn strike(&self) -> Strike {
        if self.run_index.is_multiple_of(2) { Strike::Left } else { Strike::Right }
    }
}

/// Where the current run segment began. `pos` may be negative after a sample
/// rate rebase anchors at a boundary that predates the stream.
#[derive(Clone, Copy, Debug)]
struct Anchor {
    pos: i64,
    tick: u64,
    run_start_tick: u64,
}

#[derive(Clone, Debug)]
pub struct Clock {
    sample_rate: u32,
    interval: Interval,
    pending: Option<Interval>,
    /// Next sample frame to be rendered.
    position: u64,
    run: Option<Anchor>,
    /// Ticks fired as of the last stop.
    fired_at_stop: u64,
}

impl Clock {
    pub fn new(sample_rate: u32, interval: Interval) -> Self {
        assert!(sample_rate > 0, "sample rate must be non-zero");
        Self { sample_rate, interval, pending: None, position: 0, run: None, fired_at_stop: 0 }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn interval(&self) -> Interval {
        self.interval
    }

    /// An interval change waiting for the next tick boundary.
    pub fn pending_interval(&self) -> Option<Interval> {
        self.pending
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub fn is_running(&self) -> bool {
        self.run.is_some()
    }

    pub fn samples_per_tick(&self) -> u64 {
        self.interval.samples_per_tick(self.sample_rate)
    }

    /// Start a run. The first tick fires at the next rendered sample.
    pub fn start(&mut self) {
        if self.run.is_some() {
            return;
        }
        if let Some(interval) = self.pending.take() {
            self.interval = interval;
        }
        self.run =
            Some(Anchor { pos: self.position as i64, tick: self.fired_at_stop, run_start_tick: self.fired_at_stop });
    }

    /// Stop the run, resetting phase. The session tick count is kept.
    pub fn stop(&mut self) {
        if self.run.is_some() {
            self.fired_at_stop = self.ticks_fired();
            self.run = None;
        }
    }

    /// Total ticks fired this session, including earlier runs.
    pub fn ticks_fired(&self) -> u64 {
        match self.run {
            Some(a) => a.tick + self.elapsed(a).div_ceil(self.samples_per_tick()),
            None => self.fired_at_stop,
        }
    }

    /// Fraction of the current tick that has been rendered, in `[0, 1)`.
    /// Zero while stopped (the needle rests at one extreme).
    pub fn phase(&self) -> f64 {
        match self.run {
            Some(a) => {
                let spt = self.samples_per_tick();
                (self.elapsed(a) % spt) as f64 / spt as f64
            }
            None => 0.0,
        }
    }

    /// The next strike that has not been rendered yet. A pending interval
    /// change never moves it, because the change takes effect at exactly this
    /// boundary.
    pub fn next_tick(&self) -> Option<Tick> {
        self.run.map(|a| {
            let (index, position) = self.next_boundary(a);
            Tick { index, run_index: index - a.run_start_tick, position }
        })
    }

    /// Change the interval. While running it applies at the next tick boundary
    /// so the needle never teleports mid-swing; the tick count is unaffected.
    pub fn set_interval(&mut self, interval: Interval) {
        if self.run.is_none() {
            self.interval = interval;
            self.pending = None;
        } else if interval == self.interval {
            self.pending = None;
        } else {
            self.pending = Some(interval);
        }
    }

    /// Re-derive timing for a new device rate without resetting the tick count
    /// or the phase: the time remaining until the next strike is preserved.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        assert!(sample_rate > 0, "sample rate must be non-zero");
        if sample_rate == self.sample_rate {
            return;
        }
        let Some(anchor) = self.run else {
            self.sample_rate = sample_rate;
            return;
        };

        let old_spt = self.samples_per_tick();
        let (fired, next_pos) = self.next_boundary(anchor);
        let remaining_old = next_pos - self.position;

        self.sample_rate = sample_rate;
        let new_spt = self.samples_per_tick();
        let remaining_new = rescale(remaining_old, new_spt, old_spt).min(new_spt - 1);

        let pos = self.position as i64;
        self.run = Some(if remaining_new == 0 {
            // The next strike is due at the very next sample.
            Anchor { pos, tick: fired, ..anchor }
        } else {
            // Anchor at the previous (already fired) boundary.
            Anchor { pos: pos + remaining_new as i64 - new_spt as i64, tick: fired - 1, ..anchor }
        });
    }

    /// Advance by `frames`, calling `on_tick` for every strike that falls in
    /// `[position, position + frames)`, in order.
    pub fn advance(&mut self, frames: u64, mut on_tick: impl FnMut(Tick)) {
        let end = self.position + frames;
        if let Some(mut anchor) = self.run {
            let mut cursor = self.position;
            loop {
                let spt = self.interval.samples_per_tick(self.sample_rate);
                let k = ((cursor as i64 - anchor.pos) as u64).div_ceil(spt);
                let boundary = anchor.pos + (k * spt) as i64;
                if boundary as u64 >= end {
                    break;
                }
                let index = anchor.tick + k;
                if let Some(interval) = self.pending.take() {
                    self.interval = interval;
                    anchor.pos = boundary;
                    anchor.tick = index;
                }
                on_tick(Tick { index, run_index: index - anchor.run_start_tick, position: boundary as u64 });
                cursor = boundary as u64 + 1;
            }
            self.run = Some(anchor);
        }
        self.position = end;
    }

    fn next_boundary(&self, anchor: Anchor) -> (u64, u64) {
        let fired = self.ticks_fired();
        let pos = anchor.pos + ((fired - anchor.tick) * self.samples_per_tick()) as i64;
        (fired, pos as u64)
    }

    fn elapsed(&self, anchor: Anchor) -> u64 {
        (self.position as i64 - anchor.pos) as u64
    }
}

/// `value * num / den`, rounded to nearest.
fn rescale(value: u64, num: u64, den: u64) -> u64 {
    ((value as u128 * num as u128 + den as u128 / 2) / den as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iv(s: u8) -> Interval {
        Interval::new(s).unwrap()
    }

    fn collect(clock: &mut Clock, frames: u64) -> Vec<Tick> {
        let mut ticks = Vec::new();
        clock.advance(frames, |t| ticks.push(t));
        ticks
    }

    /// Advance in fixed-size blocks, as an audio callback would.
    fn run_blocks(clock: &mut Clock, total: u64, block: u64) -> Vec<Tick> {
        let mut ticks = Vec::new();
        let mut done = 0;
        while done < total {
            let n = block.min(total - done);
            clock.advance(n, |t| ticks.push(t));
            done += n;
        }
        ticks
    }

    #[test]
    fn interval_bounds() {
        assert!(Interval::new(0).is_none());
        assert!(Interval::new(11).is_none());
        assert_eq!(iv(7).samples_per_tick(44_100), 308_700);
        assert_eq!(iv(1).samples_per_tick(48_000), 48_000);
    }

    #[test]
    fn stopped_clock_advances_without_ticks() {
        let mut c = Clock::new(48_000, iv(1));
        assert!(collect(&mut c, 100_000).is_empty());
        assert_eq!(c.position(), 100_000);
        assert_eq!(c.ticks_fired(), 0);
        assert_eq!(c.phase(), 0.0);
    }

    #[test]
    fn start_fires_immediately_then_every_interval() {
        let mut c = Clock::new(48_000, iv(2));
        c.advance(500, |_| {});
        c.start();
        let ticks = collect(&mut c, 96_000 * 3);
        let positions: Vec<u64> = ticks.iter().map(|t| t.position).collect();
        assert_eq!(positions, vec![500, 96_500, 192_500]);
        assert_eq!(ticks.iter().map(|t| t.index).collect::<Vec<_>>(), vec![0, 1, 2]);
        assert_eq!(ticks[0].strike(), Strike::Left);
        assert_eq!(ticks[1].strike(), Strike::Right);
    }

    #[test]
    fn block_size_does_not_change_tick_positions() {
        let reference = {
            let mut c = Clock::new(44_100, iv(3));
            c.start();
            collect(&mut c, 44_100 * 3 * 50)
        };
        for block in [1, 64, 441, 512, 1024, 4096, 44_100 * 3, 44_100 * 3 + 1] {
            let mut c = Clock::new(44_100, iv(3));
            c.start();
            assert_eq!(run_blocks(&mut c, 44_100 * 3 * 50, block), reference, "block {block}");
        }
    }

    #[test]
    fn no_drift_over_long_runs() {
        // 24 hours at 1 s / 48 kHz in 480-frame blocks.
        let mut c = Clock::new(48_000, iv(1));
        c.start();
        let mut last = None;
        let mut count = 0u64;
        let total = 48_000u64 * 86_400;
        let mut done = 0;
        while done < total {
            c.advance(480, |t| {
                assert_eq!(t.position, t.index * 48_000);
                last = Some(t);
                count += 1;
            });
            done += 480;
        }
        assert_eq!(count, 86_400);
        assert_eq!(last.unwrap().index, 86_399);
        assert_eq!(c.ticks_fired(), 86_400);
    }

    #[test]
    fn phase_and_ticks_fired_are_derived() {
        let mut c = Clock::new(48_000, iv(1));
        c.start();
        assert_eq!(c.ticks_fired(), 0);
        c.advance(1, |_| {});
        assert_eq!(c.ticks_fired(), 1);
        c.advance(23_999, |_| {});
        assert_eq!(c.phase(), 0.5);
        c.advance(24_000, |_| {});
        assert_eq!(c.phase(), 0.0);
        assert_eq!(c.ticks_fired(), 1);
        c.advance(1, |_| {});
        assert_eq!(c.ticks_fired(), 2);
    }

    #[test]
    fn stop_resets_phase_but_keeps_count() {
        let mut c = Clock::new(48_000, iv(1));
        c.start();
        c.advance(48_000 * 3 + 100, |_| {});
        assert_eq!(c.ticks_fired(), 4);
        c.stop();
        assert_eq!(c.phase(), 0.0);
        c.advance(12_345, |_| {});
        assert_eq!(c.ticks_fired(), 4);
        c.start();
        let ticks = collect(&mut c, 48_000 * 2);
        assert_eq!(ticks[0].index, 4);
        assert_eq!(ticks[0].run_index, 0);
        assert_eq!(ticks[0].strike(), Strike::Left);
        assert_eq!(ticks[0].position, 48_000 * 3 + 100 + 12_345);
        assert_eq!(ticks[1].index, 5);
    }

    #[test]
    fn interval_change_applies_at_next_boundary() {
        let mut c = Clock::new(1_000, iv(1));
        c.start();
        c.advance(1_500, |_| {}); // ticks at 0 and 1000
        c.set_interval(iv(3));
        assert_eq!(c.interval(), iv(1));
        assert_eq!(c.pending_interval(), Some(iv(3)));
        let ticks = collect(&mut c, 8_000);
        let positions: Vec<u64> = ticks.iter().map(|t| t.position).collect();
        // Next boundary under the old interval is 2000, then every 3000.
        assert_eq!(positions, vec![2_000, 5_000, 8_000]);
        assert_eq!(ticks.iter().map(|t| t.index).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert_eq!(c.interval(), iv(3));
        assert_eq!(c.pending_interval(), None);
    }

    #[test]
    fn next_tick_predicts_the_next_strike() {
        let mut c = Clock::new(1_000, iv(2));
        assert_eq!(c.next_tick(), None);
        c.advance(300, |_| {});
        c.start();
        let at = |c: &Clock| c.next_tick().map(|t| (t.index, t.position));
        assert_eq!(at(&c), Some((0, 300)));
        c.advance(1, |_| {});
        assert_eq!(at(&c), Some((1, 2_300)));
        assert_eq!(c.next_tick().unwrap().strike(), Strike::Right);
        c.set_interval(iv(5));
        assert_eq!(at(&c), Some((1, 2_300)));
        let mut predicted = c.next_tick().unwrap();
        for _ in 0..4 {
            let frames = predicted.position + 1 - c.position();
            let fired = collect(&mut c, frames);
            assert_eq!(fired[0], predicted);
            predicted = c.next_tick().unwrap();
        }
        c.stop();
        assert_eq!(c.next_tick(), None);
    }

    #[test]
    fn interval_change_while_stopped_is_immediate() {
        let mut c = Clock::new(1_000, iv(1));
        c.set_interval(iv(4));
        assert_eq!(c.interval(), iv(4));
        c.start();
        let ticks = collect(&mut c, 8_001);
        assert_eq!(ticks.iter().map(|t| t.position).collect::<Vec<_>>(), vec![0, 4_000, 8_000]);
    }

    #[test]
    fn reverting_pending_interval_cancels_it() {
        let mut c = Clock::new(1_000, iv(2));
        c.start();
        c.advance(10, |_| {});
        c.set_interval(iv(5));
        c.set_interval(iv(2));
        assert_eq!(c.pending_interval(), None);
    }

    #[test]
    fn rate_change_preserves_count_and_time_to_next_strike() {
        let mut c = Clock::new(48_000, iv(2));
        c.start();
        // 1.25 intervals in: ticks at 0 and 96000 have fired, next due in 0.75 s.
        c.advance(96_000 + 24_000, |_| {});
        assert_eq!(c.ticks_fired(), 2);
        let phase = c.phase();

        c.set_sample_rate(44_100);
        assert_eq!(c.ticks_fired(), 2);
        assert!((c.phase() - phase).abs() < 1e-6);

        let start = c.position();
        let ticks = collect(&mut c, 44_100 * 5);
        assert_eq!(ticks[0].index, 2);
        assert_eq!(ticks[0].position - start, 66_150); // 1.5 s at 44.1 kHz
        assert_eq!(ticks[1].position - ticks[0].position, 88_200);
        assert_eq!(ticks[0].strike(), Strike::Left);
    }

    #[test]
    fn rate_change_right_after_start_keeps_pending_first_strike() {
        let mut c = Clock::new(48_000, iv(1));
        c.start();
        c.set_sample_rate(96_000);
        let ticks = collect(&mut c, 96_000 + 1);
        assert_eq!(ticks.iter().map(|t| (t.index, t.position)).collect::<Vec<_>>(), vec![(0, 0), (1, 96_000)]);
    }

    #[test]
    fn rate_change_near_stream_start_with_larger_rate() {
        // Previous-boundary anchor lands before sample 0; must not underflow.
        let mut c = Clock::new(8_000, iv(10));
        c.start();
        c.advance(100, |_| {});
        c.set_sample_rate(192_000);
        assert_eq!(c.ticks_fired(), 1);
        let ticks = collect(&mut c, 192_000 * 10);
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].index, 1);
        assert_eq!(ticks[0].position, 100 + (79_900 * 24));
    }

    #[test]
    fn rate_change_with_pending_interval() {
        let mut c = Clock::new(1_000, iv(1));
        c.start();
        c.advance(500, |_| {});
        c.set_interval(iv(2));
        c.set_sample_rate(2_000);
        let ticks = collect(&mut c, 10_000);
        // 0.5 s remained at 1 kHz -> 1000 frames at 2 kHz, then 2 s intervals.
        assert_eq!(ticks.iter().map(|t| t.position).collect::<Vec<_>>(), vec![1_500, 5_500, 9_500]);
    }
}
