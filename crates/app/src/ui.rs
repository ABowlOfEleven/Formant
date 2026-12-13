//! The themed eframe UI: tabbed Mixer / Nodes / Setup, with hover tooltips.
//!
//! The Nodes tab is a hand-built drag-wire graph editor (canvas painted with the
//! `Painter`, interaction via `ui.interact`), with a side inspector for the
//! selected node's parameters.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use formant_audio::devices::{self, Direction};
use formant_audio::{hotkeys, Action};
use formant_core::{Config, Graph, MuteMode, NodeId, NodeKind, NodeParams, Preset};

use crate::engine::Engine;
use crate::hw;
use crate::theme;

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

    /// Pull parameter edits made in plugin GUIs and apply them to the processor,
    /// the sliders, and the persisted node state.
    fn drain_gui_edits(&mut self) {
        let mut edits: Vec<(NodeId, u32, f64)> = Vec::new();
        for (nid, editor) in &self.editors {
            for (pid, val) in editor.take_edits() {
                edits.push((*nid, pid, val));
            }
        }
        for (nid, pid, val) in edits {
            self.engine.set_effect_param(nid, pid, val);
            if let Some(plist) = self.node_params.get_mut(&nid) {
                if let Some(p) = plist.iter_mut().find(|p| p.id == pid) {
                    p.value = val as f32;
                }
            }
            if let Some(node) = self.graph.node_mut(nid) {
                if let NodeParams::Vst3 { params, .. } = &mut node.params {
                    upsert_param(params, pid, val);
                }
            }
        }
    }

    /// Instantiate/drop VST plugin instances so the audio thread's effects match
    /// the `Vst3` nodes in the graph. Instantiation (slow) happens here on the UI
    /// thread; the live instance is handed to the audio thread via the engine.
    fn reconcile_vsts(&mut self) {
        /// A Vst3 node to keep loaded: its id, binary path, class id, stored
        /// params and saved plugin state.
        type VstWant = (NodeId, String, String, Vec<(u32, f64)>, formant_core::graph::Vst3State);
        let want: Vec<VstWant> = self
            .graph
            .nodes
            .iter()
            .filter_map(|n| match &n.params {
                NodeParams::Vst3 { binary, class, params, state, .. } if !binary.is_empty() => {
                    Some((n.id, binary.clone(), class.clone(), params.clone(), state.clone()))
                }
                _ => None,
            })
            .collect();
        let want_ids: HashSet<NodeId> = want.iter().map(|(id, ..)| *id).collect();

        let stale: Vec<NodeId> = self
            .installed_vsts
            .iter()
            .copied()
            .filter(|id| !want_ids.contains(id))
            .collect();
        for id in stale {
            self.engine.remove_effect(id);
            self.installed_vsts.remove(&id);
            self.node_params.remove(&id);
            self.vst_layouts.remove(&id);
            self.editors.remove(&id); // drops the editor -> closes its window
        }

        for (id, binary, class, stored, saved) in want {
            if self.installed_vsts.contains(&id) {
                continue;
            }
            // Text that is not hex (a damaged or edited preset) gives no state,
            // and the plugin then loads from the stored parameters.
            let state = match (
                formant_vst3::from_hex(&saved.component),
                formant_vst3::from_hex(&saved.controller),
            ) {
                (Some(component), Some(controller)) => {
                    Some(formant_vst3::PluginState { component, controller })
                }
                _ => None,
            }
            .filter(|s| !s.is_empty());
            match crate::vst::VstEffect::load(Path::new(&binary), &class, state.as_ref()) {
                Ok((eff, editor)) => {
                    // Display list, seeded with persisted values where present.
                    let params = editor
                        .params()
                        .iter()
                        .map(|d| {
                            let value = stored
                                .iter()
                                .find(|(pid, _)| *pid == d.id)
                                .map(|(_, v)| *v as f32)
                                .unwrap_or_else(|| editor.param_value(d.id) as f32);
                            VstParam { id: d.id, name: d.name.clone(), value }
                        })
                        .collect();
                    self.node_params.insert(id, params);
                    self.vst_layouts.insert(id, eff.layout());
                    self.engine.install_effect(id, Box::new(eff));
                    // Re-apply persisted values to both controller and processor.
                    for &(pid, val) in &stored {
                        editor.set_param(pid, val);
                        self.engine.set_effect_param(id, pid, val);
                    }
                    self.editors.insert(id, editor);
                    self.status = "VST node loaded".into();
                }
                Err(e) => self.status = format!("VST load failed: {e}"),
            }
            self.installed_vsts.insert(id); // mark either way to avoid retry spam
        }
    }

    /// Drop every loaded plugin. Call before the graph is replaced by a
    /// different one (a preset, the default chain): node ids repeat between
    /// graphs, so a plugin left loaded would keep its old settings, or be the
    /// wrong plugin. `reconcile_vsts` then loads what the new graph names.
    fn unload_vsts(&mut self) {
        for id in self.installed_vsts.drain() {
            self.engine.remove_effect(id);
        }
        self.node_params.clear();
        self.vst_layouts.clear();
        self.editors.clear();
    }

    /// Read the full state of each loaded plugin into its node, so that a
    /// preset, the session, or an engine restart keeps what the plugin holds
    /// outside its parameters. Returns true if any state changed.
    ///
    /// The state also goes into the undo baseline and the last pushed graph.
    /// It is not an edit to undo, and the audio thread does not use it.
    fn capture_vst_states(&mut self, only_open: bool) -> bool {
        let mut changed = false;
        for (&id, editor) in &self.editors {
            if only_open && !editor.is_open() {
                continue;
            }
            let Some(state) = editor.state() else { continue };
            let fresh = formant_core::graph::Vst3State {
                component: formant_vst3::to_hex(&state.component),
                controller: formant_vst3::to_hex(&state.controller),
            };
            for graph in [&mut self.graph, &mut self.undo_baseline, &mut self.last_pushed] {
                if let Some(NodeParams::Vst3 { state, .. }) = graph.node_mut(id).map(|n| &mut n.params) {
                    if *state != fresh {
                        *state = fresh.clone();
                        changed = true;
                    }
                }
            }
        }
        self.last_vst_capture = std::time::Instant::now();
        changed
    }

    fn save_config(&mut self) {
        self.config.bindings = self.engine.bindings.snapshot();
        match self.config.save() {
            Ok(()) => self.status = "config saved".into(),
            Err(e) => self.status = format!("config save failed: {e}"),
        }
    }

    fn restart_engine(&mut self) {
        self.config.bindings = self.engine.bindings.snapshot();
        // The plugins load again after the restart, from their saved state.
        self.capture_vst_states(false);
        self.engine.stop();
        // Keep the mic mode, mute and bypass across the restart.
        let controls = std::sync::Arc::clone(&self.engine.controls);
        match Engine::start_with(&self.config, self.graph.clone(), Some(controls)) {
            Ok(e) => {
                self.engine = e;
                self.last_pushed = self.graph.clone();
                self.installed_vsts.clear(); // fresh engine: re-install VST nodes
                self.vst_layouts.clear();
                self.editors.clear();
                self.status = "engine restarted with new devices".into();
            }
            Err(e) => self.status = format!("restart failed: {e}"),
        }
    }

    fn refresh_devices(&mut self) {
        self.capture_devices = devices::list(Direction::Capture)
            .map(|v| v.into_iter().map(|d| d.name).collect())
            .unwrap_or_default();
        self.render_devices = devices::list(Direction::Render)
            .map(|v| v.into_iter().map(|d| d.name).collect())
            .unwrap_or_default();
    }

    /// Commit a settled edit into the undo history (called on a debounce, and
    /// before an undo so an in-progress edit is not lost).
    fn commit_edit_if_pending(&mut self) {
        if self.graph != self.undo_baseline {
            self.undo_stack.push(self.undo_baseline.clone());
            if self.undo_stack.len() > 64 {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
            self.undo_baseline = self.graph.clone();
        }
        self.edit_pending_since = None;
    }

    fn undo(&mut self) {
        self.commit_edit_if_pending();
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.graph.clone());
            self.graph = prev.clone();
            self.undo_baseline = prev;
            self.selected = None;
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.graph.clone());
            self.graph = next.clone();
            self.undo_baseline = next;
            self.selected = None;
        }
    }

    /// Begin gate auto-calibration: measure the noise floor, then the voice.
    fn start_calibration(&mut self) {
        self.calibration = Some(Calibration {
            phase: CalPhase::Quiet,
            since: std::time::Instant::now(),
            noise_sum: 0.0,
            noise_n: 0,
            voice_sum: 0.0,
            voice_n: 0,
        });
    }

    /// Advance calibration each frame, sampling the live input level.
    fn tick_calibration(&mut self) {
        let peak = self.engine.meters.in_peak();
        let Some(cal) = self.calibration.as_mut() else { return };
        match cal.phase {
            CalPhase::Quiet => {
                cal.noise_sum += peak;
                cal.noise_n += 1;
                if cal.since.elapsed().as_secs_f32() > 2.0 {
                    cal.phase = CalPhase::Talk;
                    cal.since = std::time::Instant::now();
                }
            }
            CalPhase::Talk => {
                cal.voice_sum += peak;
                cal.voice_n += 1;
                if cal.since.elapsed().as_secs_f32() > 2.5 {
                    self.finish_calibration();
                }
            }
        }
    }

    fn finish_calibration(&mut self) {
        let Some(cal) = self.calibration.take() else { return };
        let to_db = |lin: f32| 20.0 * lin.max(1e-5).log10();
        let noise_db = to_db(cal.noise_sum / cal.noise_n.max(1) as f32);
        let voice_db = to_db(cal.voice_sum / cal.voice_n.max(1) as f32);
        let margin = (0.5 * (voice_db - noise_db)).clamp(4.0, 10.0);
        let threshold = (noise_db + margin).clamp(-80.0, -6.0);

        let mut set = false;
        for node in &mut self.graph.nodes {
            if let NodeParams::Gate { threshold_db, .. } = &mut node.params {
                *threshold_db = threshold;
                set = true;
            }
        }
        self.status = if set {
            format!("gate calibrated: noise {noise_db:.0} dB, voice {voice_db:.0} dB -> threshold {threshold:.0} dB")
        } else {
            "no Gate node to calibrate (add one first)".into()
        };
    }

    /// Show whether a virtual audio cable is installed, and help the user get one
    /// or select it. This is the stopgap until Formant ships its own virtual audio
    /// driver: without a cable, other apps cannot read Formant as a microphone.
    fn virtual_cable_notice(&mut self, ui: &mut egui::Ui) {
        use formant_audio::devices::{detect_cable, KNOWN_CABLES};

        if self.render_devices.is_empty() {
            let mut recheck = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Virtual cable: not checked yet.").color(theme::MUTED).small());
                recheck |= ui.button("Check now").clicked();
            });
            if recheck {
                self.refresh_devices();
            }
            return;
        }

        // `detect_cable` returns a borrow; copy it out so we can mutate self below.
        let detected = detect_cable(&self.render_devices).copied();
        let mut open_url: Option<&'static str> = None;
        let mut recheck = false;
        let mut add_output: Option<String> = None;

        match detected {
            Some(cable) => {
                let full = self
                    .render_devices
                    .iter()
                    .find(|d| d.to_lowercase().contains(&cable.render_hint.to_lowercase()))
                    .cloned();
                let already = match &full {
                    Some(name) => self.config.devices.outputs.iter().any(|o| {
                        !o.is_empty() && name.to_lowercase().contains(&o.to_lowercase())
                    }),
                    None => true,
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("● Virtual cable found: {}", cable.name))
                            .color(theme::GOOD)
                            .small(),
                    );
                    if !already {
                        if let Some(name) = &full {
                            if ui
                                .button("Use as output")
                                .on_hover_text("Add this cable as a Formant output and restart, so other apps hear you.")
                                .clicked()
                            {
                                add_output = Some(name.clone());
                            }
                        }
                    }
                });
            }
            None => {
                ui.label(RichText::new("No virtual audio cable detected").color(theme::EMBER).strong());
                ui.label(
                    RichText::new("Other apps cannot read Formant as a microphone until you install a virtual cable. VB-CABLE is free and installs in a minute.")
                        .color(theme::MUTED)
                        .small(),
                );
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Get VB-CABLE").color(theme::CYAN)).clicked() {
                        open_url = Some(KNOWN_CABLES[0].url);
                    }
                    recheck |= ui.button("Re-check").on_hover_text("Scan the audio devices again after installing.").clicked();
                });
            }
        }
        ui.add_space(2.0);

        if let Some(url) = open_url {
            crate::platform::open_url(url);
        }
        if recheck {
            self.refresh_devices();
        }
        if let Some(name) = add_output {
            self.config.devices.outputs.push(name);
            self.restart_engine();
        }
    }

    /// The headphone switch and level. It changes what the user hears of
    /// their own voice; other apps get the voice in both cases.
    fn headphone_control(&mut self, ui: &mut egui::Ui, width: f32) {
        use formant_core::control::{MONITOR_MAX_DB, MONITOR_MIN_DB};
        let mut changed = false;
        ui.horizontal(|ui| {
            let level_width = 74.0;
            let on = self.config.monitor.on;
            let (label, col) = if on { ("HEADPHONES", theme::GOOD) } else { ("HEADPHONES OFF", theme::MUTED) };
            if hw::led_toggle_named(ui, label, "Headphones", on, col, width - level_width - ui.spacing().item_spacing.x)
                .on_hover_text(
                    "Hear your own voice in your headphones. Turn it off if the delay makes it hard to talk: \
                     other apps still get your voice.",
                )
                .clicked()
            {
                self.config.monitor.on = !on;
                changed = true;
            }
            let level = egui::DragValue::new(&mut self.config.monitor.level_db)
                .range(MONITOR_MIN_DB..=MONITOR_MAX_DB)
                .speed(0.25)
                .fixed_decimals(0)
                .suffix(" dB");
            let response = ui
                .add_sized([level_width, ui.spacing().interact_size.y], level)
                .on_hover_text("How loud your own voice is in your headphones. It does not change what other apps get.");
            // The level follows the drag at once. The file is written one
            // time, when the drag or the typing ends.
            if response.changed() {
                self.engine.controls.set_monitor_db(self.config.monitor.level_db);
            }
            changed |= response.drag_stopped() || response.lost_focus();
        });
        if changed {
            self.engine.controls.set_monitor_on(self.config.monitor.on);
            self.engine.controls.set_monitor_db(self.config.monitor.level_db);
            let _ = self.config.save();
        }
    }

    /// Play the soundboard sound at `index`. The file is decoded the first
    /// time and kept in memory after that.
    fn play_sound(&mut self, index: usize) {
        use std::hash::{Hash, Hasher};
        let Some(sound) = self.config.sounds.get(index) else { return };
        let loaded = self
            .sound_cache
            .entry(sound.path.clone())
            .or_insert_with(|| crate::sounds::load(&sound.path).map_err(|e| format!("{e:#}")));
        match loaded {
            Ok(data) => {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                sound.path.hash(&mut hasher);
                let gain = 10f32.powf((sound.gain_db + self.config.sounds_level_db) / 20.0);
                self.engine.play_sound(hasher.finish(), std::sync::Arc::clone(data), gain);
            }
            Err(e) => self.status = format!("'{}' did not play: {e}", sound.name),
        }
    }

    /// Give the hotkey thread the soundboard's keys.
    fn sync_sound_hotkeys(&self) {
        use formant_core::command::Command;
        let bound = self
            .config
            .sounds
            .iter()
            .filter_map(|s| Some((s.hotkey?, Command::Sound(s.name.clone()))))
            .collect();
        if let Ok(mut keys) = self.remote.keys.lock() {
            *keys = bound;
        }
    }

    /// Ask for audio files and add them to the soundboard.
    fn add_sounds(&mut self) {
        let picked = rfd::FileDialog::new().add_filter("Audio", &crate::sounds::EXTENSIONS).pick_files();
        for path in picked.unwrap_or_default() {
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Sound".into());
            // Names must differ: `formant do sound NAME` finds a sound by name.
            let mut name = stem.clone();
            let mut n = 2;
            while self.config.sounds.iter().any(|s| s.name.eq_ignore_ascii_case(&name)) {
                name = format!("{stem} {n}");
                n += 1;
            }
            match crate::sounds::load(&path) {
                Ok(data) => {
                    self.sound_cache.insert(path.clone(), Ok(data));
                    self.config.sounds.push(formant_core::config::SoundConfig { name, path, gain_db: 0.0, hotkey: None });
                    self.status = "sound added".into();
                }
                Err(e) => self.status = format!("{} was not added: {e:#}", path.display()),
            }
        }
        self.save_config();
    }

    fn tab_sounds(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            hw::rack_panel(ui, "SOUNDBOARD", theme::EMBER, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Add sounds...").on_hover_text("Add WAV, MP3, OGG or FLAC files. Formant reads each file where it is, so do not move it.").clicked() {
                        self.add_sounds();
                    }
                    if ui.button("Stop all").clicked() {
                        self.engine.stop_sounds();
                    }
                    ui.add_space(12.0);
                    ui.label("All sounds");
                    let level = ui
                        .add(egui::Slider::new(&mut self.config.sounds_level_db, -30.0..=12.0).fixed_decimals(0).suffix(" dB"))
                        .on_hover_text("Level of every sound. It applies to a sound when the sound starts.");
                    if level.drag_stopped() || level.lost_focus() {
                        let _ = self.config.save();
                    }
                });
                ui.label(
                    RichText::new(
                        "A sound goes to other apps and to your headphones. It does not go through your effect chain. \
                         To play a sound from a MIDI pad or a Stream Deck, see Remote control in Setup.",
                    )
                    .color(theme::MUTED)
                    .small(),
                );
                ui.add_space(6.0);
                if self.config.sounds.is_empty() {
                    hw::silk_label(ui, "no sounds yet", 11.0);
                }
                let mut play = None;
                ui.horizontal_wrapped(|ui| {
                    for (i, sound) in self.config.sounds.iter().enumerate() {
                        let broken = matches!(self.sound_cache.get(&sound.path), Some(Err(_)));
                        let color = if broken { theme::MUTED } else { theme::EMBER };
                        if hw::led_button(ui, &sound.name, false, color, 150.0).on_hover_text(&sound.name).clicked() {
                            play = Some(i);
                        }
                    }
                });
                if let Some(i) = play {
                    self.play_sound(i);
                }
            });

            if self.config.sounds.is_empty() {
                return;
            }
            ui.add_space(14.0);
            hw::rack_panel(ui, "EDIT SOUNDS", theme::CYAN, |ui| {
                let (mut remove, mut changed) = (None, false);
                if !hotkeys::available() {
                    ui.label(
                        RichText::new("Hotkeys are off: Formant cannot read the keyboard. Add your user to the \"input\" group, then log out and in again.")
                            .color(theme::EMBER)
                            .small(),
                    );
                }
                let mut rebinding = self.sound_rebinding;
                for (i, sound) in self.config.sounds.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let name = ui.add(egui::TextEdit::singleline(&mut sound.name).desired_width(170.0).char_limit(60));
                        changed |= name.lost_focus();
                        let level = ui
                            .add(egui::Slider::new(&mut sound.gain_db, -30.0..=12.0).fixed_decimals(0).suffix(" dB"))
                            .on_hover_text("Level of this sound. It applies the next time the sound starts.");
                        changed |= level.drag_stopped() || level.lost_focus();
                        if rebinding == Some(i) {
                            ui.colored_label(theme::EMBER, "press a key...  (Esc cancels)");
                        } else {
                            let key = sound.hotkey.map(hotkeys::key_name).unwrap_or_else(|| "-".into());
                            hw::readout(ui, &key, 90.0).on_hover_text("The hotkey that plays this sound. It works when Formant is in the background.");
                            if ui.button("Set key").clicked() {
                                rebinding = Some(i);
                            }
                            if sound.hotkey.is_some() && ui.button("Clear").clicked() {
                                sound.hotkey = None;
                                changed = true;
                            }
                        }
                        if ui.button("Remove").on_hover_text("Take the sound off the soundboard. The file stays on the disk.").clicked() {
                            remove = Some(i);
                        }
                        // The file name only; the full path is in the hover text.
                        let file = sound.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                        ui.add(egui::Label::new(RichText::new(file).color(theme::MUTED).small()).truncate())
                            .on_hover_text(sound.path.display().to_string());
                    });
                }
                self.sound_rebinding = rebinding;
                if let Some(i) = remove {
                    let sound = self.config.sounds.remove(i);
                    self.sound_cache.remove(&sound.path);
                    self.sound_rebinding = None;
                    changed = true;
                }
                if changed {
                    self.save_config();
                    self.sync_sound_hotkeys();
                }
            });
        });
    }

    fn load_preset(&mut self, preset: &Preset) {
        self.unload_vsts();
        self.graph = preset.graph.clone();
        self.selected = None;
        self.status = format!("loaded '{}'", preset.name);
    }

    /// Run one remote-control command.
    fn apply_command(&mut self, command: formant_core::command::Command) {
        use formant_core::command::{Command, TestStep};
        use formant_core::voice_test::VoiceTestState;
        let controls = std::sync::Arc::clone(&self.engine.controls);
        match command {
            Command::Mute(s) => controls.set_muted(s.apply(controls.muted())),
            Command::Bypass(s) => controls.set_global_bypass(s.apply(controls.global_bypass())),
            Command::Mode(Some(mode)) => controls.set_mode(mode),
            Command::Mode(None) => {
                controls.cycle_mode();
            }
            Command::Ptt(down) => controls.set_ptt_held(down),
            Command::Headphones(s) => {
                self.config.monitor.on = s.apply(self.config.monitor.on);
                controls.set_monitor_on(self.config.monitor.on);
                let _ = self.config.save();
            }
            Command::HeadphoneLevel(db) => {
                // Not saved here: a knob sends many values a second.
                self.config.monitor.level_db = db;
                controls.set_monitor_db(db);
            }
            Command::Preset(name) => {
                let found = self.presets.iter().find(|p| p.name.eq_ignore_ascii_case(&name)).cloned();
                match found {
                    Some(preset) => self.load_preset(&preset),
                    None => self.status = format!("remote control: no preset named '{name}'"),
                }
            }
            Command::VoiceTest(step) => {
                let test = &self.engine.voice_test;
                match (step, test.state()) {
                    (TestStep::Record, _) | (TestStep::Next, VoiceTestState::Idle) => test.record(),
                    (TestStep::Play, _) | (TestStep::Next, VoiceTestState::Recording) => test.play(),
                    (TestStep::Stop, _) | (TestStep::Next, VoiceTestState::Playing) => test.stop(),
                }
            }
            Command::Sound(name) => {
                match self.config.sounds.iter().position(|s| s.name.eq_ignore_ascii_case(&name)) {
                    Some(index) => self.play_sound(index),
                    None => self.status = format!("remote control: no sound named '{name}'"),
                }
            }
            Command::StopSounds => self.engine.stop_sounds(),
        }
    }

    /// The commands a MIDI control can be bound to, as text.
    fn bindable_commands(&self) -> Vec<String> {
        let mut all: Vec<String> = [
            "mute toggle",
            "ptt down",
            "bypass toggle",
            "mode next",
            "headphones toggle",
            "headphone-level 0",
            "test next",
        ]
        .map(String::from)
        .to_vec();
        all.extend(self.presets.iter().map(|p| format!("preset {}", p.name)));
        all.extend(self.config.sounds.iter().map(|s| format!("sound {}", s.name)));
        if !self.config.sounds.is_empty() {
            all.push("stop-sounds".to_string());
        }
        all
    }

    /// When the MIDI thread has caught a control, bind it to the picked command.
    fn finish_midi_learn(&mut self) {
        let Some(trigger) = self.remote.midi.learned.lock().ok().and_then(|mut l| l.take()) else { return };
        // One control runs one command.
        self.config.midi.retain(|b| b.trigger != trigger);
        self.config.midi.push(formant_core::command::MidiBinding { trigger, command: self.midi_choice.clone() });
        self.status = format!("{trigger} bound");
        self.save_midi();
    }

    fn save_midi(&mut self) {
        if let Ok(mut bindings) = self.remote.midi.bindings.lock() {
            *bindings = self.config.midi.clone();
        }
        self.save_config();
    }

    /// Setup: MIDI bindings and the command line for a Stream Deck.
    fn remote_control_panel(&mut self, ui: &mut egui::Ui) {
        use formant_core::command::Command;
        use std::sync::atomic::Ordering;
        let label_of = |text: &str| Command::parse(text).map(|c| c.label()).unwrap_or_else(|_| text.to_string());

        let inputs = self.remote.midi.inputs.lock().map(|i| i.clone()).unwrap_or_default();
        let found = if inputs.is_empty() { "none found".to_string() } else { inputs.join(", ") };
        ui.label(RichText::new(format!("MIDI inputs: {found}")).color(theme::MUTED).small());

        let mut remove = None;
        for (i, binding) in self.config.midi.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.add_sized([190.0, 18.0], egui::Label::new(label_of(&binding.command)).truncate())
                    .on_hover_text(label_of(&binding.command));
                hw::readout(ui, &binding.trigger.to_string(), 110.0);
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.config.midi.remove(i);
            self.save_midi();
        }

        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("midi_command")
                .width(190.0)
                .selected_text(hw::fit_text(&label_of(&self.midi_choice), 160.0, 7.0))
                .show_ui(ui, |ui| {
                    for text in self.bindable_commands() {
                        let label = label_of(&text);
                        ui.selectable_value(&mut self.midi_choice, text, label);
                    }
                });
            let learning = self.remote.midi.learning.load(Ordering::Relaxed);
            if learning {
                ui.colored_label(theme::EMBER, "press a key or move a knob...");
                if ui.button("Cancel").clicked() {
                    self.remote.midi.learning.store(false, Ordering::Relaxed);
                }
            } else if ui
                .button("Learn")
                .on_hover_text("Pick a command, click Learn, then press the key or pad, or move the knob, that will run it.")
                .clicked()
            {
                self.remote.midi.learning.store(true, Ordering::Relaxed);
            }
        });

        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Stream Deck, scripts and other tools: run Formant with the word \"do\" and a command. \
                 It tells this window what to do and exits.",
            )
            .color(theme::MUTED)
            .small(),
        );
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "formant".into());
        let example = format!("\"{exe}\" do {}", self.midi_choice);
        ui.horizontal(|ui| {
            hw::readout(ui, &example, 420.0).on_hover_text(format!("{example}\n\n{}",
                "The command for the action picked above. Others: mute on, mute off, bypass on, mode vad, \
                 mode ptt, headphones off, headphone-level -6, preset NAME, test record, test play.",
            ));
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(example.clone());
            }
        });
    }

    /// The voice test button: record what other apps get, then hear it.
    fn voice_test_control(&mut self, ui: &mut egui::Ui, width: f32) {
        use formant_core::voice_test::{VoiceTestState, MAX_SECONDS};
        let test = &self.engine.voice_test;
        let state = test.state();
        let (label, on, col) = match state {
            VoiceTestState::Idle => ("TEST MY VOICE".to_owned(), false, theme::CYAN),
            VoiceTestState::Recording => {
                (format!("REC {:.0}s  CLICK TO HEAR", test.position_seconds().floor()), true, theme::EMBER)
            }
            VoiceTestState::Playing => {
                let left = (test.length_seconds() - test.position_seconds()).max(0.0);
                (format!("PLAYING {:.0}s  STOP", left.ceil()), true, theme::GOOD)
            }
        };
        let help = format!(
            "Hear what other people hear. Click, say something, then click again: Formant plays the recording \
             in your headphones. Other apps do not get the playback. A recording stops by itself after {MAX_SECONDS} seconds."
        );
        if hw::led_toggle_named(ui, &label, "Test my voice", on, col, width).on_hover_text(help).clicked() {
            match state {
                VoiceTestState::Idle => test.record(),
                VoiceTestState::Recording => test.play(),
                VoiceTestState::Playing => test.stop(),
            }
        }
        if state != VoiceTestState::Idle {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// First-run welcome overlay: explain the routing model and point at Setup.
    fn welcome_overlay(&mut self, ctx: &egui::Context) {
        if self.config.seen_welcome {
            return;
        }
        let mut dismiss = false;
        let mut go_setup = false;
        egui::Window::new("Welcome to Formant")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.label("Formant cleans up and shapes your microphone in real time, then sends it to two places at once:");
                ui.add_space(4.0);
                ui.label(RichText::new("- your headphones, so you can hear yourself").small());
                ui.label(RichText::new("- a virtual cable that other apps read as a microphone").small());
                ui.add_space(8.0);
                ui.label("To use it in Discord, OBS, or a game:");
                if cfg!(target_os = "linux") {
                    ui.label(RichText::new("1. In Setup, pick your mic and your headphones. The Formant Virtual Microphone output is built in.").small());
                    ui.label(RichText::new("2. In the other app, set the microphone to \"Formant Virtual Microphone\".").small());
                } else {
                    ui.label(RichText::new("1. In Setup, pick your mic, your headphones, and your virtual cable.").small());
                    ui.label(RichText::new("2. In the other app, set the microphone to that same cable.").small());
                }
                ui.add_space(8.0);
                if formant_audio::devices::detect_cable(&self.render_devices).is_none() {
                    ui.label(
                        RichText::new("No virtual cable is installed yet. Setup has a one-click link to get one (VB-CABLE is free).")
                            .color(theme::EMBER)
                            .small(),
                    );
                    ui.add_space(8.0);
                }
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Open Setup").color(theme::CYAN)).clicked() {
                        go_setup = true;
                        dismiss = true;
                    }
                    if ui.button("Got it").clicked() {
                        dismiss = true;
                    }
                });
            });
        if go_setup {
            self.tab = Tab::Setup;
        }
        if dismiss {
            self.config.seen_welcome = true;
            let _ = self.config.save();
        }
    }

    /// Export a preset to a user-chosen `.ron` file (to share/back up).
    fn export_preset(&mut self, preset: &Preset) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{}.ron", preset.name))
            .add_filter("Formant preset", &["ron"])
            .save_file()
        else {
            return;
        };
        self.status = match preset.to_ron().and_then(|s| Ok(std::fs::write(&path, s)?)) {
            Ok(_) => format!("exported '{}'", preset.name),
            Err(e) => format!("export failed: {e}"),
        };
    }

    /// Import a `.ron` preset from anywhere into the presets folder.
    fn import_preset(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Formant preset", &["ron"]).pick_file() else {
            return;
        };
        let preset = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|s| Preset::from_ron(&s));
        self.status = match preset {
            Ok(mut p) => {
                // Never replace a preset the user already has.
                p.name = Preset::unused_name(&p.name);
                match p.save() {
                    Ok(_) => {
                        self.presets = Preset::load_all();
                        format!("imported '{}'", p.name)
                    }
                    Err(e) => format!("import failed: {e}"),
                }
            }
            Err(e) => format!("import failed: {e}"),
        };
    }
}

