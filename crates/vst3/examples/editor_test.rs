//! Open a plugin's native editor window, pump it briefly, then close.
//! `cargo run -p formant-vst3 --example editor_test ["name"] [seconds]`
//!
//! As in the app, the processor half runs on a thread of its own. It gets a
//! tone that comes and goes, so the plugin's meters and graphs have
//! something to show.

fn main() -> anyhow::Result<()> {
    let needle = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    let plugins = formant_vst3::scan();
    let plugin = plugins
        .iter()
        .filter(|p| p.is_effect())
        .find(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .ok_or_else(|| anyhow::anyhow!("no matching effect"))?;

    println!("loading {}", plugin.name);
    let (mut inst, mut editor) = formant_vst3::PluginInstance::load(&plugin.binary, Some(&plugin.cid_hex), 512, 48_000.0, None)?;
    println!("{} parameters:", editor.params().len());
    for p in editor.params().iter().take(8) {
        let plain = editor.param_string(p.id, p.default);
        println!("  {} = {} (default {:.2})", p.name, plain, p.default);
    }
    println!("opening editor window...");

    let seconds: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(2);
    editor.open()?;

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let audio_stop = std::sync::Arc::clone(&stop);
    let audio = std::thread::spawn(move || {
        let block = 480;
        let (mut input, mut output) = (vec![0.0f32; block], vec![0.0f32; block]);
        let (mut phase, mut blocks) = (0.0f32, 0u32);
        while !audio_stop.load(std::sync::atomic::Ordering::Relaxed) {
            // 0.6 s of a 220 Hz tone, then 0.4 s of silence.
            let level = if blocks % 100 < 60 { 0.5 } else { 0.0 };
            for s in input.iter_mut() {
                *s = level * phase.sin();
                phase = (phase + std::f32::consts::TAU * 220.0 / 48_000.0) % std::f32::consts::TAU;
            }
            inst.process(&input, &mut output);
            blocks += 1;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        inst
    });
    println!("editor open - pumping messages for {seconds}s");
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < seconds {
        formant_vst3::pump();
        let edits = editor.take_edits();
        if !edits.is_empty() {
            println!("GUI edits captured: {edits:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }

    // The processor goes first, with the editor window still open: the
    // order that is hardest on a plugin whose halves talk to each other.
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let inst = audio.join().map_err(|_| anyhow::anyhow!("the audio thread panicked"))?;
    drop(inst);
    for _ in 0..30 {
        formant_vst3::pump();
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    editor.close();
    println!("closed OK - no crash");
    Ok(())
}
