//! Audio endpoint enumeration and lookup.
//!
//! The types here are the same on every system. The functions that talk to the
//! OS come from the platform module: WASAPI on Windows, PipeWire on Linux.

use anyhow::Result;

/// Capture (input) or render (output) endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Capture,
    Render,
}

/// A discovered audio endpoint.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Stable endpoint id (what the backend opens).
    pub id: String,
    /// Human-readable name shown in the UI.
    pub name: String,
    pub direction: Direction,
    /// Whether this is the current system default for its direction.
    pub is_default: bool,
}

#[cfg(windows)]
pub use crate::wasapi_devices::{
    default_device, default_info, device_by_id, device_id, enumerator, friendly_name, list,
    list_all_states,
};

#[cfg(target_os = "linux")]
pub use crate::pipewire_devices::{
    default_info, list, list_all_states, VIRTUAL_MIC_ID, VIRTUAL_MIC_NAME,
};

/// Find the first endpoint whose name contains `needle` (case-insensitive).
/// Used to locate the virtual-cable sink (e.g. "Voicemeeter" / "CABLE Input").
pub fn find_by_name(direction: Direction, needle: &str) -> Result<Option<DeviceInfo>> {
    let needle = needle.to_lowercase();
    Ok(list(direction)?
        .into_iter()
        .find(|d| d.name.to_lowercase().contains(&needle)))
}

/// A virtual audio cable Formant can route its processed output into, so other
/// apps read it as a microphone.
///
/// On Windows one of these has to be installed, until Formant ships its own
/// driver. On Linux Formant makes the virtual microphone itself (a PipeWire
/// source), so the only entry is the built-in one and it is always present.
#[derive(Debug, Clone, Copy)]
pub struct VirtualCable {
    /// Product name shown to the user.
    pub name: &'static str,
    /// Fragment of the render-endpoint name that identifies it (the device
    /// Formant plays into). Matched case-insensitively.
    pub render_hint: &'static str,
    /// Where to download it. Empty for a built-in cable.
    pub url: &'static str,
}

/// Virtual cables Formant recognizes, in the order we recommend them.
#[cfg(not(target_os = "linux"))]
pub const KNOWN_CABLES: &[VirtualCable] = &[
    VirtualCable {
        name: "VB-CABLE",
        render_hint: "CABLE Input",
        url: "https://vb-audio.com/Cable/",
    },
    VirtualCable {
        name: "VoiceMeeter",
        render_hint: "VoiceMeeter Input",
        url: "https://vb-audio.com/Voicemeeter/",
    },
    VirtualCable {
        name: "Virtual Audio Cable",
        render_hint: "Virtual Audio Cable",
        url: "https://vac.muzychenko.net/",
    },
];

/// Virtual cables Formant recognizes. On Linux this is the built-in PipeWire
/// source only.
#[cfg(target_os = "linux")]
pub const KNOWN_CABLES: &[VirtualCable] = &[VirtualCable {
    name: crate::pipewire_devices::VIRTUAL_MIC_NAME,
    render_hint: crate::pipewire_devices::VIRTUAL_MIC_NAME,
    url: "",
}];

/// The first recognized virtual cable whose render endpoint appears in the given
/// list of render-device names, if any. Pure, so it is unit-testable.
pub fn detect_cable(render_devices: &[String]) -> Option<&'static VirtualCable> {
    KNOWN_CABLES.iter().find(|cable| {
        let hint = cable.render_hint.to_lowercase();
        render_devices.iter().any(|d| d.to_lowercase().contains(&hint))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn detects_vb_cable_by_render_name() {
        let devices = vec![
            "Speakers (Realtek)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
        ];
        assert_eq!(detect_cable(&devices).map(|c| c.name), Some("VB-CABLE"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_builtin_virtual_mic() {
        let devices = vec![
            "Built-in Audio Analog Stereo".to_string(),
            crate::pipewire_devices::VIRTUAL_MIC_NAME.to_string(),
        ];
        assert!(detect_cable(&devices).is_some());
    }

    #[test]
    fn no_cable_when_only_real_devices() {
        let devices = vec!["Speakers (Realtek)".to_string(), "Sound Blaster".to_string()];
        assert!(detect_cable(&devices).is_none());
        assert!(detect_cable(&[]).is_none());
    }
}