impl eframe::App for FormantApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().request_repaint(); // live meters
        // On Linux a plugin editor has no event loop of its own: it draws and
        // reacts only when the host runs its timers and watches its display
        // connection. On Windows the app's message loop already does this.
        #[cfg(unix)]
        formant_vst3::pump();
        let ctx = ui.ctx().clone();

        // Undo/redo (Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z), unless typing in a field.
        if !ctx.egui_wants_keyboard_input() {
            let (undo, redo) = ctx.input(|i| {
                let cmd = i.modifiers.command;
                let undo = cmd && !i.modifiers.shift && i.key_pressed(egui::Key::Z);
                let redo = (cmd && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                    || (cmd && i.key_pressed(egui::Key::Y));
                (undo, redo)
            });
            if undo {
                self.undo();
            }
            if redo {
                self.redo();
            }
        }

        // Commands from `formant do` and from MIDI.
        while let Ok(command) = self.remote.commands.try_recv() {
            self.apply_command(command);
        }
        self.finish_midi_learn();

        // Tray actions.
        for action in crate::tray::poll() {
            match action {
                crate::tray::TrayAction::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayAction::ToggleBypass => {
                    self.engine.controls.toggle_bypass();
                }
                crate::tray::TrayAction::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        // Recover from a lost audio device (unplug, disable, default change) by
        // restarting the engine, throttled so a truly-gone device doesn't loop.
        if self.engine.device_lost() {
            let due = self.last_recovery.is_none_or(|t| t.elapsed().as_secs_f32() > 3.0);
            if due {
                crate::logging::line("audio device lost; restarting the engine to recover");
                self.restart_engine();
                self.last_recovery = Some(std::time::Instant::now());
                self.refresh_devices();
            }
        }

        // Closing the window hides to the tray instead of quitting.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            if self.tray.is_some() && crate::platform::can_hide_window() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                // Reassure the user the first time, so it doesn't seem stuck.
                if !self.config.seen_tray_hint {
                    crate::platform::notify(
                        "Formant",
                        "Formant is still running in the system tray, so your processed mic keeps working. Click the tray icon to bring the window back, or use Quit there to exit.",
                    );
                    self.config.seen_tray_hint = true;
                    let _ = self.config.save();
                }
            } else {
                self.quitting = true;
            }
        }

        if let Some(index) = self.sound_rebinding {
            if let Some(vk) = hotkeys::first_pressed_key() {
                if vk == 0x1B {
                    self.status = "hotkey not changed".into();
                } else if let Some(sound) = self.config.sounds.get_mut(index) {
                    sound.hotkey = Some(vk);
                    self.status = format!("'{}' plays with {}", sound.name, hotkeys::key_name(vk));
                    self.save_config();
                    self.sync_sound_hotkeys();
                }
                self.sound_rebinding = None;
            }
        }
        self.remote.keys_paused.store(
            self.sound_rebinding.is_some() || self.rebinding.is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );

        if let Some(action) = self.rebinding {
            if let Some(vk) = hotkeys::first_pressed_key() {
                if vk == 0x1B {
                    self.status = "rebind cancelled".into();
                } else {
                    self.engine.bindings.set(action, Some(vk));
                    self.status = format!("{} bound to {}", action.label(), hotkeys::key_name(vk));
                    self.save_config();
                }
                self.rebinding = None;
            }
        }

        self.top_bar(ui);
        // Re-scan devices each time the user enters Setup, so the virtual-cable
        // check reflects anything they just installed.
        if self.tab == Tab::Setup && self.last_tab != Some(Tab::Setup) {
            self.refresh_devices();
            self.autostart_on = crate::platform::autostart_enabled();
        }
        self.last_tab = Some(self.tab);
        // Refresh the spectrum bands from the latest output samples.
        if self.engine.meters.copy_scope(&mut self.scope_buf) {
            self.spectrum.update(&self.scope_buf);
        }
        self.tick_calibration();
        egui::CentralPanel::default().show(ui, |ui| {
            paint_backdrop(ui);
            match self.tab {
                Tab::Mixer => self.tab_mixer(ui),
                Tab::Nodes => self.tab_nodes(ui),
                Tab::Sounds => self.tab_sounds(ui),
                Tab::Setup => self.tab_setup(ui),
            }
        });
        self.welcome_overlay(&ctx);

        if self.graph != self.last_pushed {
            self.engine.push_graph(&self.graph);
            self.last_pushed = self.graph.clone();
            self.session_dirty = true;
        }
        self.reconcile_vsts();
        self.engine.drop_retired_effects();
        self.drain_gui_edits();
        // A change made in a plugin's own window can be something that is not
        // a parameter, and the plugin does not report it. Read the state of
        // plugins with a window now and then.
        if self.last_vst_capture.elapsed().as_secs_f32() > 3.0 && self.capture_vst_states(true) {
            self.session_dirty = true;
        }

        // Persist the working graph as the session, throttled.
        if self.session_dirty && self.last_session_save.elapsed().as_secs_f32() > 1.5 {
            let _ = formant_core::session::save(&self.graph);
            self.session_dirty = false;
            self.last_session_save = std::time::Instant::now();
        }

        // Undo history: commit a snapshot once edits settle (~0.5s of no change),
        // so a slider drag becomes one undo step rather than hundreds.
        if self.graph != self.undo_baseline {
            match self.edit_pending_since {
                None => self.edit_pending_since = Some(std::time::Instant::now()),
                Some(t) if t.elapsed().as_secs_f32() > 0.5 => self.commit_edit_if_pending(),
                _ => {}
            }
        } else {
            self.edit_pending_since = None;
        }
    }
}

