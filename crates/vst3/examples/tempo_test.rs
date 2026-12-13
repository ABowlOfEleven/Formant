//! Measure whether the host tempo changes what a plugin does.
//!
//! Usage:
//! `cargo run -q --release -p formant-vst3 --example tempo_test -- "name" [options]`
//!
//! Options:
//! - `param=value` sets a parameter (normalized 0..1) before the render.
//!   `param` is a parameter id, or a part of its name. Use it to switch a
//!   sync mode on. It can be given more than once.
//! - `--list` prints the parameters and stops.
//! - `--tempos=A,B` sets the two tempos to compare (default 60,180).
//! - `--secs=N` sets the length of each render (default 6).
//!
//! Each render loads the plugin again, so every render starts from the same
//! state. The input is a short burst of noise, then silence. The example
//! renders tempo A two times (a control, for plugins with random
//! modulation) and tempo B one time, and prints how much the renders differ
//! and where the echoes are.

use formant_vst3::{ParamDesc, Plugin, PluginInstance};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 480;
/// Silence before the burst, so parameter edits are in place.
const LEAD_IN: usize = 24_000;
/// Length of the burst.
const BURST: usize = 240;
/// Frame of the envelope, in samples (5 ms).
const FRAME: usize = 240;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let needle = args.next().unwrap_or_default().to_lowercase();
    let mut settings: Vec<(String, f64)> = Vec::new();
    let mut tempos = (60.0, 180.0);
    let mut secs = 6.0;
    let mut list = false;
    for arg in args {
        if arg == "--list" {
            list = true;
        } else if let Some(v) = arg.strip_prefix("--tempos=") {
            let mut parts = v.split(',').map(|s| s.trim().parse::<f64>());
            match (parts.next(), parts.next()) {
                (Some(Ok(a)), Some(Ok(b))) => tempos = (a, b),
                _ => anyhow::bail!("--tempos needs two numbers, for example --tempos=60,180"),
            }
        } else if let Some(v) = arg.strip_prefix("--secs=") {
            secs = v.parse()?;
        } else if let Some((k, v)) = arg.rsplit_once('=') {
            settings.push((k.to_string(), v.parse()?));
        } else {
            anyhow::bail!("unknown argument: {arg}");
        }
    }

    let plugins = formant_vst3::scan();
    let plugin = plugins
        .iter()
        .filter(|p| p.is_effect())
        .find(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .ok_or_else(|| anyhow::anyhow!("no matching effect"))?;
    println!("plugin: {} ({})", plugin.name, plugin.vendor);

    let params = {
        let (_inst, editor) = PluginInstance::load(&plugin.binary, Some(&plugin.cid_hex), BLOCK, RATE, None)?;
        editor.params().to_vec()
    };
    if list {
        for p in &params {
            println!("  [{}] {} (default {:.3}, steps {})", p.id, p.name, p.default, p.steps);
        }
        return Ok(());
    }
    let edits = resolve(&params, &settings)?;
    for (id, value) in &edits {
        let name = params.iter().find(|p| p.id == *id).map(|p| p.name.as_str()).unwrap_or("?");
        println!("set [{id}] {name} = {value}");
    }

    let len = LEAD_IN + (secs * RATE) as usize;
    let a1 = render(plugin, &edits, tempos.0, len)?;
    let a2 = render(plugin, &edits, tempos.0, len)?;
    let b = render(plugin, &edits, tempos.1, len)?;

    let control = difference_db(&a1, &a2);
    let tempo = difference_db(&a1, &b);
    println!("output level at {} BPM: {:.1} dBFS RMS", tempos.0, level_db(&a1));
    println!("control difference ({} vs {} BPM): {}", tempos.0, tempos.0, show_db(control));
    println!("tempo difference   ({} vs {} BPM): {}", tempos.0, tempos.1, show_db(tempo));
    println!("echoes at {} BPM (ms after the burst): {}", tempos.0, show_echoes(&echoes(&a1)));
    println!("echoes at {} BPM (ms after the burst): {}", tempos.1, show_echoes(&echoes(&b)));
    let verdict = match (control, tempo) {
        (_, None) => "no difference: the plugin ignores the tempo",
        (None, Some(t)) if t > -60.0 => "the tempo changes the output",
        (Some(c), Some(t)) if t > c + 10.0 => "the tempo changes the output (more than the control)",
        (_, Some(t)) if t <= -60.0 => "a very small difference only",
        _ => "the renders differ by as much as the control: not caused by the tempo",
    };
    println!("=> {verdict}");
    Ok(())
}

