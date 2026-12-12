//! Platform-independent core of Tetronome: the sample clock and everything
//! derived from it. Nothing here touches SDL or the OS, so it is all testable
//! without hardware.

pub mod board;
pub mod click;
pub mod clock;
pub mod counter;
pub mod haptics;
pub mod hotkeys;
pub mod menu;
pub mod mesh;
pub mod settings;
pub mod stats;
pub mod timeline;

pub use clock::{Clock, Interval, Strike, Tick};
pub use timeline::{Offsets, Timeline};
