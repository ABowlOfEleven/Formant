//! Node graph: a user-wired signal flow the audio engine executes.
//!
//! The model ([`Graph`], [`Node`], [`Connection`]) is serializable and is what
//! the UI edits and presets store. The runtime ([`GraphProcessor`]) holds the
//! stateful DSP for each node and executes the graph as a directed acyclic graph
//! from the `Input` node to the `Output` node.
//!
//! Most nodes take a single input. A `Mix` node accepts many inputs and sums
//! them, and any node's output can fan out to several destinations, so parallel
//! branches (parallel compression, blend-in saturation, dry/wet) are possible.
//! The processor walks the nodes in topological order, giving each its own
//! output buffer so branches can split and recombine.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::dsp::{
    Autotune, Chorus, Compressor, DeEsser, Delay, Denoise, Eq, Gate, HighPass, Limiter,
    PitchShifter, Reverb, Saturator, Scale, Smoothed, SmoothedGain, StereoReverb,
};
use crate::dsp::smooth::GLIDE_MS;
use crate::dsp::compressor::{Character, CompressorSettings, Detector};
use crate::dsp::deesser::{DeEsserSettings, DeessDetection, DeessMode};
use crate::dsp::eq::EqSettings;
use crate::dsp::gate::GateMode;
use crate::dsp::limiter::LimiterSettings;
use crate::dsp::chorus::{ChorusSettings, StereoChorus, StereoChorusSettings};
use crate::dsp::delay::DelaySettings;
use crate::dsp::reverb::{ReverbKind, ReverbSettings, StereoReverbSettings};
use crate::dsp::saturator::{SatKind, SaturatorSettings};
use crate::engine::GateOverride;
use crate::types::Sample;
use crate::SAMPLE_RATE;

pub type NodeId = u64;

/// Default gate lookahead in ms (also the value older presets get on load).
///
/// Measured on voice recordings with `examples/chain_eval.rs`: the voice
/// detection is about one frame ahead of the audio, so 5 ms keeps word starts
/// whole. Each millisecond here is a millisecond of delay.
fn default_gate_lookahead() -> f32 {
    5.0
}

/// Default wet mix for effects that older presets predate (fully wet).
fn default_full_mix() -> f32 {
    1.0
}

// Defaults for fields added in the DSP quality pass. Presets and sessions saved
// before it simply get the new behavior.

/// 24 dB/octave rumble filtering by default.
fn default_true() -> bool {
    true
}
/// A soft knee, in dB, wide enough to be smooth without sounding vague.
fn default_knee() -> f32 {
    6.0
}
fn default_comp_attack() -> f32 {
    10.0
}
fn default_comp_release() -> f32 {
    80.0
}
fn default_zero() -> f32 {
    0.0
}
/// Maximum de-essing, in dB. A cap keeps a loud "sss" from punching a hole.
fn default_deess_range() -> f32 {
    12.0
}
fn default_low_hz() -> f32 {
    crate::dsp::eq::DEFAULT_LOW_HZ
}
fn default_mid_hz() -> f32 {
    crate::dsp::eq::DEFAULT_MID_HZ
}
fn default_mid_q() -> f32 {
    crate::dsp::eq::DEFAULT_MID_Q
}
fn default_high_hz() -> f32 {
    crate::dsp::eq::DEFAULT_HIGH_HZ
}
/// Limiter lookahead in ms. Enough to catch a plosive, short enough not to
/// matter for live monitoring.
fn default_limiter_lookahead() -> f32 {
    2.0
}
fn default_limiter_release() -> f32 {
    100.0
}

// Gate and de-esser defaults. Presets from before these fields existed load
// with the same values a freshly added node gets.

/// The limiter DSP settings for a `NodeParams::Limiter`.
fn limiter_settings(p: &NodeParams) -> LimiterSettings {
    match *p {
        NodeParams::Limiter { ceiling_db, lookahead_ms, release_ms, drive_db, auto_release, true_peak } => {
            LimiterSettings { ceiling_db, lookahead_ms, release_ms, drive_db, auto_release, true_peak }
        }
        _ => LimiterSettings::default(),
    }
}

/// The EQ DSP settings for a `NodeParams::Eq`.
fn eq_settings(p: &NodeParams) -> EqSettings {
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

fn default_spread() -> f32 {
    0.5
}

fn stereo_reverb_settings(p: &NodeParams) -> StereoReverbSettings {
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

fn stereo_chorus_settings(p: &NodeParams) -> StereoChorusSettings {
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

fn default_chorus_base() -> f32 {
    18.0
}
fn default_one() -> u32 {
    1
}

fn default_tone_off() -> f32 {
    20_000.0
}

fn default_low_mid_hz() -> f32 {
    crate::dsp::eq::DEFAULT_LOW_MID_HZ
}

/// The de-esser DSP settings for a `NodeParams::DeEsser`.
fn deess_settings(p: &NodeParams) -> DeEsserSettings {
    match *p {
        NodeParams::DeEsser {
            threshold_db, ratio, split_hz, range_db, rel_threshold_db, q, mode, detection, listen,
        } => DeEsserSettings { split_hz, threshold_db, rel_threshold_db, ratio, range_db, q, mode, detection, listen },
        _ => DeEsserSettings::default(),
    }
}

fn default_deess_rel_threshold() -> f32 {
    -12.0
}
fn default_deess_q() -> f32 {
    1.2
}

/// The compressor DSP settings for a `NodeParams::Compressor`.
fn comp_settings(p: &NodeParams) -> CompressorSettings {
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

fn default_gate_ratio() -> f32 {
    3.0
}
fn default_gate_hysteresis() -> f32 {
    6.0
}

fn default_gate_threshold() -> f32 {
    -45.0
}
fn default_gate_range() -> f32 {
    -60.0
}
fn default_gate_attack() -> f32 {
    2.0
}
fn default_gate_hold() -> f32 {
    40.0
}
fn default_gate_release() -> f32 {
    120.0
}
fn default_deess_split() -> f32 {
    6800.0
}

/// The gate's UI range for its threshold, in dB.
const GATE_THRESHOLD_MIN_DB: f32 = -80.0;
const GATE_THRESHOLD_MAX_DB: f32 = 0.0;

/// Reads the gate threshold as `threshold_db`, or as the legacy linear
/// `threshold` field (an alias), which early presets stored as an amplitude
/// such as `0.02`.
///
/// The two shapes are told apart by sign: a dB threshold in the UI range is
/// never positive, and a linear amplitude above zero always is. A positive
/// value is converted with `20 * log10(x)` and clamped to the UI range.
fn deserialize_gate_threshold<'de, D>(deserializer: D) -> Result<f32, D::Error>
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

/// A processor for a `Vst3` node, supplied by the host app (which owns the
/// plugin instance). Lives behind a trait so core never depends on the VST3 /
/// Windows hosting layer.
pub trait AudioEffect: Send {
    fn process(&mut self, input: &[Sample], output: &mut [Sample]);
    /// Set a normalized (0..1) plugin parameter. No-op for built-ins.
    fn set_param(&mut self, _id: u32, _value: f64) {}

    /// Set the host tempo in BPM, for effects that follow it. No-op for
    /// built-ins.
    fn set_tempo(&mut self, _bpm: f64) {}

    /// Process a stereo block. All four slices have the same length. The
    /// default runs [`Self::process`] on the mean of both sides and sends the
    /// result to both sides, so a mono effect needs nothing more.
    fn process_stereo(&mut self, input: [&[Sample]; 2], output: [&mut [Sample]; 2]) {
        let [in_l, in_r] = input;
        let [out_l, out_r] = output;
        // The right output holds the mixed input until the left one is done.
        for ((m, l), r) in out_r.iter_mut().zip(in_l).zip(in_r) {
            *m = 0.5 * (l + r);
        }
        self.process(out_r, out_l);
        out_r.copy_from_slice(out_l);
    }

    /// True if the effect can give a different left and right output. The
    /// graph then treats its node as one that makes the signal stereo.
    fn stereo_out(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    Input,
    Output,
    HighPass,
    Denoise,
    Gate,
    DeEsser,
    Compressor,
    Eq,
    Saturator,
    /// The high-quality pitch/formant shifter (shown as "Pitch").
    PitchShift,
    Autotune,
    /// The original phase-vocoder shifter, kept as a creative node ("Warp").
    Pitch,
    Reverb,
    Delay,
    Chorus,
    Limiter,
    Gain,
    Makeup,
    Mix,
    Vst3,
    /// A reverb with a different tail on the left and the right.
    StereoReverb,
    /// A chorus that wobbles out of step on the left and the right.
    StereoChorus,
    /// Keeps one side of its input and sends it to both sides.
    TakeSide,
    /// Moves the signal to the left or the right (balance).
    Pan,
}

/// The side a [`NodeKind::TakeSide`] node keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Left,
    Right,
}

impl Side {
    pub const ALL: [Side; 2] = [Side::Left, Side::Right];

    pub fn label(self) -> &'static str {
        match self {
            Side::Left => "Left",
            Side::Right => "Right",
        }
    }
}

/// The left and right gains of a Pan node. Balance law: at 0 both are 1,
/// at -1 the right side is silent, at +1 the left side is silent.
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
}

impl NodeKind {
    /// Effect kinds the user can add (Input/Output are fixed).
    pub const EFFECTS: [NodeKind; 21] = [
        NodeKind::HighPass,
        NodeKind::Denoise,
        NodeKind::Gate,
        NodeKind::DeEsser,
        NodeKind::Compressor,
        NodeKind::Eq,
        NodeKind::Saturator,
        NodeKind::PitchShift,
        NodeKind::Autotune,
        NodeKind::Reverb,
        NodeKind::StereoReverb,
        NodeKind::Delay,
        NodeKind::Chorus,
        NodeKind::StereoChorus,
        NodeKind::Pitch,
        NodeKind::Limiter,
        NodeKind::Gain,
        NodeKind::Makeup,
        NodeKind::Mix,
        NodeKind::TakeSide,
        NodeKind::Pan,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NodeKind::Input => "Input",
            NodeKind::Output => "Output",
            NodeKind::HighPass => "High-pass",
            NodeKind::Denoise => "RNNoise",
            NodeKind::Gate => "Gate",
            NodeKind::DeEsser => "De-esser",
            NodeKind::Compressor => "Compressor",
            NodeKind::Eq => "EQ",
            NodeKind::Saturator => "Saturator",
            NodeKind::PitchShift => "Pitch",
            NodeKind::Pitch => "Warp",
            NodeKind::Autotune => "Autotune",
            NodeKind::Reverb => "Reverb",
            NodeKind::Delay => "Delay",
            NodeKind::Chorus => "Chorus",
            NodeKind::Limiter => "Limiter",
            NodeKind::Gain => "Gain",
            NodeKind::Makeup => "Makeup",
            NodeKind::Mix => "Mix",
            NodeKind::Vst3 => "VST3",
            NodeKind::StereoReverb => "Stereo Reverb",
            NodeKind::StereoChorus => "Stereo Chorus",
            NodeKind::TakeSide => "Take L/R",
            NodeKind::Pan => "Pan",
        }
    }

    /// True for a node that makes a stereo signal from a mono one. Every
    /// other node keeps the width of its input, except Take side (always
    /// mono) and Pan (stereo when it is not centred). See
    /// [`NodeParams::out_width`].
    pub fn makes_stereo(self) -> bool {
        matches!(self, NodeKind::StereoReverb | NodeKind::StereoChorus)
    }

    /// True for a built-in node that reads and writes both sides itself, so
    /// it never needs a second processor for the right side.
    fn handles_both_sides(self) -> bool {
        self.makes_stereo() || matches!(self, NodeKind::TakeSide | NodeKind::Pan)
    }

    pub fn default_params(self) -> NodeParams {
        match self {
            NodeKind::Input => NodeParams::Input,
            NodeKind::Output => NodeParams::Output,
            NodeKind::HighPass => NodeParams::HighPass { cutoff_hz: 85.0, steep: true, slope_db: 18 },
            NodeKind::Denoise => NodeParams::Denoise,
            NodeKind::Gate => NodeParams::Gate {
                threshold_db: default_gate_threshold(),
                range_db: default_gate_range(),
                attack_ms: default_gate_attack(),
                hold_ms: default_gate_hold(),
                release_ms: default_gate_release(),
                vad_gate: true,
                lookahead_ms: default_gate_lookahead(),
                mode: GateMode::Gate,
                ratio: default_gate_ratio(),
                hysteresis_db: 4.0,
                sc_hpf_hz: 80.0,
                sc_lpf_hz: 20_000.0,
            },
            NodeKind::DeEsser => NodeParams::DeEsser {
                threshold_db: -28.0,
                ratio: 4.0,
                split_hz: default_deess_split(),
                range_db: 8.0,
                rel_threshold_db: default_deess_rel_threshold(),
                q: default_deess_q(),
                mode: DeessMode::Split,
                detection: DeessDetection::Relative,
                listen: false,
            },
            // Gentle by default: a moderate ratio with a wide knee and an
            // unhurried release evens a voice out without announcing itself.
            NodeKind::Compressor => NodeParams::Compressor {
                threshold_db: -20.0,
                ratio: 2.5,
                knee_db: 8.0,
                attack_ms: 12.0,
                release_ms: 120.0,
                makeup_db: 0.0,
                mix: 1.0,
                detector: Detector::Rms,
                sc_hpf_hz: 80.0,
                auto_release: false,
                auto_makeup: false,
                character: Character::Clean,
            },
            NodeKind::Eq => NodeParams::Eq {
                low_db: 0.0,
                mid_db: 0.0,
                high_db: 0.0,
                low_hz: default_low_hz(),
                mid_hz: default_mid_hz(),
                mid_q: default_mid_q(),
                high_hz: default_high_hz(),
                low_bell: false,
                low_mid_db: 0.0,
                low_mid_hz: default_low_mid_hz(),
                low_mid_q: default_mid_q(),
                high_bell: false,
                proportional_q: false,
                output_db: 0.0,
            },
            NodeKind::Saturator => NodeParams::Saturator {
                drive: 2.0,
                mix: 0.25,
                kind: SatKind::Tube,
                bias: 0.2,
                tone_hz: 16_000.0,
                output_db: 0.0,
            },
            NodeKind::PitchShift => NodeParams::PitchShift {
                pitch_semitones: 0.0,
                formant_semitones: 0.0,
                mix: 1.0,
                preserve_formants: true,
            },
            NodeKind::Pitch => NodeParams::Pitch {
                pitch_semitones: 0.0,
                formant_semitones: 0.0,
                mix: 1.0,
                preserve_formants: false,
            },
            NodeKind::Autotune => NodeParams::Autotune {
                key: 0,
                scale: Scale::Major,
                strength: 0.9,
                speed_ms: 40.0,
                humanize: 0.3,
                ref_a: 440.0,
            },
            NodeKind::Reverb => NodeParams::Reverb {
                room_size: 0.5,
                damping: 0.4,
                mix: 0.2,
                kind: ReverbKind::Plate,
                predelay_ms: 20.0,
                lowcut_hz: 200.0,
                highcut_hz: 9000.0,
                modulation: 0.3,
            },
            NodeKind::Delay => NodeParams::Delay {
                time_ms: 280.0,
                feedback: 0.3,
                mix: 0.25,
                lowcut_hz: 150.0,
                highcut_hz: 5000.0,
                drive: 0.2,
                wow: 0.1,
                flutter: 0.05,
            },
            NodeKind::Chorus => NodeParams::Chorus {
                depth_ms: 2.0,
                rate_hz: 0.6,
                mix: 0.35,
                base_ms: 12.0,
                voices: 2,
                feedback: 0.0,
                highcut_hz: 10_000.0,
            },
            NodeKind::StereoReverb => NodeParams::StereoReverb {
                room_size: 0.5,
                damping: 0.4,
                mix: 0.2,
                kind: ReverbKind::Plate,
                predelay_ms: 20.0,
                lowcut_hz: 200.0,
                highcut_hz: 9000.0,
                modulation: 0.3,
                width: 1.0,
            },
            NodeKind::StereoChorus => NodeParams::StereoChorus {
                depth_ms: 2.0,
                rate_hz: 0.6,
                mix: 0.35,
                base_ms: 12.0,
                voices: 2,
                feedback: 0.0,
                highcut_hz: 10_000.0,
                spread: 0.5,
            },
            NodeKind::Limiter => NodeParams::Limiter {
                ceiling_db: -1.0,
                lookahead_ms: default_limiter_lookahead(),
                release_ms: default_limiter_release(),
                drive_db: 0.0,
                auto_release: false,
                true_peak: true,
            },
            NodeKind::Gain => NodeParams::Gain { gain_db: 0.0 },
            NodeKind::Makeup => NodeParams::Makeup { gain_db: 0.0 },
            NodeKind::Mix => NodeParams::Mix { gain_db: 0.0 },
            NodeKind::TakeSide => NodeParams::TakeSide { side: Side::Left },
            NodeKind::Pan => NodeParams::Pan { pan: 0.0 },
            NodeKind::Vst3 => NodeParams::Vst3 {
                binary: String::new(),
                class: String::new(),
                name: "VST3".into(),
                params: Vec::new(),
                state: Vst3State::default(),
                mono: false,
            },
        }
    }
}

/// Per-node parameters. The variant is the node's kind.
///
/// The full state of a hosted plugin as hex text: what its processor holds
/// and what its controller holds. Only the plugin can read the contents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vst3State {
    pub component: String,
    pub controller: String,
}