impl Drop for FormantApp {
    fn drop(&mut self) {
        // Save the final session graph on exit.
        self.capture_vst_states(false);
        let _ = formant_core::session::save(&self.graph);
    }
}

impl FormantApp {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let needs_cable = !self.render_devices.is_empty()
            && formant_audio::devices::detect_cable(&self.render_devices).is_none();
        let audio_lost = self.engine.device_lost();
        egui::Panel::top("top").show(ui, |ui| {
            let strip = ui.painter().add(egui::Shape::Noop);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("FORMANT").color(theme::CYAN).strong().size(22.0));
                ui.label(RichText::new("· vocal processor").color(theme::MUTED).small());
                ui.add_space(14.0);
                for (tab, name) in [
                    (Tab::Mixer, "Mixer"),
                    (Tab::Nodes, "Nodes"),
                    (Tab::Sounds, "Sounds"),
                    (Tab::Setup, "Setup"),
                ] {
                    if tab_button(ui, name, self.tab == tab) {
                        self.tab = tab;
                    }
                }
                if audio_lost {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("● audio device changed, reconnecting")
                            .color(theme::EMBER)
                            .small(),
                    )
                    .on_hover_text("An audio device was unplugged or changed. Formant is restarting the stream.");
                } else if needs_cable {
                    ui.add_space(10.0);
                    if ui
                        .button(RichText::new("● no virtual cable").color(theme::EMBER).small())
                        .on_hover_text("Apps cannot read Formant as a microphone until a virtual cable is installed. Click to open Setup.")
                        .clicked()
                    {
                        self.tab = Tab::Setup;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let bypassed = self.engine.controls.global_bypass();
                    let (txt, col) = if bypassed {
                        ("BYPASSED", theme::EMBER)
                    } else {
                        ("LIVE", theme::GOOD)
                    };
                    if ui.button(RichText::new(txt).color(col).strong()).on_hover_text("Turn ALL processing off - passes your raw mic straight through.").clicked() {
                        self.engine.controls.toggle_bypass();
                    }
                });
            });
            ui.add_space(6.0);
            let rect = ui.min_rect().expand2(Vec2::new(8.0, 2.0));
            ui.painter().set(strip, hw::header_strip(rect));
       });
    }

    fn tab_mixer(&mut self, ui: &mut egui::Ui) {
        let (in_peak, out_peak, vad, gr, lufs) = {
            let m = &self.engine.meters;
            (m.in_peak(), m.out_peak(), m.vad(), m.gain_reduction_db(), m.lufs())
        };

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            // -- Master section: meter bridge, screen, transport ----------
            hw::rack_panel(ui, "MASTER", theme::CYAN, |ui| {
                ui.horizontal_top(|ui| {
                    let meter = Vec2::new(20.0, 150.0);
                    hw::led_ladder(ui, egui::Id::new("m-in"), "IN", in_peak, meter, "Incoming microphone level.");
                    hw::led_ladder(ui, egui::Id::new("m-out"), "OUT", out_peak, meter, "Processed level sent to your monitor and the virtual mic.");
                    hw::led_ladder(ui, egui::Id::new("m-vad"), "VOICE", vad, meter, "How confident the AI is that you're speaking right now.");
                    hw::led_ladder(
                        ui,
                        egui::Id::new("m-gr"),
                        "GR",
                        (gr / 20.0).clamp(0.0, 1.0),
                        meter,
                        "How much the compressor is currently turning the level down.",
                    );
                    ui.add_space(10.0);

                    let side = 214.0;
                    let screen_w = (ui.available_width() - side - 16.0).max(260.0);
                    // Noise reduction costs less when the device's blocks are
                    // whole frames, so the figure depends on the block size.
                    let block = self.engine.stats.capture_block.load(std::sync::atomic::Ordering::Relaxed) as usize;
                    let delay_ms = self.graph.latency_samples_at(block) as f32 / formant_core::SAMPLE_RATE as f32 * 1000.0;
                    let io_ms = self.engine.stats.io_delay_ms(formant_core::backend::OutputRole::Monitor);
                    let bands = self.spectrum.bands;
                    let description = format!(
                        "Output display. Loudness {}. Added delay {delay_ms:.0} milliseconds.",
                        if lufs <= -69.0 { "quiet".to_string() } else { format!("{lufs:.1} LUFS") }
                    );
                    hw::screen(ui, Vec2::new(screen_w, 168.0), &description, |p, rect| {
                        paint_spectrum(p, rect.shrink2(Vec2::new(8.0, 6.0)), &bands);
                        let loud = if lufs <= -69.0 { "  quiet".to_string() } else { format!("{lufs:>5.1} LUFS") };
                        let near = lufs > -20.0 && lufs < -12.0;
                        p.text(rect.left_top() + Vec2::new(10.0, 8.0), Align2::LEFT_TOP, "LOUDNESS", FontId::monospace(10.0), hw::READOUT.gamma_multiply(0.55));
                        p.text(
                            rect.left_top() + Vec2::new(10.0, 21.0),
                            Align2::LEFT_TOP,
                            loud,
                            FontId::monospace(17.0),
                            if near { theme::GOOD } else { hw::READOUT },
                        );
                        p.text(rect.right_top() + Vec2::new(-10.0, 8.0), Align2::RIGHT_TOP, "ADDED DELAY", FontId::monospace(10.0), hw::READOUT.gamma_multiply(0.55));
                        p.text(
                            rect.right_top() + Vec2::new(-10.0, 21.0),
                            Align2::RIGHT_TOP,
                            format!("{delay_ms:.0} ms"),
                            FontId::monospace(17.0),
                            if delay_ms < 35.0 { theme::GOOD } else { theme::EMBER },
                        );
                    })
                    .on_hover_text(format!(
                        "Live spectrum of the processed output (low on the left). Loudness is momentary LUFS; \
                         many voice-chat and streaming targets sit around -16. Added delay is what your chain \
                         adds: under about 35 ms is comfortable to monitor live. The audio input and output \
                         add about {io_ms:.0} ms more on the way to your headphones."
                    ));
                    ui.add_space(12.0);

                    ui.vertical(|ui| {
                        ui.set_width(side);
                        let bypassed = self.engine.controls.global_bypass();
                        let (label, col) = if bypassed { ("BYPASSED", theme::EMBER) } else { ("PROCESSING", theme::GOOD) };
                        if hw::led_toggle_named(ui, label, "Processing", !bypassed, col, side)
                            .on_hover_text("Turn ALL processing off - passes your raw mic straight through.")
                            .clicked()
                        {
                            self.engine.controls.toggle_bypass();
                        }
                        ui.add_space(4.0);
                        let muted = self.engine.controls.muted();
                        let (label, col) = if muted { ("MIC MUTED", theme::EMBER) } else { ("MUTE MIC", theme::MUTED) };
                        if hw::led_toggle_named(ui, label, "Mute", muted, col, side)
                            .on_hover_text("Silence your microphone for other apps and for your headphones, in every mic mode.")
                            .clicked()
                        {
                            self.engine.controls.set_muted(!muted);
                        }
                        ui.add_space(4.0);
                        self.headphone_control(ui, side);
                        ui.add_space(4.0);
                        self.voice_test_control(ui, side);
                        ui.add_space(6.0);
                        hw::silk_label(ui, "MIC MODE", 10.5);
                        let cur = self.engine.controls.mode();
                        let half = (side - ui.spacing().item_spacing.x) / 2.0;
                        for row in [[MuteMode::Vad, MuteMode::PushToTalk], [MuteMode::Toggle, MuteMode::AlwaysOpen]] {
                            ui.horizontal(|ui| {
                                for m in row {
                                    if hw::led_option(ui, m.label(), cur == m, theme::CYAN, half).on_hover_text(mode_help(m)).clicked() {
                                        self.engine.controls.set_mode(m);
                                    }
                                }
                            });
                        }
                        ui.add_space(6.0);
                        match &self.calibration {
                            None => {
                                if hw::led_button(ui, "Calibrate gate", false, theme::EMBER, side)
                                    .on_hover_text("Measures your background noise, then your voice, and sets the gate threshold between them. Follow the prompts.")
                                    .clicked()
                                {
                                    self.start_calibration();
                                }
                            }
                            Some(cal) => {
                                let msg = match cal.phase {
                                    CalPhase::Quiet => "Stay quiet...",
                                    CalPhase::Talk => "Now talk normally...",
                                };
                                if hw::led_button(ui, msg, true, theme::EMBER, side).on_hover_text("Click to cancel.").clicked() {
                                    self.calibration = None;
                                }
                            }
                        }
                    });
                });
            });

            // -- Presets ---------------------------------------------------
            ui.add_space(14.0);
            hw::rack_panel(ui, "PRESETS", theme::EMBER, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let presets = self.presets.clone();
                    if presets.is_empty() {
                        hw::silk_label(ui, "no presets yet - save one, or import in Setup", 11.0);
                    }
                    for preset in presets {
                        let w = (preset.name.len() as f32 * 7.4 + 36.0).max(90.0);
                        if hw::led_button(ui, &preset.name, false, theme::EMBER, w).clicked() {
                            self.load_preset(&preset);
                        }
                    }
                    ui.add_space(12.0);
                    ui.add(egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("new preset name").desired_width(140.0));
                    if hw::led_button(ui, "Save", false, theme::GOOD, 70.0).clicked() && !self.new_preset_name.trim().is_empty() {
                        self.capture_vst_states(false);
let preset = Preset::new(self.new_preset_name.trim(), self.graph.clone());
                        self.status = match preset.save() {
                            Ok(_) => format!("saved '{}'", preset.name),
                            Err(e) => format!("save failed: {e}"),
                        };
                        self.new_preset_name.clear();
                        self.presets = Preset::load_all();
                    }
                });
            });

            // -- Channel strip: one module per chain node, in signal order --
            ui.add_space(14.0);
            let ids: Vec<NodeId> = self
                .graph
                .exec_order()
                .into_iter()
                .filter(|id| !matches!(self.graph.kind_of(*id), Some(NodeKind::Input) | Some(NodeKind::Output)))
                .collect();
            hw::rack_panel(ui, "CHANNEL STRIP", theme::CYAN, |ui| {
                if ids.is_empty() {
                    hw::silk_label(ui, "empty chain - add nodes in the Nodes tab", 11.0);
                }
                egui::ScrollArea::horizontal().id_salt("strip").show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        for id in ids {
                            self.channel(ui, id);
                        }
                    });
                    ui.add_space(6.0);
                });
            });
            ui.add_space(8.0);
        });
    }

    /// One channel module for a chain node: name plate (click to edit in
    /// Nodes), on and solo buttons, and its main control as a knob.
    fn channel(&mut self, ui: &mut egui::Ui, id: NodeId) {
        let Some(node) = self.graph.node(id).cloned() else { return };
        let accent = node_accent(node.params.kind());
        let label = node_label(&node.params).to_uppercase();
        ui.push_id(id, |ui| {
            hw::faceplate(ui, None, accent, |ui| {
                ui.set_width(104.0);
                ui.set_min_height(212.0);
                ui.vertical_centered(|ui| {
                    let name = ui
                        .add(egui::Label::new(RichText::new(&label).color(accent).strong().size(12.5)).sense(Sense::click()).truncate())
                        .on_hover_text(format!("{}\n\nClick to edit this node in the Nodes tab.", kind_help(node.params.kind())));
                    if name.clicked() {
                        self.selected = Some(id);
                        self.tab = Tab::Nodes;
                    }
                    ui.add_space(4.0);
                    if hw::led_toggle_named(ui, "ON", &format!("{} on", node_label(&node.params)), !node.bypass, theme::GOOD, 104.0).on_hover_text("Switch this node in or out of the chain.").clicked() {
                        if let Some(n) = self.graph.node_mut(id) {
                            n.bypass = !n.bypass;
                        }
                    }
                    if hw::led_toggle_named(ui, "SOLO", &format!("{} solo", node_label(&node.params)), node.solo, theme::EMBER, 104.0)
                        .on_hover_text("Hear only this node's output, to audition it in isolation.")
                        .clicked()
                    {
                        self.graph.set_solo(id, !node.solo);
                    }
                    ui.add_space(8.0);

                    let mut params = node.params.clone();
                    let mut changed = false;
                    match crate::controls::primary_knob(&mut params) {
                        Some((value, spec, help)) => {
                            changed |= hw::knob(ui, value, &spec, accent, 70.0).on_hover_text(help).changed();
                        }
                        None => {
                            ui.add_space(40.0);
                            let hint = if matches!(params, NodeParams::Vst3 { .. }) { "edit in Nodes" } else { "no controls" };
                            hw::silk_label(ui, hint, 10.5);
                        }
                    }
                    // The gate's lookahead is tuned often, so expose it here too.
                    if let NodeParams::Gate { lookahead_ms, .. } = &mut params {
                        let spec = hw::KnobSpec {
                            label: "look",
                            min: 0.0,
                            max: 40.0,
                            default: 10.0,
                            log: false,
                            bipolar: false,
                            unit: "ms",
                            decimals: 0,
                        };
                        changed |= hw::knob(ui, lookahead_ms, &spec, accent, 52.0)
                            .on_hover_text("Lookahead: opens the gate just before a word starts so onsets aren't clipped. 10-15 ms is a good balance.")
                            .changed();
                    }
                    if changed {
                        if let Some(n) = self.graph.node_mut(id) {
                            n.params = params;
                        }
                    }
                });
            });
        });
        ui.add_space(4.0);
    }

    fn tab_nodes(&mut self, ui: &mut egui::Ui) {
        // Inspector lives in a resizable right panel (drag its left edge); its
        // contents scroll so nothing clips.
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(280.0)
            .size_range(220.0..=520.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // The content takes the panel's width. Without the
                    // limit, one long row makes the panel wider and all
                    // the controls move.
                    ui.set_max_width(ui.available_width());
                    self.draw_inspector(ui);
                });
            });
        // The graph canvas fills whatever space is left.
        egui::CentralPanel::default().show(ui, |ui| {
            let size = ui.available_size();
            let (canvas, bg) = ui.allocate_exact_size(size, Sense::click_and_drag());
            self.draw_canvas(ui, canvas, bg);
        });
    }

    fn draw_canvas(&mut self, ui: &mut egui::Ui, canvas: Rect, bg: egui::Response) {
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, CornerRadius::same(8), theme::BG);
        self.canvas_size = canvas.size();

        // Delete removes the selected node, but not while a text box has the keys.
        if let Some(id) = self.selected {
            let typing = ui.memory(|m| m.focused().is_some());
            if !typing && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                self.delete_node(id);
            } else if !typing && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::D)) {
                self.graph_step(|app| app.duplicate_node(id));
            }
        }

        if self.dragging_from.is_none() && bg.dragged() {
            self.pan += bg.drag_delta();
        }
        if bg.clicked() {
            self.selected = None;
        }

        // Scroll-wheel zoom, anchored at the cursor.
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.0 {
            if let Some(cur) = pointer {
                if canvas.contains(cur) {
                    let old = self.zoom;
                    let new = (old * (scroll * 0.0015).exp()).clamp(0.35, 3.0);
                    let world = (cur - canvas.min - self.pan) / old;
                    self.pan = (cur - canvas.min) - world * new;
                    self.zoom = new;
                }
            }
        }
        let zoom = self.zoom;
        let ns = NODE_SIZE * zoom;
        let origin = canvas.min.to_vec2() + self.pan;
        let to_screen = |p: [f32; 2]| Pos2::new(origin.x + p[0] * zoom, origin.y + p[1] * zoom);

        // Right-click on the empty canvas: add a node where the click was.
        // The spot is kept while the menu is open, in world coordinates.
        let menu_pos_id = egui::Id::new("fmt_canvas_menu_pos");
        if bg.secondary_clicked() {
            if let Some(p) = bg.interact_pointer_pos() {
                let world = (p - origin) / zoom;
                ui.data_mut(|d| d.insert_temp(menu_pos_id, [world.x, world.y]));
            }
        }
        bg.context_menu(|ui| {
            let pos = ui.data(|d| d.get_temp::<[f32; 2]>(menu_pos_id)).unwrap_or_else(|| self.new_node_pos());
            ui.menu_button("Add node here", |ui| {
                for kind in NodeKind::EFFECTS {
                    if ui.button(kind.label()).on_hover_text(kind_help(kind)).clicked() {
                        self.graph_step(|app| {
                            let id = app.graph.add_node(kind.default_params(), pos);
                            app.selected = Some(id);
                        });
                        ui.close();
                    }
                }
            });
        });

        // Glowing dot grid (pans + scales with the canvas).
        let step = (28.0 * zoom).max(16.0);
        let glow = theme::CYAN.gamma_multiply(0.07);
        let dot = theme::CYAN.gamma_multiply(0.22);
        let ox = self.pan.x.rem_euclid(step);
        let oy = self.pan.y.rem_euclid(step);
        let mut gx = canvas.min.x + ox;
        while gx < canvas.max.x {
            let mut gy = canvas.min.y + oy;
            while gy < canvas.max.y {
                let c = Pos2::new(gx, gy);
                painter.circle_filled(c, 2.6, glow);
                painter.circle_filled(c, 1.1, dot);
                gy += step;
            }
            gx += step;
        }

        // Snapshot positions/kinds so we don't borrow the graph while mutating it.
        let layout: HashMap<NodeId, (Pos2, NodeKind, bool)> = self
            .graph
            .nodes
            .iter()
            .map(|n| (n.id, (to_screen(n.pos), n.params.kind(), n.bypass)))
            .collect();
        let ids: Vec<NodeId> = self.graph.nodes.iter().map(|n| n.id).collect();
        let labels: HashMap<NodeId, String> = self
            .graph
            .nodes
            .iter()
            .map(|n| (n.id, node_label(&n.params)))
            .collect();

        // Wires (under nodes), each with a midpoint handle to remove it.
        let mut wire_to_remove: Option<usize> = None;
        for (i, c) in self.graph.connections.clone().iter().enumerate() {
            let (Some(&(fp, ..)), Some(&(tp, ..))) = (layout.get(&c.from), layout.get(&c.to)) else {
                continue;
            };
            let a = fp + Vec2::new(ns.x, ns.y * 0.5);
            let b = tp + Vec2::new(0.0, ns.y * 0.5);
            let dx = ((b.x - a.x).abs() * 0.5).clamp(40.0, 160.0);
            let mid = cubic(a, Pos2::new(a.x + dx, a.y), Pos2::new(b.x - dx, b.y), b, 0.5);
            let handle = Rect::from_center_size(mid, Vec2::splat((18.0 * zoom).max(14.0)));
            let resp = ui
                .interact(handle, egui::Id::new(("fmt_wire", i)), Sense::click())
                .on_hover_text("Remove this connection");
            let hovered = resp.hovered();
            wire(&painter, a, b, if hovered { theme::EMBER } else { theme::CYAN.gamma_multiply(0.85) });
            if hovered {
                painter.circle_filled(mid, 8.0 * zoom.max(0.7), theme::BG);
                painter.text(mid, Align2::CENTER_CENTER, "x", FontId::proportional(14.0 * zoom.max(0.7)), theme::EMBER);
            } else {
                painter.circle_filled(mid, 2.5 * zoom, theme::CYAN.gamma_multiply(0.5));
            }
            if resp.clicked() {
                wire_to_remove = Some(i);
            }
        }
        if let Some(i) = wire_to_remove {
            if i < self.graph.connections.len() {
                self.graph.connections.remove(i);
            }
        }
        if let Some(fid) = self.dragging_from {
            if let (Some(&(fp, ..)), Some(ptr)) = (layout.get(&fid), ui.input(|i| i.pointer.interact_pos())) {
                wire(&painter, fp + Vec2::new(ns.x, ns.y * 0.5), ptr, theme::EMBER);
            }
        }

        // Where the signal is stereo, for the width of each plugin node.
        let widths = self.graph.widths(|id| self.vst_layouts.get(&id).map(|l| l.stereo_out()));

        // Nodes.
        for id in &ids {
            let id = *id;
            let &(pos, kind, bypass) = layout.get(&id).unwrap();
            let rect = Rect::from_min_size(pos, ns);

            // A plugin node says how wide its signal is, once the plugin has
            // loaded.
            let width_note = match (self.graph.node(id).map(|n| &n.params), self.vst_layouts.get(&id)) {
                (Some(NodeParams::Vst3 { mono, .. }), Some(l)) => {
                    let wide_in = widths.get(&id).is_some_and(|w| w.0);
                    Some(plugin_width_note(*l, *mono, wide_in))
                }
                _ => None,
            };
            let hover = match &width_note {
                Some((_, more)) => format!("{}\n\n{more}", kind_help(kind)),
                None => kind_help(kind).to_string(),
            };
            let resp = ui
                .interact(rect, egui::Id::new(("fmt_node", id)), Sense::click_and_drag())
                .on_hover_text(hover);
            if resp.dragged() {
                if let Some(n) = self.graph.node_mut(id) {
                    let d = resp.drag_delta() / zoom; // screen -> world
                    n.pos[0] += d.x;
                    n.pos[1] += d.y;
                }
            }
            if resp.clicked() || resp.drag_started() {
                self.selected = Some(id);
            }
            resp.context_menu(|ui| self.node_menu(ui, id, kind, bypass));

            let selected = self.selected == Some(id);
            let accent = node_accent(kind);
            hw::module_box(&painter, rect, zoom, accent, selected, resp.hovered(), bypass);

            let title_col = if bypass { theme::MUTED } else { theme::TEXT };
            let label = labels.get(&id).cloned().unwrap_or_else(|| kind.label().to_string());
            hw::silk_text(&painter, rect.min + Vec2::new(13.0 * zoom, 16.0 * zoom), Align2::LEFT_TOP, &label, 15.0 * zoom, title_col);
            let sub = if bypass {
                Some(("bypassed".to_string(), theme::EMBER))
            } else if kind == NodeKind::Vst3 {
                Some((width_note.as_ref().map_or("vst3", |(short, _)| *short).to_string(), theme::EMBER))
            } else if let Some(NodeParams::Pan { pan }) = self.graph.node(id).map(|n| &n.params) {
                Some((pan_readout(*pan), theme::MUTED))
            } else {
                None
            };
            if let Some((s, c)) = sub {
                painter.text(rect.min + Vec2::new(13.0 * zoom, 40.0 * zoom), Align2::LEFT_TOP, s, FontId::proportional(10.0 * zoom), c);
            }

            let hit = Vec2::splat(18.0 * zoom);
            if kind != NodeKind::Input {
                let p = rect.left_center();
                hw::jack(&painter, p, zoom, theme::EMBER);
                // A click on a jack that has wires removes them. The hover
                // text says so; Ctrl+Z puts them back.
                if self.graph.connections.iter().any(|c| c.to == id)
                    && ui
                        .interact(Rect::from_center_size(p, hit), egui::Id::new(("fmt_in", id)), Sense::click())
                        .on_hover_text("Click to remove the wires into this node")
                        .clicked()
                {
                    self.graph.disconnect_into(id);
                }
            }
            if kind != NodeKind::Output {
                let p = rect.right_center();
                hw::jack(&painter, p, zoom, theme::CYAN);
                if ui.interact(Rect::from_center_size(p, hit), egui::Id::new(("fmt_out", id)), Sense::drag()).drag_started() {
                    self.dragging_from = Some(id);
                }
            }
        }

        // Finalize a connection on pointer release.
        if self.dragging_from.is_some() && ui.input(|i| i.pointer.any_released()) {
            let from = self.dragging_from.take().unwrap();
            if let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) {
                let target = layout
                    .iter()
                    .filter(|(_, (_, kind, _))| *kind != NodeKind::Input)
                    .find(|(_, (pos, ..))| {
                        Rect::from_center_size(Rect::from_min_size(*pos, ns).left_center(), Vec2::splat(20.0 * zoom)).contains(ptr)
                    })
                    .map(|(id, _)| *id);
                if let Some(to) = target {
                    self.graph.connect(from, to);
                }
            }
        }
    }

    /// Where a new node goes: the middle of the part of the canvas that is in
    /// view, moved down and right until it is not on top of another node.
    fn new_node_pos(&self) -> [f32; 2] {
        let centre = (self.canvas_size * 0.5 - self.pan) / self.zoom - NODE_SIZE * 0.5;
        self.free_spot([centre.x, centre.y])
    }

    /// The first spot from `start`, down and to the right, that is not on top
    /// of another node.
    fn free_spot(&self, start: [f32; 2]) -> [f32; 2] {
        let mut pos = start;
        // Each try is one row lower and a little to the right, so a run of
        // new nodes makes a column in which each title can be read.
        for _ in 0..40 {
            let taken = self
                .graph
                .nodes
                .iter()
                .any(|n| (n.pos[0] - pos[0]).abs() < NODE_SIZE.x && (n.pos[1] - pos[1]).abs() < NODE_SIZE.y);
            if !taken {
                break;
            }
            pos[0] += 24.0;
            pos[1] += NODE_SIZE.y + 12.0;
        }
        pos
    }

    /// Remove a node. The input and the output stay.
    fn delete_node(&mut self, id: NodeId) {
        let fixed = self.graph.node(id).is_none_or(|n| matches!(n.params.kind(), NodeKind::Input | NodeKind::Output));
        if !fixed {
            self.graph.remove_node(id);
            self.selected = None;
        }
    }

    /// Make one graph edit its own undo step, apart from the edits before it.
    fn graph_step(&mut self, edit: impl FnOnce(&mut Self)) {
        self.commit_edit_if_pending();
        edit(self);
        self.commit_edit_if_pending();
    }

    /// Add a copy of a node and select it. A plugin node first gets the
    /// current state of its plugin, so the copy starts with the same settings.
    fn duplicate_node(&mut self, id: NodeId) {
        if self.graph.kind_of(id) == Some(NodeKind::Vst3) {
            self.capture_vst_states(false);
        }
        // Clear of the other nodes, found before the copy is there.
        let pos = self.graph.node(id).map(|n| self.free_spot([n.pos[0] + 30.0, n.pos[1] + 30.0]));
        match self.graph.duplicate_node(id) {
            Some(copy) => {
                if let (Some(pos), Some(n)) = (pos, self.graph.node_mut(copy)) {
                    n.pos = pos;
                }
                self.selected = Some(copy);
            }
            None if self.graph.nodes.len() >= formant_core::graph::MAX_NODES => {
                self.status = "the graph is full".into();
            }
            None => {}
        }
    }

    /// Add a node of `kind` on the wires that leave `id`, and select it.
    fn insert_node_after(&mut self, id: NodeId, kind: NodeKind) {
        let Some(n) = self.graph.node(id) else { return };
        let pos = self.free_spot([n.pos[0] + 40.0, n.pos[1] + NODE_SIZE.y + 24.0]);
        match self.graph.insert_after(id, kind.default_params(), pos) {
            Some(new) => self.selected = Some(new),
            None => self.status = "cannot add a node there".into(),
        }
    }

    /// The right-click menu of a node. Each entry is one undo step.
    fn node_menu(&mut self, ui: &mut egui::Ui, id: NodeId, kind: NodeKind, bypass: bool) {
        self.selected = Some(id);
        let fixed = matches!(kind, NodeKind::Input | NodeKind::Output);
        let is_output = kind == NodeKind::Output;
        let solo = self.graph.node(id).is_some_and(|n| n.solo);
        let has_in = self.graph.connections.iter().any(|c| c.to == id);
        let has_out = self.graph.connections.iter().any(|c| c.from == id);

        if ui.button(if bypass { "Enable" } else { "Bypass" }).clicked() {
            self.graph_step(|app| {
                if let Some(n) = app.graph.node_mut(id) {
                    n.bypass = !bypass;
                }
            });
            ui.close();
        }
        if !is_output
            && ui
                .button(if solo { "Unsolo" } else { "Solo" })
                .on_hover_text("Hear only this node's output, to audition it in isolation.")
                .clicked()
        {
            self.graph_step(|app| app.graph.set_solo(id, !solo));
            ui.close();
        }
        if kind == NodeKind::Vst3 && self.editors.contains_key(&id) && ui.button("Open plugin editor").clicked() {
            if let Some(ed) = self.editors.get_mut(&id) {
                if let Err(e) = ed.open() {
                    self.status = format!("editor: {e}");
                }
            }
            ui.close();
        }

        if !is_output {
            ui.separator();
            if !fixed && ui.button("Duplicate").on_hover_text("Add a copy of this node with the same settings (Ctrl+D).").clicked() {
                self.graph_step(|app| app.duplicate_node(id));
                ui.close();
            }
            ui.menu_button("Insert after", |ui| {
                for k in NodeKind::EFFECTS {
                    if ui.button(k.label()).on_hover_text(kind_help(k)).clicked() {
                        self.graph_step(|app| app.insert_node_after(id, k));
                        ui.close();
                    }
                }
            });
            if ui
                .button("Split L / R after this node")
                .on_hover_text(
                    "Optional. Send the left and the right side of the signal down two separate branches, \
                     so each side can have its own effects. This adds Take L and Take R, a Pan for each side \
                     and a Mix that puts them back together. With nothing added between them, the sound does \
                     not change. A normal chain does not need this.",
                )
                .clicked()
            {
                self.graph_step(|app| {
                    if app.graph.split_lr_after(id).is_none() {
                        app.status = "the graph is full".into();
                    }
                });
                ui.close();
            }
        }

        if has_in || has_out {
            ui.separator();
            if has_in && ui.button("Remove input wires").clicked() {
                self.graph_step(|app| app.graph.disconnect_into(id));
                ui.close();
            }
            if has_out && ui.button("Remove output wires").clicked() {
                self.graph_step(|app| app.graph.disconnect_from(id));
                ui.close();
            }
        }

        if !fixed {
            ui.separator();
            if ui
                .button("Delete, keep the chain connected")
                .on_hover_text("Remove this node and wire the nodes before it to the nodes after it.")
                .clicked()
            {
                self.graph_step(|app| {
                    if app.graph.remove_node_joined(id) {
                        app.selected = None;
                    } else {
                        app.status = "too many wires to join".into();
                    }
                });
                ui.close();
            }
            if ui.button(RichText::new("Delete node").color(theme::EMBER)).clicked() {
                self.graph_step(|app| app.delete_node(id));
                ui.close();
            }
        }
    }

    fn draw_inspector(&mut self, ui: &mut egui::Ui) {
        theme::card(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width()); // all cards as wide as the panel
            ui.label(RichText::new("ADD NODE").color(theme::CYAN).strong());
            ui.horizontal_wrapped(|ui| {
                for kind in NodeKind::EFFECTS {
                    if ui.button(kind.label()).on_hover_text(kind_help(kind)).clicked() {
                        let pos = self.new_node_pos();
                        let id = self.graph.add_node(kind.default_params(), pos);
                        self.selected = Some(id);
                    }
                }
            });
            ui.horizontal(|ui| {
                let can_undo = !self.undo_stack.is_empty() || self.graph != self.undo_baseline;
                let can_redo = !self.redo_stack.is_empty();
                if ui.add_enabled(can_undo, egui::Button::new("Undo")).on_hover_text("Undo the last edit (Ctrl+Z).").clicked() {
                    self.undo();
                }
                if ui.add_enabled(can_redo, egui::Button::new("Redo")).on_hover_text("Redo (Ctrl+Y).").clicked() {
                    self.redo();
                }
            });
            if ui.button("Reset to default chain").clicked() {
                self.unload_vsts();
self.graph = Graph::default_chain();
                self.selected = None;
                self.pan = Vec2::ZERO;
                self.zoom = 1.0;
            }
        });

        ui.add_space(8.0);
        theme::card(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width()); // all cards as wide as the panel
            ui.horizontal(|ui| {
                ui.label(RichText::new("VST3 PLUGINS").color(theme::CYAN).strong());
                // The scan loads plugins to read their names, which can take many
                // seconds, so it runs on its own thread.
                let scanning = self.plugin_scan.is_some();
                if ui.add_enabled(!scanning, egui::Button::new(if scanning { "Scanning..." } else { "Scan" })).clicked() {
                    self.plugin_scan = Some(start_plugin_scan());
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Tempo").small());
                let range = formant_core::config::PLUGIN_TEMPO_RANGE_BPM;
                let tempo = egui::DragValue::new(&mut self.config.plugin_tempo_bpm)
                    .range(range)
                    .speed(0.5)
                    .fixed_decimals(1)
                    .suffix(" BPM");
                let response = ui.add(tempo).on_hover_text(
                    "The host tempo that plugins follow. Delays, LFOs and other effects that sync to the host \
                     tempo use it. Plugins that do not sync to the tempo ignore it.",
                );
                // The plugins follow the drag at once. The file is written
                // one time, when the drag or the typing ends.
                if response.changed() {
                    self.config.set_plugin_tempo(self.config.plugin_tempo_bpm);
                    self.engine.set_plugin_tempo(self.config.plugin_tempo());
                }
                if response.drag_stopped() || response.lost_focus() {
                    let _ = self.config.save();
                }
            });
            if let Some(result) = self.plugin_scan.as_ref().map(|rx| rx.try_recv()) {
                match result {
                    Ok(plugins) => {
                        self.plugins = plugins;
                        self.status = format!("found {} plugins", self.plugins.len());
                        self.plugin_scan = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.status = "the plugin scan stopped with an error".into();
                        self.plugin_scan = None;
                    }
                }
            }
            if self.plugin_scan.is_some() {
                ui.label(RichText::new("looking for plugins. The first scan can take a while.").color(theme::MUTED).small());
            } else if self.plugins.is_empty() {
                ui.label(RichText::new("press Scan to list installed plugins").color(theme::MUTED).small());
            }
            // One file can hold hundreds of plugins, so the list has a filter.
            if self.plugins.len() > 8 {
                ui.add(egui::TextEdit::singleline(&mut self.plugin_filter).hint_text("filter by name or vendor").desired_width(f32::INFINITY));
            }
            let filter = self.plugin_filter.trim().to_lowercase();
            let effects: Vec<(String, String, String, String)> = self
                .plugins
                .iter()
                .filter(|p| p.is_effect())
                .filter(|p| filter.is_empty() || p.name.to_lowercase().contains(&filter) || p.vendor.to_lowercase().contains(&filter))
                .map(|p| (p.name.clone(), p.vendor.clone(), p.binary.to_string_lossy().into_owned(), p.cid_hex.clone()))
                .collect();
            if effects.is_empty() && !self.plugins.is_empty() {
                ui.label(RichText::new("no plugin matches").color(theme::MUTED).small());
            }
            egui::ScrollArea::vertical().max_height(200.0).auto_shrink([false, true]).show(ui, |ui| {
                for (name, vendor, binary, class) in &effects {
                    ui.horizontal(|ui| {
                        if ui.button("+").clicked() {
                            let pos = self.new_node_pos();
                            let id = self.graph.add_node(
                                NodeParams::Vst3 {
                                    binary: binary.clone(),
                                    class: class.clone(),
                                    name: name.clone(),
                                    params: Vec::new(),
                                    state: Default::default(),
                                    mono: false,
                                },
                                pos,
                            );
                            self.selected = Some(id);
                        }
                        ui.add(egui::Label::new(RichText::new(name).small()).truncate()).on_hover_text(format!("{name}\n{vendor}"));
                    });
                }
            });
        });

        ui.add_space(8.0);
        theme::card(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width()); // all cards as wide as the panel
            ui.label(RichText::new("INSPECTOR").color(theme::CYAN).strong());
            let Some(id) = self.selected else {
                ui.label(RichText::new("select a node").color(theme::MUTED).small());
                return;
            };
            let Some(node) = self.graph.node(id).cloned() else {
                self.selected = None;
                return;
            };

            ui.label(RichText::new(node_label(&node.params)).color(theme::EMBER));
            let mut params = node.params;
            let mut on = !node.bypass;
            let mut solo_clicked = false;
            ui.horizontal(|ui| {
                ui.checkbox(&mut on, "enabled");
                if ui
                    .selectable_label(node.solo, RichText::new("solo").color(if node.solo { theme::EMBER } else { theme::MUTED }))
                    .on_hover_text("Hear only this node's output, to audition it in isolation.")
                    .clicked()
                {
                    solo_clicked = true;
                }
            });

            let accent = node_accent(params.kind());
            if crate::controls::draw(ui, &mut params, accent).is_none() {
            match &mut params {
                NodeParams::Vst3 { name, params: stored, mono, .. } => {
                    ui.label(RichText::new(name.as_str()).color(theme::MUTED));
                    // Nothing about the width until the plugin has loaded.
                    if let Some(layout) = self.vst_layouts.get(&id) {
                        let extra = layout.input_buses + layout.output_buses - 2;
                        let more = if extra > 0 {
                            format!(
                                "The plugin also has {extra} other bus(es), for example a side-chain input. \
                                 They stay off."
                            )
                        } else {
                            "The plugin has no other buses.".to_string()
                        };
                        ui.label(RichText::new(layout.describe()).small())
                            .on_hover_text(format!("The channels the plugin agreed to use. {more}"));
                        if layout.stereo_out() {
                            ui.checkbox(mono, "Mix output to mono").on_hover_text(
                                "Mix the left and right output of this plugin into one signal. \
                                 The effects after it then run one time, not one time for each side, \
                                 so they use less CPU. You lose the stereo width of this plugin.",
                            );
                        }
                    }
                    if self.editors.contains_key(&id)
                        && ui.button(RichText::new("Open plugin editor").color(theme::CYAN)).on_hover_text("Open the plugin's own window with all its native controls.").clicked()
                    {
                        if let Some(ed) = self.editors.get_mut(&id) {
                            if let Err(e) = ed.open() {
                                self.status = format!("editor: {e}");
                            }
                        }
                    }
                    match self.node_params.get_mut(&id) {
                        Some(plist) if !plist.is_empty() => {
                            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                for p in plist.iter_mut() {
                                    // The name has its own line and is cut to
                                    // the panel's width, so a long name does
                                    // not make the panel wider.
                                    ui.add(egui::Label::new(RichText::new(&p.name).small()).truncate());
                                    ui.horizontal(|ui| {
                                        let resp = ui.add(egui::Slider::new(&mut p.value, 0.0..=1.0).show_value(false));
                                        if resp.changed() {
                                            let v = p.value as f64;
                                            self.engine.set_effect_param(id, p.id, v);
                                            if let Some(ed) = self.editors.get(&id) {
                                                ed.set_param(p.id, v);
                                            }
                                            upsert_param(stored, p.id, v);
                                        }
                                        // The plugin's own formatted value (e.g. "-3 dB").
                                        let plain = self
                                            .editors
                                            .get(&id)
                                            .map(|ed| ed.param_string(p.id, p.value as f64))
                                            .unwrap_or_default();
                                        if !plain.is_empty() {
                                            ui.label(RichText::new(plain).color(theme::EMBER).small());
                                        }
                                    });
                                }
                            });
                        }
                        Some(_) => {
                            ui.label(RichText::new("no editable parameters").color(theme::MUTED).small());
                        }
                        None => {
                            ui.label(RichText::new("loading...").color(theme::MUTED).small());
                        }
                    }
                }
                    NodeParams::Denoise | NodeParams::Input | NodeParams::Output => {
                        ui.label(RichText::new("no parameters").color(theme::MUTED).small());
                    }
                    _ => {}
                }
            }
            if let NodeParams::Pan { pan } = &params {
                ui.label(RichText::new(pan_readout(*pan)).color(theme::EMBER));
            }

            let kind = params.kind();
            if let Some(n) = self.graph.node_mut(id) {
                n.params = params;
                n.bypass = !on;
            }
            if solo_clicked {
                self.graph.set_solo(id, !node.solo);
            }

            if !matches!(kind, NodeKind::Input | NodeKind::Output) {
                ui.add_space(6.0);
                if ui.button(RichText::new("Delete node").color(theme::EMBER)).on_hover_text("Remove this node (Delete).").clicked() {
                    self.delete_node(id);
                }
            }
        });

        if !self.status.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(&self.status).color(theme::MUTED).small());
        }
    }

    fn tab_setup(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            // -- Presets --------------------------------------------------
            hw::rack_panel(ui, "PRESETS", theme::EMBER, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Refresh").clicked() {
                        self.presets = Preset::load_all();
                    }
                    if ui.button("Import...").on_hover_text("Load a .ron preset file from anywhere into your library.").clicked() {
                        self.import_preset();
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("save current as..."));
                    if ui.button("Save").clicked() && !self.new_preset_name.trim().is_empty() {
                        self.capture_vst_states(false);
let preset = Preset::new(self.new_preset_name.trim(), self.graph.clone());
                        self.status = match preset.save() {
                            Ok(_) => format!("saved '{}'", preset.name),
                            Err(e) => format!("save failed: {e}"),
                        };
                        self.new_preset_name.clear();
                        self.presets = Preset::load_all();
                    }
                });
                if self.presets.is_empty() {
                    ui.label(RichText::new("no presets yet").color(theme::MUTED).small());
                }
                let mut to_delete: Option<usize> = None;
                let mut to_export: Option<usize> = None;
                for (i, preset) in self.presets.clone().into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(&preset.name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Delete").clicked() {
                                let _ = preset.delete();
                                to_delete = Some(i);
                            }
                            if ui.button("Export...").on_hover_text("Save this preset to a .ron file to share or back up.").clicked() {
                                to_export = Some(i);
                            }
                            if ui.button("Load").clicked() {
                                self.unload_vsts();
self.graph = preset.graph.clone();
                                self.selected = None;
                                self.status = format!("loaded '{}'", preset.name);
                            }
                        });
                    });
                }
                if let Some(i) = to_export {
                    let p = self.presets[i].clone();
                    self.export_preset(&p);
                }
                if let Some(i) = to_delete {
                    self.presets.remove(i);
                }
            });

            ui.add_space(14.0);
            hw::rack_panel(ui, "DEVICES", theme::CYAN, |ui| {
                self.virtual_cable_notice(ui);
                ui.label(RichText::new(format!("mic now: {}", self.engine.mic_name)).color(theme::MUTED).small());

                // Clone the device lists so the dropdown closures don't fight the
                // borrow checker over self.
                let caps = self.capture_devices.clone();
                let rends = self.render_devices.clone();

                ui.horizontal(|ui| {
                    ui.label("mic");
                    let cur = self.config.devices.mic.clone();
                    egui::ComboBox::from_id_salt("mic-select")
                        .selected_text(if cur.is_empty() { "(choose a microphone)".into() } else { cur })
                        .width(360.0)
                        .show_ui(ui, |ui| {
                            for d in &caps {
                                ui.selectable_value(&mut self.config.devices.mic, d.clone(), d);
                            }
                        });
                });

                let mut remove: Option<usize> = None;
                for i in 0..self.config.devices.outputs.len() {
                    ui.horizontal(|ui| {
                        ui.label("out");
                        let cur = self.config.devices.outputs[i].clone();
                        egui::ComboBox::from_id_salt(("out-select", i))
                            .selected_text(if cur.is_empty() { "(choose an output)".into() } else { cur })
                            .width(360.0)
                            .show_ui(ui, |ui| {
                                for d in &rends {
                                    ui.selectable_value(&mut self.config.devices.outputs[i], d.clone(), d);
                                }
                            });
                        if ui.button("×").on_hover_text("Remove this output").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    self.config.devices.outputs.remove(i);
                }

                ui.horizontal(|ui| {
                    if ui.button("+ output").on_hover_text("Add another device to send the processed signal to.").clicked() {
                        self.config.devices.outputs.push(String::new());
                    }
                    if ui.button("Apply & restart").on_hover_text("Switch to the selected devices.").clicked() {
                        self.restart_engine();
                    }
                    if ui.button("Rescan").on_hover_text("Re-list the audio devices.").clicked() {
                        self.refresh_devices();
                    }
                });

                ui.collapsing("Advanced (match by name)", |ui| {
                    ui.label(
                        RichText::new("Formant matches devices by case-insensitive substring, so a partial name like \"CABLE Input\" keeps working even if the full name changes.")
                            .color(theme::MUTED)
                            .small(),
                    );
                    ui.horizontal(|ui| {
                        ui.label("mic");
                        ui.add(egui::TextEdit::singleline(&mut self.config.devices.mic));
                    });
                    for i in 0..self.config.devices.outputs.len() {
                        ui.horizontal(|ui| {
                            ui.label("out");
                            ui.add(egui::TextEdit::singleline(&mut self.config.devices.outputs[i]));
                        });
                    }
                });
            });

            ui.add_space(14.0);
            hw::rack_panel(ui, "HOTKEYS", theme::CYAN, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Reset defaults").clicked() {
                        let d = formant_core::Bindings::default();
                        self.engine.bindings.set(Action::Ptt, d.ptt);
                        self.engine.bindings.set(Action::ToggleMute, d.toggle_mute);
                        self.engine.bindings.set(Action::Bypass, d.bypass);
                        self.engine.bindings.set(Action::CycleMode, d.cycle_mode);
                        self.save_config();
                    }
                });
                if !hotkeys::available() {
                    ui.label(
                        RichText::new("Hotkeys are off: Formant cannot read the keyboard. Add your user to the \"input\" group, then log out and in again.")
                            .color(theme::EMBER)
                            .small(),
                    );
                }
                for action in Action::ALL {
                    ui.horizontal(|ui| {
                        ui.add_sized([150.0, 18.0], egui::Label::new(action.label()));
                        if self.rebinding == Some(action) {
                            ui.colored_label(theme::EMBER, "press a key...  (Esc cancels)");
                        } else {
                            let name = self.engine.bindings.get(action).map(hotkeys::key_name).unwrap_or_else(|| "-".into());
                            hw::readout(ui, &name, 110.0);
                        }
                        if ui.button("Rebind").clicked() {
                            self.rebinding = Some(action);
                        }
                        if ui.button("Clear").clicked() {
                            self.engine.bindings.set(action, None);
                            self.save_config();
                        }
                    });
                }
            });

            ui.add_space(14.0);
            hw::rack_panel(ui, "REMOTE CONTROL", theme::CYAN, |ui| self.remote_control_panel(ui));

            ui.add_space(14.0);
            hw::rack_panel(ui, "STARTUP", theme::CYAN, |ui| {
                let mut autostart = self.autostart_on;
                if ui
                    .checkbox(
                        &mut autostart,
                        if cfg!(windows) { "Start Formant when Windows starts" } else { "Start Formant when you log in" },
                    )
                    .on_hover_text("Launch Formant automatically at login, so your processed mic is always ready.")
                    .changed()
                {
                    self.status = match crate::platform::set_autostart(autostart) {
                        Ok(_) if autostart => "autostart enabled".into(),
                        Ok(_) => "autostart disabled".into(),
                        Err(e) => format!("autostart failed: {e}"),
                    };
                    self.autostart_on = crate::platform::autostart_enabled();
                }
                ui.label(
                    RichText::new("Closing the window hides Formant to the system tray; use the tray icon (or Quit) to bring it back.")
                        .color(theme::MUTED)
                        .small(),
                );
            });

            ui.add_space(14.0);
            hw::rack_panel(ui, "ABOUT", theme::CYAN, |ui| {
                ui.horizontal(|ui| {
                    hw::silk_label(ui, "VERSION", 10.5);
                    hw::readout(ui, env!("CARGO_PKG_VERSION"), 70.0);
                });
                ui.horizontal(|ui| {
                    if ui.button("Check for updates").on_hover_text("Opens the Releases page in your browser. Formant never checks on its own.").clicked() {
                        crate::platform::open_url("https://github.com/ABowlOfEleven/Formant/releases");
                    }
                    if ui.button("View on GitHub").clicked() {
                        crate::platform::open_url("https://github.com/ABowlOfEleven/Formant");
                    }
                });
            });

            if !self.status.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&self.status).color(theme::MUTED).small());
            }
        });
    }
}

