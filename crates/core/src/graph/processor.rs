//! The executor: [`GraphProcessor`] runs a [`Graph`] on the audio thread, in
//! topological order, with a stereo signal and host-supplied plugin effects.

use std::collections::HashMap;

use crate::engine::GateOverride;
use crate::types::Sample;

use super::proc::NodeProc;
use super::{AudioEffect, Graph, Node, NodeId, NodeKind, NodeParams};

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
    pub(super) procs_right: HashMap<NodeId, NodeProc>,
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
