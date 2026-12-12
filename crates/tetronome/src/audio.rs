//! SDL3 audio output. The stream callback is the master clock: every frame it
//! renders advances the [`Clock`], and every other cue derives from that.

use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sdl3::audio::{AudioCallback, AudioFormat, AudioSpec, AudioStream, AudioStreamWithCallback};
use sdl3::sys;
use tetronome_core::{Clock, Interval, Tick, Timeline, click};

/// Fallback when the device does not report a rate. Never assumed otherwise.
const FALLBACK_RATE: u32 = 48_000;

/// Intervals are at least one second and buffers far shorter, so a callback
/// sees at most one or two strikes. Headroom keeps the audio thread from
/// ever reallocating.
const MAX_TICKS_PER_CALLBACK: usize = 8;

/// Reported from the audio thread without blocking it. If the receiver falls
/// behind, events are dropped and counted rather than stalling audio.
#[derive(Clone, Copy, Debug)]
pub enum EngineEvent {
    Tick {
        tick: Tick,
        sample_rate: u32,
        /// Stream time of the strike: frames rendered so far, in nanoseconds.
        media_ns: u64,
        /// Monotonic time (since the engine opened) at which the strike's frame
        /// was handed to SDL. Leads actual playout by a near-constant latency.
        wall_ns: u64,
    },
    RateChanged {
        from: u32,
        to: u32,
        position: u64,
    },
}

/// Where the audio clock is, published by every callback for the other cues.
#[derive(Clone, Copy, Debug)]
pub struct Cursor {
    pub timeline: Timeline,
    pub interval: Interval,
    /// The strike before `last_tick` in this run. Audio is heard tens of
    /// milliseconds after hand-off, so the needle may still be in this swing.
    pub prev_tick: Option<Tick>,
    /// The strike just before `next_tick` in this run, already rendered but
    /// possibly not yet heard. Cues that fire after the audio hand-off (rumble
    /// with a short offset) schedule against this one.
    pub last_tick: Option<Tick>,
    /// The next strike not yet rendered, or `None` while stopped.
    pub next_tick: Option<Tick>,
}

impl Cursor {
    /// This run's known strikes in ascending order, ending with the next one.
    /// Empty while stopped.
    pub fn strikes(&self) -> Vec<Tick> {
        [self.prev_tick, self.last_tick, self.next_tick].into_iter().flatten().collect()
    }
}

/// The audio thread only ever `try_lock`s this, so readers can never stall it.
/// Readers should hold the lock just long enough to copy the value out.
pub type SharedCursor = Arc<Mutex<Option<Cursor>>>;

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub driver: &'static str,
    pub name: Option<String>,
    pub sample_rate: u32,
    pub buffer_frames: Option<i32>,
}

pub struct Engine {
    stream: AudioStreamWithCallback<Voice>,
    info: DeviceInfo,
    epoch: Instant,
    cursor: SharedCursor,
}

impl Engine {
    /// Open the default playback device at its native rate and start the
    /// callback. The clock starts stopped.
    pub fn open(
        audio: &sdl3::AudioSubsystem,
        interval: Interval,
        events: SyncSender<EngineEvent>,
    ) -> Result<Self, sdl3::Error> {
        let device = audio.default_playback_device();
        let (spec, buffer_frames) = device.format()?;
        let sample_rate = spec.freq.filter(|&f| f > 0).map_or(FALLBACK_RATE, |f| f as u32);

        let voice = Voice::new(sample_rate, interval, events);
        let (epoch, cursor) = (voice.epoch, voice.cursor.clone());
        let spec = AudioSpec::new(Some(sample_rate as i32), Some(1), Some(AudioFormat::f32_sys()));
        let stream = device.open_playback_stream_with_callback(&spec, voice)?;
        stream.resume()?;

        let info =
            DeviceInfo { driver: audio.current_audio_driver(), name: stream.device_name(), sample_rate, buffer_frames };
        Ok(Self { stream, info, epoch, cursor })
    }

    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// Origin of every `wall_ns` the engine reports.
    pub fn epoch(&self) -> Instant {
        self.epoch
    }

    pub fn cursor(&self) -> SharedCursor {
        self.cursor.clone()
    }

