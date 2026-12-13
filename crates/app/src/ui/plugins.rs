//! Plugin (VST3) glue: load and drop plugin instances so they match the
//! graph, take edits made in plugin windows, save plugin state, and scan
//! for installed plugins.

use std::collections::HashSet;
use std::path::Path;

use formant_core::{NodeId, NodeParams};

use super::{FormantApp, VstParam};

impl FormantApp {
    /// Pull parameter edits made in plugin GUIs and apply them to the processor,
    /// the sliders, and the persisted node state.
    pub(super) fn drain_gui_edits(&mut self) {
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
    pub(super) fn reconcile_vsts(&mut self) {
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
    pub(super) fn unload_vsts(&mut self) {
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
    pub(super) fn capture_vst_states(&mut self, only_open: bool) -> bool {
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
}

/// A segmented LED-style level meter (cyan at low, ember toward the top).
/// A pill-style tab button with a clear active state + accent underline.
/// Where the plugin scan keeps what it learned from loading plugins.
pub(super) fn plugin_scan_cache() -> Option<std::path::PathBuf> {
    formant_core::paths::data_dir().map(|dir| dir.join("vst3-scan-cache.tsv"))
}

/// Scan for plugins on a new thread. The list arrives on the receiver.
pub(super) fn start_plugin_scan() -> std::sync::mpsc::Receiver<Vec<formant_vst3::Plugin>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(formant_vst3::scan_cached(plugin_scan_cache().as_deref()));
    });
    rx
}

/// Insert or update a persisted (param id, value) in a VST node's list.
pub(super) fn upsert_param(stored: &mut Vec<(u32, f64)>, id: u32, value: f64) {
    if let Some(entry) = stored.iter_mut().find(|(pid, _)| *pid == id) {
        entry.1 = value;
    } else {
        stored.push((id, value));
    }
}
