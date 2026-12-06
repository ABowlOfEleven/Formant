//! System tray icon + menu, so Formant can live in the background.
//!
//! Windows uses the `tray-icon` crate. Linux uses the StatusNotifierItem D-Bus
//! protocol directly (the `ksni` crate): `tray-icon` on Linux needs GTK and its
//! own GTK main loop, which does not fit beside the winit loop eframe runs.

/// Actions the tray can request of the app.
pub enum TrayAction {
    Show,
    ToggleBypass,
    Quit,
}

#[cfg(target_os = "linux")]
#[path = "tray_linux.rs"]
mod imp;
#[cfg(not(target_os = "linux"))]
#[path = "tray_native.rs"]
mod imp;

pub use imp::{build, poll, Tray};
