//! Mute/bypass control: the state machine that sits over the gate.
//!
//! [`Controls`] is a lock-free surface shared between whatever drives it (the
//! hotkey listener today, the tray UI later) and the audio callback, which only
//! does relaxed atomic loads.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

use crate::engine::GateOverride;

/// How the mic open/closed decision is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuteMode {
    /// Open on voice activity (RNNoise VAD). The default.
    Vad,
    /// Open only while the push-to-talk key is held.
    PushToTalk,
    /// Latch open/closed with a toggle key.
    Toggle,
    /// Always open.
    AlwaysOpen,
}

impl MuteMode {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => MuteMode::PushToTalk,
            2 => MuteMode::Toggle,
            3 => MuteMode::AlwaysOpen,
            _ => MuteMode::Vad,
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            MuteMode::Vad => 0,
            MuteMode::PushToTalk => 1,
            MuteMode::Toggle => 2,
            MuteMode::AlwaysOpen => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MuteMode::Vad => "VAD",
            MuteMode::PushToTalk => "Push-to-talk",
            MuteMode::Toggle => "Toggle",
            MuteMode::AlwaysOpen => "Always open",
        }
    }
}

/// Range of the headphone level, in decibels.
pub const MONITOR_MIN_DB: f32 = -40.0;
pub const MONITOR_MAX_DB: f32 = 6.0;

/// Shared, lock-free control state.
#[derive(Debug)]
pub struct Controls {
    mode: AtomicU8,
    ptt_held: AtomicBool,
    toggle_open: AtomicBool,
    global_bypass: AtomicBool,
    /// Nothing leaves Formant: silence for other apps and for the headphones.
    muted: AtomicBool,
    /// The user's own headphones get the signal.
    monitor_on: AtomicBool,
    /// Headphone level as a linear gain, stored as the bits of an `f32`.
    monitor_gain: AtomicU32,
}

impl Controls {
    pub fn new(mode: MuteMode) -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(mode.as_u8()),
            ptt_held: AtomicBool::new(false),
            toggle_open: AtomicBool::new(true), // toggle starts unmuted
            global_bypass: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            monitor_on: AtomicBool::new(true),
            monitor_gain: AtomicU32::new(1.0f32.to_bits()),
        })
    }

    /// Silence the output, in every microphone mode and also with the
    /// bypass on.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_global_bypass(&self, on: bool) {
        self.global_bypass.store(on, Ordering::Relaxed);
    }

    /// Turn the signal to the user's own headphones on or off. Other apps
    /// still get the voice.
    pub fn set_monitor_on(&self, on: bool) {
        self.monitor_on.store(on, Ordering::Relaxed);
    }

    pub fn monitor_on(&self) -> bool {
        self.monitor_on.load(Ordering::Relaxed)
    }

    /// Set the headphone level in decibels (0 is unchanged).
    pub fn set_monitor_db(&self, db: f32) {
        let db = if db.is_finite() { db.clamp(MONITOR_MIN_DB, MONITOR_MAX_DB) } else { 0.0 };
        self.monitor_gain.store(10f32.powf(db / 20.0).to_bits(), Ordering::Relaxed);
    }

    /// The headphone level as a gain, whether the headphones are on or off.
    pub fn monitor_level(&self) -> f32 {
        f32::from_bits(self.monitor_gain.load(Ordering::Relaxed))
    }

    /// The gain the audio thread applies to the headphone signal: the level,
    /// or zero when the headphones are off.
    pub fn monitor_gain(&self) -> f32 {
        if self.monitor_on() {
            f32::from_bits(self.monitor_gain.load(Ordering::Relaxed))
        } else {
            0.0
        }
    }

    pub fn mode(&self) -> MuteMode {
        MuteMode::from_u8(self.mode.load(Ordering::Relaxed))
    }

    pub fn set_mode(&self, mode: MuteMode) {
        self.mode.store(mode.as_u8(), Ordering::Relaxed);
    }

    pub fn cycle_mode(&self) -> MuteMode {
        let next = match self.mode() {
            MuteMode::Vad => MuteMode::PushToTalk,
            MuteMode::PushToTalk => MuteMode::Toggle,
            MuteMode::Toggle => MuteMode::AlwaysOpen,
            MuteMode::AlwaysOpen => MuteMode::Vad,
        };
        self.set_mode(next);
        next
    }

    pub fn set_ptt_held(&self, held: bool) {
        self.ptt_held.store(held, Ordering::Relaxed);
    }

    /// Flip the toggle-mute latch; returns the new open state.
    pub fn toggle_mute(&self) -> bool {
        !self.toggle_open.fetch_xor(true, Ordering::Relaxed)
    }

    /// Flip global bypass; returns the new state.
    pub fn toggle_bypass(&self) -> bool {
        !self.global_bypass.fetch_xor(true, Ordering::Relaxed)
    }

    pub fn global_bypass(&self) -> bool {
        self.global_bypass.load(Ordering::Relaxed)
    }

    /// The gate override implied by the current control state.
    pub fn gate_override(&self) -> GateOverride {
        match self.mode() {
            MuteMode::Vad => GateOverride::Auto,
            MuteMode::AlwaysOpen => GateOverride::ForceOpen,
            MuteMode::PushToTalk => {
                if self.ptt_held.load(Ordering::Relaxed) {
                    GateOverride::ForceOpen
                } else {
                    GateOverride::ForceClosed
                }
            }
            MuteMode::Toggle => {
                if self.toggle_open.load(Ordering::Relaxed) {
                    GateOverride::ForceOpen
                } else {
                    GateOverride::ForceClosed
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vad_mode_defers_to_auto() {
        let c = Controls::new(MuteMode::Vad);
        assert_eq!(c.gate_override(), GateOverride::Auto);
    }

    #[test]
    fn push_to_talk_follows_key() {
        let c = Controls::new(MuteMode::PushToTalk);
        assert_eq!(c.gate_override(), GateOverride::ForceClosed);
        c.set_ptt_held(true);
        assert_eq!(c.gate_override(), GateOverride::ForceOpen);
    }

    #[test]
    fn toggle_latches() {
        let c = Controls::new(MuteMode::Toggle);
        assert_eq!(c.gate_override(), GateOverride::ForceOpen); // starts unmuted
        c.toggle_mute();
        assert_eq!(c.gate_override(), GateOverride::ForceClosed);
        c.toggle_mute();
        assert_eq!(c.gate_override(), GateOverride::ForceOpen);
    }

    #[test]
    fn headphones_off_gives_zero_gain_and_keeps_the_level() {
        let c = Controls::new(MuteMode::Vad);
        assert!((c.monitor_gain() - 1.0).abs() < 1e-6);
        c.set_monitor_db(-6.0);
        assert!((c.monitor_gain() - 0.501).abs() < 1e-3);
        c.set_monitor_on(false);
        assert_eq!(c.monitor_gain(), 0.0);
        c.set_monitor_on(true);
        assert!((c.monitor_gain() - 0.501).abs() < 1e-3);
        c.set_monitor_db(f32::NAN);
        assert!((c.monitor_gain() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn always_open_forces_open() {
        let c = Controls::new(MuteMode::AlwaysOpen);
        assert_eq!(c.gate_override(), GateOverride::ForceOpen);
    }

    #[test]
    fn bypass_and_cycle_flip() {
        let c = Controls::new(MuteMode::Vad);
        assert!(!c.global_bypass());
        assert!(c.toggle_bypass());
        assert!(c.global_bypass());
        assert_eq!(c.cycle_mode(), MuteMode::PushToTalk);
    }
}
