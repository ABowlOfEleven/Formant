//! Global key state on Linux, via the kernel input devices (evdev).
//!
//! Wayland gives an app no way to see keys while another window has focus, and
//! the desktop portal for global shortcuts does not exist on every compositor.
//! Reading `/dev/input/event*` works on X11, on every Wayland compositor, and
//! on a console, and it gives the held state that push-to-talk needs.
//!
//! The cost: those devices are readable only by root and the `input` group.
//! If the user is not in that group no keyboard opens, [`available`] is false,
//! and the hotkeys do nothing. Formant only asks the kernel which keys are down
//! at this moment (`EVIOCGKEY`); it does not read the stream of key events.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use evdev::{Device, KeyCode};

/// How often to look for keyboards that were plugged in or removed.
const RESCAN_EVERY: Duration = Duration::from_secs(3);

/// Marks a binding that is a raw Linux key code, for keys that have no Windows
/// virtual-key code. No virtual-key code uses this bit.
const RAW_KEY: u16 = 0x8000;

/// Linux key codes (`input-event-codes.h`) paired with Windows virtual-key
/// codes. Listed in virtual-key order, so [`Snapshot::first_pressed`] gives the
/// same answer as the Windows scan when two keys are down.
const KEY_MAP: &[(u16, u16)] = &[
    // (virtual-key, linux key)
    (0x08, 14),  // Backspace
    (0x09, 15),  // Tab
    (0x0D, 28),  // Enter
    (0x0D, 96),  // Keypad Enter
    (0x13, 119), // Pause
    (0x14, 58),  // Caps Lock
    (0x1B, 1),   // Esc
    (0x20, 57),  // Space
    (0x21, 104), // Page Up
    (0x22, 109), // Page Down
    (0x23, 107), // End
    (0x24, 102), // Home
    (0x25, 105), // Left
    (0x26, 103), // Up
    (0x27, 106), // Right
    (0x28, 108), // Down
    (0x2D, 110), // Insert
    (0x2E, 111), // Delete
    (0x30, 11),  // 0
    (0x31, 2),   // 1
    (0x32, 3),
    (0x33, 4),
    (0x34, 5),
    (0x35, 6),
    (0x36, 7),
    (0x37, 8),
    (0x38, 9),
    (0x39, 10), // 9
    (0x41, 30), // A
    (0x42, 48), // B
    (0x43, 46), // C
    (0x44, 32), // D
    (0x45, 18), // E
    (0x46, 33), // F
    (0x47, 34), // G
    (0x48, 35), // H
    (0x49, 23), // I
    (0x4A, 36), // J
    (0x4B, 37), // K
    (0x4C, 38), // L
    (0x4D, 50), // M
    (0x4E, 49), // N
    (0x4F, 24), // O
    (0x50, 25), // P
    (0x51, 16), // Q
    (0x52, 19), // R
    (0x53, 31), // S
    (0x54, 20), // T
    (0x55, 22), // U
    (0x56, 47), // V
    (0x57, 17), // W
    (0x58, 45), // X
    (0x59, 21), // Y
    (0x5A, 44), // Z
    (0x60, 82), // Keypad 0
    (0x61, 79),
    (0x62, 80),
    (0x63, 81),
    (0x64, 75),
    (0x65, 76),
    (0x66, 77),
    (0x67, 71),
    (0x68, 72),
    (0x69, 73),  // Keypad 9
    (0x6A, 55),  // Keypad *
    (0x6B, 78),  // Keypad +
    (0x6D, 74),  // Keypad -
    (0x6E, 83),  // Keypad .
    (0x6F, 98),  // Keypad /
    (0x70, 59),  // F1
    (0x71, 60),
    (0x72, 61),
    (0x73, 62),
    (0x74, 63),
    (0x75, 64),
    (0x76, 65),
    (0x77, 66),
    (0x78, 67),
    (0x79, 68),  // F10
    (0x7A, 87),  // F11
    (0x7B, 88),  // F12
    (0x7C, 183), // F13
    (0x7D, 184),
    (0x7E, 185),
    (0x7F, 186),
    (0x80, 187),
    (0x81, 188),
    (0x82, 189),
    (0x83, 190),
    (0x84, 191),
    (0x85, 192),
    (0x86, 193),
    (0x87, 194), // F24
    (0x90, 69),  // Num Lock
    (0x91, 70),  // Scroll Lock
    (0xA0, 42),  // Left Shift
    (0xA1, 54),  // Right Shift
    (0xA2, 29),  // Left Ctrl
    (0xA3, 97),  // Right Ctrl
    (0xA4, 56),  // Left Alt
    (0xA5, 100), // Right Alt
];