impl Vst3State {
    pub fn is_empty(&self) -> bool {
        self.component.is_empty() && self.controller.is_empty()
    }
}

/// Not `Copy` - `Vst3` carries owned strings (the plugin path + name).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NodeParams {
    Input,
    Output,
    HighPass {
        cutoff_hz: f32,
        /// 24 dB/octave instead of 12.
        #[serde(default = "default_true")]
        steep: bool,
        /// Slope in dB/octave (6 to 48). Zero, which is what older presets
        /// load as, means "use `steep`": 24 if set, else 12.
        #[serde(default)]
        slope_db: u32,
    },
    Denoise,
    Gate {
        /// Early presets stored a linear `threshold`; see
        /// [`deserialize_gate_threshold`].
        #[serde(
            alias = "threshold",
            default = "default_gate_threshold",
            deserialize_with = "deserialize_gate_threshold"
        )]
        threshold_db: f32,
        #[serde(default = "default_gate_range")]
        range_db: f32,
        #[serde(default = "default_gate_attack")]
        attack_ms: f32,
        #[serde(default = "default_gate_hold")]
        hold_ms: f32,
        #[serde(default = "default_gate_release")]
        release_ms: f32,
        #[serde(default = "default_true")]
        vad_gate: bool,
        #[serde(default = "default_gate_lookahead")]
        lookahead_ms: f32,
        #[serde(default)]
        mode: GateMode,
        /// Expander ratio (used in expander mode).
        #[serde(default = "default_gate_ratio")]
        ratio: f32,
        /// Gap between the open and close thresholds. Older presets had a
        /// fixed 6 dB.
        #[serde(default = "default_gate_hysteresis")]
        hysteresis_db: f32,
        /// Detector filters: the high-pass is off at 0, the low-pass at the
        /// top of its range.
        #[serde(default)]
        sc_hpf_hz: f32,
        #[serde(default = "default_tone_off")]
        sc_lpf_hz: f32,
    },
    DeEsser {
        threshold_db: f32,
        ratio: f32,
        #[serde(default = "default_deess_split")]
        split_hz: f32,
        /// Cap on how much the sibilance band may be pulled down.
        #[serde(default = "default_deess_range")]
        range_db: f32,
        #[serde(default = "default_deess_rel_threshold")]
        rel_threshold_db: f32,
        /// Width of the sibilance band. Older presets used a fixed 1.2.
        #[serde(default = "default_deess_q")]
        q: f32,
        #[serde(default)]
        mode: DeessMode,
        #[serde(default)]
        detection: DeessDetection,
        #[serde(default)]
        listen: bool,
    },
    Compressor {
        threshold_db: f32,
        ratio: f32,
        #[serde(default = "default_knee")]
        knee_db: f32,
        #[serde(default = "default_comp_attack")]
        attack_ms: f32,
        #[serde(default = "default_comp_release")]
        release_ms: f32,
        #[serde(default = "default_zero")]
        makeup_db: f32,
        /// Blend back toward dry: below 1.0 this is parallel compression.
        #[serde(default = "default_full_mix")]
        mix: f32,
        /// Older presets used RMS detection, no sidechain filter, a fixed
        /// release and manual make-up, so those are the load defaults.
        #[serde(default)]
        detector: Detector,
        #[serde(default)]
        sc_hpf_hz: f32,
        #[serde(default)]
        auto_release: bool,
        #[serde(default)]
        auto_makeup: bool,
        #[serde(default)]
        character: Character,
    },
    Eq {
        low_db: f32,
        mid_db: f32,
        high_db: f32,
        #[serde(default = "default_low_hz")]
        low_hz: f32,
        #[serde(default = "default_mid_hz")]
        mid_hz: f32,
        #[serde(default = "default_mid_q")]
        mid_q: f32,
        #[serde(default = "default_high_hz")]
        high_hz: f32,
        #[serde(default)]
        low_bell: bool,
        #[serde(default)]
        low_mid_db: f32,
        #[serde(default = "default_low_mid_hz")]
        low_mid_hz: f32,
        #[serde(default = "default_mid_q")]
        low_mid_q: f32,
        #[serde(default)]
        high_bell: bool,
        #[serde(default)]
        proportional_q: bool,
        #[serde(default)]
        output_db: f32,
    },
    Saturator {
        drive: f32,
        mix: f32,
        /// Older presets were the plain symmetric tanh with no tone filter.
        #[serde(default)]
        kind: SatKind,
        #[serde(default)]
        bias: f32,
        #[serde(default = "default_tone_off")]
        tone_hz: f32,
        #[serde(default)]
        output_db: f32,
    },
    Pitch {
        pitch_semitones: f32,
        formant_semitones: f32,
        #[serde(default = "default_full_mix")]
        mix: f32,
        #[serde(default)]
        preserve_formants: bool,
    },
    /// The high-quality pitch/formant shifter (bigger frame, higher overlap).
    PitchShift {
        pitch_semitones: f32,
        formant_semitones: f32,
        mix: f32,
        preserve_formants: bool,
    },
    /// Pitch correction. There is no formant-preservation switch: the PSOLA
    /// engine behind it keeps the vocal tract character inherently, so the flag
    /// older presets carry is simply ignored on load.
    Autotune {
        /// Key root, 0 = C.
        key: u8,
        scale: Scale,
        strength: f32,
        speed_ms: f32,
        /// Relaxes the retune on held notes so they keep their natural
        /// movement. Missing from older presets, which load with it off so they
        /// sound the same as before.
        #[serde(default)]
        humanize: f32,
        ref_a: f32,
    },
    Reverb {
        room_size: f32,
        damping: f32,
        mix: f32,
        /// Older presets were the Freeverb room with no pre-delay, filters or
        /// modulation.
        #[serde(default)]
        kind: ReverbKind,
        #[serde(default)]
        predelay_ms: f32,
        #[serde(default)]
        lowcut_hz: f32,
        #[serde(default = "default_tone_off")]
        highcut_hz: f32,
        #[serde(default)]
        modulation: f32,
    },
    Delay {
        time_ms: f32,
        feedback: f32,
        mix: f32,
        /// Older presets were a clean digital echo: no filtering, saturation
        /// or modulation in the repeats.
        #[serde(default)]
        lowcut_hz: f32,
        #[serde(default = "default_tone_off")]
        highcut_hz: f32,
        #[serde(default)]
        drive: f32,
        #[serde(default)]
        wow: f32,
        #[serde(default)]
        flutter: f32,
    },
    Chorus {
        depth_ms: f32,
        rate_hz: f32,
        mix: f32,
        /// Older presets: one voice at an 18 ms center, no feedback, open top.
        #[serde(default = "default_chorus_base")]
        base_ms: f32,
        #[serde(default = "default_one")]
        voices: u32,
        #[serde(default)]
        feedback: f32,
        #[serde(default = "default_tone_off")]
        highcut_hz: f32,
    },
    Limiter {
        ceiling_db: f32,
        /// How far ahead the limiter looks. This is what lets it turn the gain
        /// down before a peak arrives instead of clipping it.
        #[serde(default = "default_limiter_lookahead")]
        lookahead_ms: f32,
        #[serde(default = "default_limiter_release")]
        release_ms: f32,
        #[serde(default)]
        drive_db: f32,
        #[serde(default)]
        auto_release: bool,
        /// Older limiters always detected true peaks.
        #[serde(default = "default_true")]
        true_peak: bool,
    },
    Gain { gain_db: f32 },
    Makeup { gain_db: f32 },
    /// Sums all of its inputs (parallel/blend routing), with an output trim.
    Mix { gain_db: f32 },
    /// A hosted VST3 plugin. `params` persists edited (id, normalized) values so
    /// presets remember the plugin's settings; re-applied on instantiation.
    /// `state` is the plugin's own full state, which also holds what is not a
    /// parameter. Older presets have none and load from `params` alone.
    Vst3 {
        binary: String,
        /// The class id of the plugin in `binary` (32 hex characters). One
        /// file can hold many plugins. Empty in older presets, which means
        /// the first plugin in the file.
        #[serde(default)]
        class: String,
        name: String,
        params: Vec<(u32, f64)>,
        #[serde(default)]
        state: Vst3State,
        /// Mix the plugin's output to mono, so the effects after it run one
        /// time and not one time for each side.
        #[serde(default)]
        mono: bool,
    },
    /// The reverb with a wide tail. The fields are the same as for `Reverb`.
    StereoReverb {
        room_size: f32,
        damping: f32,
        mix: f32,
        kind: ReverbKind,
        predelay_ms: f32,
        lowcut_hz: f32,
        highcut_hz: f32,
        modulation: f32,
        /// 0 to 1: how far apart the left and right tails are.
        #[serde(default = "default_full_mix")]
        width: f32,
    },
    /// The chorus with a different wobble on each side. The fields are the
    /// same as for `Chorus`.
    StereoChorus {
        depth_ms: f32,
        rate_hz: f32,
        mix: f32,
        base_ms: f32,
        voices: u32,
        feedback: f32,
        highcut_hz: f32,
        /// 0 to 1: how far out of step the two sides are.
        #[serde(default = "default_spread")]
        spread: f32,
    },
    /// Keeps one side of the input and sends it to both sides. The output
    /// is always mono, so the effects after it run one time.
    TakeSide {
        #[serde(default)]
        side: Side,
    },
    /// Balance: -1 is left only, 0 changes nothing, +1 is right only. See
    /// [`pan_gains`].
    Pan {
        #[serde(default)]
        pan: f32,
    },
}

impl NodeParams {
    /// Whether the output of this built-in node is stereo, given the width
    /// of its input, when the node is not bypassed. A `Vst3` node gets its
    /// width from its plugin, so it is not covered here.
    pub fn out_width(&self, wide_in: bool) -> bool {
        match self {
            NodeParams::TakeSide { .. } => false,
            NodeParams::Pan { pan } => wide_in || *pan != 0.0,
            other => wide_in || other.kind().makes_stereo(),
        }
    }

    pub fn kind(&self) -> NodeKind {
        match self {
            NodeParams::Input => NodeKind::Input,
            NodeParams::Output => NodeKind::Output,
            NodeParams::HighPass { .. } => NodeKind::HighPass,
            NodeParams::Denoise => NodeKind::Denoise,
            NodeParams::Gate { .. } => NodeKind::Gate,
            NodeParams::DeEsser { .. } => NodeKind::DeEsser,
            NodeParams::Compressor { .. } => NodeKind::Compressor,
            NodeParams::Eq { .. } => NodeKind::Eq,
            NodeParams::Saturator { .. } => NodeKind::Saturator,
            NodeParams::Pitch { .. } => NodeKind::Pitch,
            NodeParams::PitchShift { .. } => NodeKind::PitchShift,
            NodeParams::Autotune { .. } => NodeKind::Autotune,
            NodeParams::Reverb { .. } => NodeKind::Reverb,
            NodeParams::Delay { .. } => NodeKind::Delay,
            NodeParams::Chorus { .. } => NodeKind::Chorus,
            NodeParams::Limiter { .. } => NodeKind::Limiter,
            NodeParams::Gain { .. } => NodeKind::Gain,
            NodeParams::Makeup { .. } => NodeKind::Makeup,
            NodeParams::Mix { .. } => NodeKind::Mix,
            NodeParams::Vst3 { .. } => NodeKind::Vst3,
            NodeParams::StereoReverb { .. } => NodeKind::StereoReverb,
            NodeParams::StereoChorus { .. } => NodeKind::StereoChorus,
            NodeParams::TakeSide { .. } => NodeKind::TakeSide,
            NodeParams::Pan { .. } => NodeKind::Pan,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub params: NodeParams,
    pub bypass: bool,
    pub pos: [f32; 2],
    /// When set, the engine outputs this node's signal alone (for auditioning).
    /// Exclusive: setting one clears the others.
    #[serde(default)]
    pub solo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub from: NodeId,
    pub to: NodeId,
}

/// Most nodes a loaded graph may hold. Far above any real chain, low enough
/// that a shared file cannot ask the audio thread to build thousands of reverbs.
pub const MAX_NODES: usize = 256;
/// Most connections a loaded graph may hold.
pub const MAX_CONNECTIONS: usize = 4 * MAX_NODES;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)] // tolerate fields added in newer versions
pub struct Graph {
    pub nodes: Vec<Node>,
    pub connections: Vec<Connection>,
    next_id: NodeId,
}

/// The nodes [`Graph::split_lr_after`] adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitIds {
    pub take_l: NodeId,
    pub take_r: NodeId,
    pub pan_l: NodeId,
    pub pan_r: NodeId,
    pub mix: NodeId,
}

impl Default for Graph {
    fn default() -> Self {
        Self::default_chain()
    }
}

impl Graph {
    /// The familiar fixed chain as a wired graph: Input → HPF → RNNoise → Gate →
    /// De-ess → Comp → EQ → Makeup → Output, laid out left to right.
    pub fn default_chain() -> Self {
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        let kinds = [
            NodeKind::Input,
            NodeKind::HighPass,
            NodeKind::Denoise,
            NodeKind::Gate,
            NodeKind::DeEsser,
            NodeKind::Compressor,
            NodeKind::Eq,
            NodeKind::Makeup,
            NodeKind::Output,
        ];
        let mut prev: Option<NodeId> = None;
        for (i, kind) in kinds.iter().enumerate() {
            let pos = [40.0 + i as f32 * 150.0, 120.0];
            let id = g.add_node(kind.default_params(), pos);
            if let Some(p) = prev {
                g.connect(p, id);
            }
            prev = Some(id);
        }
        g
    }

    /// Build a linear chain: Input, then each effect in order, then Output.
    pub fn linear(effects: Vec<NodeParams>) -> Self {
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        let mut prev: Option<NodeId> = None;
        let mut all = Vec::with_capacity(effects.len() + 2);
        all.push(NodeParams::Input);
        all.extend(effects);
        all.push(NodeParams::Output);
        for (i, params) in all.into_iter().enumerate() {
            let id = g.add_node(params, [40.0 + i as f32 * 150.0, 120.0]);
            if let Some(p) = prev {
                g.connect(p, id);
            }
            prev = Some(id);
        }
        g
    }

