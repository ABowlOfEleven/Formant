//! Runtime counters shared between a backend and the app.

use std::sync::atomic::{AtomicBool, AtomicU64};

/// Runtime counters, shared with the caller for smoke-testing and metering.
#[derive(Default)]
pub struct Stats {
    pub captured_frames: AtomicU64,
    pub rendered_frames: AtomicU64,
    pub underflows: AtomicU64,
    /// Set when the audio threads stop with an error (a device was unplugged,
    /// disabled, or the audio server went away). The app watches this to
    /// recover by restarting the engine.
    pub device_lost: AtomicBool,
}