/// The Linux key codes that mean virtual-key `vk`. The side-neutral Shift, Ctrl
/// and Alt codes (which a config written on Windows can hold) match either side.
fn linux_codes(vk: u16) -> impl Iterator<Item = u16> {
    let sides: &[u16] = match vk {
        0x10 => &[0xA0, 0xA1],
        0x11 => &[0xA2, 0xA3],
        0x12 => &[0xA4, 0xA5],
        _ => &[],
    };
    let raw = (vk & RAW_KEY != 0).then_some(vk & !RAW_KEY);
    KEY_MAP
        .iter()
        .filter(move |(v, _)| *v == vk || sides.contains(v))
        .map(|(_, code)| *code)
        .chain(raw)
}

/// True for a code that is a keyboard key, not a mouse or gamepad button
/// (`BTN_*` is 0x100..0x160 and 0x220..0x2c0 in `input-event-codes.h`).
fn is_keyboard_code(code: u16) -> bool {
    !(0x100..0x160).contains(&code) && !(0x220..0x2c0).contains(&code) && code < 0x300
}

/// The open keyboards, refreshed now and then.
struct Keyboards {
    devices: Vec<Device>,
    scanned: Option<Instant>,
}

static KEYBOARDS: Mutex<Keyboards> = Mutex::new(Keyboards { devices: Vec::new(), scanned: None });

impl Keyboards {
    fn rescan_if_due(&mut self) {
        if self.scanned.is_some_and(|t| t.elapsed() < RESCAN_EVERY) {
            return;
        }
        self.scanned = Some(Instant::now());
        // A device with the A and Enter keys is a keyboard. This leaves out
        // mice, power buttons and lid switches, which also report "keys".
        self.devices = evdev::enumerate()
            .map(|(_, device)| device)
            .filter(|device| {
                device.supported_keys().is_some_and(|keys| {
                    keys.contains(KeyCode::KEY_A) && keys.contains(KeyCode::KEY_ENTER)
                })
            })
            .collect();
    }
}

/// Whether at least one keyboard can be read.
pub fn available() -> bool {
    let Ok(mut keyboards) = KEYBOARDS.lock() else { return false };
    keyboards.rescan_if_due();
    !keyboards.devices.is_empty()
}

/// The keys that are down at one moment, across every keyboard.
pub struct Snapshot {
    down: Vec<u16>,
}

impl Snapshot {
    pub fn take() -> Self {
        let mut down = Vec::new();
        if let Ok(mut keyboards) = KEYBOARDS.lock() {
            keyboards.rescan_if_due();
            let mut gone = false;
            for device in &keyboards.devices {
                match device.get_key_state() {
                    Ok(state) => down.extend(state.iter().map(|key| key.code())),
                    // The keyboard was unplugged. Look again on the next pass.
                    Err(_) => gone = true,
                }
            }
            if gone {
                keyboards.scanned = None;
            }
        }
        Self { down }
    }

    pub fn is_down(&self, vk: u16) -> bool {
        linux_codes(vk).any(|code| self.down.contains(&code))
    }

    /// The first pressed key as a virtual-key code. A key with no virtual-key
    /// code comes back as its Linux code with the `RAW_KEY` bit set.
    pub fn first_pressed(&self) -> Option<u16> {
        if let Some((vk, _)) = KEY_MAP.iter().find(|(_, code)| self.down.contains(code)) {
            return Some(*vk);
        }
        self.down
            .iter()
            .copied()
            .filter(|&code| is_keyboard_code(code))
            .filter(|code| !KEY_MAP.iter().any(|(_, mapped)| mapped == code))
            .min()
            .map(|code| code | RAW_KEY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(down: &[u16]) -> Snapshot {
        Snapshot { down: down.to_vec() }
    }

    #[test]
    fn default_bindings_map_to_function_keys() {
        // F7..F10 are the default bindings (0x76..0x79).
        assert!(snapshot(&[65]).is_down(0x76));
        assert!(snapshot(&[66]).is_down(0x77));
        assert!(snapshot(&[67]).is_down(0x78));
        assert!(snapshot(&[68]).is_down(0x79));
        assert!(!snapshot(&[68]).is_down(0x78));
    }

    #[test]
    fn neutral_modifier_matches_either_side() {
        assert!(snapshot(&[42]).is_down(0x10));
        assert!(snapshot(&[54]).is_down(0x10));
        assert!(!snapshot(&[29]).is_down(0x10));
    }

    #[test]
    fn first_pressed_round_trips() {
        for &(vk, code) in KEY_MAP {
            let got = snapshot(&[code]).first_pressed().unwrap();
            assert_eq!(got, vk);
            assert!(snapshot(&[code]).is_down(got));
        }
    }

    #[test]
    fn unmapped_key_round_trips_as_raw_code() {
        // 113 is KEY_MUTE, which has no entry in the table.
        let got = snapshot(&[113]).first_pressed().unwrap();
        assert_eq!(got, 113 | RAW_KEY);
        assert!(snapshot(&[113]).is_down(got));
    }

    #[test]
    fn mouse_buttons_are_not_keys() {
        // 0x110 is BTN_LEFT.
        assert_eq!(snapshot(&[0x110]).first_pressed(), None);
    }
}
