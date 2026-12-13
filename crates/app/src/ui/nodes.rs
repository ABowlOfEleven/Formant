//! The Nodes tab: the graph canvas with its wires, jacks and node menus,
//! and the node edits made from it.

use std::collections::HashMap;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use formant_core::{NodeId, NodeKind, NodeParams};

use crate::{hw, theme};

use super::{FormantApp, NODE_SIZE};
use super::helpers::{kind_help, node_accent, node_label, pan_readout};

impl FormantApp {
    pub(super) fn tab_nodes(&mut self, ui: &mut egui::Ui) {
        // Inspector lives in a resizable right panel (drag its left edge); its
        // contents scroll so nothing clips.
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(280.0)
            .size_range(220.0..=520.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // The content takes the panel's width. Without the
                    // limit, one long row makes the panel wider and all
                    // the controls move.
                    ui.set_max_width(ui.available_width());
                    self.draw_inspector(ui);
                });
            });
        // The graph canvas fills whatever space is left.
        egui::CentralPanel::default().show(ui, |ui| {
            let size = ui.available_size();
            let (canvas, bg) = ui.allocate_exact_size(size, Sense::click_and_drag());
            self.draw_canvas(ui, canvas, bg);
        });
    }

    fn draw_canvas(&mut self, ui: &mut egui::Ui, canvas: Rect, bg: egui::Response) {
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, CornerRadius::same(8), theme::BG);
        self.canvas_size = canvas.size();

        // Delete removes the selected node, but not while a text box has the keys.
        if let Some(id) = self.selected {
            let typing = ui.memory(|m| m.focused().is_some());
            if !typing && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                self.delete_node(id);
            } else if !typing && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::D)) {
                self.graph_step(|app| app.duplicate_node(id));
            }
        }

        if self.dragging_from.is_none() && bg.dragged() {
            self.pan += bg.drag_delta();
        }
        if bg.clicked() {
            self.selected = None;
        }

        // Scroll-wheel zoom, anchored at the cursor.
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.0 {
            if let Some(cur) = pointer {
                if canvas.contains(cur) {
                    let old = self.zoom;
                    let new = (old * (scroll * 0.0015).exp()).clamp(0.35, 3.0);
                    let world = (cur - canvas.min - self.pan) / old;
                    self.pan = (cur - canvas.min) - world * new;
                    self.zoom = new;
                }
            }
        }
        let zoom = self.zoom;
        let ns = NODE_SIZE * zoom;
        let origin = canvas.min.to_vec2() + self.pan;
        let to_screen = |p: [f32; 2]| Pos2::new(origin.x + p[0] * zoom, origin.y + p[1] * zoom);

        // Right-click on the empty canvas: add a node where the click was.
        // The spot is kept while the menu is open, in world coordinates.
        let menu_pos_id = egui::Id::new("fmt_canvas_menu_pos");
        if bg.secondary_clicked() {
            if let Some(p) = bg.interact_pointer_pos() {
                let world = (p - origin) / zoom;
                ui.data_mut(|d| d.insert_temp(menu_pos_id, [world.x, world.y]));
            }
        }
        bg.context_menu(|ui| {
            let pos = ui.data(|d| d.get_temp::<[f32; 2]>(menu_pos_id)).unwrap_or_else(|| self.new_node_pos());
            ui.menu_button("Add node here", |ui| {
                for kind in NodeKind::EFFECTS {
                    if ui.button(kind.label()).on_hover_text(kind_help(kind)).clicked() {
                        self.graph_step(|app| {
                            let id = app.graph.add_node(kind.default_params(), pos);
                            app.selected = Some(id);
                        });
                        ui.close();
                    }
                }
            });
        });

        // Glowing dot grid (pans + scales with the canvas).
        let step = (28.0 * zoom).max(16.0);
        let glow = theme::CYAN.gamma_multiply(0.07);
        let dot = theme::CYAN.gamma_multiply(0.22);
        let ox = self.pan.x.rem_euclid(step);
        let oy = self.pan.y.rem_euclid(step);
        let mut gx = canvas.min.x + ox;
        while gx < canvas.max.x {
            let mut gy = canvas.min.y + oy;
            while gy < canvas.max.y {
                let c = Pos2::new(gx, gy);
                painter.circle_filled(c, 2.6, glow);
                painter.circle_filled(c, 1.1, dot);
                gy += step;
            }
            gx += step;
        }

        // Snapshot positions/kinds so we don't borrow the graph while mutating it.
        let layout: HashMap<NodeId, (Pos2, NodeKind, bool)> = self
            .graph
            .nodes
            .iter()
            .map(|n| (n.id, (to_screen(n.pos), n.params.kind(), n.bypass)))
            .collect();
        let ids: Vec<NodeId> = self.graph.nodes.iter().map(|n| n.id).collect();
        let labels: HashMap<NodeId, String> = self
            .graph
            .nodes
            .iter()
            .map(|n| (n.id, node_label(&n.params)))
            .collect();

        // Wires (under nodes), each with a midpoint handle to remove it.
        let mut wire_to_remove: Option<usize> = None;
        for (i, c) in self.graph.connections.clone().iter().enumerate() {
            let (Some(&(fp, ..)), Some(&(tp, ..))) = (layout.get(&c.from), layout.get(&c.to)) else {
                continue;
            };
            let a = fp + Vec2::new(ns.x, ns.y * 0.5);
            let b = tp + Vec2::new(0.0, ns.y * 0.5);
            let dx = ((b.x - a.x).abs() * 0.5).clamp(40.0, 160.0);
            let mid = cubic(a, Pos2::new(a.x + dx, a.y), Pos2::new(b.x - dx, b.y), b, 0.5);
            let handle = Rect::from_center_size(mid, Vec2::splat((18.0 * zoom).max(14.0)));
            let resp = ui
                .interact(handle, egui::Id::new(("fmt_wire", i)), Sense::click())
                .on_hover_text("Remove this connection");
            let hovered = resp.hovered();
            wire(&painter, a, b, if hovered { theme::EMBER } else { theme::CYAN.gamma_multiply(0.85) });
            if hovered {
                painter.circle_filled(mid, 8.0 * zoom.max(0.7), theme::BG);
                painter.text(mid, Align2::CENTER_CENTER, "x", FontId::proportional(14.0 * zoom.max(0.7)), theme::EMBER);
            } else {
                painter.circle_filled(mid, 2.5 * zoom, theme::CYAN.gamma_multiply(0.5));
            }
            if resp.clicked() {
                wire_to_remove = Some(i);
            }
        }
        if let Some(i) = wire_to_remove {
            if i < self.graph.connections.len() {
                self.graph.connections.remove(i);
            }
        }
        if let Some(fid) = self.dragging_from {
            if let (Some(&(fp, ..)), Some(ptr)) = (layout.get(&fid), ui.input(|i| i.pointer.interact_pos())) {
                wire(&painter, fp + Vec2::new(ns.x, ns.y * 0.5), ptr, theme::EMBER);
            }
        }

        // Where the signal is stereo, for the width of each plugin node.
        let widths = self.graph.widths(|id| self.vst_layouts.get(&id).map(|l| l.stereo_out()));

        // Nodes.
        for id in &ids {
            let id = *id;
            let &(pos, kind, bypass) = layout.get(&id).unwrap();
            let rect = Rect::from_min_size(pos, ns);

            // A plugin node says how wide its signal is, once the plugin has
            // loaded.
            let width_note = match (self.graph.node(id).map(|n| &n.params), self.vst_layouts.get(&id)) {
                (Some(NodeParams::Vst3 { mono, .. }), Some(l)) => {
                    let wide_in = widths.get(&id).is_some_and(|w| w.0);
                    Some(plugin_width_note(*l, *mono, wide_in))
                }
                _ => None,
            };
            let hover = match &width_note {
                Some((_, more)) => format!("{}\n\n{more}", kind_help(kind)),
                None => kind_help(kind).to_string(),
            };
            let resp = ui
                .interact(rect, egui::Id::new(("fmt_node", id)), Sense::click_and_drag())
                .on_hover_text(hover);
            if resp.dragged() {
                if let Some(n) = self.graph.node_mut(id) {
                    let d = resp.drag_delta() / zoom; // screen -> world
                    n.pos[0] += d.x;
                    n.pos[1] += d.y;
                }
            }
            if resp.clicked() || resp.drag_started() {
                self.selected = Some(id);
            }
            resp.context_menu(|ui| self.node_menu(ui, id, kind, bypass));

            let selected = self.selected == Some(id);
            let accent = node_accent(kind);
            hw::module_box(&painter, rect, zoom, accent, selected, resp.hovered(), bypass);

            let title_col = if bypass { theme::MUTED } else { theme::TEXT };
            let label = labels.get(&id).cloned().unwrap_or_else(|| kind.label().to_string());
            hw::silk_text(&painter, rect.min + Vec2::new(13.0 * zoom, 16.0 * zoom), Align2::LEFT_TOP, &label, 15.0 * zoom, title_col);
            let sub = if bypass {
                Some(("bypassed".to_string(), theme::EMBER))
            } else if kind == NodeKind::Vst3 {
                Some((width_note.as_ref().map_or("vst3", |(short, _)| *short).to_string(), theme::EMBER))
            } else if let Some(NodeParams::Pan { pan }) = self.graph.node(id).map(|n| &n.params) {
                Some((pan_readout(*pan), theme::MUTED))
            } else {
                None
            };
            if let Some((s, c)) = sub {
                painter.text(rect.min + Vec2::new(13.0 * zoom, 40.0 * zoom), Align2::LEFT_TOP, s, FontId::proportional(10.0 * zoom), c);
            }

            let hit = Vec2::splat(18.0 * zoom);
            if kind != NodeKind::Input {
                let p = rect.left_center();
                hw::jack(&painter, p, zoom, theme::EMBER);
                // A click on a jack that has wires removes them. The hover
                // text says so; Ctrl+Z puts them back.
                if self.graph.connections.iter().any(|c| c.to == id)
                    && ui
                        .interact(Rect::from_center_size(p, hit), egui::Id::new(("fmt_in", id)), Sense::click())
                        .on_hover_text("Click to remove the wires into this node")
                        .clicked()
                {
                    self.graph.disconnect_into(id);
                }
            }
            if kind != NodeKind::Output {
                let p = rect.right_center();
                hw::jack(&painter, p, zoom, theme::CYAN);
                if ui.interact(Rect::from_center_size(p, hit), egui::Id::new(("fmt_out", id)), Sense::drag()).drag_started() {
                    self.dragging_from = Some(id);
                }
            }
        }

        // Finalize a connection on pointer release.
        if self.dragging_from.is_some() && ui.input(|i| i.pointer.any_released()) {
            let from = self.dragging_from.take().unwrap();
            if let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) {
                let target = layout
                    .iter()
                    .filter(|(_, (_, kind, _))| *kind != NodeKind::Input)
                    .find(|(_, (pos, ..))| {
                        Rect::from_center_size(Rect::from_min_size(*pos, ns).left_center(), Vec2::splat(20.0 * zoom)).contains(ptr)
                    })
                    .map(|(id, _)| *id);
                if let Some(to) = target {
                    self.graph.connect(from, to);
                }
            }
        }
    }

    /// Where a new node goes: the middle of the part of the canvas that is in
    /// view, moved down and right until it is not on top of another node.
    pub(super) fn new_node_pos(&self) -> [f32; 2] {
        let centre = (self.canvas_size * 0.5 - self.pan) / self.zoom - NODE_SIZE * 0.5;
        self.free_spot([centre.x, centre.y])
    }

    /// The first spot from `start`, down and to the right, that is not on top
    /// of another node.
    fn free_spot(&self, start: [f32; 2]) -> [f32; 2] {
        let mut pos = start;
        // Each try is one row lower and a little to the right, so a run of
        // new nodes makes a column in which each title can be read.
        for _ in 0..40 {
            let taken = self
                .graph
                .nodes
                .iter()
                .any(|n| (n.pos[0] - pos[0]).abs() < NODE_SIZE.x && (n.pos[1] - pos[1]).abs() < NODE_SIZE.y);
            if !taken {
                break;
            }
            pos[0] += 24.0;
            pos[1] += NODE_SIZE.y + 12.0;
        }
        pos
    }

    /// Remove a node. The input and the output stay.
    pub(super) fn delete_node(&mut self, id: NodeId) {
        let fixed = self.graph.node(id).is_none_or(|n| matches!(n.params.kind(), NodeKind::Input | NodeKind::Output));
        if !fixed {
            self.graph.remove_node(id);
            self.selected = None;
        }
    }

    /// Add a copy of a node and select it. A plugin node first gets the
    /// current state of its plugin, so the copy starts with the same settings.
    fn duplicate_node(&mut self, id: NodeId) {
        if self.graph.kind_of(id) == Some(NodeKind::Vst3) {
            self.capture_vst_states(false);
        }
        // Clear of the other nodes, found before the copy is there.
        let pos = self.graph.node(id).map(|n| self.free_spot([n.pos[0] + 30.0, n.pos[1] + 30.0]));
        match self.graph.duplicate_node(id) {
            Some(copy) => {
                if let (Some(pos), Some(n)) = (pos, self.graph.node_mut(copy)) {
                    n.pos = pos;
                }
                self.selected = Some(copy);
            }
            None if self.graph.nodes.len() >= formant_core::graph::MAX_NODES => {
                self.status = "the graph is full".into();
            }
            None => {}
        }
    }

    /// Add a node of `kind` on the wires that leave `id`, and select it.
    fn insert_node_after(&mut self, id: NodeId, kind: NodeKind) {
        let Some(n) = self.graph.node(id) else { return };
        let pos = self.free_spot([n.pos[0] + 40.0, n.pos[1] + NODE_SIZE.y + 24.0]);
        match self.graph.insert_after(id, kind.default_params(), pos) {
            Some(new) => self.selected = Some(new),
            None => self.status = "cannot add a node there".into(),
        }
    }

    /// The right-click menu of a node. Each entry is one undo step.
    fn node_menu(&mut self, ui: &mut egui::Ui, id: NodeId, kind: NodeKind, bypass: bool) {
        self.selected = Some(id);
        let fixed = matches!(kind, NodeKind::Input | NodeKind::Output);
        let is_output = kind == NodeKind::Output;
        let solo = self.graph.node(id).is_some_and(|n| n.solo);
        let has_in = self.graph.connections.iter().any(|c| c.to == id);
        let has_out = self.graph.connections.iter().any(|c| c.from == id);

        if ui.button(if bypass { "Enable" } else { "Bypass" }).clicked() {
            self.graph_step(|app| {
                if let Some(n) = app.graph.node_mut(id) {
                    n.bypass = !bypass;
                }
            });
            ui.close();
        }
        if !is_output
            && ui
                .button(if solo { "Unsolo" } else { "Solo" })
                .on_hover_text("Hear only this node's output, to audition it in isolation.")
                .clicked()
        {
            self.graph_step(|app| app.graph.set_solo(id, !solo));
            ui.close();
        }
        if kind == NodeKind::Vst3 && self.editors.contains_key(&id) && ui.button("Open plugin editor").clicked() {
            if let Some(ed) = self.editors.get_mut(&id) {
                if let Err(e) = ed.open() {
                    self.status = format!("editor: {e}");
                }
            }
            ui.close();
        }

        if !is_output {
            ui.separator();
            if !fixed && ui.button("Duplicate").on_hover_text("Add a copy of this node with the same settings (Ctrl+D).").clicked() {
                self.graph_step(|app| app.duplicate_node(id));
                ui.close();
            }
            ui.menu_button("Insert after", |ui| {
                for k in NodeKind::EFFECTS {
                    if ui.button(k.label()).on_hover_text(kind_help(k)).clicked() {
                        self.graph_step(|app| app.insert_node_after(id, k));
                        ui.close();
                    }
                }
            });
            if ui
                .button("Split L / R after this node")
                .on_hover_text(
                    "Optional. Send the left and the right side of the signal down two separate branches, \
                     so each side can have its own effects. This adds Take L and Take R, a Pan for each side \
                     and a Mix that puts them back together. With nothing added between them, the sound does \
                     not change. A normal chain does not need this.",
                )
                .clicked()
            {
                self.graph_step(|app| {
                    if app.graph.split_lr_after(id).is_none() {
                        app.status = "the graph is full".into();
                    }
                });
                ui.close();
            }
        }

        if has_in || has_out {
            ui.separator();
            if has_in && ui.button("Remove input wires").clicked() {
                self.graph_step(|app| app.graph.disconnect_into(id));
                ui.close();
            }
            if has_out && ui.button("Remove output wires").clicked() {
                self.graph_step(|app| app.graph.disconnect_from(id));
                ui.close();
            }
        }

        if !fixed {
            ui.separator();
            if ui
                .button("Delete, keep the chain connected")
                .on_hover_text("Remove this node and wire the nodes before it to the nodes after it.")
                .clicked()
            {
                self.graph_step(|app| {
                    if app.graph.remove_node_joined(id) {
                        app.selected = None;
                    } else {
                        app.status = "too many wires to join".into();
                    }
                });
                ui.close();
            }
            if ui.button(RichText::new("Delete node").color(theme::EMBER)).clicked() {
                self.graph_step(|app| app.delete_node(id));
                ui.close();
            }
        }
    }
}

