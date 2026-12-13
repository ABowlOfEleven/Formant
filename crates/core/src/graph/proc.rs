//! Per-node DSP: [`NodeProc`] holds the state of one built-in node and runs
//! it on a block, in mono or in stereo.

use crate::dsp::{
    Autotune, Chorus, Compressor, DeEsser, Delay, Denoise, Eq, Gate, HighPass, Limiter,
    PitchShifter, Reverb, Saturator, Smoothed, SmoothedGain, StereoReverb,
};
use crate::dsp::smooth::GLIDE_MS;
use crate::dsp::chorus::{ChorusSettings, StereoChorus};
use crate::dsp::delay::DelaySettings;
use crate::dsp::reverb::ReverbSettings;
use crate::dsp::saturator::SaturatorSettings;
use crate::engine::GateOverride;
use crate::types::Sample;
use crate::SAMPLE_RATE;

use super::defaults::{
    comp_settings, deess_settings, eq_settings, limiter_settings, stereo_chorus_settings,
    stereo_reverb_settings,
};
use super::{hpf_slope, pan_gains, NodeKind, NodeParams, Side};

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// Stateful DSP for one node.
pub(super) enum NodeProc {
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
    pub(super) fn new(params: &NodeParams) -> Self {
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

    pub(super) fn kind(&self) -> NodeKind {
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
    pub(super) fn set_params(&mut self, params: &NodeParams) {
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

    pub(super) fn process(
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
    pub(super) fn process_stereo(&mut self, input: [&[Sample]; 2], output: [&mut [Sample]; 2]) -> bool {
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
