//! Persisted settings as a small `key = value` text file. Unknown keys and
//! bad values fall back to defaults, so an old or hand-edited file never
//! stops the app from starting. The tick counter is deliberately absent.

use crate::clock::Interval;
use crate::hotkeys::Modifier;

/// Transparency choices, in percent. Capped at 60 so the board stays legible.
pub const TRANSPARENCY_STEPS: [u8; 4] = [0, 20, 40, 60];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub interval: Interval,
    pub transparency: u8,
    pub overlay: bool,
    pub audio: bool,
    pub haptics: bool,
    /// The visual cue (needle). All three cues toggle independently.
    pub needle: bool,
    /// User correction on top of the audio latency estimated from the device.
    pub audio_trim_ms: f32,
    /// User correction on top of the attached pad's latency preset.
    pub haptic_trim_ms: f32,
    pub visual_ms: f32,
    pub reduced_motion: bool,
    /// Read the keyboard while other apps are focused. Off by default: a
    /// global keyboard hook plus an overlay looks like a cheat tool.
    pub global_keys: bool,
    pub modifier: Modifier,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval: Interval::default(),
            transparency: 0,
            overlay: false,
            audio: true,
            haptics: true,
            needle: true,
            audio_trim_ms: 0.0,
            haptic_trim_ms: 0.0,
            visual_ms: 16.0,
            reduced_motion: false,
            global_keys: false,
            modifier: Modifier::default(),
        }
    }
}

impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            let flag = || match value {
                "true" | "on" | "1" => Some(true),
                "false" | "off" | "0" => Some(false),
                _ => None,
            };
            let ms = || value.parse::<f32>().ok().filter(|v| v.is_finite() && v.abs() <= 1_000.0);
            match key.trim() {
                "interval" => {
                    if let Some(i) = value.parse().ok().and_then(Interval::new) {
                        s.interval = i;
                    }
                }
                "transparency" => {
                    if let Some(t) = value.parse().ok().filter(|t| TRANSPARENCY_STEPS.contains(t)) {
                        s.transparency = t;
                    }
                }
                "overlay" => s.overlay = flag().unwrap_or(s.overlay),
                "audio" => s.audio = flag().unwrap_or(s.audio),
                "haptics" => s.haptics = flag().unwrap_or(s.haptics),
                "needle" => s.needle = flag().unwrap_or(s.needle),
                "reduced_motion" => s.reduced_motion = flag().unwrap_or(s.reduced_motion),
                "global_keys" => s.global_keys = flag().unwrap_or(s.global_keys),
                "modifier" => s.modifier = Modifier::from_key(value).unwrap_or(s.modifier),
                "audio_trim_ms" => s.audio_trim_ms = ms().unwrap_or(s.audio_trim_ms),
                "haptic_trim_ms" => s.haptic_trim_ms = ms().unwrap_or(s.haptic_trim_ms),
                "visual_ms" => s.visual_ms = ms().map(|v| v.max(0.0)).unwrap_or(s.visual_ms),
                _ => {}
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        format!(
            "# Tetronome settings\n\
             interval = {}\n\
             transparency = {}\n\
             overlay = {}\n\
             audio = {}\n\
             haptics = {}\n\
             needle = {}\n\
             reduced_motion = {}\n\
             audio_trim_ms = {}\n\
             haptic_trim_ms = {}\n\
             visual_ms = {}\n\
             global_keys = {}\n\
             modifier = {}\n",
            self.interval.seconds(),
            self.transparency,
            self.overlay,
            self.audio,
            self.haptics,
            self.needle,
            self.reduced_motion,
            self.audio_trim_ms,
            self.haptic_trim_ms,
            self.visual_ms,
            self.global_keys,
            self.modifier.key(),
        )
    }

    /// The next transparency step, wrapping to opaque after the maximum.
    pub fn next_transparency(&self, delta: i32) -> u8 {
        let n = TRANSPARENCY_STEPS.len() as i32;
        let i = TRANSPARENCY_STEPS.iter().position(|&t| t == self.transparency).unwrap_or(0) as i32;
        TRANSPARENCY_STEPS[(i + delta).rem_euclid(n) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let s = Settings {
            interval: Interval::new(7).unwrap(),
            transparency: 40,
            overlay: true,
            audio: false,
            haptics: false,
            needle: false,
            audio_trim_ms: -3.5,
            haptic_trim_ms: 12.0,
            visual_ms: 22.0,
            reduced_motion: true,
            global_keys: true,
            modifier: Modifier::CtrlShift,
        };
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn junk_falls_back_to_defaults() {
        let s = Settings::parse(
            "interval = 42\ntransparency = 35\naudio = maybe\nvisual_ms = NaN\nnot a line\nfuture_key = 1\n",
        );
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::parse(""), Settings::default());
    }

    #[test]
    fn transparency_steps_wrap() {
        let mut s = Settings::default();
        assert_eq!(s.next_transparency(1), 20);
        assert_eq!(s.next_transparency(-1), 60);
        s.transparency = 60;
        assert_eq!(s.next_transparency(1), 0);
    }
}
