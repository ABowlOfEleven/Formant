//! RNNoise denoiser (via `nnnoiseless`), adapted to arbitrary block sizes.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;

use crate::types::Sample;

/// RNNoise frame size: 480 samples = 10 ms at 48 kHz.
const FRAME: usize = DenoiseState::FRAME_SIZE;

/// RNNoise expects i16-range float PCM, not normalized `[-1, 1]`.
const SCALE: f32 = 32768.0;

/// CPU noise suppression. RNNoise only consumes fixed 480-sample frames, and
/// its windows overlap by one frame, so the model itself delays the audio by
/// one frame (10 ms).
///
/// A stream that arrives in other block sizes has to wait for whole frames,
/// which costs up to one more frame. When the audio device hands over blocks
/// that are whole frames (480 samples: the usual 10 ms period on Windows),
/// that wait is zero: each block goes through the model as it arrives. The
/// node finds this out by itself. It starts with no extra delay and adds only
/// the delay the block sizes turn out to need.
///
/// Bonus: each frame yields a voice-activity probability, which the gate can use
/// for "VAD by default" muting without a separate detector.
pub struct Denoise {
    state: Box<DenoiseState<'static>>,
    in_buf: VecDeque<Sample>,
    out_buf: VecDeque<Sample>,
    frame_in: [f32; FRAME],
    frame_out: [f32; FRAME],
    vad: f32,
    /// Samples of silence put in front of the output so far, to wait for
    /// whole frames.
    padding: usize,
}

/// Greatest common divisor.
const fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Denoise {
    /// The largest delay in samples: one frame inside the model and one frame
    /// to collect the input. Measured at 956 samples with speech.
    pub const fn latency() -> usize {
        FRAME * 2
    }

    /// The delay in samples when the audio arrives in blocks of `block`
    /// samples. A block size that divides into whole frames adds nothing to
    /// the model's one frame. `0` means the block size is not known.
    pub const fn latency_for_block(block: usize) -> usize {
        if block == 0 {
            return Self::latency();
        }
        FRAME + (FRAME - gcd(block, FRAME)) % FRAME
    }

    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            in_buf: VecDeque::with_capacity(FRAME * 4),
            out_buf: VecDeque::with_capacity(FRAME * 4),
            frame_in: [0.0; FRAME],
            frame_out: [0.0; FRAME],
            vad: 0.0,
            padding: 0,
        }
    }

    /// Most recent voice-activity probability in `[0, 1]`.
    pub fn vad(&self) -> f32 {
        self.vad
    }

    /// Samples of delay this instance adds now, above the model's one frame.
    pub fn padding(&self) -> usize {
        self.padding
    }

    /// Process one block. `output` has the same length as `input`.
    pub fn process_block(&mut self, input: &[Sample], output: &mut [Sample]) {
        for &x in input {
            self.in_buf.push_back(x);
            if self.in_buf.len() >= FRAME {
                for slot in self.frame_in.iter_mut() {
                    *slot = self.in_buf.pop_front().unwrap_or(0.0) * SCALE;
                }
                self.vad = self.state.process_frame(&mut self.frame_out, &self.frame_in);
                self.out_buf.extend(self.frame_out.iter().map(|&s| s / SCALE));
            }
        }

        // Not enough finished audio for this block: the blocks do not line up
        // with the frames. Put the missing length in front as silence. That
        // delays everything after it, so it happens a few times when a stream
        // starts and then never again. The total stays under one frame.
        let missing = output.len().saturating_sub(self.out_buf.len());
        for _ in 0..missing {
            self.out_buf.push_front(0.0);
        }
        self.padding += missing;

        for o in output.iter_mut() {
            *o = self.out_buf.pop_front().unwrap_or(0.0);
        }
    }

    /// Process one sample. This is the slow path with the largest delay; the
    /// audio engine uses [`process_block`](Self::process_block).
    #[inline]
    pub fn process(&mut self, x: Sample) -> Sample {
        let mut y = [0.0];
        self.process_block(&[x], &mut y);
        y[0]
    }
}

impl Default for Denoise {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loud tone burst after silence, and the first output sample where it
    /// shows up, for a stream cut into blocks of `block` samples.
    fn onset_delay(block: usize) -> (usize, usize) {
        let onset = 48_000;
        let input: Vec<f32> = (0..96_000)
            .map(|i| if i >= onset { 0.5 * (i as f32 * 0.02).sin() } else { 0.0 })
            .collect();
        let mut denoise = Denoise::new();
        let mut output = vec![0.0; input.len()];
        for (i, o) in input.chunks(block).zip(output.chunks_mut(block)) {
            denoise.process_block(i, o);
        }
        let first = output.iter().position(|v| v.abs() > 0.02).expect("the burst never came out");
        (first - onset, denoise.padding())
    }

    #[test]
    fn whole_frame_blocks_add_no_delay_above_the_model() {
        for block in [480, 960] {
            let (delay, padding) = onset_delay(block);
            assert_eq!(padding, 0, "block {block}");
            assert!(delay <= FRAME, "block {block}: delay {delay}");
            assert_eq!(Denoise::latency_for_block(block), FRAME);
        }
    }

    #[test]
    fn other_block_sizes_add_only_what_they_need() {
        for block in [1, 128, 240, 256, 441, 1024] {
            let (delay, padding) = onset_delay(block);
            assert_eq!(padding + FRAME, Denoise::latency_for_block(block), "block {block}");
            assert!(padding < FRAME, "block {block}: padding {padding}");
            assert!(delay <= Denoise::latency(), "block {block}: delay {delay}");
        }
    }

    #[test]
    fn reduces_steady_noise_and_reports_vad() {
        let mut denoise = Denoise::new();

        // Deterministic pseudo-noise (LCG) so the test is reproducible.
        let mut seed = 0x9E3779B9u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 8) as f32 / 16_777_216.0 - 0.5) * 0.6
        };

        let n = 48_000; // 1 second
        let (mut in_sq, mut out_sq, mut count) = (0.0f64, 0.0f64, 0u64);
        let mut last_vad = 0.0;
        for i in 0..n {
            let x = noise();
            let y = denoise.process(x);
            last_vad = denoise.vad();
            // Measure the steady-state second half (past warmup + latency).
            if i > n / 2 {
                in_sq += (x as f64).powi(2);
                out_sq += (y as f64).powi(2);
                count += 1;
            }
        }

        let in_rms = (in_sq / count as f64).sqrt();
        let out_rms = (out_sq / count as f64).sqrt();
        assert!(out_rms.is_finite());
        assert!(
            out_rms < in_rms,
            "RNNoise should attenuate steady noise: in {in_rms:.4} out {out_rms:.4}"
        );
        assert!((0.0..=1.0).contains(&last_vad), "VAD out of range: {last_vad}");
    }
}
