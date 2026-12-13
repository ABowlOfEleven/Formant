//! Formant - creator-grade, Rust-native vocal processing.
//!
//! Launches the themed UI by default. `--seconds N` runs headless for testing.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controls;
mod engine;
mod hw;
mod logging;
mod platform;
mod remote;
mod sounds;
mod spectrum;
mod theme;
mod tray;
mod ui;
mod vst;

use std::time::Duration;

use formant_audio::com::ComGuard;
use formant_core::{Config, Graph, NodeParams};

use crate::engine::Engine;

/// True when the window is a native Wayland client. Set once in `run_gui`.
#[cfg(target_os = "linux")]
pub(crate) static NATIVE_WAYLAND: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn main() -> anyhow::Result<()> {
    // A remote-control call comes from a script or a button. It writes
    // nothing to the log and shows no window.
    if let Some(command) = parse_do() {
        if let Err(e) = remote::send(&command) {
            eprintln!("formant: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    logging::init();
    formant_core::presets::set_load_error_reporter(logging::line);
    let result = run();
    if let Err(e) = &result {
        // A returned error would otherwise exit with no window and no message.
        // Log it and, for the GUI, show the user why instead of vanishing.
        logging::line(&format!("fatal: {e:?}"));
        if parse_seconds().is_none() && parse_flag("--vst").is_none() {
            platform::notify(
                "Formant could not start",
                &format!("{e}\n\nDetails were saved to {}.", logging::log_path_text()),
            );
        }
    }
    result
}

/// The words after `formant do`, if this is a remote-control call.
fn parse_do() -> Option<String> {
    let mut args = std::env::args().skip(1);
    (args.next()? == "do").then(|| args.collect::<Vec<_>>().join(" "))
}

fn run() -> anyhow::Result<()> {
    if let Some(name) = parse_flag("--vst") {
        return run_vst_test(&name, parse_seconds().unwrap_or(4));
    }
    if let Some(secs) = parse_seconds() {
        return run_headless(secs);
    }
    run_gui()
}

/// Headless check of the full path: insert a real VST before Output and run the
/// live mic through it (emits audio). Verifies the handoff + RT processing.
fn run_vst_test(name: &str, secs: u64) -> anyhow::Result<()> {
    let _com = ComGuard::new()?;
    let config = Config::load_or_default();

    let plugins = formant_vst3::scan();
    let plugin = plugins
        .iter()
        .filter(|p| p.is_effect())
        .find(|p| p.name.to_lowercase().contains(&name.to_lowercase()))
        .ok_or_else(|| anyhow::anyhow!("no effect matching {name:?}"))?;
    println!("inserting VST: {}", plugin.name);

    // Splice a VST node between the default chain's last effect and Output.
    let mut graph = Graph::default_chain();
    let out = graph.output_id().unwrap();
    let upstream = graph.upstream(out).unwrap();
    let pos = [graph.node(upstream).unwrap().pos[0] + 150.0, 120.0];
    let vst = graph.add_node(
        NodeParams::Vst3 {
            binary: plugin.binary.to_string_lossy().into_owned(),
            class: plugin.cid_hex.clone(),
            name: plugin.name.clone(),
            params: Vec::new(),
            state: Default::default(),
            mono: false,
        },
        pos,
    );
    graph.connect(upstream, vst);
    graph.connect(vst, out);

    let engine = Engine::start(&config, graph)?;
    let (effect, editor) = crate::vst::VstEffect::load(&plugin.binary, &plugin.cid_hex, None)?;
    println!("plugin exposes {} parameters", editor.params().len());
    engine.install_effect(vst, Box::new(effect));
    drop(editor); // headless: no GUI

    println!("running mic -> chain -> {} -> outputs for {secs}s...", plugin.name);
    std::thread::sleep(Duration::from_secs(secs));

    println!(
        "stopped. captured {} / rendered {} / underflows {}",
        engine.stats.captured_frames.load(std::sync::atomic::Ordering::Relaxed),
        engine.stats.rendered_frames.load(std::sync::atomic::Ordering::Relaxed),
        engine.stats.underflows.load(std::sync::atomic::Ordering::Relaxed),
    );
    Ok(())
}

fn run_gui() -> anyhow::Result<()> {
    if !platform::is_first_instance() {
        eprintln!("Formant is already running.");
        return Ok(());
    }
    // COM for this (UI) thread - STA so it coexists with winit's OleInitialize.
    let com = ComGuard::new_sta()?;
    // If a config already exists, this is an upgrade, not a first run, so skip
    // the one-time welcome and tray hint.
    let config_existed = Config::default_path().is_some_and(|p| p.exists());
    let mut config = Config::load_or_default();
    if config_existed && !config.seen_welcome {
        config.seen_welcome = true;
        config.seen_tray_hint = true;
        let _ = config.save();
    }
    if !config_existed {
        // First run: adopt this machine's default mic and playback device (plus a
        // virtual cable if one is installed), so Setup shows the user's real
        // hardware instead of empty fields.
        first_run_devices(&mut config);
        let _ = config.save();
    }
    // Seed the bundled example presets on first run.
    formant_core::Preset::install_factory();
    // Restore the last session's graph, or start from the default chain.
    let graph = formant_core::session::load().unwrap_or_else(Graph::default_chain);
    let engine = Engine::start(&config, graph.clone())?;

    let icon = eframe::egui::IconData {
        rgba: include_bytes!("../icon.rgba").to_vec(),
        width: 256,
        height: 256,
    };
    #[allow(unused_mut)]
    let mut native = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([940.0, 660.0])
            .with_min_inner_size([720.0, 480.0])
            .with_title("Formant")
            // The Wayland app id and the X11 class: lets the desktop match the
            // window to formant.desktop for its icon and name.
            .with_app_id("formant")
            .with_icon(icon),
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    choose_linux_backend(&mut native);

    eframe::run_native(
        "Formant",
        native,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(ui::FormantApp::new(config, engine, com, graph)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))
}

/// Pick the window backend on Linux.
///
/// Formant asks for X11 (XWayland in a Wayland session) when an X display is
/// there. Two features need it: Wayland has no way to hide a window and show it
/// again, which closing to the tray does, and VST3 plugin editors on Linux are
/// X11 windows. Set `FORMANT_WAYLAND=1` to run as a native Wayland client; then
/// closing the window quits Formant.
#[cfg(target_os = "linux")]
fn choose_linux_backend(native: &mut eframe::NativeOptions) {
    use std::sync::atomic::Ordering;
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let want_wayland = set("FORMANT_WAYLAND") && set("WAYLAND_DISPLAY");
    if set("DISPLAY") && !want_wayland {
        native.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        }));
    } else {
        NATIVE_WAYLAND.store(set("WAYLAND_DISPLAY"), Ordering::Relaxed);
    }
}

