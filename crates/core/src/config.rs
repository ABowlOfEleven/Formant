//! Runtime configuration (device selection, persisted as RON).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Device selection by case-insensitive name substring. Resolved to concrete
/// endpoints at startup by `formant-audio`, so the config survives the exact
/// Windows endpoint names changing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)] // tolerate fields added in newer versions
#[derive(Default)]
pub struct DeviceConfig {
    /// Microphone to capture (substring match).
    pub mic: String,
    /// Render outputs to fan the processed signal to (substring matches) -
    /// typically a monitor plus the virtual cable that apps read as their mic.
    pub outputs: Vec<String>,
}


/// What the user hears of their own voice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorConfig {
    /// Send the voice to the user's own headphones. Other apps get it in both
    /// cases.
    pub on: bool,
    /// Headphone level in decibels (0 is unchanged).
    pub level_db: f32,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self { on: true, level_db: 0.0 }
    }
}

/// One soundboard sound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundConfig {
    /// The name on the pad, and the name for `formant do sound NAME`.
    pub name: String,
    /// The audio file. Formant reads it where it is.
    pub path: std::path::PathBuf,
    /// Level of this sound in decibels.
    #[serde(default)]
    pub gain_db: f32,
    /// A global hotkey that plays the sound, as a virtual-key code.
    #[serde(default)]
    pub hotkey: Option<u16>,
}

/// Hotkey bindings as virtual-key codes. `None` means the action is unbound
/// (the user cleared it); the listener simply ignores unbound actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bindings {
    pub ptt: Option<u16>,
    pub toggle_mute: Option<u16>,
    pub bypass: Option<u16>,
    pub cycle_mode: Option<u16>,
}

impl Default for Bindings {
    fn default() -> Self {
        // Defaults: F8 PTT, F9 toggle mute, F10 bypass, F7 cycle mode.
        Self {
            ptt: Some(0x77),
            toggle_mute: Some(0x78),
            bypass: Some(0x79),
            cycle_mode: Some(0x76),
        }
    }
}

/// The host tempo VST3 plugins get until the user sets one.
pub const DEFAULT_PLUGIN_TEMPO_BPM: f64 = 120.0;
/// The plugin tempo range the user can set.
pub const PLUGIN_TEMPO_RANGE_BPM: std::ops::RangeInclusive<f64> = 20.0..=300.0;

/// Top-level Formant configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)] // tolerate fields added in newer versions
pub struct Config {
    pub devices: DeviceConfig,
    pub bindings: Bindings,
    pub monitor: MonitorConfig,
    /// MIDI keys, pads and knobs that run a command.
    pub midi: Vec<crate::command::MidiBinding>,
    /// The soundboard.
    pub sounds: Vec<SoundConfig>,
    /// Level of all soundboard sounds in decibels.
    pub sounds_level_db: f32,
    /// One-time UI hints already shown to the user (e.g. the welcome panel).
    pub seen_welcome: bool,
    pub seen_tray_hint: bool,
    /// The host tempo in BPM that VST3 plugins follow (delays, LFOs). Read
    /// it with [`Config::plugin_tempo`], which clamps it.
    pub plugin_tempo_bpm: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            devices: DeviceConfig::default(),
            bindings: Bindings::default(),
            monitor: MonitorConfig::default(),
            midi: Vec::new(),
            sounds: Vec::new(),
            sounds_level_db: 0.0,
            seen_welcome: false,
            seen_tray_hint: false,
            plugin_tempo_bpm: DEFAULT_PLUGIN_TEMPO_BPM,
        }
    }
}

/// A tempo in the allowed range. A value that is not a number gives the
/// default.
pub fn clamp_plugin_tempo(bpm: f64) -> f64 {
    if bpm.is_finite() {
        bpm.clamp(*PLUGIN_TEMPO_RANGE_BPM.start(), *PLUGIN_TEMPO_RANGE_BPM.end())
    } else {
        DEFAULT_PLUGIN_TEMPO_BPM
    }
}

impl Config {
    /// The plugin tempo in BPM, clamped to [`PLUGIN_TEMPO_RANGE_BPM`].
    pub fn plugin_tempo(&self) -> f64 {
        clamp_plugin_tempo(self.plugin_tempo_bpm)
    }

    /// Set the plugin tempo in BPM, clamped to [`PLUGIN_TEMPO_RANGE_BPM`].
    pub fn set_plugin_tempo(&mut self, bpm: f64) {
        self.plugin_tempo_bpm = clamp_plugin_tempo(bpm);
    }

    /// `config.ron` in the Formant data folder (see [`crate::paths::data_dir`]).
    pub fn default_path() -> Option<PathBuf> {
        crate::paths::data_dir().map(|dir| dir.join("config.ron"))
    }

    /// Load from the default path, falling back to defaults if absent/unreadable.
    pub fn load_or_default() -> Self {
        Self::default_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| ron::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Persist to the default path, keeping a backup of the previous file.
    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::default_path()
            .ok_or_else(|| anyhow::anyhow!(crate::paths::NO_DATA_DIR))?;
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())?;
        crate::persist::write_backup(&path, &text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_ron_round_trips() {
        let cfg = Config::default();
        let text = ron::ser::to_string_pretty(&cfg, ron::ser::PrettyConfig::default()).unwrap();
        let back: Config = ron::from_str(&text).unwrap();
        assert_eq!(back.devices.mic, cfg.devices.mic);
        assert_eq!(back.devices.outputs, cfg.devices.outputs);
        assert_eq!(back.monitor, cfg.monitor);
    }

    #[test]
    fn a_config_from_before_the_headphone_control_has_headphones_on() {
        let cfg: Config = ron::from_str("(devices: (mic: \"m\", outputs: []))").unwrap();
        assert!(cfg.monitor.on);
        assert_eq!(cfg.monitor.level_db, 0.0);
    }

    #[test]
    fn the_plugin_tempo_defaults_to_120_and_loads_from_old_files() {
        assert_eq!(Config::default().plugin_tempo(), 120.0);
        let old: Config = ron::from_str("(devices: (mic: \"m\", outputs: []), sounds_level_db: -3.0)").unwrap();
        assert_eq!(old.plugin_tempo(), 120.0);
        assert_eq!(old.sounds_level_db, -3.0);

        let mut cfg = Config::default();
        cfg.set_plugin_tempo(95.5);
        let text = ron::ser::to_string_pretty(&cfg, ron::ser::PrettyConfig::default()).unwrap();
        let back: Config = ron::from_str(&text).unwrap();
        assert_eq!(back.plugin_tempo(), 95.5);
    }

    #[test]
    fn the_plugin_tempo_is_clamped() {
        let mut cfg = Config::default();
        cfg.set_plugin_tempo(5.0);
        assert_eq!(cfg.plugin_tempo_bpm, 20.0);
        cfg.set_plugin_tempo(1000.0);
        assert_eq!(cfg.plugin_tempo_bpm, 300.0);
        cfg.set_plugin_tempo(f64::NAN);
        assert_eq!(cfg.plugin_tempo_bpm, 120.0);
        // A file with a value out of range is clamped when read.
        let wild: Config = ron::from_str("(plugin_tempo_bpm: 9000.0)").unwrap();
        assert_eq!(wild.plugin_tempo(), 300.0);
    }
}