    pub fn add_node(&mut self, params: NodeParams, pos: [f32; 2]) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        self.nodes.push(Node { id, params, bypass: false, pos, solo: false });
        id
    }

    /// Solo a node exclusively (clears any other solo), or clear all solos.
    pub fn set_solo(&mut self, id: NodeId, on: bool) {
        for n in &mut self.nodes {
            n.solo = on && n.id == id;
        }
    }

    /// The currently soloed node, if any.
    pub fn solo_node(&self) -> Option<NodeId> {
        self.nodes.iter().find(|n| n.solo).map(|n| n.id)
    }

    pub fn remove_node(&mut self, id: NodeId) {
        // Input/Output are permanent.
        if matches!(self.kind_of(id), Some(NodeKind::Input) | Some(NodeKind::Output)) {
            return;
        }
        self.nodes.retain(|n| n.id != id);
        self.connections.retain(|c| c.from != id && c.to != id);
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn kind_of(&self, id: NodeId) -> Option<NodeKind> {
        self.node(id).map(|n| n.params.kind())
    }

    /// Connect `from`'s output to `to`'s input. Most nodes take a single source,
    /// so an existing connection into `to` is replaced; a `Mix` node accepts many
    /// inputs and sums them, so connections accumulate (deduped). Self-loops and
    /// feeding the Input node are rejected. A node's output may fan out to many
    /// destinations (that's how you "split" a signal - no dedicated node needed).
    pub fn connect(&mut self, from: NodeId, to: NodeId) {
        if from == to || self.kind_of(to) == Some(NodeKind::Input) {
            return;
        }
        if self.kind_of(to) == Some(NodeKind::Mix) {
            // Multi-input: keep prior sources, just avoid a duplicate edge.
            self.connections.retain(|c| !(c.from == from && c.to == to));
        } else {
            self.connections.retain(|c| c.to != to);
        }
        self.connections.push(Connection { from, to });
    }

    pub fn disconnect_into(&mut self, to: NodeId) {
        self.connections.retain(|c| c.to != to);
    }

    /// Remove all wires that leave a node.
    pub fn disconnect_from(&mut self, from: NodeId) {
        self.connections.retain(|c| c.from != from);
    }

    /// The nodes a node feeds, in wire order, each one time.
    fn targets(&self, from: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        for c in self.connections.iter().filter(|c| c.from == from) {
            if !out.contains(&c.to) {
                out.push(c.to);
            }
        }
        out
    }

    /// The nodes that feed a node, in wire order, each one time.
    fn sources(&self, to: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        for c in self.connections.iter().filter(|c| c.to == to) {
            if !out.contains(&c.from) {
                out.push(c.from);
            }
        }
        out
    }

    /// True if a path of wires goes from `from` to `to`.
    fn reaches(&self, from: NodeId, to: NodeId) -> bool {
        let mut stack = vec![from];
        let mut seen = Vec::new();
        while let Some(n) = stack.pop() {
            if n == to {
                return true;
            }
            if seen.contains(&n) {
                continue;
            }
            seen.push(n);
            stack.extend(self.connections.iter().filter(|c| c.from == n).map(|c| c.to));
        }
        false
    }

    /// True if the graph can take `nodes` more nodes and `wires` more wires.
    fn has_room(&self, nodes: usize, wires: usize) -> bool {
        self.nodes.len() + nodes <= MAX_NODES && self.connections.len() + wires <= MAX_CONNECTIONS
    }

    /// Add one wire without the one-input rule of [`Graph::connect`]: the
    /// wires into a node are summed. Refuses a duplicate wire, a wire into
    /// the Input, a self-loop and a wire that makes a cycle.
    fn add_wire(&mut self, from: NodeId, to: NodeId) -> bool {
        if from == to
            || self.kind_of(to) == Some(NodeKind::Input)
            || self.connections.iter().any(|c| c.from == from && c.to == to)
            || self.reaches(to, from)
        {
            return false;
        }
        self.connections.push(Connection { from, to });
        true
    }

    /// Add a copy of a node: the same parameters and bypass, solo off, a
    /// little down and to the right, with no wires. Input and Output
    /// cannot be copied.
    pub fn duplicate_node(&mut self, id: NodeId) -> Option<NodeId> {
        let node = self.node(id)?;
        if matches!(node.params.kind(), NodeKind::Input | NodeKind::Output) || !self.has_room(1, 0) {
            return None;
        }
        let (params, bypass) = (node.params.clone(), node.bypass);
        let pos = [node.pos[0] + 30.0, node.pos[1] + 30.0];
        let copy = self.add_node(params, pos);
        if let Some(n) = self.node_mut(copy) {
            n.bypass = bypass;
        }
        Some(copy)
    }

    /// Add a node after `id`, on every wire that leaves `id`: `id` feeds
    /// the new node and the new node feeds each node `id` fed. With no
    /// wire out of `id`, the new node is simply wired after it. Not
    /// allowed after the Output node, or for an Input or Output node.
    pub fn insert_after(&mut self, id: NodeId, params: NodeParams, pos: [f32; 2]) -> Option<NodeId> {
        let kind = self.kind_of(id)?;
        if kind == NodeKind::Output
            || matches!(params.kind(), NodeKind::Input | NodeKind::Output)
            || !self.has_room(1, 1)
        {
            return None;
        }
        let targets = self.targets(id);
        let new = self.add_node(params, pos);
        self.disconnect_from(id);
        self.add_wire(id, new);
        for t in targets {
            self.add_wire(new, t);
        }
        Some(new)
    }

    /// Remove a node and wire each node that fed it to each node it fed,
    /// so the chain stays whole. Several sources into one node are summed,
    /// the same as through a Mix. Returns false, with nothing changed, for
    /// Input, Output, an unknown node, or when the wires would pass
    /// [`MAX_CONNECTIONS`].
    pub fn remove_node_joined(&mut self, id: NodeId) -> bool {
        match self.kind_of(id) {
            None | Some(NodeKind::Input) | Some(NodeKind::Output) => return false,
            Some(_) => {}
        }
        let (sources, targets) = (self.sources(id), self.targets(id));
        let own = self.connections.iter().filter(|c| c.from == id || c.to == id).count();
        if self.connections.len() - own + sources.len() * targets.len() > MAX_CONNECTIONS {
            return false;
        }
        self.remove_node(id);
        for &s in &sources {
            for &t in &targets {
                self.add_wire(s, t);
            }
        }
        true
    }

    /// Build an optional left/right split after node `id`: the signal goes
    /// to a Take L and a Take R node, each into a Pan node (fully left and
    /// fully right), and both Pans meet in a Mix. The wires that left `id`
    /// leave the Mix instead. With nothing added between the Takes and the
    /// Pans, the Mix gives back the signal of `id` unchanged.
    ///
    /// The new nodes go in two rows to the right of `id`, and the nodes
    /// after `id` move right to make space. Not allowed after the Output.
    pub fn split_lr_after(&mut self, id: NodeId) -> Option<SplitIds> {
        const COL: f32 = 200.0;
        const ROW: f32 = 50.0;
        let kind = self.kind_of(id)?;
        if kind == NodeKind::Output || !self.has_room(5, 6) {
            return None;
        }
        let [x, y] = self.node(id)?.pos;
        // Make space: the nodes after `id`, to its right, move three columns.
        let after: Vec<NodeId> = self.nodes.iter().map(|n| n.id).filter(|&n| n != id && self.reaches(id, n)).collect();
        for n in &mut self.nodes {
            if after.contains(&n.id) && n.pos[0] > x {
                n.pos[0] += 3.0 * COL;
            }
        }
        let targets = self.targets(id);
        let take_l = self.add_node(NodeParams::TakeSide { side: Side::Left }, [x + COL, y - ROW]);
        let take_r = self.add_node(NodeParams::TakeSide { side: Side::Right }, [x + COL, y + ROW]);
        let pan_l = self.add_node(NodeParams::Pan { pan: -1.0 }, [x + 2.0 * COL, y - ROW]);
        let pan_r = self.add_node(NodeParams::Pan { pan: 1.0 }, [x + 2.0 * COL, y + ROW]);
        let mix = self.add_node(NodeParams::Mix { gain_db: 0.0 }, [x + 3.0 * COL, y]);
        self.disconnect_from(id);
        for (from, to) in [(id, take_l), (id, take_r), (take_l, pan_l), (take_r, pan_r), (pan_l, mix), (pan_r, mix)] {
            self.add_wire(from, to);
        }
        for t in targets {
            self.add_wire(mix, t);
        }
        Some(SplitIds { take_l, take_r, pan_l, pan_r, mix })
    }

    pub fn upstream(&self, to: NodeId) -> Option<NodeId> {
        self.connections.iter().find(|c| c.to == to).map(|c| c.from)
    }

    pub fn input_id(&self) -> Option<NodeId> {
        self.nodes.iter().find(|n| n.params.kind() == NodeKind::Input).map(|n| n.id)
    }

    pub fn output_id(&self) -> Option<NodeId> {
        self.nodes.iter().find(|n| n.params.kind() == NodeKind::Output).map(|n| n.id)
    }

    /// The active execution path, walking upstream from Output following the
    /// single-input chain. Useful for the linear channel-strip view; for the
    /// full DAG (parallel branches) use [`Graph::exec_order`].
    pub fn exec_path(&self) -> Vec<NodeId> {
        let Some(out) = self.output_id() else {
            return Vec::new();
        };
        let mut path = vec![out];
        let mut cur = out;
        while let Some(up) = self.upstream(cur) {
            if path.contains(&up) {
                break; // cycle guard
            }
            path.push(up);
            cur = up;
        }
        path.reverse();
        path
    }

    /// All direct inputs feeding each node (`to` → list of `from`s), in the
    /// order they were connected. Nodes with no inputs are absent.
    pub fn upstreams_map(&self) -> HashMap<NodeId, Vec<NodeId>> {
        let mut m: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        for c in &self.connections {
            m.entry(c.to).or_default().push(c.from);
        }
        m
    }

    /// A topological execution order over *all* nodes (Kahn's algorithm), so a
    /// node is always processed after every node that feeds it. Handles parallel
    /// branches and multi-input `Mix` nodes; any nodes in a cycle are appended
    /// last (defensive - the editor shouldn't create cycles).
    pub fn exec_order(&self) -> Vec<NodeId> {
        let mut indeg: HashMap<NodeId, usize> =
            self.nodes.iter().map(|n| (n.id, 0usize)).collect();
        for c in &self.connections {
            if let Some(d) = indeg.get_mut(&c.to) {
                *d += 1;
            }
        }
        // Seed with zero-in-degree nodes, preserving node declaration order.
        let mut queue: Vec<NodeId> =
            self.nodes.iter().filter(|n| indeg[&n.id] == 0).map(|n| n.id).collect();
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut qi = 0;
        while qi < queue.len() {
            let n = queue[qi];
            qi += 1;
            order.push(n);
            for c in &self.connections {
                if c.from == n {
                    if let Some(d) = indeg.get_mut(&c.to) {
                        *d -= 1;
                        if *d == 0 {
                            queue.push(c.to);
                        }
                    }
                }
            }
        }
        if order.len() < self.nodes.len() {
            for n in &self.nodes {
                if !order.contains(&n.id) {
                    order.push(n.id);
                }
            }
        }
        order
    }

    /// Where the signal is stereo: for each node, whether its input and its
    /// output have a different left and right. `plugin_stereo` gives the
    /// output width of the plugin of a `Vst3` node, or `None` while the
    /// plugin is not loaded (the node then passes its input through). The
    /// rules are the same as in [`GraphProcessor`].
    pub fn widths(&self, plugin_stereo: impl Fn(NodeId) -> Option<bool>) -> HashMap<NodeId, (bool, bool)> {
        let upstreams = self.upstreams_map();
        let mut out: HashMap<NodeId, (bool, bool)> = HashMap::new();
        for id in self.exec_order() {
            let Some(node) = self.node(id) else { continue };
            let wide_in = upstreams
                .get(&id)
                .is_some_and(|ups| ups.iter().any(|u| out.get(u).is_some_and(|w| w.1)));
            let wide_out = if node.bypass {
                wide_in
            } else if let NodeParams::Vst3 { mono, .. } = &node.params {
                !mono && plugin_stereo(id).unwrap_or(wide_in)
            } else {
                node.params.out_width(wide_in)
            };
            out.insert(id, (wide_in, wide_out));
        }
        out
    }

    /// Total delay the active chain adds, in samples.
    ///
    /// Several nodes buy their quality with time: noise reduction works a frame
    /// at a time, the gate and limiter look ahead so they can act *before* the
    /// sound that triggered them, and pitch work needs a window to analyze. None
    /// of that is avoidable, but it is worth being able to see, because it is
    /// the number that decides whether monitoring yourself feels immediate.
    pub fn latency_samples(&self) -> usize {
        self.latency_samples_at(0)
    }

    /// The delay the chain adds when the audio device hands over blocks of
    /// `block` samples. Noise reduction costs less when its frames line up
    /// with the blocks. `0` means the block size is not known, and gives the
    /// largest figure.
    pub fn latency_samples_at(&self, block: usize) -> usize {
        self.exec_path()
            .iter()
            .filter_map(|id| self.node(*id))
            .filter(|n| !n.bypass)
            .map(|n| node_latency(&n.params, block))
            .sum()
    }

    /// Check a graph read from a file before it reaches the audio thread.
    /// Presets are shared files, and the audio callback builds every node's
    /// state when a graph is applied, so the size must be bounded.
    pub fn check_limits(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.nodes.len() <= MAX_NODES,
            "graph has {} nodes; the limit is {MAX_NODES}",
            self.nodes.len()
        );
        anyhow::ensure!(
            self.connections.len() <= MAX_CONNECTIONS,
            "graph has {} connections; the limit is {MAX_CONNECTIONS}",
            self.connections.len()
        );
        Ok(())
    }

    /// Parse a graph from untrusted RON text (a preset or the saved session):
    /// numbers must be finite and the size within [`MAX_NODES`].
    pub fn from_ron(text: &str) -> anyhow::Result<Self> {
        crate::persist::reject_non_finite(text)?;
        let graph: Self = ron::from_str(text)?;
        graph.check_limits()?;
        Ok(graph)
    }

    /// A showcase chain using parallel routing: the cleaned voice is split into a
    /// dry path, a heavily-compressed parallel path, and a saturated path, all
    /// blended back together through a `Mix`, then EQ'd and limited. Demonstrates
    /// parallel compression, blend-in saturation, and wet/dry balance.
    pub fn parallel_demo() -> Self {
        use NodeParams as P;
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        // Front-end cleanup (linear).
        let input = g.add_node(P::Input, [40.0, 240.0]);
        let hpf = g.add_node(P::HighPass { cutoff_hz: 85.0, steep: true, slope_db: 18 }, [190.0, 240.0]);
        let denoise = g.add_node(P::Denoise, [340.0, 240.0]);
        let gate = g.add_node(
            P::Gate {
                threshold_db: -42.0,
                range_db: -60.0,
                attack_ms: 2.0,
                hold_ms: 40.0,
                release_ms: 120.0,
                vad_gate: true,
                lookahead_ms: default_gate_lookahead(),
                mode: GateMode::Gate,
                ratio: default_gate_ratio(),
                hysteresis_db: 4.0,
                sc_hpf_hz: 80.0,
                sc_lpf_hz: 20_000.0,
            },
            [490.0, 240.0],
        );
        // Three parallel branches off the cleaned signal.
        let dry = g.add_node(P::Gain { gain_db: -1.5 }, [690.0, 90.0]);
        // Crushed on purpose: this branch only ever sits well under the dry one,
        // which is what parallel compression is - density from underneath rather
        // than squashing the signal you actually hear.
        let comp = g.add_node(
            P::Compressor {
                threshold_db: -34.0,
                ratio: 8.0,
                knee_db: 4.0,
                attack_ms: 5.0,
                release_ms: 120.0,
                makeup_db: 0.0,
                mix: 1.0,
                detector: Detector::Peak,
                sc_hpf_hz: 100.0,
                auto_release: true,
                auto_makeup: false,
                character: Character::Fet,
            },
            [690.0, 240.0],
        );
        let comp_lvl = g.add_node(P::Gain { gain_db: -7.0 }, [860.0, 240.0]);
        let sat = g.add_node(
            P::Saturator { drive: 3.0, mix: 1.0, kind: SatKind::Tube, bias: 0.3, tone_hz: 14_000.0, output_db: 0.0 },
            [690.0, 380.0],
        );
        let sat_lvl = g.add_node(P::Gain { gain_db: -14.0 }, [860.0, 380.0]);
        // Blend the branches, then finish.
        let mix = g.add_node(P::Mix { gain_db: 0.0 }, [1040.0, 240.0]);
        let eq = g.add_node(
            P::Eq {
                low_db: 1.0,
                mid_db: 1.5,
                high_db: 2.0,
                low_hz: default_low_hz(),
                mid_hz: default_mid_hz(),
                mid_q: default_mid_q(),
                high_hz: default_high_hz(),
                low_bell: false,
                low_mid_db: 0.0,
                low_mid_hz: default_low_mid_hz(),
                low_mid_q: default_mid_q(),
                high_bell: false,
                proportional_q: false,
                output_db: 0.0,
            },
            [1210.0, 240.0],
        );
        let limiter = g.add_node(
            P::Limiter {
                ceiling_db: -1.0,
                lookahead_ms: default_limiter_lookahead(),
                release_ms: default_limiter_release(),
                drive_db: 0.0,
                auto_release: false,
                true_peak: true,
            },
            [1380.0, 240.0],
        );
        let output = g.add_node(P::Output, [1550.0, 240.0]);

        g.connect(input, hpf);
        g.connect(hpf, denoise);
        g.connect(denoise, gate);
        // Split the gate output three ways.
        g.connect(gate, dry);
        g.connect(gate, comp);
        g.connect(gate, sat);
        g.connect(comp, comp_lvl);
        g.connect(sat, sat_lvl);
        // Sum the branches.
        g.connect(dry, mix);
        g.connect(comp_lvl, mix);
        g.connect(sat_lvl, mix);
        g.connect(mix, eq);
        g.connect(eq, limiter);
        g.connect(limiter, output);
        g
    }
}