/// Plain-language explanation of each mute mode (hover tooltip).
/// The short width text under a plugin node's title, and a longer
/// explanation for its hover text.
fn plugin_width_note(layout: formant_vst3::Layout, mono: bool, wide_in: bool) -> (&'static str, String) {
    if layout.stereo_out() && mono {
        return (
            "vst3 mono (mixed)",
            "Stereo plugin, output mixed to mono (see the Inspector). The effects after it run one time.".into(),
        );
    }
    if !layout.stereo_in() && wide_in {
        let short = if layout.stereo_out() { "vst3 stereo, L+R mixed in" } else { "vst3 mono, L+R mixed" };
        return (
            short,
            format!(
                "{}. The signal before this plugin is stereo, but the plugin has a mono input, \
                 so the left and right sides are mixed into one before the plugin gets them.",
                layout.describe()
            ),
        );
    }
    if layout.stereo_out() {
        ("vst3 stereo", format!("{}. The effects after it work on both sides.", layout.describe()))
    } else {
        ("vst3 mono", format!("{}. Its output goes to both sides.", layout.describe()))
    }
}

/// Draw a connection wire as a smooth horizontal cubic bezier.
fn wire(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let dx = ((to.x - from.x).abs() * 0.5).clamp(40.0, 160.0);
    let c1 = Pos2::new(from.x + dx, from.y);
    let c2 = Pos2::new(to.x - dx, to.y);
    let stroke = Stroke::new(2.5, color);
    let n = 24;
    let mut prev = from;
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let pt = cubic(from, c1, c2, to, t);
        painter.line_segment([prev, pt], stroke);
        prev = pt;
    }
}

fn cubic(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Pos2::new(
        a * p0.x + b * p1.x + c * p2.x + d * p3.x,
        a * p0.y + b * p1.y + c * p2.y + d * p3.y,
    )
}
