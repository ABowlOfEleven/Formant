//! Node kinds and their parameters: [`NodeKind`], [`NodeParams`], [`Side`]
//! and [`Vst3State`]. This is what presets and sessions store for each node.

use serde::{Deserialize, Serialize};

use crate::dsp::Scale;
use crate::dsp::compressor::{Character, Detector};
use crate::dsp::deesser::{DeessDetection, DeessMode};
use crate::dsp::gate::GateMode;
use crate::dsp::reverb::ReverbKind;
use crate::dsp::saturator::SatKind;

use super::defaults::*;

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
    pub(super) fn handles_both_sides(self) -> bool {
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
