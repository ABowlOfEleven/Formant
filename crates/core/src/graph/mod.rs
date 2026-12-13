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

mod defaults;
mod model;
mod params;
mod proc;
mod processor;
#[cfg(test)]
mod tests;

pub use self::defaults::hpf_slope;
pub use self::model::{Connection, Graph, Node, SplitIds, MAX_CONNECTIONS, MAX_NODES};
pub use self::params::{pan_gains, NodeKind, NodeParams, Side, Vst3State};
pub use self::processor::GraphProcessor;

use crate::types::Sample;

pub type NodeId = u64;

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
