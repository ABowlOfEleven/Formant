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

/// Top-level Formant configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
}

impl Config {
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
}
