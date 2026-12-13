//! The frame loop: input, tray, device recovery, tabs, graph push, session
//! save and undo commits. Also the top bar and the tab buttons.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use formant_audio::hotkeys;

use crate::{hw, theme};

use super::{FormantApp, Tab};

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
