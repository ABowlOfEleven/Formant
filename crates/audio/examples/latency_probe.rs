//! Measure the round-trip delay of the duplex engine through a loopback device,
//! and check that the audio comes back without gaps.
//!
//! It plays a quiet 18 kHz tone in bursts (half a second on, half a second
//! off) into a render device and listens for it on a capture device. Few adults
//! hear 18 kHz, and ordinary sound has little energy there, so other audio on
//! the machine does not disturb the result.
//!
//! - Virtual cable: play into "CABLE Input", record from "CABLE Output". The
//!   result is capture + queue + render + the cable itself.
//! - A sound card with a loopback input ("What U Hear", "Stereo Mix"): play
//!   into its speakers and record the loopback. This is the real monitor path.
//!
//! The loopback part is fixed, so two runs compare the engine.
//!
//! Run with:
//! `cargo run --release -p formant-audio --example latency_probe -- --capture "CABLE Output" --render "CABLE Input"`
//!
//! Options: `--seconds N`, `--main` (open the render device as a virtual cable,
//! not as a monitor), `--level X` (tone amplitude, default 0.05).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use formant_audio::com::ComGuard;
use formant_audio::devices::{self, Direction};
use formant_audio::Backend;
use formant_core::backend::{AudioBackend, AudioBlock, OutputRole};

const RATE: u64 = 48_000;
const TONE_HZ: f32 = 18_000.0;

fn arg(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

#[derive(Default)]
struct Report {
    /// Samples from the start of a burst to its return.
    delays: Vec<u64>,
    /// Times the tone fell away in the middle of a burst.
    gaps: u64,
}

fn main() -> anyhow::Result<()> {
    let _com = ComGuard::new()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds: u64 = arg(&args, "--seconds").and_then(|v| v.parse().ok()).unwrap_or(8);
    let level: f32 = arg(&args, "--level").and_then(|v| v.parse().ok()).unwrap_or(0.05);
    let capture_name = arg(&args, "--capture").unwrap_or_else(|| "CABLE Output".into());
    let render_name = arg(&args, "--render").unwrap_or_else(|| "CABLE Input".into());
    let role = if args.iter().any(|a| a == "--main") { OutputRole::Main } else { OutputRole::Monitor };

    let capture = devices::find_by_name(Direction::Capture, &capture_name)?
        .ok_or_else(|| anyhow::anyhow!("no capture device matches {capture_name:?}"))?;
    let render = devices::find_by_name(Direction::Render, &render_name)?
        .ok_or_else(|| anyhow::anyhow!("no render device matches {render_name:?}"))?;
    println!("capture: {}", capture.name);
    println!("render:  {} ({role:?})", render.name);

    let mut backend = Backend::new(capture.id, vec![(render.id, role)]);
    let stats = backend.stats();

    let report = Arc::new(Mutex::new(Report::default()));
    let shared = Arc::clone(&report);
    let mut clock = 0u64; // samples processed
    let mut phase = 0.0f32;
    let mut sent_at: Option<u64> = None; // start of the burst we wait for
    let mut heard = false; // the current burst has come back
    let (mut x1, mut x2) = (0.0f32, 0.0f32);
    let mut envelope = 0.0f32;
    let mut steady = 0.0f32; // envelope of the burst once it is fully there
    let mut in_gap = false;
    backend.start(Box::new(move |block: AudioBlock<'_>| {
        let AudioBlock { input, main, monitor } = block;
        for ((out, mon), &x) in main.iter_mut().zip(monitor.iter_mut()).zip(input) {
            // Half a second on, half a second off, after a second of settling.
            let in_second = clock % RATE;
            let on = clock >= RATE && in_second < RATE / 2;
            if on && in_second == 0 {
                sent_at = Some(clock);
                heard = false;
                steady = 0.0;
                in_gap = false;
            }
            phase += std::f32::consts::TAU * TONE_HZ / RATE as f32;
            if phase > std::f32::consts::TAU {
                phase -= std::f32::consts::TAU;
            }
            let y = if on { level * phase.sin() } else { 0.0 };
            *out = [y, y];
            *mon = [y, y];

            // A second difference passes 18 kHz and removes speech and music.
            let high = x - 2.0 * x1 + x2;
            x2 = x1;
            x1 = x;
            envelope += (high.abs() - envelope) * 0.02;

            if let Some(t0) = sent_at {
                let since = clock - t0;
                // Low limit: the loopback can be quieter than what was sent.
                if !heard && envelope > level * 0.1 {
                    heard = true;
                    if let Ok(mut r) = shared.try_lock() {
                        r.delays.push(since);
                    }
                }
                // Inside the burst as it comes back, away from both edges.
                if heard && since > RATE / 5 && since < RATE * 2 / 5 {
                    steady = steady.max(envelope);
                    // A real gap takes the tone away. The resampler alone can lower
                    // 18 kHz to 40%, so the limit sits well under that.
                    let low = envelope < steady * 0.15;
                    if low && !in_gap {
                        if let Ok(mut r) = shared.try_lock() {
                            r.gaps += 1;
                        }
                    }
                    in_gap = low;
                }
            }
            clock += 1;
        }
    }))?;

    std::thread::sleep(Duration::from_secs(seconds));
    let estimate = stats.io_delay_ms(role);
    backend.stop();

    let report = report.lock().unwrap();
    if report.delays.is_empty() {
        println!("no tone came back: is the capture device the loopback of the render device?");
    } else {
        let ms: Vec<f32> = report.delays.iter().map(|&d| d as f32 / 48.0).collect();
        let mean = ms.iter().sum::<f32>() / ms.len() as f32;
        let min = ms.iter().cloned().fold(f32::MAX, f32::min);
        let max = ms.iter().cloned().fold(0.0, f32::max);
        println!("round trip: mean {mean:.1} ms, min {min:.1} ms, max {max:.1} ms ({} bursts)", ms.len());
        println!("each burst: {ms:.1?}");
        println!("gaps in the tone: {}", report.gaps);
    }
    println!("engine estimate (capture + queue + device): {estimate:.1} ms");
    println!("underflows:  {}", stats.underflows.load(Ordering::Relaxed));
    println!("device lost: {}", stats.device_lost.load(Ordering::Relaxed));
    Ok(())
}
