//! Check that the full state of real VST3 effects survives a save and a load.
//!
//! For each effect: load it, move every parameter, read the state, drop the
//! plugin, load it again with that state, and compare what the new instance
//! reports.
//!
//! Usage: `cargo run -p formant-vst3 --example state_test ["name substring"]`

use formant_vst3::{from_hex, to_hex, PluginInstance, PluginState};

const TEST_VALUE: f64 = 0.37;

fn main() {
    let needle = std::env::args().nth(1).unwrap_or_default().to_lowercase();
    let plugins = formant_vst3::scan();
    let mut failed = 0;
    for plugin in plugins
        .iter()
        .filter(|p| p.is_effect())
        .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle))
    {
        match check(&plugin.binary) {
            Ok(line) => println!("ok    {:<28} {line}", plugin.name),
            Err(e) => {
                failed += 1;
                println!("FAIL  {:<28} {e:#}", plugin.name);
            }
        }
    }
    if failed > 0 {
        println!("{failed} plugin(s) failed");
        std::process::exit(1);
    }
}

fn run_block(inst: &mut PluginInstance) {
    let input = vec![0.0f32; 480];
    let mut output = vec![0.0f32; 480];
    inst.process(&input, &mut output);
}

/// Parameter values as the controller of a fresh instance reports them after
/// `state` is restored, and the state that instance then gives.
fn reload(binary: &std::path::Path, ids: &[u32], state: &PluginState) -> anyhow::Result<(Vec<f64>, PluginState)> {
    let (mut inst, editor) = PluginInstance::load(binary, None, 512, 48_000.0, Some(state))?;
    run_block(&mut inst);
    let values = ids.iter().map(|&id| editor.param_value(id)).collect();
    let state = editor.state().ok_or_else(|| anyhow::anyhow!("no state after a reload"))?;
    Ok((values, state))
}

fn check(binary: &std::path::Path) -> anyhow::Result<String> {
    let (mut first, first_editor) = PluginInstance::load(binary, None, 512, 48_000.0, None)?;
    let ids: Vec<u32> = first_editor.params().iter().map(|p| p.id).collect();
    let defaults: Vec<f64> = first_editor.params().iter().map(|p| p.default).collect();
    for &id in &ids {
        first.set_param(id, TEST_VALUE);
    }
    run_block(&mut first);
    let Some(state) = first_editor.state() else {
        return Ok("skipped: the plugin gives no state".into());
    };
    drop(first_editor);
    drop(first);

    // The same text path that a preset file uses.
    let from_text = PluginState {
        component: from_hex(&to_hex(&state.component)).expect("hex round trip"),
        controller: from_hex(&to_hex(&state.controller)).expect("hex round trip"),
    };

    // The plugin snaps stepped parameters and can refuse some values, so the
    // test value is not what must come back. What must hold: the edits are in
    // the state, and a second save and load gives the same values again.
    let (second, second_state) = reload(binary, &ids, &from_text)?;
    let (third, _) = reload(binary, &ids, &second_state)?;
    let moved = second.iter().zip(&defaults).filter(|(got, def)| (*got - *def).abs() > 1e-3).count();
    let drift = second.iter().zip(&third).filter(|(a, b)| (*a - *b).abs() > 1e-3).count();
    anyhow::ensure!(ids.is_empty() || moved > 0, "no parameter edit was in the state");
    anyhow::ensure!(drift == 0, "{drift} of {} parameters changed on the second reload", ids.len());
    Ok(format!(
        "{} params ({moved} moved off default), {} + {} bytes",
        ids.len(),
        state.component.len(),
        state.controller.len()
    ))
}
