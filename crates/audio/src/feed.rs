//! The read side of the queue between the DSP callback and one output.
//!
//! The DSP runs on the capture clock and each output runs on its own clock, so
//! a lock-free ring sits between them. The ring is the largest part of the
//! delay Formant adds, and a person who hears their own voice late starts to
//! stumble over words. So the ring is kept as short as it can be: one output
//! block plus a small margin. The margin grows by itself if this machine turns
//! out to need more.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use rtrb::Consumer;

use formant_core::backend::{Frame, OutputRole};
use formant_core::types::SAMPLE_RATE;
use formant_core::DriftResampler;

use crate::stats::Stats;

/// Frames in one millisecond.
const MS: usize = SAMPLE_RATE as usize / 1000;

/// The margin a new output starts with, above the one block it must hold.
const START_MARGIN: usize = 4 * MS;

/// Added to the margin each time the ring runs dry.
const MARGIN_STEP: usize = 2 * MS;

/// The margin never grows past this.
const MAX_MARGIN: usize = 24 * MS;

/// Blocks at the start of an output in which a dry ring does not grow the
/// margin. A device delivers its first audio unevenly, and that says nothing
/// about how it runs later.
const SETTLE_BLOCKS: u64 = 50;

/// Ring capacity for an output, in frames (about 200 ms). It only has to hold
/// the target level plus the largest block either side moves at once.
pub const RING_FRAMES: usize = 9600;

/// Pulls frames for one output from its ring.
pub struct OutputFeed {
    consumer: Consumer<Frame>,
    resampler: DriftResampler,
    role: OutputRole,
    primed: bool,
    /// Frames this output takes per block.
    block: usize,
    margin: usize,
    target: usize,
    ran_dry: bool,
    stats: Arc<Stats>,
    debug: FeedDebug,
}

impl OutputFeed {
    pub fn new(
        consumer: Consumer<Frame>,
        role: OutputRole,
        label: &'static str,
        stats: Arc<Stats>,
    ) -> Self {
        Self {
            consumer,
            // Nominal 1.0: every stream is 48 kHz, so the resampler only has
            // to absorb the difference between the clocks.
            resampler: DriftResampler::new(1.0, START_MARGIN),
            role,
            primed: false,
            block: 0,
            margin: START_MARGIN,
            target: START_MARGIN,
            ran_dry: false,
            stats,
            debug: FeedDebug::new(label),
        }
    }

    /// The ring level to hold, measured just before this output takes a block.
    ///
    /// The output needs one whole block there. Capture adds its audio one
    /// block at a time; when its block is the larger one, the level swings by
    /// the difference and the average must sit half of that higher.
    fn target_for(&self, block: usize) -> usize {
        let capture = self.stats.capture_block.load(Ordering::Relaxed) as usize;
        block + self.margin + capture.saturating_sub(block) / 2
    }

    /// Start a block of `block` frames. Returns false when the output must
    /// play silence for this block (the ring is still filling).
    pub fn begin(&mut self, block: usize) -> bool {
        self.debug.callbacks += 1;
        self.debug.frames += block as u64;
        self.ran_dry = false;

        let target = self.target_for(block);
        if block != self.block || target != self.target {
            self.block = block;
            self.target = target;
            self.resampler.set_target(target);
        }

        // An output that was stopped (nobody recorded from the virtual
        // microphone, for example) comes back with a ring full of old audio.
        // Drop it down to the target, so the delay does not stay long while
        // the resampler slowly works it off. The limit is well above the
        // target: capture can deliver a few blocks at once, and that audio
        // must not be dropped.
        let queued = self.consumer.slots();
        let capture = self.stats.capture_block.load(Ordering::Relaxed) as usize;
        if queued > self.target + 4 * capture.max(self.block) {
            self.debug.catch_ups += 1;
            for _ in 0..queued - self.target {
                let _ = self.consumer.pop();
            }
            self.resampler.restart_control(self.target);
        }

        // The ring is empty: capture stalled (a device woke from suspend, or
        // the audio graph changed). Wait for it to fill again, as at startup.
        // Without this the output plays each late frame as it arrives, which
        // sounds like a stutter and keeps the ring empty.
        if self.primed && self.consumer.slots() == 0 {
            self.primed = false;
            self.note_dry();
        }

        if !self.primed {
            if self.consumer.slots() < self.target {
                self.debug.silent_frames += block as u64;
                return false;
            }
            self.primed = true;
            self.resampler.restart_control(self.consumer.slots());
        }

        self.resampler.update_control(self.consumer.slots());
        // The level is read just before a block leaves. A frame in the middle
        // of that block waits half a block less than the level says.
        let waiting = (self.resampler.fill() as usize).saturating_sub(block / 2);
        self.stats.queue_frames[self.role.index()].store(waiting as u32, Ordering::Relaxed);
        true
    }

    /// The next frame of the block. Holds the last frame if the ring runs dry.
    #[inline]
    pub fn next(&mut self) -> Frame {
        let consumer = &mut self.consumer;
        let ran_dry = &mut self.ran_dry;
        self.resampler.next_frame(|| match consumer.pop() {
            Ok(frame) => Some(frame),
            Err(_) => {
                *ran_dry = true;
                None
            }
        })
    }