/// A segmented LED-style level meter (cyan at low, ember toward the top).
/// A pill-style tab button with a clear active state + accent underline.
/// Where the plugin scan keeps what it learned from loading plugins.
fn plugin_scan_cache() -> Option<std::path::PathBuf> {
    formant_core::paths::data_dir().map(|dir| dir.join("vst3-scan-cache.tsv"))
}

/// Scan for plugins on a new thread. The list arrives on the receiver.
fn start_plugin_scan() -> std::sync::mpsc::Receiver<Vec<formant_vst3::Plugin>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(formant_vst3::scan_cached(plugin_scan_cache().as_deref()));
    });
    rx
}

fn tab_button(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(94.0, 30.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, format!("{label} tab")));
    // egui has no tab widget type, so it reports a toggle button ("Mixer tab,
    // off"). Re-role it as a tab with a selected state: screen readers then say
    // "tab, selected", and selecting it (UIA SelectionItem) sends a click.
    ui.ctx().accesskit_node_builder(resp.id, |node| {
        node.set_role(egui::accesskit::Role::Tab);
        node.clear_toggled();
        node.set_selected(active);
    });
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(8),
            Stroke::new(2.0, Color32::from_rgb(120, 230, 255)),
            egui::StrokeKind::Outside,
        );
    }
    let painter = ui.painter();
    let r = CornerRadius::same(7);
    if active {
        painter.rect_filled(rect, r, theme::lerp(theme::PANEL, theme::CYAN, 0.16));
    } else if resp.hovered() {
        painter.rect_filled(rect, r, theme::CARD);
    }
    let col = if active {
        theme::CYAN
    } else if resp.hovered() {
        theme::TEXT
    } else {
        theme::MUTED
    };
    painter.text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(14.5), col);
    if active {
        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 16.0, rect.bottom() - 3.0),
            Vec2::new(rect.width() - 32.0, 2.5),
        );
        painter.rect_filled(bar, CornerRadius::same(2), theme::CYAN);
    }
    resp.clicked()
}

