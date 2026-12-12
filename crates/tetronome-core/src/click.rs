//! The pre-rendered click.
//!
//! One waveform serves both strikes; only gain differs. Attack time shapes
//! perceived onset more than level does, so sharing the waveform guarantees
//! the quiet strike does not feel late.

use crate::clock::Strike;

const ATTACK_S: f32 = 0.002;
const DECAY_TAU_S: f32 = 0.008;
const LENGTH_S: f32 = 0.045;
const RELEASE_S: f32 = 0.003;
const FUNDAMENTAL_HZ: f32 = 1_650.0;

/// Peak gain of the downbeat (left) strike, in dBFS.
pub const LEFT_DB: f32 = -6.0;
/// Peak gain of the upbeat (right) strike, in dBFS.
pub const RIGHT_DB: f32 = -14.0;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn strike_gain(strike: Strike) -> f32 {
    match strike {
        Strike::Left => db_to_gain(LEFT_DB),
        Strike::Right => db_to_gain(RIGHT_DB),
    }
}

/// Render the click at `sample_rate` as mono f32, peak-normalised to 1.0.
/// Starts and ends at exactly zero so it can be mixed without DC pops.
pub fn render(sample_rate: u32) -> Vec<f32> {
    let rate = sample_rate as f32;
    let len = (LENGTH_S * rate).round() as usize;
    let attack = (ATTACK_S * rate).max(1.0);
    let release = (RELEASE_S * rate).max(1.0);
    let w = std::f32::consts::TAU * FUNDAMENTAL_HZ / rate;

    let mut out: Vec<f32> = (0..len)
        .map(|i| {
            let n = i as f32;
            let t = n / rate;
            // Raised-cosine attack, exponential decay, short raised-cosine tail.
            let env_attack = if n < attack { 0.5 - 0.5 * (std::f32::consts::PI * n / attack).cos() } else { 1.0 };
            let to_end = (len - 1 - i) as f32;
            let env_release =
                if to_end < release { 0.5 - 0.5 * (std::f32::consts::PI * to_end / release).cos() } else { 1.0 };
            let env = env_attack * env_release * (-t / DECAY_TAU_S).exp();
            let tone = (w * n).sin() + 0.35 * (2.0 * w * n).sin();
            env * tone
        })
        .collect();

    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.0 {
        out.iter_mut().for_each(|s| *s /= peak);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_scales_with_rate() {
        assert_eq!(render(48_000).len(), 2_160);
        assert_eq!(render(44_100).len(), 1_985);
    }

    #[test]
    fn starts_and_ends_silent_and_is_normalised() {
        for rate in [22_050, 44_100, 48_000, 96_000, 192_000] {
            let c = render(rate);
            assert_eq!(c[0], 0.0);
            assert!(c.last().unwrap().abs() < 1e-6);
            let peak = c.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((peak - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn downbeat_is_louder() {
        assert!(strike_gain(Strike::Left) > strike_gain(Strike::Right));
        assert!(strike_gain(Strike::Left) <= 1.0);
    }
}
