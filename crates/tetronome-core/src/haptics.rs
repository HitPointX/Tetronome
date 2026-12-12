//! Rumble model: which motor fires for which strike, how hard, and how early.
//!
//! The low-frequency motor (left on most pads) is a large weighted ERM and the
//! high-frequency one a small ERM, so equal commands do not feel equal. Gains
//! here normalise them. Latencies are presets to seed calibration; motor onset
//! can never be measured, only felt.

use crate::clock::Strike;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadFamily {
    Xbox,
    PlayStation4,
    DualSense,
    SwitchPro,
    Generic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Wired,
    Wireless,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub family: PadFamily,
    pub transport: Transport,
    /// Gain applied to the low-frequency (left) motor.
    pub low_gain: f32,
    /// Gain applied to the high-frequency (right) motor.
    pub high_gain: f32,
    /// Command to perceptible onset, including transport.
    pub latency_ms: f32,
    /// How long each strike rumbles. ERMs need longer to be felt at all.
    pub pulse_ms: u32,
}

const ERM_LATENCY_MS: f32 = 30.0;
const LRA_LATENCY_MS: f32 = 6.0;
const WIRELESS_EXTRA_MS: f32 = 20.0;
const UNKNOWN_TRANSPORT_EXTRA_MS: f32 = 10.0;

impl Profile {
    pub fn preset(family: PadFamily, transport: Transport) -> Self {
        let (low_gain, high_gain, latency_ms, pulse_ms) = match family {
            PadFamily::Xbox | PadFamily::Generic => (0.55, 1.0, ERM_LATENCY_MS, 60),
            PadFamily::PlayStation4 => (0.6, 1.0, ERM_LATENCY_MS, 60),
            // Voice-coil actuators emulating rumble: fast and roughly symmetric.
            PadFamily::DualSense => (0.85, 1.0, LRA_LATENCY_MS, 35),
            PadFamily::SwitchPro => (0.9, 1.0, LRA_LATENCY_MS + 4.0, 35),
        };
        let extra = match transport {
            Transport::Wired => 0.0,
            Transport::Wireless => WIRELESS_EXTRA_MS,
            Transport::Unknown => UNKNOWN_TRANSPORT_EXTRA_MS,
        };
        Self { family, transport, low_gain, high_gain, latency_ms: latency_ms + extra, pulse_ms }
    }

    /// `(low, high)` motor intensities for a strike. Left strikes drive only
    /// the left motor and right strikes only the right.
    pub fn motors(&self, strike: Strike, intensity: f32) -> (u16, u16) {
        let level = |gain: f32| (intensity.clamp(0.0, 1.0) * gain.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16;
        match strike {
            Strike::Left => (level(self.low_gain), 0),
            Strike::Right => (0, level(self.high_gain)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strikes_are_directional() {
        let p = Profile::preset(PadFamily::Xbox, Transport::Wired);
        let (l_low, l_high) = p.motors(Strike::Left, 1.0);
        let (r_low, r_high) = p.motors(Strike::Right, 1.0);
        assert!(l_low > 0 && l_high == 0);
        assert!(r_low == 0 && r_high == u16::MAX);
    }

    #[test]
    fn heavy_motor_is_attenuated_on_erm_pads() {
        let p = Profile::preset(PadFamily::Xbox, Transport::Wired);
        assert!(p.motors(Strike::Left, 1.0).0 < p.motors(Strike::Right, 1.0).1);
    }

    #[test]
    fn wireless_adds_latency() {
        let wired = Profile::preset(PadFamily::DualSense, Transport::Wired);
        let bt = Profile::preset(PadFamily::DualSense, Transport::Wireless);
        assert_eq!(bt.latency_ms - wired.latency_ms, WIRELESS_EXTRA_MS);
        assert!(wired.latency_ms < Profile::preset(PadFamily::Xbox, Transport::Wired).latency_ms);
    }

    #[test]
    fn intensity_is_clamped() {
        let p = Profile::preset(PadFamily::Generic, Transport::Wired);
        assert_eq!(p.motors(Strike::Right, 2.0).1, u16::MAX);
        assert_eq!(p.motors(Strike::Right, -1.0).1, 0);
    }
}
