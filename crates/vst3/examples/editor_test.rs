//! Open a plugin's native editor window, pump it briefly, then close.
//! `cargo run -p formant-vst3 --example editor_test ["name"] [seconds]`

fn main() -> anyhow::Result<()> {
    let needle = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    let plugins = formant_vst3::scan();
    let plugin = plugins
        .iter()
        .filter(|p| p.is_effect())
        .find(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
        .ok_or_else(|| anyhow::anyhow!("no matching effect"))?;

    println!("loading {}", plugin.name);
    // Keep the processor half alive (the controller is connected to it).
    let (_inst, mut editor) = formant_vst3::PluginInstance::load(&plugin.binary, Some(&plugin.cid_hex), 512, 48_000.0, None)?;
    println!("{} parameters:", editor.params().len());
    for p in editor.params().iter().take(8) {
        let plain = editor.param_string(p.id, p.default);
        println!("  {} = {} (default {:.2})", p.name, plain, p.default);
    }
    println!("opening editor window...");

    let seconds: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(2);
    editor.open()?;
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

    editor.close();
    println!("closed OK - no crash");
    Ok(())
}