/// Find the parameter for each `name=value` setting.
fn resolve(params: &[ParamDesc], settings: &[(String, f64)]) -> anyhow::Result<Vec<(u32, f64)>> {
    settings
        .iter()
        .map(|(key, value)| {
            let found = match key.parse::<u32>() {
                Ok(id) if params.iter().any(|p| p.id == id) => Some(id),
                _ => {
                    let key = key.to_lowercase();
                    params.iter().find(|p| p.name.to_lowercase().contains(&key)).map(|p| p.id)
                }
            };
            found.map(|id| (id, value.clamp(0.0, 1.0))).ok_or_else(|| anyhow::anyhow!("no parameter matches '{key}'"))
        })
        .collect()
}

/// Render the test signal through a fresh instance at one tempo. Returns
/// the left and right output from the burst on, mixed to one channel
/// side by side (left samples, then right samples).
fn render(plugin: &Plugin, edits: &[(u32, f64)], bpm: f64, len: usize) -> anyhow::Result<Vec<f32>> {
    let (mut inst, _editor) = PluginInstance::load(&plugin.binary, Some(&plugin.cid_hex), BLOCK, RATE, None)?;
    inst.set_tempo(bpm);
    for &(id, value) in edits {
        inst.set_param(id, value);
    }
    let mut seed = 0x1234_5678_u32;
    let input: Vec<f32> = (0..len)
        .map(|i| {
            if (LEAD_IN..LEAD_IN + BURST).contains(&i) {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
                0.5 * noise * (1.0 - (i - LEAD_IN) as f32 / BURST as f32)
            } else {
                0.0
            }
        })
        .collect();
    let mut left = vec![0.0f32; len];
    let mut right = vec![0.0f32; len];
    for start in (0..len).step_by(BLOCK) {
        let end = (start + BLOCK).min(len);
        let block = &input[start..end];
        inst.process_stereo(block, block, &mut left[start..end], &mut right[start..end]);
    }
    let mut out = left[LEAD_IN..].to_vec();
    out.extend_from_slice(&right[LEAD_IN..]);
    Ok(out)
}

fn level_db(x: &[f32]) -> f64 {
    let rms = (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
    20.0 * rms.max(1e-12).log10()
}

/// The RMS of the difference relative to the RMS of `a`, in dB. `None`
/// when the renders are bit-identical.
fn difference_db(a: &[f32], b: &[f32]) -> Option<f64> {
    let diff: f64 = a.iter().zip(b).map(|(&x, &y)| ((x - y) as f64).powi(2)).sum();
    if diff == 0.0 {
        return None;
    }
    let base: f64 = a.iter().map(|&x| (x as f64).powi(2)).sum::<f64>().max(1e-24);
    Some(10.0 * (diff / base).log10())
}

fn show_db(d: Option<f64>) -> String {
    match d {
        None => "bit-identical".into(),
        Some(d) => format!("{d:.1} dB"),
    }
}

/// Times in ms of the peaks of the envelope after the direct sound: frames
/// that are louder than the frames 40 ms around them and no more than 40 dB
/// under the loudest frame. At most six.
fn echoes(out: &[f32]) -> Vec<f64> {
    let half = out.len() / 2;
    let env: Vec<f64> = out[..half]
        .chunks(FRAME)
        .zip(out[half..].chunks(FRAME))
        .map(|(l, r)| {
            let sq: f64 = l.iter().chain(r).map(|&v| (v as f64).powi(2)).sum();
            (sq / (2 * FRAME) as f64).sqrt()
        })
        .collect();
    let top = env.iter().cloned().fold(0.0, f64::max);
    if top <= 0.0 {
        return Vec::new();
    }
    let floor = top * 0.01;
    let reach = 8; // frames: 40 ms
    // Skip the direct sound: the burst and 20 ms after it.
    let first = (BURST + 960) / FRAME;
    let mut found = Vec::new();
    for i in first..env.len() {
        let lo = i.saturating_sub(reach);
        let hi = (i + reach + 1).min(env.len());
        let local_max = env[lo..hi].iter().all(|&v| v <= env[i]);
        if env[i] >= floor && local_max && env[i] > env[i - 1] {
            found.push((i * FRAME) as f64 / RATE * 1000.0);
            if found.len() == 6 {
                break;
            }
        }
    }
    found
}

fn show_echoes(times: &[f64]) -> String {
    if times.is_empty() {
        return "none found".into();
    }
    times.iter().map(|t| format!("{t:.0}")).collect::<Vec<_>>().join(", ")
}
