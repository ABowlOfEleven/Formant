//! The voice test: record what other apps get, then play it back to the user.
//!
//! A person cannot judge their own voice while they talk, because the delayed
//! copy in the headphones gets in the way. The test records the signal that
//! goes to the virtual microphone. Then it plays the recording to the
//! headphones only, so the user hears what a caller hears.
//!
//! [`VoiceTest`] is the handle for the UI. [`VoiceTestTape`] lives on the audio
//! thread. All of its memory is allocated before the audio starts.

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

use crate::backend::Frame;
use crate::types::SAMPLE_RATE;

/// Longest recording, in seconds.
pub const MAX_SECONDS: u32 = 15;

/// Length of the fade at the start and the end of the playback, in frames.
const FADE_FRAMES: usize = SAMPLE_RATE as usize / 200; // 5 ms

/// What the voice test does at this time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VoiceTestState {
    Idle = 0,
    Recording = 1,
    Playing = 2,
}

impl VoiceTestState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Recording,
            2 => Self::Playing,
            _ => Self::Idle,
        }
    }
}

/// Shared, lock-free handle to the voice test.
#[derive(Debug, Default)]
pub struct VoiceTest {
    /// The state the UI asked for. The audio thread moves it on by itself
    /// when the tape is full or the playback ends.
    want: AtomicU8,
    /// The state the audio thread is in.
    state: AtomicU8,
    /// Frames recorded so far, or frames played so far.
    position: AtomicU32,
    /// Frames in the recording.
    length: AtomicU32,
}

impl VoiceTest {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Start a new recording. An earlier recording is lost.
    pub fn record(&self) {
        self.want.store(VoiceTestState::Recording as u8, Ordering::Relaxed);
    }

    /// Stop the recording and play it back.
    pub fn play(&self) {
        self.want.store(VoiceTestState::Playing as u8, Ordering::Relaxed);
    }

    /// Stop the recording or the playback.
    pub fn stop(&self) {
        self.want.store(VoiceTestState::Idle as u8, Ordering::Relaxed);
    }

    pub fn state(&self) -> VoiceTestState {
        VoiceTestState::from_u8(self.state.load(Ordering::Relaxed))
    }

    /// Seconds recorded so far, or seconds played so far.
    pub fn position_seconds(&self) -> f32 {
        self.position.load(Ordering::Relaxed) as f32 / SAMPLE_RATE as f32
    }

    /// Length of the recording in seconds.
    pub fn length_seconds(&self) -> f32 {
        self.length.load(Ordering::Relaxed) as f32 / SAMPLE_RATE as f32
    }