/// Fill an empty config with the system default devices on first run, and add a
/// virtual cable output if one is already installed.
fn first_run_devices(config: &mut Config) {
    use formant_audio::devices::{self, Direction};
    if let Some(mic) = formant_audio::default_device_name(Direction::Capture) {
        config.devices.mic = mic;
    }
    let mut outputs = Vec::new();
    if let Some(monitor) = formant_audio::default_device_name(Direction::Render) {
        outputs.push(monitor);
    }
    let render_names: Vec<String> = devices::list(Direction::Render)
        .map(|v| v.into_iter().map(|d| d.name).collect())
        .unwrap_or_default();
    if let Some(cable) = devices::detect_cable(&render_names) {
        if let Some(full) = render_names
            .iter()
            .find(|n| n.to_lowercase().contains(&cable.render_hint.to_lowercase()))
        {
            if !outputs.iter().any(|o| o == full) {
                outputs.push(full.clone());
            }
        }
    }
    if !outputs.is_empty() {
        config.devices.outputs = outputs;
    }
}

fn run_headless(secs: u64) -> anyhow::Result<()> {
    let _com = ComGuard::new()?;
    let config = Config::load_or_default();
    let engine = Engine::start(&config, Graph::default_chain())?;

    println!("Formant {} (headless)", env!("CARGO_PKG_VERSION"));
    println!("mic:    {}", engine.mic_name);
    for out in &engine.output_names {
        println!("output: {out}");
    }
    println!("running for {secs}s...");
    std::thread::sleep(Duration::from_secs(secs));

    use formant_core::backend::OutputRole;
    println!(
        "stopped. captured {} / rendered {} / underflows {}",
        engine.stats.captured_frames.load(std::sync::atomic::Ordering::Relaxed),
        engine.stats.rendered_frames.load(std::sync::atomic::Ordering::Relaxed),
        engine.stats.underflows.load(std::sync::atomic::Ordering::Relaxed),
    );
    println!(
        "input and output delay: {:.1} ms to the monitor, {:.1} ms to the virtual microphone",
        engine.stats.io_delay_ms(OutputRole::Monitor),
        engine.stats.io_delay_ms(OutputRole::Main),
    );
    // engine drops here -> stops backend + hotkeys.
    Ok(())
}

fn parse_seconds() -> Option<u64> {
    parse_flag("--seconds").or_else(|| parse_flag("-s")).and_then(|v| v.parse().ok())
}

fn parse_flag(flag: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
    }
    None
}
