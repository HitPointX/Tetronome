//! Gamepad rumble, scheduled against the audio clock.
//!
//! A dedicated thread waits for the next strike's rumble deadline and fires
//! the motor for that side. The deadline is recomputed from the audio cursor
//! on every wakeup, so the thread keeps no time of its own: sleeping only
//! decides *when to look again*, never *when the strike is*.
//!
//! Gamepads are opened and closed on the main thread (SDL requires it);
//! `SDL_RumbleGamepad` is documented safe from any thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sdl3::gamepad::{Gamepad, GamepadType};
use sdl3::joystick::{ConnectionState, JoystickId};
use sdl3::{GamepadSubsystem, sys};
use tetronome_core::haptics::{PadFamily, Profile, Transport};
use tetronome_core::stats::RunningStats;
use tetronome_core::{Offsets, Strike};

use crate::audio::SharedCursor;

/// Spin (rather than sleep) for the last stretch before a deadline; OS sleep
/// granularity is around a millisecond.
const SPIN_WINDOW: Duration = Duration::from_millis(2);
/// Longest sleep between looks at the cursor, so stops and interval changes
/// are noticed promptly.
const MAX_NAP: Duration = Duration::from_millis(20);
/// A rumble this late no longer lines up with anything; skip it.
const MAX_LATENESS_MS: f64 = 40.0;

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub enabled: bool,
    pub intensity: f32,
    /// `offsets.haptic_ms` is the attached pad's preset plus this trim.
    pub haptic_trim_ms: f32,
    pub offsets: Offsets,
}

/// Diagnostics for the calibration readout.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub fired: u64,
    /// Skipped because the deadline had already passed by too much.
    pub missed: u64,
    pub failed: u64,
    pub last_error: Option<String>,
    /// Command time minus deadline, in microseconds.
    pub lateness_us: RunningStats,
}

/// Facts about the attached pad.
#[derive(Clone, Debug)]
pub struct PadInfo {
    pub id: JoystickId,
    pub name: String,
    pub path: Option<String>,
    pub profile: Profile,
    /// SDL's capability flag. Some cheap pads report support that does
    /// nothing, so this is advice, never a gate.
    pub reports_rumble: bool,
}

#[derive(Clone, Copy)]
struct RawPad(*mut sys::gamepad::SDL_Gamepad);

// SAFETY: the pointer is only used for SDL_RumbleGamepad, which SDL documents
// as thread-safe, and only while `Shared::target` holds it. The main thread
// clears the target under that lock before closing the gamepad.
unsafe impl Send for RawPad {}

#[derive(Clone, Copy)]
struct Target {
    pad: RawPad,
    profile: Profile,
}

struct Shared {
    target: Mutex<Option<Target>>,
    settings: Mutex<Settings>,
    report: Mutex<Report>,
    quit: AtomicBool,
}

pub struct Haptics {
    subsystem: GamepadSubsystem,
    shared: Arc<Shared>,
    pad: Option<(Gamepad, PadInfo)>,
    thread: Option<JoinHandle<()>>,
}

impl Haptics {
    pub fn new(subsystem: GamepadSubsystem, cursor: SharedCursor, epoch: Instant, settings: Settings) -> Self {
        let shared = Arc::new(Shared {
            target: Mutex::new(None),
            settings: Mutex::new(settings),
            report: Mutex::new(Report::default()),
            quit: AtomicBool::new(false),
        });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("tetronome-haptics".into())
            .spawn(move || scheduler(&thread_shared, &cursor, epoch))
            .expect("failed to spawn haptics thread");
        let mut haptics = Self { subsystem, shared, pad: None, thread: Some(thread) };
        haptics.attach_any();
        haptics
    }

    pub fn pad(&self) -> Option<&PadInfo> {
        self.pad.as_ref().map(|(_, info)| info)
    }

    pub fn settings(&self) -> Settings {
        *lock(&self.shared.settings)
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        f(&mut lock(&self.shared.settings));
    }

    pub fn report(&self) -> Report {
        lock(&self.shared.report).clone()
    }

    pub fn reset_report(&self) {
        *lock(&self.shared.report) = Report::default();
    }

    /// Handle a gamepad hot-plug event. Returns true if the attached pad changed.
    pub fn on_added(&mut self, id: JoystickId) -> bool {
        if self.pad.is_none() { self.attach(id) } else { false }
    }

    pub fn on_removed(&mut self, id: JoystickId) -> bool {
        if self.pad.as_ref().is_some_and(|(_, info)| info.id == id) {
            self.detach();
            self.attach_any();
            true
        } else {
            false
        }
    }

    /// Fire a recognisable left-then-right pattern on the main thread.
    /// The capability flag can lie, so this is how the user finds out.
    pub fn test(&mut self) -> Result<(), String> {
        let Some((pad, info)) = self.pad.as_mut() else {
            return Err("no gamepad attached".into());
        };
        let profile = info.profile;
        let pulse = 250;
        let (low, _) = profile.motors(Strike::Left, 1.0);
        pad.set_rumble(low, 0, pulse).map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(pulse as u64 + 150));
        let (_, high) = profile.motors(Strike::Right, 1.0);
        pad.set_rumble(0, high, pulse).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn attach_any(&mut self) {
        let ids = self.subsystem.gamepads().unwrap_or_default();
        for id in ids {
            if self.attach(id) {
                return;
            }
        }
    }

