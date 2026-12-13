//! Load a real VST3 effect and push a test tone through it.
//!
//! Usage: `cargo run -p formant-vst3 --example process_test ["name substring"]`
//! (defaults to the first effect found).

fn main() -> anyhow::Result<()> {
    let needle = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    let plugins = formant_vst3::scan();
    let plugin = plugins
        .iter()
        .filter(|p| p.is_effect())
        .find(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .ok_or_else(|| anyhow::anyhow!("no matching effect"))?;

    println!("loading: {} ({})", plugin.name, plugin.binary.display());
    let (mut inst, editor) = formant_vst3::PluginInstance::load(&plugin.binary, Some(&plugin.cid_hex), 512, 48_000.0, None)?;
    println!("loaded + activated OK");
    let layout = inst.layout();
    println!(
        "layout: {} ({} input bus(es), {} output bus(es))",
        layout.describe(),
        layout.input_buses,
        layout.output_buses
    );

    let params = editor.params().to_vec();
    println!("{} editable parameters:", params.len());
    for p in params.iter().take(10) {
        println!("  [{}] {} (default {:.2})", p.id, p.name, p.default);
    }

    // RMS of a 1 kHz tone through the plugin with the current settings.
    let rms = |inst: &mut formant_vst3::PluginInstance| -> f64 {
        let block = 480;
        let mut input = vec![0.0f32; block];
        let mut output = vec![0.0f32; block];
        let mut phase = 0.0f32;
        let mut sq = 0.0f64;
        for b in 0..50 {
            for s in input.iter_mut() {
                *s = 0.3 * phase.sin();
                phase += std::f32::consts::TAU * 1000.0 / 48_000.0;
            }
            inst.process(&input, &mut output);
            if b > 5 {
                for &y in &output {
                    sq += (y as f64).powi(2);
                }
            }
        }
        (sq / (44 * block) as f64).sqrt()
    };

    let baseline = rms(&mut inst);
    println!("\noutput RMS at defaults: {baseline:.4}");

    // A tone on the left side only. A stereo-in plugin keeps it mostly on the
    // left; a mono-in plugin gets the mean, so both sides come out alike.
    let (left, right) = {
        let block = 480;
        let mut in_l = vec![0.0f32; block];
        let in_r = vec![0.0f32; block];
        let mut out_l = vec![0.0f32; block];
        let mut out_r = vec![0.0f32; block];
        let mut phase = 0.0f32;
        let (mut sl, mut sr) = (0.0f64, 0.0f64);
        for b in 0..50 {
            for s in in_l.iter_mut() {
                *s = 0.3 * phase.sin();
                phase += std::f32::consts::TAU * 1000.0 / 48_000.0;
            }
            inst.process_stereo(&in_l, &in_r, &mut out_l, &mut out_r);
            if b > 5 {
                sl += out_l.iter().map(|&y| (y as f64).powi(2)).sum::<f64>();
                sr += out_r.iter().map(|&y| (y as f64).powi(2)).sum::<f64>();
            }
        }
        let count = (44 * block) as f64;
        ((sl / count).sqrt(), (sr / count).sqrt())
    };
    println!("left-only tone: output RMS left {left:.4}, right {right:.4}");

    // Push every parameter to 0.9 and re-measure - proves edits reach the audio.
    for p in &params {
        inst.set_param(p.id, 0.9);
    }
    let edited = rms(&mut inst);
    println!("output RMS after setting all params to 0.9: {edited:.4}");
    if (edited - baseline).abs() > 1e-4 {
        println!("=> parameter edits ARE affecting the audio");
    } else {
        println!("=> no change (params may not affect a steady tone)");
    }
    Ok(())
}