    /// Latest published cursor.
    pub fn cursor_now(&self) -> Option<Cursor> {
        *self.cursor.lock().expect("cursor lock poisoned")
    }

    pub fn start(&mut self) {
        self.with_voice(|v| v.clock.start());
    }

    pub fn stop(&mut self) {
        self.with_voice(|v| v.clock.stop());
    }

    pub fn set_interval(&mut self, interval: Interval) {
        self.with_voice(|v| v.clock.set_interval(interval));
    }

    /// Muted output still runs the clock: silence is rendered at device pace.
    pub fn set_muted(&mut self, muted: bool) {
        self.with_voice(|v| v.muted = muted);
    }

    /// A snapshot of the clock, taken under the stream lock.
    pub fn clock(&mut self) -> Clock {
        self.with_voice(|v| v.clock.clone())
    }

    /// Events the audio thread could not deliver because the channel was full.
    pub fn dropped_events(&mut self) -> u64 {
        self.with_voice(|v| v.dropped_events)
    }

    fn with_voice<R>(&mut self, f: impl FnOnce(&mut Voice) -> R) -> R {
        let mut guard = self.stream.lock().expect("failed to lock audio stream");
        f(&mut guard)
    }
}

struct Voice {
    clock: Clock,
    click: Vec<f32>,
    muted: bool,
    /// Most recent strike, so its click tail continues into the next buffer.
    last_tick: Option<Tick>,
    /// The strike before that, for the cursor.
    prev_tick: Option<Tick>,
    epoch: Instant,
    /// Stream position and media time at the last rate change.
    media_epoch: (u64, u64),
    events: SyncSender<EngineEvent>,
    dropped_events: u64,
    cursor: SharedCursor,
    buf: Vec<f32>,
    ticks: Vec<Tick>,
}

impl Voice {
    fn new(sample_rate: u32, interval: Interval, events: SyncSender<EngineEvent>) -> Self {
        Self {
            clock: Clock::new(sample_rate, interval),
            click: click::render(sample_rate),
            muted: false,
            last_tick: None,
            prev_tick: None,
            epoch: Instant::now(),
            media_epoch: (0, 0),
            events,
            dropped_events: 0,
            cursor: Arc::new(Mutex::new(None)),
            buf: Vec::with_capacity(sample_rate as usize),
            ticks: Vec::with_capacity(MAX_TICKS_PER_CALLBACK),
        }
    }

    fn media_ns(&self, position: u64) -> u64 {
        let (pos0, ns0) = self.media_epoch;
        let frames = (position - pos0) as u128;
        ns0 + (frames * 1_000_000_000 / self.clock.sample_rate() as u128) as u64
    }

    fn send(&mut self, event: EngineEvent) {
        if self.events.try_send(event).is_err() {
            self.dropped_events += 1;
        }
    }

    /// The device side of the stream changed rate (for example after the
    /// default device migrated). Feed SDL at the new native rate and re-derive
    /// the clock without resetting tick count or phase.
    fn change_rate(&mut self, stream: &AudioStream, to: u32) {
        let from = self.clock.sample_rate();
        let position = self.clock.position();
        // SAFETY: the stream pointer is valid for the duration of the callback
        // and SDL's stream lock is recursive, so reconfiguring here is allowed.
        unsafe {
            let mut src = std::mem::zeroed::<sys::audio::SDL_AudioSpec>();
            if !sys::audio::SDL_GetAudioStreamFormat(stream.raw(), &mut src, std::ptr::null_mut()) {
                return;
            }
            src.freq = to as i32;
            if !sys::audio::SDL_SetAudioStreamFormat(stream.raw(), &src, std::ptr::null()) {
                return;
            }
        }
        self.media_epoch = (position, self.media_ns(position));
        self.clock.set_sample_rate(to);
        // Allocates, but only on a device change, which already glitches.
        self.click = click::render(to);
        self.last_tick = None;
        self.prev_tick = None;
        self.send(EngineEvent::RateChanged { from, to, position });
    }
}

