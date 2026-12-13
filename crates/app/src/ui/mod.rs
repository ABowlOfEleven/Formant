//! The themed eframe UI: tabbed Mixer / Nodes / Setup, with hover tooltips.
//!
//! The Nodes tab is a hand-built drag-wire graph editor (canvas painted with the
//! `Painter`, interaction via `ui.interact`), with a side inspector for the
//! selected node's parameters.

mod commands;
mod frame;
mod helpers;
mod history;
mod inspector;
mod mixer;
mod nodes;
mod plugins;
mod setup;
mod sounds;

use std::collections::{HashMap, HashSet};

use eframe::egui::Vec2;

use formant_audio::Action;
use formant_core::{Config, Graph, NodeId, Preset};

use crate::engine::Engine;

use self::plugins::{plugin_scan_cache, start_plugin_scan};

const NODE_SIZE: Vec2 = Vec2::new(170.0, 66.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Mixer,
    Nodes,
    Sounds,
    Setup,
}

pub struct FormantApp {
    _com: formant_audio::com::ComGuard,
    engine: Engine,
    config: Config,
    graph: Graph,
    last_pushed: Graph,
    tab: Tab,
    presets: Vec<Preset>,
    new_preset_name: String,
    /// Text typed in the filter box of the VST3 plugin list.
    plugin_filter: String,
    /// The result of a plugin scan that runs on its own thread.
    plugin_scan: Option<std::sync::mpsc::Receiver<Vec<formant_vst3::Plugin>>>,
    rebinding: Option<Action>,
    capture_devices: Vec<String>,
    render_devices: Vec<String>,
    status: String,
    // Node editor state.
    selected: Option<NodeId>,
    /// Size of the node canvas in the last frame, to put new nodes in view.
    canvas_size: Vec2,
    dragging_from: Option<NodeId>,
    pan: Vec2,
    zoom: f32,
    // VST3 state.
    plugins: Vec<formant_vst3::Plugin>,
    installed_vsts: HashSet<NodeId>,
    node_params: HashMap<NodeId, Vec<VstParam>>,
    editors: HashMap<NodeId, formant_vst3::PluginEditor>,
    /// The channel layout of each loaded plugin. A node is missing here until
    /// its plugin has loaded.
    vst_layouts: HashMap<NodeId, formant_vst3::Layout>,
    // Tray + session.
    tray: Option<crate::tray::Tray>,
    quitting: bool,
    session_dirty: bool,
    last_session_save: std::time::Instant,
    last_vst_capture: std::time::Instant,
    // Tracks tab transitions so we can re-scan devices on entering Setup.
    last_tab: Option<Tab>,
    // Throttles audio device-loss recovery attempts.
    last_recovery: Option<std::time::Instant>,
    // Undo/redo of the graph. `undo_baseline` is the last committed snapshot;
    // edits are committed to history once they settle.
    undo_stack: Vec<Graph>,
    redo_stack: Vec<Graph>,
    undo_baseline: Graph,
    edit_pending_since: Option<std::time::Instant>,
    // Spectrum analyzer (Mixer tab).
    spectrum: crate::spectrum::Spectrum,
    scope_buf: Vec<f32>,
    // Gate auto-calibration in progress, if any.
    calibration: Option<Calibration>,
    // Cached autostart state (querying it spawns a process, so we don't do it
    // every frame; refreshed on entering Setup).
    autostart_on: bool,
    // The `formant do` command line and MIDI.
    remote: crate::remote::Remote,
    /// The command picked in Setup for the next MIDI binding.
    midi_choice: String,
    /// Decoded soundboard files, by path. An error is kept as its message.
    sound_cache: HashMap<std::path::PathBuf, Result<formant_core::soundboard::SoundData, String>>,
    /// The sound that waits for a key press to become its hotkey.
    sound_rebinding: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CalPhase {
    Quiet,
    Talk,
}

struct Calibration {
    phase: CalPhase,
    since: std::time::Instant,
    noise_sum: f32,
    noise_n: u32,
    voice_sum: f32,
    voice_n: u32,
}

/// A VST node parameter as shown in the inspector (normalized value).
struct VstParam {
    id: u32,
    name: String,
    value: f32,
}

impl FormantApp {
    pub fn new(config: Config, engine: Engine, com: formant_audio::com::ComGuard, graph: Graph) -> Self {
        let remote = crate::remote::start(config.midi.clone());
        let mut app = Self {
            remote,
            midi_choice: "mute toggle".to_string(),
            sound_cache: HashMap::new(),
            sound_rebinding: None,
            _com: com,
            engine,
            config,
            graph: graph.clone(),
            last_pushed: graph.clone(),
            tab: Tab::Mixer,
            presets: Preset::load_all(),
            new_preset_name: String::new(),
            plugin_filter: String::new(),
            // After a first scan the cache makes a scan cheap, so the list is
            // there from the start. The first scan waits for the user.
            plugin_scan: plugin_scan_cache().filter(|file| file.exists()).map(|_| start_plugin_scan()),
            rebinding: None,
            capture_devices: Vec::new(),
            render_devices: Vec::new(),
            status: String::new(),
            selected: None,
            canvas_size: Vec2::new(800.0, 500.0),
            dragging_from: None,
            pan: Vec2::ZERO,
            zoom: 1.0,
            plugins: Vec::new(),
            installed_vsts: HashSet::new(),
            node_params: HashMap::new(),
            editors: HashMap::new(),
            vst_layouts: HashMap::new(),
            tray: crate::tray::build(),
            quitting: false,
            session_dirty: false,
            last_session_save: std::time::Instant::now(),
            last_vst_capture: std::time::Instant::now(),
            last_tab: None,
            last_recovery: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            undo_baseline: graph,
            edit_pending_since: None,
            spectrum: crate::spectrum::Spectrum::new(),
            scope_buf: Vec::new(),
            calibration: None,
            autostart_on: false,
        };
        // Scan devices up front so the virtual-cable check is ready on first frame.
        app.refresh_devices();
        app.sync_sound_hotkeys();
        app
    }
}