/// The dark rack the panels sit in.
fn paint_backdrop(ui: &egui::Ui) {
    hw::rack_backdrop(ui.painter(), ui.max_rect());
}

/// Spectrum bars for the master screen, low frequencies on the left. Lit bars
/// glow; the unlit part of each column shows as a faint grid, like a real
/// segment display.
fn paint_spectrum(p: &egui::Painter, rect: Rect, bands: &[f32]) {
    let n = bands.len().max(1);
    let gap = 2.0;
    let bw = ((rect.width() - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
    let top = rect.top() + 44.0; // leave room for the readouts
    let height = (rect.bottom() - top).max(10.0);
    for (i, &v) in bands.iter().enumerate() {
        let v = v.clamp(0.0, 1.0);
        let x = rect.left() + i as f32 * (bw + gap);
        let col = theme::lerp(theme::CYAN, theme::EMBER, v);
        let column = Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + bw, rect.bottom()));
        p.rect_filled(column, CornerRadius::same(1), theme::lerp(Color32::from_rgb(7, 10, 12), theme::CYAN, 0.05));
        let h = v * height;
        if h > 0.5 {
            let bar = Rect::from_min_max(Pos2::new(x, rect.bottom() - h), Pos2::new(x + bw, rect.bottom()));
            p.rect_filled(bar.expand(1.0), CornerRadius::same(1), col.gamma_multiply(0.2));
            p.rect_filled(bar, CornerRadius::same(1), col);
        }
    }
}

