//! Runtime counters shared between a backend and the app.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use formant_core::backend::OutputRole;
use formant_core::types::SAMPLE_RATE;

/// Runtime counters, shared with the caller for smoke-testing and metering.
#[derive(Default)]
pub struct Stats {
    pub captured_frames: AtomicU64,
    pub rendered_frames: AtomicU64,
    /// Blocks in which an output queue ran dry.
    pub underflows: AtomicU64,
    /// Set when the audio threads stop with an error (a device was unplugged,
    /// disabled, or the audio server went away). The app watches this to
    /// recover by restarting the engine.
    pub device_lost: AtomicBool,
    /// Frames in one capture block. A sample waits half a block on average
    /// before the capture device hands it over.
    pub capture_block: AtomicU32,
    /// Frames of delay in the queue between the DSP and an output, on
    /// average. One slot for each [`OutputRole`]; the last output of a role
    /// to run wins.
    pub queue_frames: [AtomicU32; 2],
    /// Frames of delay in an output device's buffer, on average. One slot for
    /// each [`OutputRole`].
    pub device_frames: [AtomicU32; 2],
}

impl Stats {
    /// The typical delay the audio input and output add for one role, in
    /// milliseconds: capture block + queue + device buffer. The effect chain
    /// adds its own delay on top, and so does the hardware. Zero until audio
    /// runs.
    pub fn io_delay_ms(&self, role: OutputRole) -> f32 {
        let i = role.index();
        let frames = self.capture_block.load(Ordering::Relaxed) / 2
            + self.queue_frames[i].load(Ordering::Relaxed)
            + self.device_frames[i].load(Ordering::Relaxed);
        frames as f32 * 1000.0 / SAMPLE_RATE as f32
    }
}
