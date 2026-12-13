//! The side panel of the Nodes tab: add node, VST3 plugins, and the
//! inspector for the selected node.

use eframe::egui::{self, RichText, Vec2};
use formant_core::{Graph, NodeKind, NodeParams};

use crate::theme;

use super::FormantApp;
use super::helpers::{kind_help, node_accent, node_label, pan_readout};
use super::plugins::{start_plugin_scan, upsert_param};

impl FormantApp {
    pub(super) fn draw_inspector(&mut self, ui: &mut egui::Ui) {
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
}
