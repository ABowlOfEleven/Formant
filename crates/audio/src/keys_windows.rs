//! Global key state on Windows, via `GetAsyncKeyState`.

use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

/// Hotkeys always work on Windows.
pub fn available() -> bool {
    true
}

#[inline]
fn key_down(vk: i32) -> bool {
    // SAFETY: GetAsyncKeyState takes any integer and has no other effect.
    // High bit set => key is currently down.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// The keyboard at one moment. Windows keeps the state itself, so this holds
/// nothing and asks the system on each call.
pub struct Snapshot;

impl Snapshot {
    pub fn take() -> Self {
        Snapshot
    }

    pub fn is_down(&self, vk: u16) -> bool {
        key_down(vk as i32)
    }

    /// The first pressed key, skipping mouse buttons (codes below 0x08).
    pub fn first_pressed(&self) -> Option<u16> {
        (0x08..=0xFEi32).find(|&vk| key_down(vk)).map(|vk| vk as u16)
    }
}
