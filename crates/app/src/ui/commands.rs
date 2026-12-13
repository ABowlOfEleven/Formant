//! Remote control: run commands from `formant do` and MIDI, MIDI learn,
//! and the Remote control panel in Setup.

use eframe::egui::{self, RichText};

use crate::{hw, theme};

use super::FormantApp;

impl FormantApp {
    /// Run one remote-control command.
    pub(super) fn apply_command(&mut self, command: formant_core::command::Command) {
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
    pub(super) fn finish_midi_learn(&mut self) {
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
    pub(super) fn remote_control_panel(&mut self, ui: &mut egui::Ui) {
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
}
