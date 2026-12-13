//! The graph model: [`Graph`], [`Node`] and [`Connection`], and the edit
//! operations the UI uses. The model is serializable. It holds no DSP state.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::dsp::{Denoise, Saturator};
use crate::dsp::compressor::{Character, Detector};
use crate::dsp::gate::GateMode;
use crate::dsp::saturator::SatKind;
use crate::SAMPLE_RATE;

use super::defaults::*;
use super::{NodeId, NodeKind, NodeParams, Side};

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
    pub(super) next_id: NodeId,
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
    pub(super) fn targets(&self, from: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        for c in self.connections.iter().filter(|c| c.from == from) {
            if !out.contains(&c.to) {
                out.push(c.to);
            }
        }
        out
    }

    /// The nodes that feed a node, in wire order, each one time.
    pub(super) fn sources(&self, to: NodeId) -> Vec<NodeId> {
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
    pub(super) fn add_wire(&mut self, from: NodeId, to: NodeId) -> bool {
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
    /// rules are the same as in [`GraphProcessor`](super::GraphProcessor).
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
