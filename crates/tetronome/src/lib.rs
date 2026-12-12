//! SDL3 shell around `tetronome-core`.

pub mod audio;
pub mod config;
#[cfg(target_os = "linux")]
pub mod dl;
pub mod global_keys;
pub mod haptics;
pub mod inhibit;
pub mod input_region;
pub mod render;
pub mod window;
