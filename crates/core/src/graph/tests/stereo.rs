//! Tests for the stereo signal: stereo nodes, plugins, Take side and Pan.

use super::*;

/// Input -> `effects` in order -> Output.
pub(super) fn chain_of(effects: &[NodeKind]) -> Graph {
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

pub(super) fn id_of(g: &Graph, kind: NodeKind) -> NodeId {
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
