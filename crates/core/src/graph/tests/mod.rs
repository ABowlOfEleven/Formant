//! Tests for the graph: processing, loading older files, and latency.
//! The stereo and edit tests are in the submodules.

use super::*;
use super::defaults::*;
use crate::dsp::Denoise;
use crate::dsp::compressor::{Character, Detector};
use crate::dsp::gate::GateMode;
use crate::SAMPLE_RATE;

mod edits;
mod stereo;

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
