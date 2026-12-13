//! Serde defaults for node parameters, and the builders that turn node
//! parameters into DSP settings. Older presets load with these defaults.

use serde::Deserialize;

use crate::dsp::chorus::{ChorusSettings, StereoChorusSettings};
use crate::dsp::compressor::CompressorSettings;
use crate::dsp::deesser::DeEsserSettings;
use crate::dsp::eq::EqSettings;
use crate::dsp::limiter::LimiterSettings;
use crate::dsp::reverb::{ReverbSettings, StereoReverbSettings};

use super::NodeParams;

/// Default gate lookahead in ms (also the value older presets get on load).
///
/// Measured on voice recordings with `examples/chain_eval.rs`: the voice
/// detection is about one frame ahead of the audio, so 5 ms keeps word starts
/// whole. Each millisecond here is a millisecond of delay.
pub(super) fn default_gate_lookahead() -> f32 {
    5.0
}

/// Default wet mix for effects that older presets predate (fully wet).
pub(super) fn default_full_mix() -> f32 {
    1.0
}

// Defaults for fields added in the DSP quality pass. Presets and sessions saved
// before it simply get the new behavior.

/// 24 dB/octave rumble filtering by default.
pub(super) fn default_true() -> bool {
    true
}
/// A soft knee, in dB, wide enough to be smooth without sounding vague.
pub(super) fn default_knee() -> f32 {
    6.0
}
pub(super) fn default_comp_attack() -> f32 {
    10.0
}
pub(super) fn default_comp_release() -> f32 {
    80.0
}
pub(super) fn default_zero() -> f32 {
    0.0
}
/// Maximum de-essing, in dB. A cap keeps a loud "sss" from punching a hole.
pub(super) fn default_deess_range() -> f32 {
    12.0
}
pub(super) fn default_low_hz() -> f32 {
    crate::dsp::eq::DEFAULT_LOW_HZ
}
pub(super) fn default_mid_hz() -> f32 {
    crate::dsp::eq::DEFAULT_MID_HZ
}
pub(super) fn default_mid_q() -> f32 {
    crate::dsp::eq::DEFAULT_MID_Q
}
pub(super) fn default_high_hz() -> f32 {
    crate::dsp::eq::DEFAULT_HIGH_HZ
}
/// Limiter lookahead in ms. Enough to catch a plosive, short enough not to
/// matter for live monitoring.
pub(super) fn default_limiter_lookahead() -> f32 {
    2.0
}
pub(super) fn default_limiter_release() -> f32 {
    100.0
}

// Gate and de-esser defaults. Presets from before these fields existed load
// with the same values a freshly added node gets.

/// The limiter DSP settings for a `NodeParams::Limiter`.
pub(super) fn limiter_settings(p: &NodeParams) -> LimiterSettings {
    match *p {
        NodeParams::Limiter { ceiling_db, lookahead_ms, release_ms, drive_db, auto_release, true_peak } => {
            LimiterSettings { ceiling_db, lookahead_ms, release_ms, drive_db, auto_release, true_peak }
        }
        _ => LimiterSettings::default(),
    }
}

/// The EQ DSP settings for a `NodeParams::Eq`.
pub(super) fn eq_settings(p: &NodeParams) -> EqSettings {
    match *p {
        NodeParams::Eq {
            low_db, mid_db, high_db, low_hz, mid_hz, mid_q, high_hz,
            low_bell, low_mid_db, low_mid_hz, low_mid_q, high_bell, proportional_q, output_db,
        } => EqSettings {
            low_db, low_hz, low_bell, low_mid_db, low_mid_hz, low_mid_q,
            mid_db, mid_hz, mid_q, high_db, high_hz, high_bell, proportional_q, output_db,
        },
        _ => EqSettings::default(),
    }
}

pub(super) fn default_spread() -> f32 {
    0.5
}

