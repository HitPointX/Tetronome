//! Mapping from the audio clock to monotonic time, so other cues can be
//! scheduled against where the audio *will be* rather than keeping time of
//! their own.

/// Refreshed by every audio callback. Only the latest snapshot is used, so
/// nothing accumulates: each prediction is one multiplication away from a
/// fresh measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeline {
    /// First frame of the most recent callback.
    pub position: u64,
    /// Monotonic nanoseconds at which that frame was handed to SDL.
    pub wall_ns: u64,
    pub sample_rate: u32,
}

impl Timeline {
    /// Monotonic time at which `position` is handed to SDL. Negative or
    /// past values are fine: it is a straight line through the snapshot.
    pub fn wall_ns_at(&self, position: u64) -> i64 {
        let frames = position as i128 - self.position as i128;
        (self.wall_ns as i128 + frames * 1_000_000_000 / self.sample_rate as i128) as i64
    }

    /// Fractional frame handed to SDL at monotonic time `wall_ns`.
    pub fn position_at(&self, wall_ns: f64) -> f64 {
        self.position as f64 + (wall_ns - self.wall_ns as f64) * self.sample_rate as f64 / 1e9
    }
}

/// Per-path compensation, in milliseconds. Exposed on the calibration screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offsets {
    /// Hand-off to SDL until sound leaves the speaker (device buffer latency).
    pub audio_ms: f32,
    /// Rumble command until the motor is perceptible. Fired this much early.
    pub haptic_ms: f32,
    /// Frame submission until photons (compositor and vsync).
    pub visual_ms: f32,
}

impl Offsets {
    /// Monotonic time at which the strike at `position` is heard.
    pub fn heard_ns(&self, timeline: &Timeline, position: u64) -> i64 {
        timeline.wall_ns_at(position) + ms_to_ns(self.audio_ms)
    }

    /// Fractional audio position being heard when a frame rendered at `now_ns`
    /// reaches the screen. The needle is drawn there, so it lands on each
    /// extreme as the click is heard.
    pub fn seen_position(&self, timeline: &Timeline, now_ns: i64) -> f64 {
        timeline.position_at(now_ns as f64 + (self.visual_ms - self.audio_ms) as f64 * 1e6)
    }

    /// Monotonic time at which to send the rumble command for that strike.
    pub fn rumble_ns(&self, timeline: &Timeline, position: u64) -> i64 {
        self.heard_ns(timeline, position) - ms_to_ns(self.haptic_ms)
    }
}

/// Estimate audio latency from the device buffer size SDL reports: one buffer
/// queued in SDL plus one in the device. A seed for calibration, not a
/// measurement.
pub fn estimate_audio_ms(buffer_frames: Option<i32>, sample_rate: u32) -> f32 {
    let frames = buffer_frames.filter(|&f| f > 0).unwrap_or(1024) as f32;
    2.0 * frames * 1000.0 / sample_rate as f32
}

fn ms_to_ns(ms: f32) -> i64 {
    (ms as f64 * 1e6).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const TL: Timeline = Timeline { position: 48_000, wall_ns: 2_000_000_000, sample_rate: 48_000 };

    #[test]
    fn extrapolates_both_ways() {
        assert_eq!(TL.wall_ns_at(48_000), 2_000_000_000);
        assert_eq!(TL.wall_ns_at(96_000), 3_000_000_000);
        assert_eq!(TL.wall_ns_at(24_000), 1_500_000_000);
        assert_eq!(TL.wall_ns_at(0), 1_000_000_000);
    }

    #[test]
    fn rumble_leads_the_heard_strike() {
        let o = Offsets { audio_ms: 20.0, haptic_ms: 35.0, visual_ms: 0.0 };
        assert_eq!(o.heard_ns(&TL, 96_000), 3_020_000_000);
        assert_eq!(o.rumble_ns(&TL, 96_000), 2_985_000_000);
    }

    #[test]
    fn seen_position_accounts_for_both_latencies() {
        assert_eq!(TL.position_at(2_500_000_000.0), 72_000.0);
        let o = Offsets { audio_ms: 40.0, haptic_ms: 0.0, visual_ms: 15.0 };
        // Displayed 15 ms from now; that frame's audio was handed off 40 ms before it is heard.
        assert!((o.seen_position(&TL, 2_000_000_000) - (48_000.0 - 0.025 * 48_000.0)).abs() < 1e-6);
    }

    #[test]
    fn audio_estimate_is_two_buffers() {
        assert!((estimate_audio_ms(Some(1024), 48_000) - 42.666).abs() < 0.01);
        assert!((estimate_audio_ms(None, 44_100) - 46.44).abs() < 0.01);
    }
}