/// Plain-language explanation of what each node does (hover tooltip).
fn kind_help(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Input => "Your microphone - the start of the chain.",
        NodeKind::Output => "The processed signal sent to your monitor and the virtual mic apps use.",
        NodeKind::HighPass => "Removes low-frequency rumble (handling noise, thumps, AC hum) below the cutoff. Almost always worth having first.",
        NodeKind::Denoise => "AI noise reduction (RNNoise): removes steady background noise - fans, hiss, room tone - while keeping your voice.",
        NodeKind::Gate => "Silences the mic when you're not talking, so background noise doesn't leak through between words.",
        NodeKind::DeEsser => "Tames harsh 'sss' and 'shh' sounds (sibilance) without dulling the rest of your voice.",
        NodeKind::Compressor => "Evens out your volume - brings quiet parts up and loud parts down - for a steadier, fuller, more 'pro' sound.",
        NodeKind::Eq => "Tone control: boost or cut lows, mids, and highs to shape your voice.",
        NodeKind::Saturator => "Adds warmth and subtle harmonics like analog gear - gentle at low drive, gritty at high.",
        NodeKind::PitchShift => "High-quality pitch and formant shifting. Move your pitch up or down, or change the apparent size of your voice (formant) on its own. Preserve formants keeps it natural (no chipmunk). This is the one to use for musical or natural shifts.",
        NodeKind::Pitch => "Warp: the original, lo-fi phase-vocoder shifter. Grainier and more 'effected' than the Pitch node, which makes it fun for robotic, alien, and glitchy character voices.",
        NodeKind::Autotune => "Real-time pitch correction: detects the note you're singing and pulls it to the nearest note in a key/scale. Set the key and scale, then dial strength (how hard) and speed (fast for the robotic effect, slow for natural).",
        NodeKind::Reverb => "Adds the sense of a room or space around your voice. Subtle amounts add depth; large amounts sound cavernous.",
        NodeKind::Delay => "An echo. Short times thicken, longer times repeat. Feedback controls how many repeats.",
        NodeKind::Chorus => "Thickens and widens your voice by mixing in a slightly detuned, wobbling copy.",
        NodeKind::Limiter => "A safety ceiling: stops the output from ever getting too loud or clipping. Good as the last node.",
        NodeKind::Gain => "Simple volume trim - boost or cut the level at this point in the chain.",
        NodeKind::Makeup => "Final output volume - bring the processed signal back up to the level you want.",
        NodeKind::Mix => "Combines multiple wires into one by summing them. Wire several branches in for parallel chains: parallel compression, blend-in saturation, or dry/wet (control each branch's level with a Gain before it).",
        NodeKind::Vst3 => "A third-party VST3 plugin added to your chain. Open its editor for its own controls.",
        NodeKind::StereoReverb => "A reverb with a different tail on the left and the right, so the space sounds wide around your voice. Put it near the end of the chain: the effects after it run one time for each side.",
        NodeKind::StereoChorus => "A chorus that wobbles out of step on the left and the right, so your voice spreads across both sides. Put it near the end of the chain: the effects after it run one time for each side.",
        NodeKind::TakeSide => "Keeps the left or the right side of the signal and sends it to both sides. The signal after it is mono. Use it to give each side its own effects: right-click a node and pick Split L / R.",
        NodeKind::Pan => "Moves the signal to the left or the right. In the centre it changes nothing. Fully left makes the right side silent, fully right makes the left side silent.",
    }
}