pub(super) fn stereo_reverb_settings(p: &NodeParams) -> StereoReverbSettings {
    match *p {
        NodeParams::StereoReverb { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation, width } => {
            StereoReverbSettings {
                base: ReverbSettings { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation },
                width,
            }
        }
        _ => StereoReverbSettings::default(),
    }
}

pub(super) fn stereo_chorus_settings(p: &NodeParams) -> StereoChorusSettings {
    match *p {
        NodeParams::StereoChorus { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz, spread } => {
            StereoChorusSettings {
                base: ChorusSettings { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz },
                spread,
            }
        }
        _ => StereoChorusSettings::default(),
    }
}

pub(super) fn default_chorus_base() -> f32 {
    18.0
}
pub(super) fn default_one() -> u32 {
    1
}

pub(super) fn default_tone_off() -> f32 {
    20_000.0
}

pub(super) fn default_low_mid_hz() -> f32 {
    crate::dsp::eq::DEFAULT_LOW_MID_HZ
}

/// The de-esser DSP settings for a `NodeParams::DeEsser`.
pub(super) fn deess_settings(p: &NodeParams) -> DeEsserSettings {
    match *p {
        NodeParams::DeEsser {
            threshold_db, ratio, split_hz, range_db, rel_threshold_db, q, mode, detection, listen,
        } => DeEsserSettings { split_hz, threshold_db, rel_threshold_db, ratio, range_db, q, mode, detection, listen },
        _ => DeEsserSettings::default(),
    }
}

pub(super) fn default_deess_rel_threshold() -> f32 {
    -12.0
}
pub(super) fn default_deess_q() -> f32 {
    1.2
}

/// The compressor DSP settings for a `NodeParams::Compressor`.
pub(super) fn comp_settings(p: &NodeParams) -> CompressorSettings {
    match *p {
        NodeParams::Compressor {
            threshold_db, ratio, knee_db, attack_ms, release_ms, makeup_db, mix,
            detector, sc_hpf_hz, auto_release, auto_makeup, character,
        } => CompressorSettings {
            threshold_db, ratio, knee_db, attack_ms, release_ms, makeup_db, mix,
            detector, sc_hpf_hz, auto_release, auto_makeup, character,
        },
        _ => CompressorSettings::default(),
    }
}

/// Effective high-pass slope: an explicit `slope_db`, or the legacy `steep`
/// switch (24 or 12 dB/oct) for presets saved before slopes existed.
pub fn hpf_slope(steep: bool, slope_db: u32) -> u32 {
    match slope_db {
        0 if steep => 24,
        0 => 12,
        s => s,
    }
}

pub(super) fn default_gate_ratio() -> f32 {
    3.0
}
pub(super) fn default_gate_hysteresis() -> f32 {
    6.0
}

pub(super) fn default_gate_threshold() -> f32 {
    -45.0
}
pub(super) fn default_gate_range() -> f32 {
    -60.0
}
pub(super) fn default_gate_attack() -> f32 {
    2.0
}
pub(super) fn default_gate_hold() -> f32 {
    40.0
}
pub(super) fn default_gate_release() -> f32 {
    120.0
}
pub(super) fn default_deess_split() -> f32 {
    6800.0
}

/// The gate's UI range for its threshold, in dB.
pub(super) const GATE_THRESHOLD_MIN_DB: f32 = -80.0;
pub(super) const GATE_THRESHOLD_MAX_DB: f32 = 0.0;

/// Reads the gate threshold as `threshold_db`, or as the legacy linear
/// `threshold` field (an alias), which early presets stored as an amplitude
/// such as `0.02`.
///
/// The two shapes are told apart by sign: a dB threshold in the UI range is
/// never positive, and a linear amplitude above zero always is. A positive
/// value is converted with `20 * log10(x)` and clamped to the UI range.
pub(super) fn deserialize_gate_threshold<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = f32::deserialize(deserializer)?;
    Ok(if v > 0.0 {
        (20.0 * v.log10()).clamp(GATE_THRESHOLD_MIN_DB, GATE_THRESHOLD_MAX_DB)
    } else {
        v
    })
}
