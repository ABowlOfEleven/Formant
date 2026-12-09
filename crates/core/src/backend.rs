//! The audio-backend boundary.

use crate::types::Sample;

/// One stereo frame: left, right.
pub type Frame = [Sample; 2];

/// What an output is for. It decides which signal the output gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputRole {
    /// The user's own headphones or speakers. Gets the monitor signal.
    Monitor,
    /// The virtual microphone or virtual cable that other apps record from.
    /// Gets the main signal.
    Main,
}

impl OutputRole {
    /// Index into per-role arrays (see `Stats`).
    pub fn index(self) -> usize {
        match self {
            OutputRole::Monitor => 0,
            OutputRole::Main => 1,
        }
    }
}

/// One block of audio, handed to the DSP callback.
///
/// `main` and `monitor` have the same length as `input`. The callback fills
/// both. `main` is what other people hear. `monitor` is what the user hears:
/// usually the same signal, plus anything that must stay private (a test
/// recording played back, for example).
pub struct AudioBlock<'a> {
    /// Captured microphone samples, mono.
    pub input: &'a [Sample],
    /// The signal for [`OutputRole::Main`] outputs, stereo.
    pub main: &'a mut [Frame],
    /// The signal for [`OutputRole::Monitor`] outputs, stereo.
    pub monitor: &'a mut [Frame],
}

/// The DSP callback a backend runs once per block.
pub type ProcessFn = Box<dyn FnMut(AudioBlock<'_>) + Send>;

/// An OS audio backend that drives the processing callback. Implemented by
/// `formant-audio` (WASAPI, PipeWire). Defined here so the engine and app stay
/// backend-agnostic, and so the pipeline can be tested against a synthetic
/// implementation with no real device.
pub trait AudioBackend {
    fn start(
        &mut self,
        callback: ProcessFn,
    ) -> anyhow::Result<()>;

    fn stop(&mut self);
}
