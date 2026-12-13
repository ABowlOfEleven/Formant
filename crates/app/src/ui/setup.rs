//! The Setup tab: presets, devices, hotkeys, remote control, startup and
//! about. Also the config and engine restart, the virtual cable check, the
//! first-run welcome, and preset load, import and export.

use eframe::egui::{self, RichText, Vec2};
use formant_audio::devices::{self, Direction};
use formant_audio::{hotkeys, Action};
use formant_core::Preset;

use crate::engine::Engine;
use crate::{hw, theme};

use super::{FormantApp, Tab};

impl FormantApp {
    pub(super) fn save_config(&mut self) {
        self.config.bindings = self.engine.bindings.snapshot();
        match self.config.save() {
            Ok(()) => self.status = "config saved".into(),
            Err(e) => self.status = format!("config save failed: {e}"),
        }
    }

    pub(super) fn restart_engine(&mut self) {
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

    pub(super) fn refresh_devices(&mut self) {
        self.capture_devices = devices::list(Direction::Capture)
            .map(|v| v.into_iter().map(|d| d.name).collect())
            .unwrap_or_default();
        self.render_devices = devices::list(Direction::Render)
            .map(|v| v.into_iter().map(|d| d.name).collect())
            .unwrap_or_default();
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

    pub(super) fn load_preset(&mut self, preset: &Preset) {
        self.unload_vsts();
        self.graph = preset.graph.clone();
        self.selected = None;
        self.status = format!("loaded '{}'", preset.name);
    }

    /// First-run welcome overlay: explain the routing model and point at Setup.
    pub(super) fn welcome_overlay(&mut self, ctx: &egui::Context) {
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

    pub(super) fn tab_setup(&mut self, ui: &mut egui::Ui) {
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