/// Plain-language explanation of each mute mode (hover tooltip).
/// The short width text under a plugin node's title, and a longer
/// explanation for its hover text.
fn plugin_width_note(layout: formant_vst3::Layout, mono: bool, wide_in: bool) -> (&'static str, String) {
    if layout.stereo_out() && mono {
        return (
            "vst3 mono (mixed)",
            "Stereo plugin, output mixed to mono (see the Inspector). The effects after it run one time.".into(),
        );
    }
    if !layout.stereo_in() && wide_in {
        let short = if layout.stereo_out() { "vst3 stereo, L+R mixed in" } else { "vst3 mono, L+R mixed" };
        return (
            short,
            format!(
                "{}. The signal before this plugin is stereo, but the plugin has a mono input, \
                 so the left and right sides are mixed into one before the plugin gets them.",
                layout.describe()
            ),
        );
    }
    if layout.stereo_out() {
        ("vst3 stereo", format!("{}. The effects after it work on both sides.", layout.describe()))
    } else {
        ("vst3 mono", format!("{}. Its output goes to both sides.", layout.describe()))
    }
}

fn mode_help(mode: MuteMode) -> &'static str {
    match mode {
        MuteMode::Vad => "Open the mic automatically when you talk, using AI voice detection. Hands-free.",
        MuteMode::PushToTalk => "Mic is open only while you hold the push-to-talk key (set it in Setup → Hotkeys).",
        MuteMode::Toggle => "Press the toggle key to mute/unmute (set it in Setup → Hotkeys).",
        MuteMode::AlwaysOpen => "Mic is always open - no gating at all.",
    }
}