/// Delay a single node adds, in samples. Kept in step with each processor's own
/// `latency_samples`, but computable from parameters alone so the UI can report
/// the total without reaching into the audio thread.
fn node_latency(params: &NodeParams, block: usize) -> usize {
    match params {
        NodeParams::Denoise => Denoise::latency_for_block(block),
        NodeParams::Gate { lookahead_ms, .. } => crate::dsp::gate::lookahead_samples(*lookahead_ms, SAMPLE_RATE),
        NodeParams::Limiter { lookahead_ms, true_peak, .. } => {
            crate::dsp::limiter::lookahead_samples(*lookahead_ms, SAMPLE_RATE)
                + if *true_peak { crate::dsp::oversample::latency_for(4) } else { 0 }
        }
        NodeParams::Saturator { .. } => Saturator::latency(),
        // One analysis frame each, matching the sizes used to build them.
        NodeParams::Pitch { .. } => 1024,
        NodeParams::PitchShift { .. } => 2048,
        NodeParams::Autotune { .. } => crate::dsp::psola::latency_for(SAMPLE_RATE),
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// Stateful DSP for one node.
enum NodeProc {
    Passthrough,
    HighPass(HighPass),
    Denoise(Box<Denoise>),
    Gate { gate: Gate, vad_gate: bool },
    DeEsser(DeEsser),
    Compressor(Compressor),
    Eq(Eq),
    Saturator(Saturator),
    Pitch(Box<PitchShifter>),
    PitchShift(Box<PitchShifter>),
    Autotune(Box<Autotune>),
    Reverb(Box<Reverb>),
    Delay(Delay),
    Chorus(Chorus),
    Limiter(Limiter),
    Gain(SmoothedGain),
    Makeup(SmoothedGain),
    /// Output trim applied after the executor has summed the node's inputs.
    Mix(SmoothedGain),
    StereoReverb(Box<StereoReverb>),
    StereoChorus(Box<StereoChorus>),
    TakeSide(Side),
    /// The left and right gains, each gliding to its target.
    Pan { left: Smoothed, right: Smoothed },
}

impl NodeProc {
    fn new(params: &NodeParams) -> Self {
        match *params {
            // Input/Output are identity; Vst3 is handled by the effects map, not
            // a NodeProc - Passthrough is just a placeholder for those.
            NodeParams::Input | NodeParams::Output | NodeParams::Vst3 { .. } => {
                NodeProc::Passthrough
            }
            NodeParams::HighPass { cutoff_hz, steep, slope_db } => {
                NodeProc::HighPass(HighPass::new(SAMPLE_RATE, cutoff_hz, hpf_slope(steep, slope_db)))
            }
            NodeParams::Denoise => NodeProc::Denoise(Box::default()),
            NodeParams::Gate {
                threshold_db, range_db, attack_ms, hold_ms, release_ms, vad_gate, lookahead_ms,
                mode, ratio, hysteresis_db, sc_hpf_hz, sc_lpf_hz,
            } => {
                let mut gate = Gate::new(SAMPLE_RATE, threshold_db, range_db, attack_ms, hold_ms, release_ms, lookahead_ms);
                gate.set_extras(mode, ratio, hysteresis_db, sc_hpf_hz, sc_lpf_hz);
                NodeProc::Gate { gate, vad_gate }
            }
            NodeParams::DeEsser { .. } => NodeProc::DeEsser(DeEsser::new(SAMPLE_RATE, deess_settings(params))),
            NodeParams::Compressor { .. } => {
                NodeProc::Compressor(Compressor::new(SAMPLE_RATE, comp_settings(params)))
            }
            NodeParams::Eq { .. } => NodeProc::Eq(Eq::new(SAMPLE_RATE, eq_settings(params))),
            NodeParams::Saturator { drive, mix, kind, bias, tone_hz, output_db } => NodeProc::Saturator(
                Saturator::new(SAMPLE_RATE, SaturatorSettings { drive, mix, kind, bias, tone_hz, output_db }),
            ),
            NodeParams::Pitch { pitch_semitones, formant_semitones, mix, preserve_formants } => {
                // Legacy "Warp": small frame, low overlap (its lo-fi character).
                NodeProc::Pitch(Box::new(PitchShifter::new(
                    SAMPLE_RATE, 1024, 4, pitch_semitones, formant_semitones, mix, preserve_formants,
                )))
            }
            NodeParams::PitchShift { pitch_semitones, formant_semitones, mix, preserve_formants } => {
                // "Pitch": larger frame + high overlap for cleaner, natural shifts.
                NodeProc::PitchShift(Box::new(PitchShifter::new(
                    SAMPLE_RATE, 2048, 8, pitch_semitones, formant_semitones, mix, preserve_formants,
                )))
            }
            NodeParams::Autotune { key, scale, strength, speed_ms, humanize, ref_a } => {
                let mut a = Autotune::new(SAMPLE_RATE, key, scale, strength, speed_ms, ref_a);
                a.set_humanize(humanize);
                NodeProc::Autotune(Box::new(a))
            }
            NodeParams::Reverb { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation } => {
                NodeProc::Reverb(Box::new(Reverb::new(
                    SAMPLE_RATE,
                    ReverbSettings { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation },
                )))
            }
            NodeParams::Delay { time_ms, feedback, mix, lowcut_hz, highcut_hz, drive, wow, flutter } => {
                NodeProc::Delay(Delay::new(
                    SAMPLE_RATE,
                    DelaySettings { time_ms, feedback, mix, lowcut_hz, highcut_hz, drive, wow, flutter },
                ))
            }
            NodeParams::Chorus { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz } => NodeProc::Chorus(
                Chorus::new(SAMPLE_RATE, ChorusSettings { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz }),
            ),
            NodeParams::Limiter { .. } => {
                NodeProc::Limiter(Limiter::new(SAMPLE_RATE, limiter_settings(params)))
            }
            NodeParams::Gain { gain_db } => NodeProc::Gain(SmoothedGain::new(SAMPLE_RATE, gain_db)),
            NodeParams::Makeup { gain_db } => NodeProc::Makeup(SmoothedGain::new(SAMPLE_RATE, gain_db)),
            NodeParams::Mix { gain_db } => NodeProc::Mix(SmoothedGain::new(SAMPLE_RATE, gain_db)),
            NodeParams::StereoReverb { .. } => {
                NodeProc::StereoReverb(Box::new(StereoReverb::new(SAMPLE_RATE, stereo_reverb_settings(params))))
            }
            NodeParams::StereoChorus { .. } => {
                NodeProc::StereoChorus(Box::new(StereoChorus::new(SAMPLE_RATE, stereo_chorus_settings(params))))
            }
            NodeParams::TakeSide { side } => NodeProc::TakeSide(side),
            NodeParams::Pan { pan } => {
                let (l, r) = pan_gains(pan);
                NodeProc::Pan {
                    left: Smoothed::new(l, SAMPLE_RATE, GLIDE_MS),
                    right: Smoothed::new(r, SAMPLE_RATE, GLIDE_MS),
                }
            }
        }
    }

    fn kind(&self) -> NodeKind {
        match self {
            NodeProc::Passthrough => NodeKind::Input, // distinguished by graph, not here
            NodeProc::HighPass(_) => NodeKind::HighPass,
            NodeProc::Denoise(_) => NodeKind::Denoise,
            NodeProc::Gate { .. } => NodeKind::Gate,
            NodeProc::DeEsser(_) => NodeKind::DeEsser,
            NodeProc::Compressor(_) => NodeKind::Compressor,
            NodeProc::Eq(_) => NodeKind::Eq,
            NodeProc::Saturator(_) => NodeKind::Saturator,
            NodeProc::Pitch(_) => NodeKind::Pitch,
            NodeProc::PitchShift(_) => NodeKind::PitchShift,
            NodeProc::Autotune(_) => NodeKind::Autotune,
            NodeProc::Reverb(_) => NodeKind::Reverb,
            NodeProc::Delay(_) => NodeKind::Delay,
            NodeProc::Chorus(_) => NodeKind::Chorus,
            NodeProc::Limiter(_) => NodeKind::Limiter,
            NodeProc::Gain(_) => NodeKind::Gain,
            NodeProc::Makeup(_) => NodeKind::Makeup,
            NodeProc::Mix(_) => NodeKind::Mix,
            NodeProc::StereoReverb(_) => NodeKind::StereoReverb,
            NodeProc::StereoChorus(_) => NodeKind::StereoChorus,
            NodeProc::TakeSide(_) => NodeKind::TakeSide,
            NodeProc::Pan { .. } => NodeKind::Pan,
        }
    }

    /// Update params in place where possible (preserving filter state).
    fn set_params(&mut self, params: &NodeParams) {
        match (self, params) {
            (NodeProc::HighPass(b), NodeParams::HighPass { cutoff_hz, steep, slope_db }) => {
                b.configure(*cutoff_hz, hpf_slope(*steep, *slope_db));
            }
            (
                NodeProc::Gate { gate, vad_gate },
                NodeParams::Gate {
                    threshold_db, range_db, attack_ms, hold_ms, release_ms, vad_gate: vg, lookahead_ms,
                    mode, ratio, hysteresis_db, sc_hpf_hz, sc_lpf_hz,
                },
            ) => {
                gate.configure(*threshold_db, *range_db, *attack_ms, *hold_ms, *release_ms, *lookahead_ms);
                gate.set_extras(*mode, *ratio, *hysteresis_db, *sc_hpf_hz, *sc_lpf_hz);
                *vad_gate = *vg;
            }
            (NodeProc::DeEsser(d), p @ NodeParams::DeEsser { .. }) => {
                d.configure(deess_settings(p));
            }

            (NodeProc::Compressor(c), p @ NodeParams::Compressor { .. }) => {
                c.configure(comp_settings(p));
            }

            (NodeProc::Eq(eq), p @ NodeParams::Eq { .. }) => {
                eq.configure(eq_settings(p));
            }
            (NodeProc::Saturator(s), NodeParams::Saturator { drive, mix, kind, bias, tone_hz, output_db }) => {
                s.configure(SaturatorSettings {
                    drive: *drive,
                    mix: *mix,
                    kind: *kind,
                    bias: *bias,
                    tone_hz: *tone_hz,
                    output_db: *output_db,
                });
            }

            (NodeProc::Pitch(p), NodeParams::Pitch { pitch_semitones, formant_semitones, mix, preserve_formants })
            | (NodeProc::PitchShift(p), NodeParams::PitchShift { pitch_semitones, formant_semitones, mix, preserve_formants }) => {
                p.configure(*pitch_semitones, *formant_semitones, *mix, *preserve_formants);
            }
            (
                NodeProc::Autotune(a),
                NodeParams::Autotune { key, scale, strength, speed_ms, humanize, ref_a },
            ) => {
                a.configure(*key, *scale, *strength, *speed_ms, *ref_a);
                a.set_humanize(*humanize);
            }
            (
                NodeProc::Reverb(r),
                &NodeParams::Reverb { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation },
            ) => {
                r.configure(ReverbSettings { room_size, damping, mix, kind, predelay_ms, lowcut_hz, highcut_hz, modulation });
            }
            (NodeProc::Delay(d), &NodeParams::Delay { time_ms, feedback, mix, lowcut_hz, highcut_hz, drive, wow, flutter }) => {
                d.configure(DelaySettings { time_ms, feedback, mix, lowcut_hz, highcut_hz, drive, wow, flutter });
            }
            (NodeProc::Chorus(c), &NodeParams::Chorus { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz }) => {
                c.configure(ChorusSettings { depth_ms, rate_hz, mix, base_ms, voices, feedback, highcut_hz });
            }
            (NodeProc::Limiter(l), p @ NodeParams::Limiter { .. }) => {
                l.configure(limiter_settings(p));
            }
            (NodeProc::StereoReverb(r), p @ NodeParams::StereoReverb { .. }) => {
                r.configure(stereo_reverb_settings(p));
            }
            (NodeProc::StereoChorus(c), p @ NodeParams::StereoChorus { .. }) => {
                c.configure(stereo_chorus_settings(p));
            }
            (NodeProc::Gain(g), NodeParams::Gain { gain_db }) => {
                g.set_db(*gain_db);
            }
            (NodeProc::Makeup(g), NodeParams::Makeup { gain_db }) => {
                g.set_db(*gain_db);
            }
            (NodeProc::Mix(g), NodeParams::Mix { gain_db }) => {
                g.set_db(*gain_db);
            }
            (NodeProc::TakeSide(s), NodeParams::TakeSide { side }) => {
                *s = *side;
            }
            (NodeProc::Pan { left, right }, NodeParams::Pan { pan }) => {
                let (l, r) = pan_gains(*pan);
                left.set(l);
                right.set(r);
            }
            _ => {}
        }
    }

    fn process(
        &mut self,
        input: &[Sample],
        output: &mut [Sample],
        vad: &mut f32,
        gr_db: &mut f32,
        gate_override: GateOverride,
    ) {
        match self {
            NodeProc::Passthrough => output.copy_from_slice(input),
            NodeProc::HighPass(b) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = b.process(x);
                }
            }
            NodeProc::Denoise(d) => {
                // Whole blocks: the node adds no delay of its own when the
                // blocks are whole RNNoise frames.
                d.process_block(input, output);
                *vad = d.vad();
            }
            NodeProc::Gate { gate, vad_gate } => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = match gate_override {
                        GateOverride::ForceOpen => gate.process_gated(x, true),
                        GateOverride::ForceClosed => gate.process_gated(x, false),
                        GateOverride::Auto => {
                            if *vad_gate {
                                gate.process_voice(x, *vad)
                            } else {
                                gate.process(x)
                            }
                        }
                    };
                }
            }
            NodeProc::DeEsser(d) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = d.process(x);
                }
            }
            NodeProc::Compressor(c) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = c.process(x);
                }
                *gr_db = c.gain_reduction_db();
            }
            NodeProc::Eq(eq) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = eq.process(x);
                }
            }
            NodeProc::Saturator(s) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = s.process(x);
                }
            }
            NodeProc::Pitch(p) | NodeProc::PitchShift(p) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = p.process(x);
                }
            }
            NodeProc::Autotune(a) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = a.process(x);
                }
            }
            NodeProc::Reverb(r) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = r.process(x);
                }
            }
            NodeProc::Delay(d) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = d.process(x);
                }
            }
            NodeProc::Chorus(c) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = c.process(x);
                }
            }
            NodeProc::Limiter(l) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = l.process(x);
                }
            }
            NodeProc::Gain(g) | NodeProc::Makeup(g) | NodeProc::Mix(g) => {
                // For Mix, `input` is the executor's sum of the node's inputs;
                // `g` is the output trim.
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = g.process(x);
                }
            }
            // The executor runs these through `process_stereo`. As a mono
            // node, the two sides are mixed.
            NodeProc::StereoReverb(r) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    let (l, rt) = r.process(x, x);
                    *o = 0.5 * (l + rt);
                }
            }
            NodeProc::StereoChorus(c) => {
                for (o, &x) in output.iter_mut().zip(input) {
                    let (l, rt) = c.process(x, x);
                    *o = 0.5 * (l + rt);
                }
            }
            // As a mono node, the input is on both sides.
            NodeProc::TakeSide(_) => output.copy_from_slice(input),
            NodeProc::Pan { left, right } => {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = x * 0.5 * (left.next() + right.next());
                }
            }
        }
    }

    /// Run a node that makes its own left and right. Returns false for every
    /// other node, with nothing written.
    fn process_stereo(&mut self, input: [&[Sample]; 2], output: [&mut [Sample]; 2]) -> bool {
        let [in_l, in_r] = input;
        let [out_l, out_r] = output;
        let frames = in_l.iter().zip(in_r).zip(out_l.iter_mut().zip(out_r.iter_mut()));
        match self {
            NodeProc::StereoReverb(r) => {
                for ((&l, &rt), (ol, or)) in frames {
                    (*ol, *or) = r.process(l, rt);
                }
                true
            }
            NodeProc::StereoChorus(c) => {
                for ((&l, &rt), (ol, or)) in frames {
                    (*ol, *or) = c.process(l, rt);
                }
                true
            }
            NodeProc::TakeSide(side) => {
                let src = if *side == Side::Left { in_l } else { in_r };
                out_l.copy_from_slice(src);
                out_r.copy_from_slice(src);
                true
            }
            NodeProc::Pan { left, right } => {
                for ((&l, &rt), (ol, or)) in frames {
                    *ol = l * left.next();
                    *or = rt * right.next();
                }
                true
            }
            _ => false,
        }
    }
}

