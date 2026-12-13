//! The Sounds tab: the soundboard, its sounds and their hotkeys.

use eframe::egui::{self, RichText};
use formant_audio::hotkeys;

use crate::{hw, theme};

use super::FormantApp;

impl FormantApp {
    /// Play the soundboard sound at `index`. The file is decoded the first
    /// time and kept in memory after that.
    pub(super) fn play_sound(&mut self, index: usize) {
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
    pub(super) fn sync_sound_hotkeys(&self) {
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

    pub(super) fn tab_sounds(&mut self, ui: &mut egui::Ui) {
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
}
