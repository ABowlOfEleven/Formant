//! Tests for the graph edit operations.

use super::*;
use super::stereo::{chain_of, id_of};

#[test]
fn removing_node_drops_its_connections() {
    let mut g = Graph::default_chain();
    let gate = g.nodes.iter().find(|n| n.params.kind() == NodeKind::Gate).unwrap().id;
    g.remove_node(gate);
    assert!(g.node(gate).is_none());
    assert!(g.connections.iter().all(|c| c.from != gate && c.to != gate));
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