/// Executes a [`Graph`] on the audio thread.
///
/// The signal is stereo all the way through. The input is mono, so both sides
/// are the same until a node makes them differ (see
/// [`NodeKind::makes_stereo`]). After such a node, every mono effect runs one
/// time for each side, with its own state for the right side.
pub struct GraphProcessor {
    procs: HashMap<NodeId, NodeProc>,
    /// A second processor for the right side, for each node whose input is
    /// stereo.
    procs_right: HashMap<NodeId, NodeProc>,
    /// Host-supplied effects for `Vst3` nodes (installed via the handoff).
    effects: HashMap<NodeId, Box<dyn AudioEffect>>,
    /// Host tempo in BPM, given to each effect. See [`Self::set_tempo`].
    tempo: f64,
    kinds: HashMap<NodeId, NodeKind>,
    /// Topological execution order over all nodes.
    order: Vec<NodeId>,
    /// Direct inputs feeding each node (summed when more than one).
    upstreams: HashMap<NodeId, Vec<NodeId>>,
    /// True for each node whose input has a different left and right.
    stereo_in: HashMap<NodeId, bool>,
    /// True for each node whose output has a different left and right.
    stereo_out: HashMap<NodeId, bool>,
    /// The parameters of each built-in node, to make a right-side processor
    /// when the width changes without a new graph (a plugin installed).
    params: HashMap<NodeId, NodeParams>,
    /// `Vst3` nodes whose output is mixed to mono.
    mono_out: HashMap<NodeId, bool>,
    /// The Output node, if any.
    output: Option<NodeId>,
    /// A soloed node whose signal replaces the output, if any.
    solo: Option<NodeId>,
    /// Reusable per-node output buffers (left, right), so the DAG can fan out
    /// and merge. Both sides are always filled.
    node_bufs: HashMap<NodeId, [Vec<Sample>; 2]>,
    bypass: HashMap<NodeId, bool>,
    a: [Vec<Sample>; 2],
    b: [Vec<Sample>; 2],
    /// Right side scratch for the mono [`process`](Self::process).
    mono_right: Vec<Sample>,
    last_vad: f32,
    last_gr_db: f32,
    pub gate_override: GateOverride,
}

impl GraphProcessor {
    pub fn new(graph: &Graph) -> Self {
        let mut p = Self {
            procs: HashMap::new(),
            procs_right: HashMap::new(),
            effects: HashMap::new(),
            tempo: crate::config::DEFAULT_PLUGIN_TEMPO_BPM,
            kinds: HashMap::new(),
            order: Vec::new(),
            upstreams: HashMap::new(),
            stereo_in: HashMap::new(),
            stereo_out: HashMap::new(),
            params: HashMap::new(),
            mono_out: HashMap::new(),
            output: None,
            solo: None,
            node_bufs: HashMap::new(),
            bypass: HashMap::new(),
            a: [Vec::new(), Vec::new()],
            b: [Vec::new(), Vec::new()],
            mono_right: Vec::new(),
            last_vad: 0.0,
            last_gr_db: 0.0,
            gate_override: GateOverride::Auto,
        };
        p.apply_graph(graph);
        p
    }

    /// Install (or replace) the effect backing a `Vst3` node. Called from the
    /// audio thread after the host hands an instance across.
    ///
    /// Returns the effect that was there, if any. The caller decides where it
    /// is dropped: dropping a plugin shuts it down and frees memory, which
    /// does not belong on the audio thread.
    pub fn install_effect(&mut self, id: NodeId, mut effect: Box<dyn AudioEffect>) -> Option<Box<dyn AudioEffect>> {
        effect.set_tempo(self.tempo);
        let old = self.effects.insert(id, effect);
        // A stereo plugin makes the signal after it stereo.
        self.update_width();
        old
    }

    /// Take the effect of a node out. See [`Self::install_effect`] for why it
    /// is returned.
    pub fn remove_effect(&mut self, id: NodeId) -> Option<Box<dyn AudioEffect>> {
        let old = self.effects.remove(&id);
        self.update_width();
        old
    }

    /// Route a parameter edit to a node's effect.
    pub fn set_effect_param(&mut self, node: NodeId, param: u32, value: f64) {
        if let Some(effect) = self.effects.get_mut(&node) {
            effect.set_param(param, value);
        }
    }

    /// Set the host tempo in BPM for every installed effect, and for each
    /// effect installed later.
    pub fn set_tempo(&mut self, bpm: f64) {
        if bpm == self.tempo {
            return;
        }
        self.tempo = bpm;
        for effect in self.effects.values_mut() {
            effect.set_tempo(bpm);
        }
    }

    /// The host tempo in BPM that effects get.
    pub fn tempo(&self) -> f64 {
        self.tempo
    }

    /// Reconcile the runtime with an edited graph: add/remove node processors,
    /// update params in place (preserving state), and recompute the path.
    pub fn apply_graph(&mut self, graph: &Graph) {
        // Drop processors/effects/buffers for removed nodes.
        self.procs.retain(|id, _| graph.node(*id).is_some());
        self.procs_right.retain(|id, _| graph.node(*id).is_some());
        self.effects.retain(|id, _| graph.node(*id).is_some());
        self.kinds.retain(|id, _| graph.node(*id).is_some());
        self.node_bufs.retain(|id, _| graph.node(*id).is_some());
        self.bypass.retain(|id, _| graph.node(*id).is_some());
        self.params.retain(|id, _| graph.node(*id).is_some());
        self.mono_out.retain(|id, _| graph.node(*id).is_some());

        for node in &graph.nodes {
            self.bypass.insert(node.id, node.bypass);
            self.kinds.insert(node.id, node.params.kind());
            // Vst3 nodes are driven by the effects map, not a NodeProc.
            if let NodeParams::Vst3 { mono, .. } = &node.params {
                self.mono_out.insert(node.id, *mono);
                self.params.remove(&node.id);
                continue;
            }
            self.mono_out.remove(&node.id);
            match self.params.get_mut(&node.id) {
                Some(p) => p.clone_from(&node.params),
                None => {
                    self.params.insert(node.id, node.params.clone());
                }
            }
            if let Some(proc) = self.procs_right.get_mut(&node.id) {
                if same_kind(proc, node) {
                    proc.set_params(&node.params);
                }
            }
            match self.procs.get_mut(&node.id) {
                Some(proc) if same_kind(proc, node) => proc.set_params(&node.params),
                _ => {
                    self.procs.insert(node.id, NodeProc::new(&node.params));
                }
            }
        }
        self.order = graph.exec_order();
        self.upstreams = graph.upstreams_map();
        self.output = graph.output_id();
        self.solo = graph.solo_node();

        self.update_width();
    }

    /// Find where the signal is stereo, and give each mono effect with a
    /// stereo input its own processor for the right side. Runs when the graph
    /// changes and when a plugin is installed or removed: the width of a
    /// plugin node is known only once its plugin is there.
    fn update_width(&mut self) {
        self.stereo_in.clear();
        self.stereo_out.clear();
        // In execution order, each node's inputs are known before the node
        // itself.
        for idx in 0..self.order.len() {
            let id = self.order[idx];
            let Some(kind) = self.kinds.get(&id).copied() else { continue };
            let bypassed = self.bypass.get(&id).copied().unwrap_or(false);
            let wide_in = self
                .upstreams
                .get(&id)
                .is_some_and(|ups| ups.iter().any(|u| self.stereo_out.get(u).copied().unwrap_or(false)));
            let wide_out = if bypassed {
                wide_in
            } else if kind == NodeKind::Vst3 {
                // A plugin that is not there passes its input through.
                let mono = self.mono_out.get(&id).copied().unwrap_or(false);
                !mono && self.effects.get(&id).map_or(wide_in, |e| e.stereo_out())
            } else {
                self.params.get(&id).map_or(wide_in || kind.makes_stereo(), |p| p.out_width(wide_in))
            };
            self.stereo_in.insert(id, wide_in);
            self.stereo_out.insert(id, wide_out);

            // A mono effect with a stereo input needs its own state for the
            // right side. A plugin and a node that makes stereo do not.
            let needs_right = wide_in
                && !kind.handles_both_sides()
                && !matches!(kind, NodeKind::Vst3 | NodeKind::Input | NodeKind::Output);
            let have_right = self.procs_right.get(&id).is_some_and(|p| p.kind() == kind);
            if needs_right && !have_right {
                if let Some(params) = self.params.get(&id) {
                    self.procs_right.insert(id, NodeProc::new(params));
                }
            } else if !needs_right {
                self.procs_right.remove(&id);
            }
        }
    }

    /// True if the output of a node has a different left and right, as far
    /// as the processor knows. For tests and diagnostics.
    pub fn is_stereo_out(&self, id: NodeId) -> bool {
        self.stereo_out.get(&id).copied().unwrap_or(false)
    }

    pub fn vad(&self) -> f32 {
        self.last_vad
    }

    pub fn gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    /// Process one block to a mono output: the two sides mixed. For a graph
    /// with no stereo node this is the signal itself.
    pub fn process(&mut self, input: &[Sample], output: &mut [Sample]) {
        let mut right = std::mem::take(&mut self.mono_right);
        right.resize(input.len(), 0.0);
        self.process_stereo(input, output, &mut right);
        for (o, r) in output.iter_mut().zip(&right) {
            *o = 0.5 * (*o + *r);
        }
        self.mono_right = right;
    }

