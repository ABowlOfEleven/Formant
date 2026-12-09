//! Drift-compensating asynchronous resampler for the render path.
//!
//! Capture and render run on independent device clocks. Even when both report
//! "48 kHz", they differ by tens of ppm, so a fixed 1:1 read slowly drains or
//! overflows the ring. This resampler reads at a fractional rate nudged by a
//! control loop on the ring fill: if the ring is filling it consumes a touch
//! faster, if draining a touch slower. The correction lives in the ppm range in
//! steady state, which is inaudible.
//!
//! Gross sample-rate conversion (e.g. 44.1k to 48k) is a separate concern; here
//! `nominal_ratio` is 1.0 because all our endpoints share the 48 kHz mix format.

use crate::backend::Frame;

/// Rate change for each frame of smoothed fill error. A 1 ms error (48 frames)
/// moves the rate by about 0.1%, so the loop settles in about one second and a
/// correction is never heard as a pitch change.
const RATE_PER_FRAME: f64 = 2.0e-5;

/// Share of each new fill reading that goes into the smoothed fill. The ring
/// level jumps by one whole block each time the other side runs, and the loop
/// must follow the average, not the jumps.
const FILL_SMOOTHING: f64 = 0.05;

/// The rate stays within this share of nominal (1%).
const MAX_DEVIATION: f64 = 0.01;

/// Linear-interpolating fractional stereo resampler with a fill-tracking
/// control loop.
#[derive(Debug, Clone)]
pub struct DriftResampler {
    nominal: f64,
    step: f64,
    pos: f64,
    cur: Frame,
    nxt: Frame,
    target_fill: f64,
    fill_avg: f64,
}

impl DriftResampler {
    /// `nominal_ratio` = input_rate / output_rate (1.0 when equal).
    /// `target_fill` = ring level (in frames) the control loop steers toward.
    pub fn new(nominal_ratio: f64, target_fill: usize) -> Self {
        let target_fill = target_fill.max(1) as f64;
        Self {
            nominal: nominal_ratio,
            step: nominal_ratio,
            pos: 0.0,
            cur: [0.0; 2],
            nxt: [0.0; 2],
            target_fill,
            fill_avg: target_fill,
        }
    }

    /// Current resample step (input frames advanced per output frame).
    pub fn step(&self) -> f64 {
        self.step
    }

    /// The smoothed ring level the control loop sees, in frames.
    pub fn fill(&self) -> f64 {
        self.fill_avg
    }

    /// Change the ring level the loop steers toward.
    pub fn set_target(&mut self, target_fill: usize) {
        self.target_fill = target_fill.max(1) as f64;
    }

    /// Forget the fill history and start again from `available`. Call this
    /// after the ring level was changed on purpose (old audio dropped, or a
    /// refill after it ran dry), so the loop does not chase the old level.
    pub fn restart_control(&mut self, available: usize) {
        self.fill_avg = available as f64;
        self.step = self.nominal;
    }

    /// Update the read rate from the number of input frames now available.
    pub fn update_control(&mut self, available: usize) {
        self.fill_avg += (available as f64 - self.fill_avg) * FILL_SMOOTHING;
        let err = self.fill_avg - self.target_fill;
        let nudge = (err * RATE_PER_FRAME).clamp(-MAX_DEVIATION, MAX_DEVIATION);
        self.step = self.nominal * (1.0 + nudge);
    }

    /// Produce one output frame, pulling input via `next_in` as the fractional
    /// position crosses frame boundaries. On underflow (`next_in` returns
    /// `None`) it holds the last frame, which does not click.
    #[inline]
    pub fn next_frame(&mut self, mut next_in: impl FnMut() -> Option<Frame>) -> Frame {
        while self.pos >= 1.0 {
            self.cur = self.nxt;
            self.nxt = next_in().unwrap_or(self.nxt);
            self.pos -= 1.0;
        }
        let t = self.pos as f32;
        let out = [
            self.cur[0] + (self.nxt[0] - self.cur[0]) * t,
            self.cur[1] + (self.nxt[1] - self.cur[1]) * t,
        ];
        self.pos += self.step;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_steers_rate_by_fill() {
        let mut r = DriftResampler::new(1.0, 1000);
        r.update_control(2000); // ring over-full -> consume faster
        assert!(r.step() > 1.0);
        r.restart_control(1000);
        r.update_control(0); // ring draining -> consume slower
        assert!(r.step() < 1.0);
        // Clamped within 1%.
        for _ in 0..200 {
            r.update_control(1_000_000);
        }
        assert!(r.step() <= 1.01 + 1e-9);
    }

    #[test]
    fn one_block_of_jitter_barely_moves_the_rate() {
        // The ring level steps by a whole block between calls. The rate must
        // stay close to nominal, or the output warbles.
        let mut r = DriftResampler::new(1.0, 672);
        for i in 0..400 {
            r.update_control(if i % 2 == 0 { 432 } else { 912 });
            assert!((r.step() - 1.0).abs() < 0.0006, "step {}", r.step());
        }
    }

    #[test]
    fn unity_step_reproduces_both_channels() {
        // With nominal 1.0 and no control nudges, output equals input delayed.
        let mut r = DriftResampler::new(1.0, 1000);
        let input: Vec<Frame> =
            (0..2000).map(|n| [(n as f32 * 0.05).sin(), (n as f32 * 0.03).cos()]).collect();
        let mut it = input.iter().copied();
        let mut out = Vec::with_capacity(2000);
        for _ in 0..2000 {
            out.push(r.next_frame(|| it.next()));
        }
        // out[k] == input[k - 2] once primed.
        for k in [500usize, 1500] {
            assert!((out[k][0] - input[k - 2][0]).abs() < 1e-6);
            assert!((out[k][1] - input[k - 2][1]).abs() < 1e-6);
        }
    }

    #[test]
    fn underflow_holds_last_frame() {
        let mut r = DriftResampler::new(1.0, 100);
        // Feed three frames then starve it; it must not panic or click hard.
        let mut supply = vec![[0.5f32, -0.25]; 3].into_iter();
        let mut last = [0.0; 2];
        for _ in 0..50 {
            last = r.next_frame(|| supply.next());
        }
        assert!((last[0] - 0.5).abs() < 1e-6, "should hold the last value, got {last:?}");
        assert!((last[1] + 0.25).abs() < 1e-6, "should hold the last value, got {last:?}");
    }
}