    fn attach(&mut self, id: JoystickId) -> bool {
        let Ok(pad) = self.subsystem.open(id) else {
            return false;
        };
        let family = family(pad.real_type());
        let transport = match pad.connection_state() {
            Ok(ConnectionState::Wired) => Transport::Wired,
            Ok(ConnectionState::Wireless) => Transport::Wireless,
            _ => Transport::Unknown,
        };
        let profile = Profile::preset(family, transport);
        let info = PadInfo {
            id,
            name: pad.name().unwrap_or_else(|| "gamepad".into()),
            path: pad.path(),
            profile,
            // SAFETY: plain property query on an open gamepad.
            reports_rumble: unsafe { pad.has_rumble() },
        };
        *lock(&self.shared.target) = Some(Target { pad: RawPad(pad.raw()), profile });
        self.update_settings(|s| s.offsets.haptic_ms = (profile.latency_ms + s.haptic_trim_ms).max(0.0));
        self.pad = Some((pad, info));
        true
    }

    fn detach(&mut self) {
        // Clear the thread's pointer before the gamepad is closed.
        *lock(&self.shared.target) = None;
        self.pad = None;
    }
}

impl Drop for Haptics {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.detach();
    }
}

fn family(kind: GamepadType) -> PadFamily {
    match kind {
        GamepadType::Xbox360 | GamepadType::XboxOne => PadFamily::Xbox,
        GamepadType::PS3 | GamepadType::PS4 => PadFamily::PlayStation4,
        GamepadType::PS5 => PadFamily::DualSense,
        GamepadType::NintendoSwitchPro
        | GamepadType::NintendoSwitchJoyconLeft
        | GamepadType::NintendoSwitchJoyconRight
        | GamepadType::NintendoSwitchJoyconPair => PadFamily::SwitchPro,
        _ => PadFamily::Generic,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ns(epoch: Instant) -> i64 {
    epoch.elapsed().as_nanos() as i64
}

fn scheduler(shared: &Shared, cursor: &SharedCursor, epoch: Instant) {
    // Highest strike index handled, so each fires at most once. Indices are
    // monotonic across stop/start, so this never needs resetting.
    let mut handled: Option<u64> = None;
    let unhandled = |index: u64, handled: Option<u64>| handled.is_none_or(|h| index > h);

    while !shared.quit.load(Ordering::Relaxed) {
        let cur = *lock(cursor);
        let settings = *lock(&shared.settings);
        let target = *lock(&shared.target);

        let (Some(cur), Some(target), true) = (cur, target, settings.enabled) else {
            std::thread::sleep(MAX_NAP);
            continue;
        };
        // The rumble deadline can fall after the audio hand-off (short haptic
        // offset), in which case the strike is already `last_tick`.
        let Some(tick) = [cur.last_tick, cur.next_tick].into_iter().flatten().find(|t| unhandled(t.index, handled))
        else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };

        let deadline = settings.offsets.rumble_ns(&cur.timeline, tick.position);
        let wait = deadline - now_ns(epoch);
        if wait > SPIN_WINDOW.as_nanos() as i64 {
            // Look again shortly before the deadline with a fresher cursor.
            let nap = Duration::from_nanos((wait - SPIN_WINDOW.as_nanos() as i64 / 2) as u64);
            std::thread::sleep(nap.min(MAX_NAP));
            continue;
        }
        while now_ns(epoch) < deadline {
            std::hint::spin_loop();
        }

        handled = Some(tick.index);
        let late_us = (now_ns(epoch) - deadline) as f64 / 1e3;
        if late_us / 1e3 > MAX_LATENESS_MS {
            lock(&shared.report).missed += 1;
            continue;
        }

        let (low, high) = target.profile.motors(tick.strike(), settings.intensity);
        let result = {
            // Holding the target lock keeps the pad open for the call.
            let guard = lock(&shared.target);
            match *guard {
                Some(t) => unsafe {
                    // SAFETY: see `RawPad`; the pad is open while the lock is held.
                    sys::gamepad::SDL_RumbleGamepad(t.pad.0, low, high, target.profile.pulse_ms)
                },
                None => continue,
            }
        };

        let mut report = lock(&shared.report);
        if result {
            report.fired += 1;
            report.lateness_us.push(late_us);
        } else {
            report.failed += 1;
            report.last_error = Some(sdl3::get_error().to_string());
        }
    }
}

/// Linux: force feedback needs write access to the pad's evdev node, and
/// without it rumble fails silently. Returns `(nodes, writable)` across
/// `/dev/input/event*` so "no permission" can be told apart from "no motor".
#[cfg(target_os = "linux")]
pub fn evdev_access() -> (usize, usize) {
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return (0, 0);
    };
    let nodes: Vec<_> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event")))
        .collect();
    let writable = nodes.iter().filter(|p| std::fs::OpenOptions::new().write(true).open(p).is_ok()).count();
    (nodes.len(), writable)
}