    /// Process one block of mono input to a left and a right output. All
    /// three have the same length.
    pub fn process_stereo(&mut self, input: &[Sample], left: &mut [Sample], right: &mut [Sample]) {
        let n = input.len();
        if self.order.is_empty() {
            left.copy_from_slice(input);
            right.copy_from_slice(input);
            return;
        }
        // One reusable output buffer per node, plus the gather/scratch pair.
        for id in &self.order {
            for side in self.node_bufs.entry(*id).or_default() {
                side.resize(n, 0.0);
            }
        }
        for side in self.a.iter_mut().chain(self.b.iter_mut()) {
            side.resize(n, 0.0);
        }

        // Take the proc/effect maps out to satisfy the borrow checker while we
        // also touch a/b/last_vad. Cheap (pointer swap), no allocation.
        let mut procs = std::mem::take(&mut self.procs);
        let mut procs_right = std::mem::take(&mut self.procs_right);
        let mut effects = std::mem::take(&mut self.effects);
        let [a_l, a_r] = &mut self.a;
        let [b_l, b_r] = &mut self.b;

        for idx in 0..self.order.len() {
            let id = self.order[idx];
            let kind = self.kinds.get(&id).copied().unwrap_or(NodeKind::Output);
            let wide_in = self.stereo_in.get(&id).copied().unwrap_or(false);

            // -- Gather this node's input into `a` --
            if kind == NodeKind::Input {
                a_l[..n].copy_from_slice(input);
                a_r[..n].copy_from_slice(input);
            } else {
                match self.upstreams.get(&id) {
                    Some(ups) if !ups.is_empty() => {
                        let [first_l, first_r] = &self.node_bufs[&ups[0]];
                        a_l[..n].copy_from_slice(&first_l[..n]);
                        a_r[..n].copy_from_slice(&first_r[..n]);
                        for u in &ups[1..] {
                            let [src_l, src_r] = &self.node_bufs[u];
                            for (a, s) in a_l[..n].iter_mut().zip(&src_l[..n]) {
                                *a += s;
                            }
                            for (a, s) in a_r[..n].iter_mut().zip(&src_r[..n]) {
                                *a += s;
                            }
                        }
                    }
                    _ => {
                        a_l[..n].fill(0.0);
                        a_r[..n].fill(0.0);
                    }
                }
            }

            // -- Process `a` -> `b` --
            let bypassed = self.bypass.get(&id).copied().unwrap_or(false);
            if bypassed || kind == NodeKind::Input || kind == NodeKind::Output {
                b_l[..n].copy_from_slice(&a_l[..n]);
                b_r[..n].copy_from_slice(&a_r[..n]);
            } else if kind == NodeKind::Vst3 {
                // The plugin decides how it reads a stereo input and if its
                // output is stereo. See `AudioEffect::process_stereo`.
                match effects.get_mut(&id) {
                    Some(effect) => effect.process_stereo([&a_l[..n], &a_r[..n]], [&mut b_l[..n], &mut b_r[..n]]),
                    None => {
                        b_l[..n].copy_from_slice(&a_l[..n]);
                        b_r[..n].copy_from_slice(&a_r[..n]);
                    }
                }
                if self.mono_out.get(&id).copied().unwrap_or(false) {
                    for (l, r) in b_l[..n].iter_mut().zip(b_r[..n].iter_mut()) {
                        *l = 0.5 * (*l + *r);
                        *r = *l;
                    }
                }
            } else if let Some(proc) = procs.get_mut(&id) {
                if !proc.process_stereo([&a_l[..n], &a_r[..n]], [&mut b_l[..n], &mut b_r[..n]]) {
                    proc.process(
                        &a_l[..n],
                        &mut b_l[..n],
                        &mut self.last_vad,
                        &mut self.last_gr_db,
                        self.gate_override,
                    );
                    match procs_right.get_mut(&id) {
                        Some(right_proc) if wide_in => {
                            // The right side follows the left side's voice
                            // detection, and its meter readings are not kept.
                            let mut vad = self.last_vad;
                            let mut gr_db = 0.0;
                            right_proc.process(&a_r[..n], &mut b_r[..n], &mut vad, &mut gr_db, self.gate_override);
                        }
                        _ => b_r[..n].copy_from_slice(&b_l[..n]),
                    }
                }
            } else {
                b_l[..n].copy_from_slice(&a_l[..n]);
                b_r[..n].copy_from_slice(&a_r[..n]);
            }

            // -- Store `b` as this node's output --
            let [out_l, out_r] = self.node_bufs.get_mut(&id).unwrap();
            out_l[..n].copy_from_slice(&b_l[..n]);
            out_r[..n].copy_from_slice(&b_r[..n]);
        }
        self.procs = procs;
        self.procs_right = procs_right;
        self.effects = effects;

        // A soloed node's signal replaces the output, for auditioning one node.
        let soloed = self.solo.and_then(|s| self.node_bufs.get(&s));
        // Otherwise the Output node's buffer, or the raw input passed through
        // if the Output is unwired (so disconnecting it never goes silent).
        let wired = self
            .output
            .filter(|out| self.upstreams.get(out).is_some_and(|u| !u.is_empty()))
            .and_then(|out| self.node_bufs.get(&out));
        match soloed.or(wired) {
            Some([buf_l, buf_r]) => {
                left.copy_from_slice(&buf_l[..n]);
                right.copy_from_slice(&buf_r[..n]);
            }
            None => {
                left.copy_from_slice(input);
                right.copy_from_slice(input);
            }
        }

        // Last line of defense before the device and the virtual mic: a NaN or
        // inf from any node (or a plugin) becomes silence, never a noise burst.
        for v in left.iter_mut().chain(right.iter_mut()) {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
    }
}

fn same_kind(proc: &NodeProc, node: &Node) -> bool {
    let k = node.params.kind();
    if matches!(k, NodeKind::Input | NodeKind::Output) {
        matches!(proc, NodeProc::Passthrough)
    } else {
        proc.kind() == k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_samples_never_reach_the_output() {
        // Built in code (not from a file), so it skips the load-time check and
        // exercises the runtime guards. The limiter is bypassed to prove the
        // final output guard holds on its own.
        let mut g = Graph::linear(vec![
            NodeParams::Gain { gain_db: f32::INFINITY },
            NodeKind::Limiter.default_params(),
        ]);
        let mut proc = GraphProcessor::new(&g);
        let input: Vec<f32> = (0..4800).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
        let mut out = vec![0.0; input.len()];
        for _ in 0..10 {
            proc.process(&input, &mut out);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        }
        let lim = g.nodes.iter().find(|n| n.params.kind() == NodeKind::Limiter).unwrap().id;
        g.node_mut(lim).unwrap().bypass = true;
        proc.apply_graph(&g);
        for _ in 0..10 {
            proc.process(&input, &mut out);
            assert!(out.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn graph_from_ron_refuses_poisoned_sessions() {
        assert!(Graph::from_ron("(nodes: [(id: 1, params: Gain(gain_db: NaN), bypass: false, pos: (0.0, 0.0))])").is_err());
        let text = ron::ser::to_string(&Graph::default_chain()).unwrap();
        assert_eq!(Graph::from_ron(&text).unwrap(), Graph::default_chain());
    }
    #[test]
    fn default_chain_path_is_linear_input_to_output() {
        let g = Graph::default_chain();
        let path = g.exec_path();
        assert_eq!(g.kind_of(path[0]), Some(NodeKind::Input));
        assert_eq!(g.kind_of(*path.last().unwrap()), Some(NodeKind::Output));
        assert_eq!(path.len(), 9);
    }

    #[test]
    fn processes_without_panicking_and_changes_signal() {
        let g = Graph::default_chain();
        let mut proc = GraphProcessor::new(&g);
        let input: Vec<f32> = (0..480).map(|n| 0.3 + 0.4 * (n as f32 * 0.05).sin()).collect();
        let mut out = vec![0.0; 480];
        proc.process(&input, &mut out);
        // HPF removes the DC offset -> mean moves toward zero.
        let in_mean: f32 = input.iter().sum::<f32>() / 480.0;
        let out_mean: f32 = out.iter().sum::<f32>() / 480.0;
        assert!(out_mean.abs() < in_mean.abs());
    }

    #[test]
    fn disconnected_output_passes_through() {
        let mut g = Graph::default_chain();
        let out = g.output_id().unwrap();
        g.disconnect_into(out);
        let mut proc = GraphProcessor::new(&g);
        let input = vec![0.5; 256];
        let mut output = vec![0.0; 256];
        proc.process(&input, &mut output);
        assert_eq!(input, output, "unwired output should pass the signal through");
    }

    #[test]
    fn vst3_node_routes_through_installed_effect() {
        // Input -> Vst3 -> Output
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        let inp = g.add_node(NodeParams::Input, [0.0, 0.0]);
        let vst = g.add_node(
            NodeParams::Vst3 { binary: "x".into(), class: String::new(), name: "Test".into(), params: Vec::new(), state: Default::default(), mono: false },
            [1.0, 0.0],
        );
        let out = g.add_node(NodeParams::Output, [2.0, 0.0]);
        g.connect(inp, vst);
        g.connect(vst, out);

        let mut proc = GraphProcessor::new(&g);
        let input = vec![0.25_f32; 64];
        let mut output = vec![0.0_f32; 64];

        // No effect installed yet -> the VST node passes through.
        proc.process(&input, &mut output);
        assert_eq!(output, input);

        // Install a doubling effect and confirm it's applied.
        struct Double;
        impl AudioEffect for Double {
            fn process(&mut self, input: &[f32], output: &mut [f32]) {
                for (o, &x) in output.iter_mut().zip(input) {
                    *o = x * 2.0;
                }
            }
        }
        proc.install_effect(vst, Box::new(Double));
        proc.process(&input, &mut output);
        assert!(output.iter().all(|&x| (x - 0.5).abs() < 1e-6), "effect not applied");

        // Remove it -> passthrough again.
        proc.remove_effect(vst);
        proc.process(&input, &mut output);
        assert_eq!(output, input);
    }

    #[test]
    fn effects_get_the_tempo_now_and_when_installed_later() {
        use std::sync::{Arc, Mutex};
        struct Tempo(Arc<Mutex<Vec<f64>>>);
        impl AudioEffect for Tempo {
            fn process(&mut self, input: &[f32], output: &mut [f32]) {
                output.copy_from_slice(input);
            }
            fn set_tempo(&mut self, bpm: f64) {
                self.0.lock().unwrap().push(bpm);
            }
        }
        let vst3 = || NodeParams::Vst3 {
            binary: "x".into(),
            class: String::new(),
            name: "Test".into(),
            params: Vec::new(),
            state: Default::default(),
            mono: false,
        };
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        let inp = g.add_node(NodeParams::Input, [0.0, 0.0]);
        let a = g.add_node(vst3(), [1.0, 0.0]);
        let b = g.add_node(vst3(), [2.0, 0.0]);
        let out = g.add_node(NodeParams::Output, [3.0, 0.0]);
        g.connect(inp, a);
        g.connect(a, b);
        g.connect(b, out);

        let mut proc = GraphProcessor::new(&g);
        assert_eq!(proc.tempo(), crate::config::DEFAULT_PLUGIN_TEMPO_BPM);
        let seen_a = Arc::new(Mutex::new(Vec::new()));
        proc.install_effect(a, Box::new(Tempo(Arc::clone(&seen_a))));
        // An effect gets the current tempo when it is installed.
        assert_eq!(*seen_a.lock().unwrap(), vec![120.0]);

        proc.set_tempo(90.0);
        assert_eq!(*seen_a.lock().unwrap(), vec![120.0, 90.0]);
        // The same tempo again is not sent again.
        proc.set_tempo(90.0);
        assert_eq!(seen_a.lock().unwrap().len(), 2);

        // An effect installed later gets the tempo set before it.
        let seen_b = Arc::new(Mutex::new(Vec::new()));
        proc.install_effect(b, Box::new(Tempo(Arc::clone(&seen_b))));
        assert_eq!(*seen_b.lock().unwrap(), vec![90.0]);
    }

    #[test]
    fn mix_node_sums_fanned_out_inputs() {
        // Input fans out to two unity-gain branches that recombine in a Mix.
        let mut g = Graph { nodes: Vec::new(), connections: Vec::new(), next_id: 1 };
        let inp = g.add_node(NodeParams::Input, [0.0, 0.0]);
        let a = g.add_node(NodeParams::Gain { gain_db: 0.0 }, [1.0, 0.0]);
        let b = g.add_node(NodeParams::Gain { gain_db: 0.0 }, [1.0, 1.0]);
        let mix = g.add_node(NodeParams::Mix { gain_db: 0.0 }, [2.0, 0.0]);
        let out = g.add_node(NodeParams::Output, [3.0, 0.0]);
        g.connect(inp, a);
        g.connect(inp, b);
        g.connect(a, mix);
        g.connect(b, mix);
        g.connect(mix, out);
        // The Mix should accept both inputs (multi-input), unlike a normal node.
        assert_eq!(g.upstreams_map().get(&mix).map(|v| v.len()), Some(2));

        let mut proc = GraphProcessor::new(&g);
        let input = vec![0.25_f32; 64];
        let mut output = vec![0.0_f32; 64];
        proc.process(&input, &mut output);
        assert!(output.iter().all(|&x| (x - 0.5).abs() < 1e-6), "Mix should sum the two branches");
    }

    #[test]
    fn parallel_demo_processes_cleanly() {
        let g = Graph::parallel_demo();
        // Topological order must cover every node and never be empty.
        assert_eq!(g.exec_order().len(), g.nodes.len());
        let mut proc = GraphProcessor::new(&g);
        let input: Vec<f32> = (0..480).map(|n| 0.4 * (n as f32 * 0.05).sin()).collect();
        let mut out = vec![0.0; 480];
        proc.process(&input, &mut out);
        assert!(out.iter().all(|x| x.is_finite()), "no NaN/inf from the parallel chain");
    }

    #[test]
    fn loads_tolerantly_when_a_field_is_absent() {
        // Simulates an older file that predates a field (here, `next_id`): the
        // `#[serde(default)]` on Graph fills it instead of failing the load.
        let g: Graph = ron::from_str("(nodes: [], connections: [])").expect("should load");
        assert!(g.nodes.is_empty());
    }

    /// Files written by the previous release must still load. Every field added
    /// in the DSP quality pass has to fall back to a sensible default, and the
    /// one field that was *removed* (autotune's formant switch, now inherent)
    /// has to be tolerated rather than rejected.
    #[test]
    fn loads_a_graph_saved_before_the_dsp_overhaul() {
        let old = r#"(
            nodes: [
                (id: 1, params: Input, bypass: false, pos: (0.0, 0.0)),
                (id: 2, params: HighPass(cutoff_hz: 80.0), bypass: false, pos: (1.0, 0.0)),
                (id: 3, params: DeEsser(threshold_db: -28.0, ratio: 4.0, split_hz: 6500.0), bypass: false, pos: (2.0, 0.0)),
                (id: 4, params: Compressor(threshold_db: -18.0, ratio: 3.0), bypass: false, pos: (3.0, 0.0)),
                (id: 5, params: Eq(low_db: 1.0, mid_db: 0.0, high_db: 2.0), bypass: false, pos: (4.0, 0.0)),
                (id: 6, params: Autotune(key: 2, scale: Minor, strength: 0.8, speed_ms: 30.0, preserve_formants: true, ref_a: 440.0), bypass: false, pos: (5.0, 0.0)),
                (id: 7, params: Limiter(ceiling_db: -1.0), bypass: false, pos: (6.0, 0.0)),
                (id: 8, params: Output, bypass: false, pos: (7.0, 0.0)),
            ],
            connections: [(from: 1, to: 2), (from: 2, to: 8)],
            next_id: 9,
        )"#;
        let g: Graph = ron::from_str(old).expect("an older graph should still load");
        assert_eq!(g.nodes.len(), 8);

        match g.node(2).unwrap().params {
            NodeParams::HighPass { cutoff_hz, steep, slope_db } => {
                assert_eq!(cutoff_hz, 80.0);
                assert_eq!(hpf_slope(steep, slope_db), 24, "older steep presets keep 24 dB/oct");
                assert!(steep, "older high-pass should adopt the steeper default");
            }
            ref other => panic!("wrong node: {other:?}"),
        }
        match g.node(3).unwrap().params {
            NodeParams::DeEsser { range_db, split_hz, .. } => {
                assert_eq!(split_hz, 6500.0);
                assert_eq!(range_db, default_deess_range());
            }
            ref other => panic!("wrong node: {other:?}"),
        }
        match g.node(4).unwrap().params {
            NodeParams::Compressor {
                threshold_db, ratio, knee_db, attack_ms, release_ms, makeup_db, mix,
                detector, sc_hpf_hz, auto_release, auto_makeup, character,
            } => {
                assert_eq!((threshold_db, ratio), (-18.0, 3.0));
                assert_eq!(detector, Detector::Rms, "older compressors used RMS detection");
                assert_eq!(sc_hpf_hz, 0.0, "older compressors had no sidechain filter");
                assert!(!auto_release && !auto_makeup);
                assert_eq!(character, Character::Clean);
                assert_eq!(knee_db, default_knee());
                assert_eq!(attack_ms, default_comp_attack());
                assert_eq!(release_ms, default_comp_release());
                assert_eq!(makeup_db, 0.0);
                assert_eq!(mix, 1.0, "an old compressor must stay fully wet");
            }
            ref other => panic!("wrong node: {other:?}"),
        }
        match g.node(5).unwrap().params {
            NodeParams::Eq { low_db, high_db, low_hz, mid_hz, mid_q, high_hz, .. } => {
                assert_eq!((low_db, high_db), (1.0, 2.0));
                // The old EQ's fixed centers become the new defaults, so the
                // preset still sounds the way its author left it.
                assert_eq!(low_hz, default_low_hz());
                assert_eq!(mid_hz, default_mid_hz());
                assert_eq!(mid_q, default_mid_q());
                assert_eq!(high_hz, default_high_hz());
            }
            ref other => panic!("wrong node: {other:?}"),
        }
        match g.node(6).unwrap().params {
            // The dropped `preserve_formants` field must be ignored, not fatal.
            NodeParams::Autotune { key, strength, humanize, .. } => {
                assert_eq!(key, 2);
                assert_eq!(strength, 0.8);
                assert_eq!(humanize, 0.0, "older presets must keep their old behavior");
            }
            ref other => panic!("wrong node: {other:?}"),
        }
        match g.node(7).unwrap().params {
            NodeParams::Limiter { ceiling_db, lookahead_ms, release_ms, true_peak, drive_db, .. } => {
                assert!(true_peak, "older limiters detected true peaks");
                assert_eq!(drive_db, 0.0);
                assert_eq!(ceiling_db, -1.0);
                assert_eq!(lookahead_ms, default_limiter_lookahead());
                assert_eq!(release_ms, default_limiter_release());
            }
            ref other => panic!("wrong node: {other:?}"),
        }

        // And it has to actually run.
        let mut proc = GraphProcessor::new(&g);
        let input: Vec<f32> = (0..480).map(|n| 0.3 * (n as f32 * 0.05).sin()).collect();
        let mut out = vec![0.0; 480];
        proc.process(&input, &mut out);
        assert!(out.iter().all(|x| x.is_finite()));
    }

    /// Parses one node's `params` the way a preset file stores it.
    fn params_from_ron(s: &str) -> NodeParams {
        ron::from_str(s).unwrap_or_else(|e| panic!("legacy params should load: {e}
{s}"))
    }

    /// The gate from early presets (`default.ron`): a linear `threshold` and
    /// `vad_gate`, nothing else. The amplitude is converted to dB and the rest
    /// takes the current defaults.
    #[test]
    fn loads_the_legacy_linear_gate_threshold() {
        let old = r#"Gate(
                    threshold: 0.02,
                    vad_gate: true,
                )"#;
        match params_from_ron(old) {
            NodeParams::Gate {
                threshold_db, range_db, attack_ms, hold_ms, release_ms, vad_gate, lookahead_ms,
                mode, hysteresis_db, sc_hpf_hz, ..
            } => {
                assert_eq!(mode, GateMode::Gate, "older gates stay gates");
                assert_eq!(hysteresis_db, 6.0, "older gates keep the old fixed 6 dB hysteresis");
                assert_eq!(sc_hpf_hz, 0.0);
                assert!((threshold_db - 20.0 * 0.02f32.log10()).abs() < 1e-4, "got {threshold_db}");
                assert!((threshold_db + 33.979).abs() < 1e-2, "got {threshold_db}");
                assert!(vad_gate);
                assert_eq!(range_db, default_gate_range());
                assert_eq!(attack_ms, default_gate_attack());
                assert_eq!(hold_ms, default_gate_hold());
                assert_eq!(release_ms, default_gate_release());
                assert_eq!(lookahead_ms, default_gate_lookahead());
            }
            other => panic!("wrong node: {other:?}"),
        }

        // Same shape from `personal_with_vst3.ron`, with a higher threshold.
        let old = r#"Gate(
                    threshold: 0.2,
                    vad_gate: true,
                )"#;
        match params_from_ron(old) {
            NodeParams::Gate { threshold_db, .. } => {
                assert!((threshold_db + 13.979).abs() < 1e-2, "got {threshold_db}");
            }
            other => panic!("wrong node: {other:?}"),
        }
    }

    /// The linear-to-dB conversion stays inside the gate's UI range, and a
    /// current dB threshold (never positive) passes through untouched.
    #[test]
    fn gate_threshold_conversion_clamps_and_leaves_db_alone() {
        let threshold = |s: &str| match params_from_ron(s) {
            NodeParams::Gate { threshold_db, .. } => threshold_db,
            other => panic!("wrong node: {other:?}"),
        };
        assert_eq!(threshold("Gate(threshold: 0.00001)"), GATE_THRESHOLD_MIN_DB);
        assert_eq!(threshold("Gate(threshold: 3.0)"), GATE_THRESHOLD_MAX_DB);
        assert_eq!(threshold("Gate(threshold_db: -45.0)"), -45.0);
        assert_eq!(threshold("Gate(threshold_db: 0.0)"), 0.0);
        assert_eq!(threshold("Gate(vad_gate: false)"), default_gate_threshold());

        let current = NodeKind::Gate.default_params();
        let text = ron::to_string(&current).unwrap();
        assert_eq!(params_from_ron(&text), current, "a saved gate must round-trip");
    }

    /// The de-esser from early presets (all three affected files): only
    /// `threshold_db` and `ratio`. The split frequency takes the current default.
    #[test]
    fn loads_the_legacy_deesser_without_split_hz() {
        for (old, want_threshold, want_ratio) in [
            (
                r#"DeEsser(
                    threshold_db: -30.0,
                    ratio: 4.0,
                )"#,
                -30.0,
                4.0,
            ),
            (
                r#"DeEsser(
                    threshold_db: -25.0,
                    ratio: 3.0,
                )"#,
                -25.0,
                3.0,
            ),
        ] {
            match params_from_ron(old) {
                NodeParams::DeEsser { threshold_db, ratio, split_hz, range_db, .. } => {
                    assert_eq!((threshold_db, ratio), (want_threshold, want_ratio));
                    assert_eq!(split_hz, default_deess_split());
                    assert_eq!(range_db, default_deess_range());
                }
                other => panic!("wrong node: {other:?}"),
            }
        }
    }

    #[test]
    fn reports_the_delay_the_chain_adds() {
        let g = Graph::default_chain();
        let total = g.latency_samples();
        assert!(total > 0, "noise reduction and the gate both cost time");

        let ms = total as f32 / SAMPLE_RATE as f32 * 1000.0;
        // At worst, noise reduction is 20 ms of this. The gate lookahead is
        // 5 ms.
        assert!(ms < 28.0, "the default chain must stay comfortable to monitor live: {ms} ms");
        // With 10 ms device blocks, noise reduction is 10 ms.
        let aligned = g.latency_samples_at(480) as f32 / SAMPLE_RATE as f32 * 1000.0;
        assert!(aligned < 18.0, "{aligned} ms");

        // Bypassing a node takes its delay out of the total.
        let denoise = g.nodes.iter().find(|n| n.params.kind() == NodeKind::Denoise).unwrap().id;
        let mut bypassed = g.clone();
        bypassed.node_mut(denoise).unwrap().bypass = true;
        assert_eq!(
            bypassed.latency_samples(),
            total - Denoise::latency(),
            "a bypassed node should not be charged for"
        );
    }

    /// Input -> `effects` in order -> Output.
    fn chain_of(effects: &[NodeKind]) -> Graph {
        Graph::linear(effects.iter().map(|k| k.default_params()).collect())
    }

    fn run_stereo(graph: &Graph, blocks: usize) -> (Vec<f32>, Vec<f32>) {
        let mut p = GraphProcessor::new(graph);
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let input: Vec<f32> = (0..480).map(|i| (((b * 480 + i) as f32) * 0.05).sin() * 0.3).collect();
            let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
            p.process_stereo(&input, &mut l, &mut r);
            left.extend(l);
            right.extend(r);
        }
        (left, right)
    }

    fn sides_differ(left: &[f32], right: &[f32]) -> bool {
        left.iter().zip(right).any(|(l, r)| (l - r).abs() > 1e-4)
    }

    #[test]
    fn a_chain_with_no_stereo_node_has_the_same_left_and_right() {
        let (l, r) = run_stereo(&Graph::default_chain(), 100);
        assert!(l.iter().any(|v| v.abs() > 1e-3), "no signal");
        assert_eq!(l, r);
    }

    #[test]
    fn stereo_nodes_make_the_sides_differ() {
        for kind in [NodeKind::StereoReverb, NodeKind::StereoChorus] {
            let (l, r) = run_stereo(&chain_of(&[kind]), 100);
            assert!(sides_differ(&l, &r), "{kind:?} left the signal mono");
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        }
    }

    #[test]
    fn a_bypassed_stereo_node_leaves_the_signal_mono() {
        let mut g = chain_of(&[NodeKind::StereoReverb]);
        let id = g.nodes.iter().find(|n| n.params.kind() == NodeKind::StereoReverb).unwrap().id;
        g.node_mut(id).unwrap().bypass = true;
        let (l, r) = run_stereo(&g, 20);
        assert_eq!(l, r);
    }

    #[test]
    fn mono_effects_after_a_stereo_node_keep_the_width() {
        // Each of these runs one time for each side, with its own state.
        let (l, r) = run_stereo(
            &chain_of(&[NodeKind::StereoChorus, NodeKind::Eq, NodeKind::Compressor, NodeKind::Limiter, NodeKind::Makeup]),
            100,
        );
        assert!(sides_differ(&l, &r), "the effects after the chorus made it mono");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        // Both sides are still about as loud as each other.
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let db = 20.0 * (rms(&l) / rms(&r)).log10();
        assert!(db.abs() < 1.5, "sides differ by {db:.2} dB");
    }

    /// A fake stereo plugin: the right side comes out at half level.
    struct Widen;
    impl AudioEffect for Widen {
        fn process(&mut self, input: &[f32], output: &mut [f32]) {
            output.copy_from_slice(input);
        }
        fn process_stereo(&mut self, input: [&[f32]; 2], output: [&mut [f32]; 2]) {
            let [in_l, in_r] = input;
            let [out_l, out_r] = output;
            out_l.copy_from_slice(in_l);
            for (o, x) in out_r.iter_mut().zip(in_r) {
                *o = 0.5 * x;
            }
        }
        fn stereo_out(&self) -> bool {
            true
        }
    }

    /// A fake mono plugin that keeps the default stereo entry point.
    struct Half;
    impl AudioEffect for Half {
        fn process(&mut self, input: &[f32], output: &mut [f32]) {
            for (o, x) in output.iter_mut().zip(input) {
                *o = 0.5 * x;
            }
        }
    }

    fn vst_params(mono: bool) -> NodeParams {
        NodeParams::Vst3 { binary: "x".into(), class: String::new(), name: "Test".into(), params: Vec::new(), state: Default::default(), mono }
    }

    fn id_of(g: &Graph, kind: NodeKind) -> NodeId {
        g.nodes.iter().find(|n| n.params.kind() == kind).unwrap().id
    }

    fn run_block(p: &mut GraphProcessor) -> (Vec<f32>, Vec<f32>) {
        let input: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
        p.process_stereo(&input, &mut l, &mut r);
        (l, r)
    }

    #[test]
    fn a_stereo_plugin_installed_later_makes_the_effects_after_it_run_per_side() {
        let g = Graph::linear(vec![vst_params(false), NodeKind::Eq.default_params()]);
        let (vst, eq) = (id_of(&g, NodeKind::Vst3), id_of(&g, NodeKind::Eq));
        let mut p = GraphProcessor::new(&g);
        // The width of the plugin is not known yet: it passes through.
        assert!(!p.is_stereo_out(vst));
        assert!(!p.procs_right.contains_key(&eq));
        let (l, r) = run_block(&mut p);
        assert_eq!(l, r);

        // Installed after apply_graph, on the audio thread.
        p.install_effect(vst, Box::new(Widen));
        assert!(p.is_stereo_out(vst));
        assert!(p.is_stereo_out(eq));
        assert!(p.procs_right.contains_key(&eq), "the EQ has no right side");
        let (l, r) = run_block(&mut p);
        assert!(sides_differ(&l, &r), "the plugin did not make the signal stereo");

        // Removed: mono again.
        assert!(p.remove_effect(vst).is_some());
        assert!(!p.is_stereo_out(vst));
        assert!(!p.procs_right.contains_key(&eq));

        // A new graph keeps the width of an installed plugin.
        p.install_effect(vst, Box::new(Widen));
        p.apply_graph(&g);
        assert!(p.procs_right.contains_key(&eq));
    }

    #[test]
    fn the_mono_setting_mixes_a_stereo_plugin_down() {
        let g = Graph::linear(vec![vst_params(true), NodeKind::Eq.default_params()]);
        let (vst, eq) = (id_of(&g, NodeKind::Vst3), id_of(&g, NodeKind::Eq));
        let mut p = GraphProcessor::new(&g);
        p.install_effect(vst, Box::new(Widen));
        assert!(!p.is_stereo_out(vst));
        assert!(!p.procs_right.contains_key(&eq), "the EQ runs two times for nothing");
        let (l, r) = run_block(&mut p);
        assert_eq!(l, r);
        // The mix is the mean of the two sides: 0.75 of the input here.
        let input = (5.0f32 * 0.05).sin() * 0.3;
        let (mut only, mut only_r) = (vec![0.0; 1], vec![0.0; 1]);
        let single = Graph::linear(vec![vst_params(true)]);
        let mut q = GraphProcessor::new(&single);
        q.install_effect(id_of(&single, NodeKind::Vst3), Box::new(Widen));
        q.process_stereo(&[input], &mut only, &mut only_r);
        assert!((only[0] - 0.75 * input).abs() < 1e-6);
    }

    #[test]
    fn a_bypassed_stereo_plugin_adds_no_width() {
        let mut g = Graph::linear(vec![vst_params(false), NodeKind::Eq.default_params()]);
        let (vst, eq) = (id_of(&g, NodeKind::Vst3), id_of(&g, NodeKind::Eq));
        g.node_mut(vst).unwrap().bypass = true;
        let mut p = GraphProcessor::new(&g);
        p.install_effect(vst, Box::new(Widen));
        assert!(!p.is_stereo_out(vst));
        assert!(!p.procs_right.contains_key(&eq));
        let (l, r) = run_block(&mut p);
        assert_eq!(l, r);

        // Bypass off: the plugin is stereo again.
        g.node_mut(vst).unwrap().bypass = false;
        p.apply_graph(&g);
        assert!(p.is_stereo_out(vst));
        assert!(p.procs_right.contains_key(&eq));
    }

    #[test]
    fn a_bypassed_plugin_keeps_the_width_of_its_input() {
        let mut g = Graph::linear(vec![NodeKind::StereoChorus.default_params(), vst_params(false), NodeKind::Eq.default_params()]);
        let (vst, eq) = (id_of(&g, NodeKind::Vst3), id_of(&g, NodeKind::Eq));
        g.node_mut(vst).unwrap().bypass = true;
        let mut p = GraphProcessor::new(&g);
        p.install_effect(vst, Box::new(Half));
        assert!(p.is_stereo_out(vst));
        assert!(p.procs_right.contains_key(&eq));
    }

    #[test]
    fn a_mono_plugin_after_a_stereo_node_makes_the_signal_mono() {
        let g = Graph::linear(vec![NodeKind::StereoChorus.default_params(), vst_params(false), NodeKind::Eq.default_params()]);
        let (vst, eq) = (id_of(&g, NodeKind::Vst3), id_of(&g, NodeKind::Eq));
        let mut p = GraphProcessor::new(&g);
        // Before the plugin is there, it passes the stereo signal through.
        assert!(p.is_stereo_out(vst));
        assert!(p.procs_right.contains_key(&eq));
        p.install_effect(vst, Box::new(Half));
        assert!(!p.is_stereo_out(vst));
        assert!(!p.procs_right.contains_key(&eq));
        let mut last = (Vec::new(), Vec::new());
        for _ in 0..20 {
            last = run_block(&mut p);
        }
        assert_eq!(last.0, last.1, "the mono plugin output should go to both sides");
        assert!(last.0.iter().any(|v| v.abs() > 1e-3), "no signal");
    }

    #[test]
    fn graph_widths_agree_with_the_processor() {
        let mut g = Graph::linear(vec![
            NodeKind::StereoChorus.default_params(),
            vst_params(false),
            NodeKind::Eq.default_params(),
            vst_params(false),
            NodeKind::Gain.default_params(),
        ]);
        let vsts: Vec<NodeId> = g.nodes.iter().filter(|n| n.params.kind() == NodeKind::Vst3).map(|n| n.id).collect();
        for case in 0..4 {
            g.node_mut(vsts[1]).unwrap().bypass = case == 3;
            let mut p = GraphProcessor::new(&g);
            // Case 0: no plugins. 1: mono then stereo. 2 and 3: stereo then mono.
            let stereo = |i: usize| match case {
                0 => None,
                1 => Some(i == 1),
                _ => Some(i == 0),
            };
            for (i, &id) in vsts.iter().enumerate() {
                match stereo(i) {
                    Some(true) => drop(p.install_effect(id, Box::new(Widen))),
                    Some(false) => drop(p.install_effect(id, Box::new(Half))),
                    None => {}
                }
            }
            let widths = g.widths(|id| stereo(vsts.iter().position(|&v| v == id).unwrap()));
            for node in &g.nodes {
                assert_eq!(widths[&node.id].1, p.is_stereo_out(node.id), "case {case}, node {:?}", node.params.kind());
            }
        }
    }

    #[test]
    fn mono_process_mixes_a_stereo_graph_down() {
        let g = chain_of(&[NodeKind::StereoChorus]);
        let (l, r) = run_stereo(&g, 10);
        let mut p = GraphProcessor::new(&g);
        let mut mono = Vec::new();
        for b in 0..10 {
            let input: Vec<f32> = (0..480).map(|i| (((b * 480 + i) as f32) * 0.05).sin() * 0.3).collect();
            let mut out = vec![0.0; 480];
            p.process(&input, &mut out);
            mono.extend(out);
        }
        for ((m, l), r) in mono.iter().zip(&l).zip(&r) {
            assert!((m - 0.5 * (l + r)).abs() < 1e-6);
        }
    }

    #[test]
    fn noise_reduction_costs_one_frame_when_blocks_are_whole_frames() {
        let g = Graph::default_chain();
        assert_eq!(g.latency_samples() - g.latency_samples_at(480), 480);
        assert_eq!(g.latency_samples_at(0), g.latency_samples());
    }

    #[test]
    fn removing_node_drops_its_connections() {
        let mut g = Graph::default_chain();
        let gate = g.nodes.iter().find(|n| n.params.kind() == NodeKind::Gate).unwrap().id;
        g.remove_node(gate);
        assert!(g.node(gate).is_none());
        assert!(g.connections.iter().all(|c| c.from != gate && c.to != gate));
    }

    /// Input -> a plugin that makes the right side half as loud -> `rest`.
    /// Returns the graph and the plugin node.
    fn widened(rest: &[NodeParams]) -> (Graph, NodeId) {
        let mut all = vec![vst_params(false)];
        all.extend(rest.iter().cloned());
        let g = Graph::linear(all);
        let vst = id_of(&g, NodeKind::Vst3);
        (g, vst)
    }

    fn run_widened(g: &Graph, vst: NodeId, blocks: usize) -> (Vec<f32>, Vec<f32>) {
        let mut p = GraphProcessor::new(g);
        p.install_effect(vst, Box::new(Widen));
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let input: Vec<f32> = (0..480).map(|i| (((b * 480 + i) as f32) * 0.05).sin() * 0.3).collect();
            let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
            p.process_stereo(&input, &mut l, &mut r);
            left.extend(l);
            right.extend(r);
        }
        (left, right)
    }