    /// Finish the block started with [`begin`](Self::begin).
    pub fn end(&mut self) {
        if self.ran_dry {
            // Fill up to the target again before the next block plays. To go
            // on from an empty ring would run dry again on the next block.
            self.primed = false;
            self.note_dry();
        }
    }

    /// The ring ran dry: count it, and hold more audio from now on.
    fn note_dry(&mut self) {
        self.stats.underflows.fetch_add(1, Ordering::Relaxed);
        self.debug.underflows += 1;
        if self.debug.verbose {
            eprintln!(
                "[formant-audio] {}: ran dry at callback {}, target {} frames",
                self.debug.label, self.debug.callbacks, self.target
            );
        }
        if self.debug.callbacks > SETTLE_BLOCKS {
            self.margin = (self.margin + MARGIN_STEP).min(MAX_MARGIN);
        }
    }
}

/// Per-output counters, printed when the output closes if the
/// `FORMANT_AUDIO_DEBUG` environment variable is set. The shared [`Stats`] add
/// every output together, which does not show which one has a problem.
struct FeedDebug {
    label: &'static str,
    callbacks: u64,
    frames: u64,
    underflows: u64,
    catch_ups: u64,
    silent_frames: u64,
    /// `FORMANT_AUDIO_DEBUG` is set. Read once, not on the audio thread.
    verbose: bool,
}

impl FeedDebug {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            callbacks: 0,
            frames: 0,
            underflows: 0,
            catch_ups: 0,
            silent_frames: 0,
            verbose: std::env::var_os("FORMANT_AUDIO_DEBUG").is_some(),
        }
    }
}

impl Drop for FeedDebug {
    fn drop(&mut self) {
        if self.verbose {
            eprintln!(
                "[formant-audio] {}: {} callbacks, {} frames, {} underflows, {} catch-ups, {} silent frames",
                self.label, self.callbacks, self.frames, self.underflows, self.catch_ups, self.silent_frames
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    fn feed() -> (rtrb::Producer<Frame>, OutputFeed, Arc<Stats>) {
        let stats = Arc::new(Stats::default());
        stats.capture_block.store(480, Ordering::Relaxed);
        let (p, c) = RingBuffer::<Frame>::new(RING_FRAMES);
        (p, OutputFeed::new(c, OutputRole::Monitor, "test", Arc::clone(&stats)), stats)
    }

    fn push(p: &mut rtrb::Producer<Frame>, n: usize, v: f32) {
        for _ in 0..n {
            p.push([v, -v]).unwrap();
        }
    }

    #[test]
    fn plays_silence_until_one_block_and_the_margin_are_queued() {
        let (mut p, mut f, _) = feed();
        push(&mut p, 480, 0.5);
        assert!(!f.begin(480), "one block is not enough: there is no margin yet");
        push(&mut p, START_MARGIN, 0.5);
        assert!(f.begin(480));
        let mut last = [0.0; 2];
        for _ in 0..480 {
            last = f.next();
        }
        f.end();
        assert_eq!(last, [0.5, -0.5], "left and right stay apart");
    }

    #[test]
    fn steady_state_holds_much_less_than_the_old_quarter_ring() {
        // The old engine held 1200 frames (25 ms) for every output.
        let (mut p, mut f, stats) = feed();
        push(&mut p, 480 + START_MARGIN, 0.1);
        for _ in 0..200 {
            assert!(f.begin(480));
            for _ in 0..480 {
                f.next();
            }
            f.end();
            push(&mut p, 480, 0.1);
        }
        // One block and the margin in the ring; half a block less as delay.
        assert!(f.consumer.slots() < 720 + 480, "holds {} frames", f.consumer.slots());
        let delay = stats.queue_frames[0].load(Ordering::Relaxed);
        assert!((400..480).contains(&delay), "reports {delay} frames of delay");
        assert_eq!(stats.underflows.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn running_dry_makes_the_margin_longer() {
        let (mut p, mut f, stats) = feed();
        push(&mut p, 480 + START_MARGIN, 0.1);
        // Past the start, where a dry ring is not counted against the margin.
        for _ in 0..SETTLE_BLOCKS {
            assert!(f.begin(480));
            for _ in 0..480 {
                f.next();
            }
            f.end();
            push(&mut p, 480, 0.1);
        }
        while f.consumer.slots() > 200 {
            let _ = f.consumer.pop();
        }
        // Capture stalls: the next block finds too little.
        assert!(f.begin(480));
        for _ in 0..480 {
            f.next();
        }
        f.end();
        assert_eq!(stats.underflows.load(Ordering::Relaxed), 1);
        // Empty now, so it waits again, and for a longer queue than before.
        push(&mut p, 480 + START_MARGIN, 0.1);
        assert!(!f.begin(480));
        push(&mut p, 2 * MARGIN_STEP, 0.1);
        assert!(f.begin(480));
    }

    #[test]
    fn drops_old_audio_after_a_long_stop() {
        let (mut p, mut f, _) = feed();
        push(&mut p, 9000, 0.1);
        assert!(f.begin(480));
        // 9000 queued went down to the target, then this block took its share.
        for _ in 0..480 {
            f.next();
        }
        f.end();
        assert!(f.consumer.slots() < 480, "left {}", f.consumer.slots());
    }
}