impl AudioCallback<f32> for Voice {
    fn callback(&mut self, stream: &mut AudioStream, requested: i32) {
        let wall_ns = self.epoch.elapsed().as_nanos() as u64;
        let mut frames = requested.max(0) as u64;

        if let Some(rate) = device_rate(stream)
            && rate != self.clock.sample_rate()
        {
            // `requested` was sized for the old input rate.
            frames = (frames * rate as u64).div_ceil(self.clock.sample_rate() as u64);
            self.change_rate(stream, rate);
        }
        if frames == 0 {
            return;
        }

        let start = self.clock.position();
        let rate = self.clock.sample_rate();
        self.buf.clear();
        self.buf.resize(frames as usize, 0.0);
        self.ticks.clear();
        let ticks = &mut self.ticks;
        self.clock.advance(frames, |t| ticks.push(t));

        if let Some(prev) = self.last_tick {
            mix(&mut self.buf, start, prev, &self.click);
        }
        for i in 0..self.ticks.len() {
            let tick = self.ticks[i];
            mix(&mut self.buf, start, tick, &self.click);
            let offset_ns = (tick.position - start) as u128 * 1_000_000_000 / rate as u128;
            let event = EngineEvent::Tick {
                tick,
                sample_rate: rate,
                media_ns: self.media_ns(tick.position),
                wall_ns: wall_ns + offset_ns as u64,
            };
            self.send(event);
            self.prev_tick = self.last_tick;
            self.last_tick = Some(tick);
        }

        if let Ok(mut cursor) = self.cursor.try_lock() {
            // Keep only strikes that chain directly into the next one, so a
            // previous run's strikes never leak into this one.
            let next_tick = self.clock.next_tick();
            let precedes =
                |a: Option<Tick>, b: Option<Tick>| a.filter(|a| b.is_some_and(|b| b.run_index == a.run_index + 1));
            let last_tick = precedes(self.last_tick, next_tick);
            let prev_tick = precedes(self.prev_tick, last_tick);
            *cursor = Some(Cursor {
                timeline: Timeline { position: start, wall_ns, sample_rate: rate },
                interval: self.clock.interval(),
                prev_tick,
                last_tick,
                next_tick,
            });
        }

        if self.muted {
            self.buf.fill(0.0);
        }
        // Nothing useful to do on failure inside the audio thread.
        let _ = stream.put_data_f32(&self.buf);
    }
}

/// Add the part of `tick`'s click that falls in the buffer starting at `start`.
fn mix(buf: &mut [f32], start: u64, tick: Tick, click: &[f32]) {
    let from = tick.position.max(start);
    let offset = (from - tick.position) as usize;
    if offset >= click.len() {
        return;
    }
    let at = (from - start) as usize;
    let n = (click.len() - offset).min(buf.len() - at);
    let gain = click::strike_gain(tick.strike());
    for (out, s) in buf[at..at + n].iter_mut().zip(&click[offset..offset + n]) {
        *out += s * gain;
    }
}

/// Sample rate on the device side of the stream, if SDL reports one.
fn device_rate(stream: &AudioStream) -> Option<u32> {
    // SAFETY: plain query on a live stream into a zeroed out-param.
    unsafe {
        let mut dst = std::mem::zeroed::<sys::audio::SDL_AudioSpec>();
        (sys::audio::SDL_GetAudioStreamFormat(stream.raw(), std::ptr::null_mut(), &mut dst) && dst.freq > 0)
            .then_some(dst.freq as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick_at(position: u64) -> Tick {
        Tick { index: 0, run_index: 0, position }
    }

    #[test]
    fn mix_splits_a_click_across_buffers() {
        let click: Vec<f32> = (1..=10).map(|i| i as f32).collect();
        let gain = click::strike_gain(tick_at(0).strike());
        let mut a = vec![0.0; 6];
        let mut b = vec![0.0; 6];
        mix(&mut a, 100, tick_at(103), &click);
        mix(&mut b, 106, tick_at(103), &click);
        let joined: Vec<f32> = a.iter().chain(&b).map(|s| s / gain).collect();
        assert_eq!(joined, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
    }

    #[test]
    fn mix_ignores_finished_clicks() {
        let click = vec![1.0; 4];
        let mut buf = vec![0.0; 8];
        mix(&mut buf, 100, tick_at(90), &click);
        assert!(buf.iter().all(|&s| s == 0.0));
    }
}