    #[test]
    fn a_split_with_nothing_in_between_gives_back_the_source_exactly() {
        let (plain, vst) = widened(&[]);
        let (want_l, want_r) = run_widened(&plain, vst, 10);
        assert!(sides_differ(&want_l, &want_r), "the source is not stereo");

        let mut split = plain.clone();
        let ids = split.split_lr_after(vst).expect("split");
        let out = split.output_id().unwrap();
        assert_eq!(split.sources(out), vec![ids.mix]);
        assert_eq!(split.targets(vst), vec![ids.take_l, ids.take_r]);
        let (l, r) = run_widened(&split, vst, 10);
        assert_eq!(l, want_l, "the left side changed");
        assert_eq!(r, want_r, "the right side changed");
    }

    #[test]
    fn take_side_makes_the_signal_after_it_mono() {
        for side in Side::ALL {
            let (g, vst) = widened(&[NodeParams::TakeSide { side }, NodeKind::Eq.default_params()]);
            let (take, eq) = (id_of(&g, NodeKind::TakeSide), id_of(&g, NodeKind::Eq));
            let mut p = GraphProcessor::new(&g);
            p.install_effect(vst, Box::new(Widen));
            assert!(!p.is_stereo_out(take));
            assert!(!p.procs_right.contains_key(&eq), "the EQ runs two times for nothing");
            let widths = g.widths(|_| Some(true));
            assert!(!widths[&take].1 && !widths[&eq].0);

            let (l, r) = run_widened(&g, vst, 1);
            assert_eq!(l, r);
            // The plain source: the left side is the input, the right is half.
            let (src_l, src_r) = run_widened(&widened(&[]).0, vst, 1);
            let src = if side == Side::Left { src_l } else { src_r };
            let (only, _) = run_widened(&Graph::linear(vec![vst_params(false), NodeParams::TakeSide { side }]), vst, 1);
            assert_eq!(only, src, "{side:?} took the wrong side");
        }
    }

