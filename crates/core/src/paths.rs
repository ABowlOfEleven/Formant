//! Where Formant keeps its files (config, presets, session, log).

use std::path::PathBuf;

/// The per-user Formant data folder.
///
/// - Windows: `%APPDATA%\Formant`
/// - Other systems: `$XDG_CONFIG_HOME/formant`, or `~/.config/formant` when
///   `XDG_CONFIG_HOME` is not set or is not an absolute path (the XDG base
///   directory spec says to ignore relative values).
///
/// `None` when the environment gives no usable location.
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join("Formant"))
    }
    #[cfg(not(windows))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let base = match xdg {
            Some(dir) => Some(dir),
            None => std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|home| home.join(".config")),
        };
        base.map(|dir| dir.join("formant"))
    }
}

/// The message for "there is nowhere to save".
pub const NO_DATA_DIR: &str = if cfg!(windows) {
    "APPDATA is not set"
} else {
    "neither XDG_CONFIG_HOME nor HOME is set"
};
