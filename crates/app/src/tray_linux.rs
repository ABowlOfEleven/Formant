//! The tray icon through StatusNotifierItem (Linux).
//!
//! Works with any tray host that speaks the protocol: KDE Plasma, Waybar, and
//! GNOME with the AppIndicator extension. With no host, `build` returns `None`
//! and the app then quits when its window closes, in place of hiding.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;

use ksni::blocking::TrayMethods;

use super::TrayAction;

/// Events from the tray service thread, read by [`poll`] on the UI thread.
static EVENTS: Mutex<Option<Receiver<TrayAction>>> = Mutex::new(None);

struct FormantTray {
    events: Sender<TrayAction>,
}

impl FormantTray {
    fn send(&self, action: TrayAction) {
        let _ = self.events.send(action);
    }
}

impl ksni::Tray for FormantTray {
    fn id(&self) -> String {
        "formant".into()
    }

    fn title(&self) -> String {
        "Formant".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        // The protocol wants ARGB in network byte order; the bundled icon is RGBA.
        let rgba = include_bytes!("../icon.rgba");
        let mut data = Vec::with_capacity(rgba.len());
        for px in rgba.as_chunks::<4>().0 {
            data.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
        }
        vec![ksni::Icon { width: 256, height: 256, data }]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Formant - vocal processor".into(), ..Default::default() }
    }

    /// Left click on the icon.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayAction::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Show Formant".into(),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Show)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Toggle bypass".into(),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::ToggleBypass)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut Self| tray.send(TrayAction::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Owns the tray icon (dropping it removes the icon from the tray).
pub struct Tray {
    handle: ksni::blocking::Handle<FormantTray>,
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.handle.shutdown();
    }
}

/// Build the tray icon + menu. Returns None if there is no tray host.
pub fn build() -> Option<Tray> {
    let (tx, rx) = mpsc::channel();
    let handle = FormantTray { events: tx }.spawn().ok()?;
    *EVENTS.lock().ok()? = Some(rx);
    Some(Tray { handle })
}

/// Drain tray events into actions for the app to handle this frame.
pub fn poll() -> Vec<TrayAction> {
    match EVENTS.lock() {
        Ok(guard) => guard.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}
