//! Makes small built-in speakers louder: what PipeWire's filter-chain runs
//! between the apps and a laptop's speakers (`docs/speaker-compression.md`).
//!
//! - [`Speaker`] is the sound processing, without any I/O.
//! - [`ladspa`] is the plugin interface that PipeWire loads it through.

pub mod ladspa;
mod limiter;
mod speaker;

pub use limiter::Limiter;
pub use speaker::{Settings, Speaker};

/// The linear gain of `db` decibels.
pub fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
