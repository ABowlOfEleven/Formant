//! Smoke-test the duplex engine against the real default devices.
//!
//! By default it emits **silence** (the callback zeros its output) so nothing is
//! echoed, while still exercising capture, the DSP callback, the rings, and
//! render. It reports how many frames actually moved - proof the plumbing runs.
//!
//! Run with: `cargo run -p formant-audio --example duplex_smoke -- [options]`
//!
//! Options:
//! - `--seconds N`    run for N seconds (default: half a second)
//! - `--tone`         emit a quiet 440 Hz tone in place of silence
//! - `--passthrough`  emit the microphone signal unchanged
//! - `--virtual-mic`  Linux: also send the output to the built-in virtual mic

use std::sync::atomic::Ordering;
use std::time::Duration;

use formant_audio::com::ComGuard;
use formant_audio::devices::{self, Direction};
use formant_audio::Backend;
use formant_core::backend::{AudioBackend, AudioBlock, OutputRole};

fn main() -> anyhow::Result<()> {
    let _com = ComGuard::new()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let seconds: f32 = args
        .iter()
        .position(|a| a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.5);

    let capture = devices::default_info(Direction::Capture)?;
    let render = devices::default_info(Direction::Render)?;
    println!("capture: {}", capture.name);
    println!("render:  {}", render.name);

    #[allow(unused_mut)]
    let mut outputs = vec![(render.id, OutputRole::Monitor)];
    #[cfg(target_os = "linux")]
    if has("--virtual-mic") {
        println!("output:  {}", devices::VIRTUAL_MIC_NAME);
        outputs.push((devices::VIRTUAL_MIC_ID.to_string(), OutputRole::Main));
    }

    let mut backend = Backend::new(capture.id, outputs);
    let stats = backend.stats();

    let tone = has("--tone");
    let passthrough = has("--passthrough");
    let mut phase = 0.0f32;
    backend.start(Box::new(move |block: AudioBlock<'_>| {
        let AudioBlock { input, main, monitor } = block;
        for ((out, mon), &x) in main.iter_mut().zip(monitor.iter_mut()).zip(input) {
            let sample = if tone {
                phase += std::f32::consts::TAU * 440.0 / 48_000.0;
                if phase > std::f32::consts::TAU {
                    phase -= std::f32::consts::TAU;
                }
                0.2 * phase.sin()
            } else if passthrough {
                x
            } else {
                0.0
            };
            *out = [sample, sample];
            *mon = [sample, sample];
        }
    }))?;

    println!("\nrunning duplex loop for {seconds} s...");
    std::thread::sleep(Duration::from_secs_f32(seconds));
    backend.stop();

    println!("\ncaptured frames: {}", stats.captured_frames.load(Ordering::Relaxed));
    println!("rendered frames: {}", stats.rendered_frames.load(Ordering::Relaxed));
    println!("underflows:      {}", stats.underflows.load(Ordering::Relaxed));
    println!("device lost:     {}", stats.device_lost.load(Ordering::Relaxed));
    println!("monitor delay:   {:.1} ms (capture + queue + device)", stats.io_delay_ms(OutputRole::Monitor));

    Ok(())
}
