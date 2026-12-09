//! Measure what the gate's lookahead buys on real voice recordings.
//!
//! The gate sits after the noise reduction and opens on its voice detection.
//! Lookahead delays the audio so the gate is open before a word starts. This
//! tool shows how much of each word start is lost for a range of lookahead
//! values, so the default can be as short as the recordings allow.
//!
//! Run with:
//! `cargo run --release -p formant-core --example chain_eval -- a.wav b.wav`
//!
//! Each file must be 48 kHz, mono, 16-bit PCM. Room noise is added, because a
//! gate has nothing to do on a clean recording.

use formant_core::graph::{Graph, GraphProcessor, NodeKind, NodeParams};

const RATE: usize = 48_000;
const MS: usize = RATE / 1000;

fn read_wav(path: &str) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let data = bytes.windows(4).position(|w| w == b"data").expect("no data chunk") + 8;
    let (pairs, _) = bytes[data..].as_chunks::<2>();
    pairs.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect()
}

/// Steady room noise: white noise through a low-pass, at about `level` RMS.
fn room_noise(n: usize, level: f32, seed: u32) -> Vec<f32> {
    let mut state = seed;
    let mut low = 0.0f32;
    let mut out: Vec<f32> = (0..n)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let white = (state >> 8) as f32 / 8_388_608.0 - 1.0;
            low += 0.15 * (white - low);
            low
        })
        .collect();
    let rms = (out.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt();
    for v in &mut out {
        *v *= level / rms;
    }
    out
}

fn run(graph: &Graph, input: &[f32], block: usize) -> Vec<f32> {
    let mut processor = GraphProcessor::new(graph);
    let mut output = vec![0.0; input.len()];
    for (i, o) in input.chunks(block).zip(output.chunks_mut(block)) {
        processor.process(i, o);
    }
    output
}

fn gate_with_lookahead(ms: f32) -> NodeParams {
    let mut gate = NodeKind::Gate.default_params();
    if let NodeParams::Gate { lookahead_ms, .. } = &mut gate {
        *lookahead_ms = ms;
    }
    gate
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64).powi(2)).sum()
}

fn db(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-12).log10()
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    assert!(!files.is_empty(), "give one or more 48 kHz mono 16-bit WAV files");

    // One second of noise first, so the noise reduction has settled.
    let lead = RATE;
    let inputs: Vec<Vec<f32>> = files
        .iter()
        .enumerate()
        .map(|(k, path)| {
            let voice = read_wav(path);
            let peak = voice.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let noise = room_noise(voice.len() + lead, 0.004, 1 + k as u32); // about -48 dBFS
            let mut x = noise;
            for (slot, v) in x[lead..].iter_mut().zip(&voice) {
                *slot += v * 0.5 / peak;
            }
            x
        })
        .collect();

    let hpf = NodeKind::HighPass.default_params();
    let ungated = Graph::linear(vec![hpf.clone(), NodeParams::Denoise]);

    println!("{:>6} {:>10} {:>14} {:>12} {:>12}", "block", "lookahead", "word starts", "all speech", "gaps");
    for block in [480usize, 240] {
        for lookahead in [12.0f32, 8.0, 5.0, 3.0, 2.0, 1.0, 0.0] {
            let gated = Graph::linear(vec![hpf.clone(), NodeParams::Denoise, gate_with_lookahead(lookahead)]);
            let shift = (lookahead * MS as f32) as usize;
            let (mut start_kept, mut start_all) = (0.0f64, 0.0f64);
            let (mut speech_kept, mut speech_all) = (0.0f64, 0.0f64);
            let (mut gap_kept, mut gap_all) = (0.0f64, 0.0f64);
            // Loss at each word start, in dB.
            let mut losses: Vec<f64> = Vec::new();

            for x in &inputs {
                let reference = run(&ungated, x, block);
                let out = run(&gated, x, block);
                // The gated output is `shift` samples later than the reference.
                let at = |i: usize| out.get(i + shift).copied().unwrap_or(0.0);

                // Level of the reference in 10 ms steps.
                let step = 10 * MS;
                let level: Vec<f64> = reference
                    .chunks(step)
                    .map(|c| db(energy(c) / c.len() as f64))
                    .collect();
                let mut quiet_for = 0;
                for (k, &l) in level.iter().enumerate() {
                    let range = k * step..((k + 1) * step).min(reference.len());
                    let kept: Vec<f32> = range.clone().map(at).collect();
                    if l > -40.0 {
                        speech_all += energy(&reference[range.clone()]);
                        speech_kept += energy(&kept);
                        // A word start: speech after 200 ms or more of quiet.
                        if quiet_for >= 20 && k * step > lead {
                            let from = k * step - 10 * MS;
                            let to = (k * step + 20 * MS).min(reference.len());
                            let all = energy(&reference[from..to]);
                            let got = energy(&(from..to).map(at).collect::<Vec<_>>());
                            start_all += all;
                            start_kept += got;
                            losses.push(db(got / all));
                        }
                        quiet_for = 0;
                    } else {
                        if l < -50.0 {
                            gap_all += energy(&reference[range]);
                            gap_kept += energy(&kept);
                        }
                        quiet_for += 1;
                    }
                }
            }
            losses.sort_by(|a, b| a.total_cmp(b));
            let hurt = losses.iter().filter(|l| **l < -1.0).count();
            let worst: Vec<String> = losses.iter().take(4).map(|l| format!("{l:.1}")).collect();
            println!(
                "{block:>6} {lookahead:>7.0} ms {:>11.2} dB {:>9.2} dB {:>9.1} dB   {hurt} of {} starts lose over 1 dB; worst four: {}",
                db(start_kept / start_all),
                db(speech_kept / speech_all),
                db(gap_kept / gap_all),
                losses.len(),
                worst.join(", "),
            );
        }
    }
}
