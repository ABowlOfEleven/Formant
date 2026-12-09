//! Global hotkeys by polling the key state.
//!
//! Polling reads global key state regardless of focus and needs no window or
//! message loop, so it works headless and supports hold-detection for
//! push-to-talk (which a "hotkey pressed" event API cannot do).
//!
//! The key state comes from the platform module: `GetAsyncKeyState` on Windows,
//! the kernel input devices (evdev) on Linux. A binding is stored as a Windows
//! virtual-key code on every system, so the config file means the same thing
//! everywhere; the Linux module translates.
//!
//! Bindings live in [`SharedBindings`] (lock-free atomics) so the UI can rebind
//! or clear keys live while the listener runs.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use formant_core::{Bindings, Controls};

#[cfg(target_os = "linux")]
use crate::keys_linux as keys;
#[cfg(windows)]
use crate::keys_windows as keys;

const UNBOUND: i32 = -1;

/// The bindable actions, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Ptt,
    ToggleMute,
    Bypass,
    CycleMode,
}

impl Action {
    pub const ALL: [Action; 4] = [
        Action::Ptt,
        Action::ToggleMute,
        Action::Bypass,
        Action::CycleMode,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Action::Ptt => "Push-to-talk (hold)",
            Action::ToggleMute => "Toggle mute",
            Action::Bypass => "Global bypass",
            Action::CycleMode => "Cycle mute mode",
        }
    }
}

/// Lock-free, live-editable bindings shared between the UI and the listener.
#[derive(Debug)]
pub struct SharedBindings {
    ptt: AtomicI32,
    toggle_mute: AtomicI32,
    bypass: AtomicI32,
    cycle_mode: AtomicI32,
}

impl SharedBindings {
    pub fn new(bindings: &Bindings) -> Arc<Self> {
        Arc::new(Self {
            ptt: AtomicI32::new(to_i32(bindings.ptt)),
            toggle_mute: AtomicI32::new(to_i32(bindings.toggle_mute)),
            bypass: AtomicI32::new(to_i32(bindings.bypass)),
            cycle_mode: AtomicI32::new(to_i32(bindings.cycle_mode)),
        })
    }

    fn slot(&self, action: Action) -> &AtomicI32 {
        match action {
            Action::Ptt => &self.ptt,
            Action::ToggleMute => &self.toggle_mute,
            Action::Bypass => &self.bypass,
            Action::CycleMode => &self.cycle_mode,
        }
    }

    pub fn get(&self, action: Action) -> Option<u16> {
        from_i32(self.slot(action).load(Ordering::Relaxed))
    }

    /// Set (`Some(vk)`) or clear (`None`) a binding.
    pub fn set(&self, action: Action, vk: Option<u16>) {
        self.slot(action).store(to_i32(vk), Ordering::Relaxed);
    }

    /// Snapshot to a serializable [`Bindings`] (e.g. before saving config).
    pub fn snapshot(&self) -> Bindings {
        Bindings {
            ptt: self.get(Action::Ptt),
            toggle_mute: self.get(Action::ToggleMute),
            bypass: self.get(Action::Bypass),
            cycle_mode: self.get(Action::CycleMode),
        }
    }
}

fn to_i32(v: Option<u16>) -> i32 {
    v.map(|x| x as i32).unwrap_or(UNBOUND)
}

fn from_i32(v: i32) -> Option<u16> {
    if v < 0 {
        None
    } else {
        Some(v as u16)
    }
}

/// Scan for the first currently-pressed key (skipping mouse buttons), for
/// "press a key to bind" capture in the UI. Returns its virtual-key code.
pub fn first_pressed_key() -> Option<u16> {
    keys::Snapshot::take().first_pressed()
}

/// Which of `keys` are down at this time, from one reading of the keyboard.
pub fn keys_down(keys: &[u16]) -> Vec<bool> {
    let snapshot = keys::Snapshot::take();
    keys.iter().map(|vk| snapshot.is_down(*vk)).collect()
}

/// Whether global hotkeys can work on this system right now.
///
/// Always true on Windows. On Linux it is false when Formant cannot read any
/// keyboard under `/dev/input`, which means the user is not in the `input`
/// group. The hotkeys then do nothing, and the UI says why.
pub fn available() -> bool {
    keys::available()
}

/// A readable name for a virtual-key code (best effort).
pub fn key_name(vk: u16) -> String {
    match vk {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x10 | 0xA0 | 0xA1 => "Shift".into(),
        0x11 | 0xA2 | 0xA3 => "Ctrl".into(),
        0x12 | 0xA4 | 0xA5 => "Alt".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x30..=0x39 => ((b'0' + (vk - 0x30) as u8) as char).to_string(),
        0x41..=0x5A => ((b'A' + (vk - 0x41) as u8) as char).to_string(),
        // A Linux key with no Windows virtual-key code (see `keys_linux`).
        other if other & 0x8000 != 0 => format!("Key {}", other & 0x7FFF),
        other => format!("VK_0x{other:02X}"),
    }
}

/// Spawn the polling listener; it updates `controls` from `bindings` until
/// `running` clears.
pub fn spawn(
    controls: Arc<Controls>,
    bindings: Arc<SharedBindings>,
    running: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let (mut prev_toggle, mut prev_bypass, mut prev_cycle) = (false, false, false);
        while running.load(Ordering::Relaxed) {
            // One reading of the keyboard per pass, shared by every binding.
            let keys = keys::Snapshot::take();
            let pressed = |action: Action| bindings.get(action).is_some_and(|vk| keys.is_down(vk));

            // PTT is level-triggered (held); unbound => never held.
            let ptt_down = pressed(Action::Ptt);
            controls.set_ptt_held(ptt_down);

            // The rest are edge-triggered (fire on press).
            let toggle = pressed(Action::ToggleMute);
            if toggle && !prev_toggle {
                controls.toggle_mute();
            }
            prev_toggle = toggle;

            let bypass = pressed(Action::Bypass);
            if bypass && !prev_bypass {
                controls.toggle_bypass();
            }
            prev_bypass = bypass;

            let cycle = pressed(Action::CycleMode);
            if cycle && !prev_cycle {
                controls.cycle_mode();
            }
            prev_cycle = cycle;

            thread::sleep(Duration::from_millis(8));
        }
    })
}