    #[test]
    fn pan_in_the_centre_changes_nothing() {
        let (plain, vst) = widened(&[]);
        let (want_l, want_r) = run_widened(&plain, vst, 4);
        let (g, _) = widened(&[NodeParams::Pan { pan: 0.0 }]);
        let (l, r) = run_widened(&g, vst, 4);
        assert_eq!((l, r), (want_l, want_r));
        // A centred Pan on a mono signal keeps it mono.
        let mono = Graph::linear(vec![NodeParams::Pan { pan: 0.0 }]);
        let pan = id_of(&mono, NodeKind::Pan);
        assert!(!GraphProcessor::new(&mono).is_stereo_out(pan));
        assert!(!mono.widths(|_| None)[&pan].1);
    }

    #[test]
    fn pan_fully_left_and_fully_right() {
        let input: Vec<f32> = (0..480).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        for (pan, left_on) in [(-1.0, true), (1.0, false)] {
            let g = Graph::linear(vec![NodeParams::Pan { pan }]);
            let id = id_of(&g, NodeKind::Pan);
            let mut p = GraphProcessor::new(&g);
            assert!(p.is_stereo_out(id));
            assert!(g.widths(|_| None)[&id].1);
            let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
            p.process_stereo(&input, &mut l, &mut r);
            let (on, off) = if left_on { (l, r) } else { (r, l) };
            assert_eq!(on, input);
            assert!(off.iter().all(|&v| v == 0.0));
        }
        assert_eq!(pan_gains(-0.5), (1.0, 0.5));
        assert_eq!(pan_gains(0.25), (0.75, 1.0));
    }

    #[test]
    fn a_bypassed_pan_adds_no_width() {
        let mut g = Graph::linear(vec![NodeParams::Pan { pan: -1.0 }]);
        let id = id_of(&g, NodeKind::Pan);
        g.node_mut(id).unwrap().bypass = true;
        assert!(!GraphProcessor::new(&g).is_stereo_out(id));
        assert!(!g.widths(|_| None)[&id].1);
    }

    #[test]
    fn pan_glides_to_a_new_value() {
        let mut g = Graph::linear(vec![NodeParams::Pan { pan: 0.0 }]);
        let id = id_of(&g, NodeKind::Pan);
        let mut p = GraphProcessor::new(&g);
        g.node_mut(id).unwrap().params = NodeParams::Pan { pan: 1.0 };
        p.apply_graph(&g);
        let input = vec![1.0_f32; 480];
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for _ in 0..20 {
            let (mut l, mut r) = (vec![0.0; 480], vec![0.0; 480]);
            p.process_stereo(&input, &mut l, &mut r);
            left.extend(l);
            right.extend(r);
        }
        // The left side falls step by step, it does not jump to silence.
        assert!(left[0] > 0.9, "the gain jumped: {}", left[0]);
        assert!(left.windows(2).all(|w| w[1] <= w[0] && w[0] - w[1] < 0.01));
        assert_eq!(*left.last().unwrap(), 0.0, "the left side never got to silence");
        assert!(right.iter().all(|&v| v == 1.0));
    }

    #[test]
    fn take_side_and_pan_survive_a_round_trip() {
        let mut g = Graph::linear(vec![NodeParams::TakeSide { side: Side::Right }, NodeParams::Pan { pan: -0.4 }]);
        g.split_lr_after(id_of(&g, NodeKind::Input)).unwrap();
        let text = ron::to_string(&g).unwrap();
        assert_eq!(Graph::from_ron(&text).unwrap(), g);
        // A file that leaves out the fields gets the defaults.
        assert_eq!(params_from_ron("TakeSide()"), NodeParams::TakeSide { side: Side::Left });
        assert_eq!(params_from_ron("Pan()"), NodeParams::Pan { pan: 0.0 });
    }

    #[test]
    fn an_older_graph_still_loads() {
        // A file from before the split nodes, with every older kind.
        let old = r#"(
            nodes: [
                (id: 1, params: Input, bypass: false, pos: (0.0, 0.0)),
                (id: 2, params: StereoChorus(depth_ms: 2.0, rate_hz: 0.6, mix: 0.35, base_ms: 12.0, voices: 2, feedback: 0.0, highcut_hz: 10000.0), bypass: false, pos: (1.0, 0.0)),
                (id: 3, params: Mix(gain_db: 0.0), bypass: false, pos: (2.0, 0.0)),
                (id: 4, params: Output, bypass: false, pos: (3.0, 0.0)),
            ],
            connections: [(from: 1, to: 2), (from: 2, to: 3), (from: 3, to: 4)],
            next_id: 5,
        )"#;
        let g = Graph::from_ron(old).expect("an older graph should still load");
        assert_eq!(g.nodes.len(), 4);
        assert_eq!(g.exec_order().len(), 4);
    }

    /// Input -> HPF -> EQ -> Output, with the ids of the two effects.
    fn small_chain() -> (Graph, NodeId, NodeId) {
        let g = chain_of(&[NodeKind::HighPass, NodeKind::Eq]);
        let (hpf, eq) = (id_of(&g, NodeKind::HighPass), id_of(&g, NodeKind::Eq));
        (g, hpf, eq)
    }

    #[test]
    fn duplicate_copies_a_node_without_wires() {
        let (mut g, hpf, _) = small_chain();
        g.node_mut(hpf).unwrap().bypass = true;
        g.set_solo(hpf, true);
        let wires = g.connections.clone();
        let copy = g.duplicate_node(hpf).unwrap();
        let (a, b) = (g.node(hpf).unwrap().clone(), g.node(copy).unwrap().clone());
        assert_eq!(b.params, a.params);
        assert!(b.bypass);
        assert!(!b.solo);
        assert_ne!(b.pos, a.pos);
        assert_eq!(g.connections, wires);
        assert!(g.duplicate_node(g.input_id().unwrap()).is_none());
        assert!(g.duplicate_node(g.output_id().unwrap()).is_none());
        assert!(g.duplicate_node(999).is_none());
    }

    #[test]
    fn insert_after_goes_on_every_wire_out() {
        let (mut g, hpf, eq) = small_chain();
        let out = g.output_id().unwrap();
        // A second wire out of the HPF.
        g.connect(hpf, out);
        let gain = g.insert_after(hpf, NodeKind::Gain.default_params(), [0.0, 0.0]).unwrap();
        assert_eq!(g.targets(hpf), vec![gain]);
        assert_eq!(g.targets(gain), vec![eq, out]);
        assert_eq!(g.exec_order().len(), g.nodes.len());

        // With no wire out, it is simply wired after the node.
        let lone = g.add_node(NodeKind::Gain.default_params(), [0.0, 0.0]);
        let after = g.insert_after(lone, NodeKind::Eq.default_params(), [0.0, 0.0]).unwrap();
        assert_eq!(g.targets(lone), vec![after]);
        assert!(g.targets(after).is_empty());

        assert!(g.insert_after(out, NodeKind::Gain.default_params(), [0.0, 0.0]).is_none());
        assert!(g.insert_after(hpf, NodeParams::Output, [0.0, 0.0]).is_none());
    }

    #[test]
    fn insert_after_keeps_the_other_inputs_of_a_mix() {
        let mut g = Graph::parallel_demo();
        let gate = id_of(&g, NodeKind::Gate);
        let mix = id_of(&g, NodeKind::Mix);
        let before = g.sources(mix);
        let dry = before[0];
        let gain = g.insert_after(dry, NodeKind::Gain.default_params(), [0.0, 0.0]).unwrap();
        let after = g.sources(mix);
        assert_eq!(after.len(), before.len());
        assert!(after.contains(&gain) && !after.contains(&dry));
        assert_eq!(g.targets(gate).len(), 3);
    }

    #[test]
    fn remove_joined_keeps_the_chain_whole() {
        let (mut g, hpf, eq) = small_chain();
        let input = g.input_id().unwrap();
        assert!(g.remove_node_joined(hpf));
        assert!(g.node(hpf).is_none());
        assert_eq!(g.targets(input), vec![eq]);
        assert_eq!(g.exec_path().len(), 3);

        // Removing a Mix wires each branch straight to what came after it.
        let mut g = Graph::parallel_demo();
        let mix = id_of(&g, NodeKind::Mix);
        let branches = g.sources(mix);
        let eq = id_of(&g, NodeKind::Eq);
        assert!(g.remove_node_joined(mix));
        let mut got = g.sources(eq);
        got.sort();
        let mut want = branches;
        want.sort();
        assert_eq!(got, want);

        assert!(!g.remove_node_joined(g.input_id().unwrap()));
        assert!(!g.remove_node_joined(g.output_id().unwrap()));
    }

    #[test]
    fn disconnect_from_removes_only_the_wires_out() {
        let (mut g, hpf, _) = small_chain();
        let input = g.input_id().unwrap();
        g.disconnect_from(hpf);
        assert!(g.targets(hpf).is_empty());
        assert_eq!(g.targets(input), vec![hpf]);
    }

    #[test]
    fn split_wires_the_two_sides_and_makes_space() {
        let (mut g, hpf, eq) = small_chain();
        let eq_x = g.node(eq).unwrap().pos[0];
        let ids = g.split_lr_after(hpf).unwrap();
        assert_eq!(g.targets(hpf), vec![ids.take_l, ids.take_r]);
        assert_eq!(g.targets(ids.take_l), vec![ids.pan_l]);
        assert_eq!(g.targets(ids.take_r), vec![ids.pan_r]);
        assert_eq!(g.targets(ids.pan_l), vec![ids.mix]);
        assert_eq!(g.targets(ids.pan_r), vec![ids.mix]);
        assert_eq!(g.targets(ids.mix), vec![eq]);
        assert_eq!(g.node(ids.pan_l).unwrap().params, NodeParams::Pan { pan: -1.0 });
        assert_eq!(g.node(ids.pan_r).unwrap().params, NodeParams::Pan { pan: 1.0 });
        assert_eq!(g.node(ids.take_r).unwrap().params, NodeParams::TakeSide { side: Side::Right });
        // Two rows, and the EQ moved out of the way.
        assert!(g.node(ids.take_l).unwrap().pos[1] < g.node(ids.take_r).unwrap().pos[1]);
        assert!(g.node(eq).unwrap().pos[0] > g.node(ids.mix).unwrap().pos[0]);
        assert!(g.node(eq).unwrap().pos[0] > eq_x);
        assert_eq!(g.exec_order().len(), g.nodes.len());
        assert!(g.split_lr_after(g.output_id().unwrap()).is_none());
    }

    #[test]
    fn graph_edits_respect_the_limits() {
        let mut g = Graph::linear(vec![NodeKind::Gain.default_params(); MAX_NODES - 2]);
        assert_eq!(g.nodes.len(), MAX_NODES);
        let gain = id_of(&g, NodeKind::Gain);
        let before = g.clone();
        assert!(g.duplicate_node(gain).is_none());
        assert!(g.insert_after(gain, NodeKind::Eq.default_params(), [0.0, 0.0]).is_none());
        assert!(g.split_lr_after(gain).is_none());
        assert_eq!(g, before);
        assert!(g.check_limits().is_ok());
    }

    #[test]
    fn graph_edits_never_make_a_cycle_or_a_duplicate_wire() {
        let (mut g, hpf, eq) = small_chain();
        assert!(!g.add_wire(eq, hpf), "a cycle");
        let input = g.input_id().unwrap();
        assert!(!g.add_wire(input, hpf), "a duplicate");
        assert!(!g.add_wire(hpf, input), "into the input");
        g.split_lr_after(hpf).unwrap();
        g.insert_after(hpf, NodeKind::Gain.default_params(), [0.0, 0.0]).unwrap();
        let mut seen = Vec::new();
        for c in &g.connections {
            assert!(!seen.contains(c), "duplicate wire {c:?}");
            seen.push(*c);
        }
        assert_eq!(g.exec_order().len(), g.nodes.len());
        // Kahn's order puts every wire forwards when there is no cycle.
        let order = g.exec_order();
        let at = |id| order.iter().position(|&n| n == id).unwrap();
        assert!(g.connections.iter().all(|c| at(c.from) < at(c.to)));
    }
}