/// Accent color for a node by kind.
fn node_accent(kind: NodeKind) -> Color32 {
    match kind {
        NodeKind::Input | NodeKind::Output => theme::MUTED,
        NodeKind::Vst3 => theme::EMBER,
        NodeKind::Mix | NodeKind::TakeSide | NodeKind::Pan => theme::GOOD,
        _ => theme::CYAN,
    }
}

/// Insert or update a persisted (param id, value) in a VST node's list.
fn upsert_param(stored: &mut Vec<(u32, f64)>, id: u32, value: f64) {
    if let Some(entry) = stored.iter_mut().find(|(pid, _)| *pid == id) {
        entry.1 = value;
    } else {
        stored.push((id, value));
    }
}

/// Display label for a node - the plugin name for VST nodes, else the kind.
fn node_label(params: &NodeParams) -> String {
    match params {
        NodeParams::Vst3 { name, .. } => name.clone(),
        NodeParams::TakeSide { side: formant_core::graph::Side::Left } => "Take L".into(),
        NodeParams::TakeSide { side: formant_core::graph::Side::Right } => "Take R".into(),
        other => other.kind().label().to_string(),
    }
}

/// Where a Pan node puts the signal, in words.
fn pan_readout(pan: f32) -> String {
    if pan.abs() < 0.005 {
        "centre".into()
    } else if pan < 0.0 {
        format!("L {:.0}%", -pan * 100.0)
    } else {
        format!("R {:.0}%", pan * 100.0)
    }
}

/// Draw a connection wire as a smooth horizontal cubic bezier.
fn wire(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let dx = ((to.x - from.x).abs() * 0.5).clamp(40.0, 160.0);
    let c1 = Pos2::new(from.x + dx, from.y);
    let c2 = Pos2::new(to.x - dx, to.y);
    let stroke = Stroke::new(2.5, color);
    let n = 24;
    let mut prev = from;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let pt = cubic(from, c1, c2, to, t);
        painter.line_segment([prev, pt], stroke);
        prev = pt;
    }
}

fn cubic(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Pos2::new(
        a * p0.x + b * p1.x + c * p2.x + d * p3.x,
        a * p0.y + b * p1.y + c * p2.y + d * p3.y,
    )
}