    /// The audio thread moves `want` from `from` to `to`. If the UI changed
    /// `want` at the same moment, the UI wins.
    fn advance(&self, from: VoiceTestState, to: VoiceTestState) {
        let _ = self.want.compare_exchange(from as u8, to as u8, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// The audio thread's side of the voice test.
pub struct VoiceTestTape {
    shared: Arc<VoiceTest>,
    tape: Vec<Frame>,
    /// Frames of `tape` that hold the recording.
    length: usize,
    /// Next frame to play.
    position: usize,
    state: VoiceTestState,
}

impl VoiceTestTape {
    pub fn new(shared: Arc<VoiceTest>) -> Self {
        Self::with_capacity(shared, (MAX_SECONDS * SAMPLE_RATE) as usize)
    }

    fn with_capacity(shared: Arc<VoiceTest>, frames: usize) -> Self {
        Self { shared, tape: vec![[0.0; 2]; frames], length: 0, position: 0, state: VoiceTestState::Idle }
    }

    /// Run one block. `main` is the signal other apps get; it is only read.
    /// `monitor` holds the live voice for the headphones. While a recording
    /// plays, the recording replaces it, multiplied by `level`.
    pub fn process(&mut self, main: &[Frame], monitor: &mut [Frame], level: f32) {
        let want = VoiceTestState::from_u8(self.shared.want.load(Ordering::Relaxed));
        if want != self.state {
            match want {
                VoiceTestState::Recording => self.length = 0,
                VoiceTestState::Playing => self.position = 0,
                VoiceTestState::Idle => {}
            }
            self.state = want;
        }

        match self.state {
            VoiceTestState::Idle => {}
            VoiceTestState::Recording => {
                let room = self.tape.len() - self.length;
                let take = main.len().min(room);
                self.tape[self.length..self.length + take].copy_from_slice(&main[..take]);
                self.length += take;
                if self.length == self.tape.len() {
                    self.shared.advance(VoiceTestState::Recording, VoiceTestState::Playing);
                }
            }
            VoiceTestState::Playing => {
                for out in monitor.iter_mut() {
                    if self.position < self.length {
                        let from_end = self.length - self.position;
                        let fade = (self.position.min(from_end) as f32 / FADE_FRAMES as f32).min(1.0);
                        let [l, r] = self.tape[self.position];
                        *out = [l * level * fade, r * level * fade];
                        self.position += 1;
                    } else {
                        *out = [0.0; 2];
                    }
                }
                if self.position >= self.length {
                    self.shared.advance(VoiceTestState::Playing, VoiceTestState::Idle);
                }
            }
        }

        let shown = match self.state {
            VoiceTestState::Playing => self.position,
            _ => self.length,
        };
        self.shared.position.store(shown as u32, Ordering::Relaxed);
        self.shared.length.store(self.length as u32, Ordering::Relaxed);
        self.shared.state.store(self.state as u8, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: usize = 480;

    /// Run `blocks` blocks. The main signal is `main_value` on both sides and
    /// the live monitor is 0.5. Returns the monitor output.
    fn run(tape: &mut VoiceTestTape, blocks: usize, main_value: f32) -> Vec<Frame> {
        let mut out = Vec::new();
        for _ in 0..blocks {
            let main = [[main_value; 2]; BLOCK];
            let mut monitor = [[0.5; 2]; BLOCK];
            tape.process(&main, &mut monitor, 1.0);
            out.extend(monitor);
        }
        out
    }

    #[test]
    fn idle_and_recording_leave_the_monitor_alone() {
        let shared = VoiceTest::new();
        let mut tape = VoiceTestTape::with_capacity(Arc::clone(&shared), BLOCK * 10);
        assert!(run(&mut tape, 2, 0.25).iter().all(|f| *f == [0.5; 2]));
        shared.record();
        assert!(run(&mut tape, 2, 0.25).iter().all(|f| *f == [0.5; 2]));
        assert_eq!(shared.state(), VoiceTestState::Recording);
        assert_eq!(shared.length_seconds(), 0.02);
    }

    #[test]
    fn playback_replaces_the_live_voice_with_the_recording() {
        let shared = VoiceTest::new();
        let mut tape = VoiceTestTape::with_capacity(Arc::clone(&shared), BLOCK * 10);
        shared.record();
        run(&mut tape, 4, 0.25);
        shared.play();
        // The main signal is different now: the playback must not follow it.
        let out = run(&mut tape, 4, 0.9);
        assert_eq!(out[0], [0.0; 2], "the playback fades in");
        assert_eq!(out[BLOCK * 2], [0.25; 2]);
        assert!(out.last().unwrap()[0] < 0.01, "the playback fades out");
        // The recording has ended, so the live voice is back.
        assert_eq!(shared.state(), VoiceTestState::Playing);
        let after = run(&mut tape, 1, 0.9);
        assert_eq!(shared.state(), VoiceTestState::Idle);
        assert!(after.iter().all(|f| *f == [0.5; 2]));
    }

    #[test]
    fn a_full_tape_starts_the_playback_by_itself() {
        let shared = VoiceTest::new();
        let mut tape = VoiceTestTape::with_capacity(Arc::clone(&shared), BLOCK * 3);
        shared.record();
        run(&mut tape, 3, 0.25);
        let out = run(&mut tape, 1, 0.25);
        assert_eq!(shared.state(), VoiceTestState::Playing);
        assert_eq!(out[BLOCK / 2], [0.25; 2]);
    }

    #[test]
    fn stop_ends_the_playback_and_a_new_recording_starts_empty() {
        let shared = VoiceTest::new();
        let mut tape = VoiceTestTape::with_capacity(Arc::clone(&shared), BLOCK * 10);
        shared.record();
        run(&mut tape, 5, 0.25);
        shared.play();
        run(&mut tape, 1, 0.25);
        shared.stop();
        assert!(run(&mut tape, 1, 0.25).iter().all(|f| *f == [0.5; 2]));
        shared.record();
        run(&mut tape, 1, 0.25);
        assert_eq!(shared.length_seconds(), 0.01);
    }

    #[test]
    fn playing_with_nothing_recorded_goes_back_to_idle() {
        let shared = VoiceTest::new();
        let mut tape = VoiceTestTape::with_capacity(Arc::clone(&shared), BLOCK * 10);
        shared.play();
        run(&mut tape, 2, 0.25);
        assert_eq!(shared.state(), VoiceTestState::Idle);
    }
}
