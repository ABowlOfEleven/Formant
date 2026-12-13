//! The Mixer tab: meters, the output screen, transport, headphones, voice
//! test, mic mode, gate calibration, presets and the channel strip.

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Vec2};
use formant_core::{MuteMode, NodeId, NodeKind, NodeParams, Preset};

use crate::{hw, theme};

use super::{FormantApp, Tab, CalPhase, Calibration};
use super::helpers::{kind_help, node_accent, node_label};

impl FormantApp {
    /// Begin gate auto-calibration: measure the noise floor, then the voice.
    fn start_calibration(&mut self) {
        self.calibration = Some(Calibration {
            phase: CalPhase::Quiet,
            since: std::time::Instant::now(),
            noise_sum: 0.0,
            noise_n: 0,
            voice_sum: 0.0,
            voice_n: 0,
        });
    }

    /// Advance calibration each frame, sampling the live input level.
    pub(super) fn tick_calibration(&mut self) {
        let peak = self.engine.meters.in_peak();
        let Some(cal) = self.calibration.as_mut() else { return };
        match cal.phase {
            CalPhase::Quiet => {
                cal.noise_sum += peak;
                cal.noise_n += 1;
                if cal.since.elapsed().as_secs_f32() > 2.0 {
                    cal.phase = CalPhase::Talk;
                    cal.since = std::time::Instant::now();
                }
            }
            CalPhase::Talk => {
                cal.voice_sum += peak;
                cal.voice_n += 1;
                if cal.since.elapsed().as_secs_f32() > 2.5 {
                    self.finish_calibration();
                }
            }
        }
    }

    fn finish_calibration(&mut self) {
        let Some(cal) = self.calibration.take() else { return };
        let to_db = |lin: f32| 20.0 * lin.max(1e-5).log10();
        let noise_db = to_db(cal.noise_sum / cal.noise_n.max(1) as f32);
        let voice_db = to_db(cal.voice_sum / cal.voice_n.max(1) as f32);
        let margin = (0.5 * (voice_db - noise_db)).clamp(4.0, 10.0);
        let threshold = (noise_db + margin).clamp(-80.0, -6.0);

        let mut set = false;
        for node in &mut self.graph.nodes {
            if let NodeParams::Gate { threshold_db, .. } = &mut node.params {
                *threshold_db = threshold;
                set = true;
            }
        }
        self.status = if set {
            format!("gate calibrated: noise {noise_db:.0} dB, voice {voice_db:.0} dB -> threshold {threshold:.0} dB")
        } else {
            "no Gate node to calibrate (add one first)".into()
        };
    }

    /// The headphone switch and level. It changes what the user hears of
    /// their own voice; other apps get the voice in both cases.
    fn headphone_control(&mut self, ui: &mut egui::Ui, width: f32) {
        use formant_core::control::{MONITOR_MAX_DB, MONITOR_MIN_DB};
        let mut changed = false;
        ui.horizontal(|ui| {
            let level_width = 74.0;
            let on = self.config.monitor.on;
            let (label, col) = if on { ("HEADPHONES", theme::GOOD) } else { ("HEADPHONES OFF", theme::MUTED) };
            if hw::led_toggle_named(ui, label, "Headphones", on, col, width - level_width - ui.spacing().item_spacing.x)
                .on_hover_text(
                    "Hear your own voice in your headphones. Turn it off if the delay makes it hard to talk: \
                     other apps still get your voice.",
                )
                .clicked()
            {
                self.config.monitor.on = !on;
                changed = true;
            }
            let level = egui::DragValue::new(&mut self.config.monitor.level_db)
                .range(MONITOR_MIN_DB..=MONITOR_MAX_DB)
                .speed(0.25)
                .fixed_decimals(0)
                .suffix(" dB");
            let response = ui
                .add_sized([level_width, ui.spacing().interact_size.y], level)
                .on_hover_text("How loud your own voice is in your headphones. It does not change what other apps get.");
            // The level follows the drag at once. The file is written one
            // time, when the drag or the typing ends.
            if response.changed() {
                self.engine.controls.set_monitor_db(self.config.monitor.level_db);
            }
            changed |= response.drag_stopped() || response.lost_focus();
        });
        if changed {
            self.engine.controls.set_monitor_on(self.config.monitor.on);
            self.engine.controls.set_monitor_db(self.config.monitor.level_db);
            let _ = self.config.save();
        }
    }

    /// The voice test button: record what other apps get, then hear it.
    fn voice_test_control(&mut self, ui: &mut egui::Ui, width: f32) {
        use formant_core::voice_test::{VoiceTestState, MAX_SECONDS};
        let test = &self.engine.voice_test;
        let state = test.state();
        let (label, on, col) = match state {
            VoiceTestState::Idle => ("TEST MY VOICE".to_owned(), false, theme::CYAN),
            VoiceTestState::Recording => {
                (format!("REC {:.0}s  CLICK TO HEAR", test.position_seconds().floor()), true, theme::EMBER)
            }
            VoiceTestState::Playing => {
                let left = (test.length_seconds() - test.position_seconds()).max(0.0);
                (format!("PLAYING {:.0}s  STOP", left.ceil()), true, theme::GOOD)
            }
        };
        let help = format!(
            "Hear what other people hear. Click, say something, then click again: Formant plays the recording \
             in your headphones. Other apps do not get the playback. A recording stops by itself after {MAX_SECONDS} seconds."
        );
        if hw::led_toggle_named(ui, &label, "Test my voice", on, col, width).on_hover_text(help).clicked() {
            match state {
                VoiceTestState::Idle => test.record(),
                VoiceTestState::Recording => test.play(),
                VoiceTestState::Playing => test.stop(),
            }
        }
        if state != VoiceTestState::Idle {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    pub(super) fn tab_mixer(&mut self, ui: &mut egui::Ui) {
        let (in_peak, out_peak, vad, gr, lufs) = {
            let m = &self.engine.meters;
            (m.in_peak(), m.out_peak(), m.vad(), m.gain_reduction_db(), m.lufs())
        };

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            // -- Master section: meter bridge, screen, transport ----------
            hw::rack_panel(ui, "MASTER", theme::CYAN, |ui| {
                ui.horizontal_top(|ui| {
                    let meter = Vec2::new(20.0, 150.0);
                    hw::led_ladder(ui, egui::Id::new("m-in"), "IN", in_peak, meter, "Incoming microphone level.");
                    hw::led_ladder(ui, egui::Id::new("m-out"), "OUT", out_peak, meter, "Processed level sent to your monitor and the virtual mic.");
                    hw::led_ladder(ui, egui::Id::new("m-vad"), "VOICE", vad, meter, "How confident the AI is that you're speaking right now.");
                    hw::led_ladder(
                        ui,
                        egui::Id::new("m-gr"),
                        "GR",
                        (gr / 20.0).clamp(0.0, 1.0),
                        meter,
                        "How much the compressor is currently turning the level down.",
                    );
                    ui.add_space(10.0);

                    let side = 214.0;
                    let screen_w = (ui.available_width() - side - 16.0).max(260.0);
                    // Noise reduction costs less when the device's blocks are
                    // whole frames, so the figure depends on the block size.
                    let block = self.engine.stats.capture_block.load(std::sync::atomic::Ordering::Relaxed) as usize;
                    let delay_ms = self.graph.latency_samples_at(block) as f32 / formant_core::SAMPLE_RATE as f32 * 1000.0;
                    let io_ms = self.engine.stats.io_delay_ms(formant_core::backend::OutputRole::Monitor);
                    let bands = self.spectrum.bands;
                    let description = format!(
                        "Output display. Loudness {}. Added delay {delay_ms:.0} milliseconds.",
                        if lufs <= -69.0 { "quiet".to_string() } else { format!("{lufs:.1} LUFS") }
                    );
                    hw::screen(ui, Vec2::new(screen_w, 168.0), &description, |p, rect| {
                        paint_spectrum(p, rect.shrink2(Vec2::new(8.0, 6.0)), &bands);
                        let loud = if lufs <= -69.0 { "  quiet".to_string() } else { format!("{lufs:>5.1} LUFS") };
                        let near = lufs > -20.0 && lufs < -12.0;
                        p.text(rect.left_top() + Vec2::new(10.0, 8.0), Align2::LEFT_TOP, "LOUDNESS", FontId::monospace(10.0), hw::READOUT.gamma_multiply(0.55));
                        p.text(
                            rect.left_top() + Vec2::new(10.0, 21.0),
                            Align2::LEFT_TOP,
                            loud,
                            FontId::monospace(17.0),
                            if near { theme::GOOD } else { hw::READOUT },
                        );
                        p.text(rect.right_top() + Vec2::new(-10.0, 8.0), Align2::RIGHT_TOP, "ADDED DELAY", FontId::monospace(10.0), hw::READOUT.gamma_multiply(0.55));
                        p.text(
                            rect.right_top() + Vec2::new(-10.0, 21.0),
                            Align2::RIGHT_TOP,
                            format!("{delay_ms:.0} ms"),
                            FontId::monospace(17.0),
                            if delay_ms < 35.0 { theme::GOOD } else { theme::EMBER },
                        );
                    })
                    .on_hover_text(format!(
                        "Live spectrum of the processed output (low on the left). Loudness is momentary LUFS; \
                         many voice-chat and streaming targets sit around -16. Added delay is what your chain \
                         adds: under about 35 ms is comfortable to monitor live. The audio input and output \
                         add about {io_ms:.0} ms more on the way to your headphones."
                    ));
                    ui.add_space(12.0);

                    ui.vertical(|ui| {
                        ui.set_width(side);
                        let bypassed = self.engine.controls.global_bypass();
                        let (label, col) = if bypassed { ("BYPASSED", theme::EMBER) } else { ("PROCESSING", theme::GOOD) };
                        if hw::led_toggle_named(ui, label, "Processing", !bypassed, col, side)
                            .on_hover_text("Turn ALL processing off - passes your raw mic straight through.")
                            .clicked()
                        {
                            self.engine.controls.toggle_bypass();
                        }
                        ui.add_space(4.0);
                        let muted = self.engine.controls.muted();
                        let (label, col) = if muted { ("MIC MUTED", theme::EMBER) } else { ("MUTE MIC", theme::MUTED) };
                        if hw::led_toggle_named(ui, label, "Mute", muted, col, side)
                            .on_hover_text("Silence your microphone for other apps and for your headphones, in every mic mode.")
                            .clicked()
                        {
                            self.engine.controls.set_muted(!muted);
                        }
                        ui.add_space(4.0);
                        self.headphone_control(ui, side);
                        ui.add_space(4.0);
                        self.voice_test_control(ui, side);
                        ui.add_space(6.0);
                        hw::silk_label(ui, "MIC MODE", 10.5);
                        let cur = self.engine.controls.mode();
                        let half = (side - ui.spacing().item_spacing.x) / 2.0;
                        for row in [[MuteMode::Vad, MuteMode::PushToTalk], [MuteMode::Toggle, MuteMode::AlwaysOpen]] {
                            ui.horizontal(|ui| {
                                for m in row {
                                    if hw::led_option(ui, m.label(), cur == m, theme::CYAN, half).on_hover_text(mode_help(m)).clicked() {
                                        self.engine.controls.set_mode(m);
                                    }
                                }
                            });
                        }
                        ui.add_space(6.0);
                        match &self.calibration {
                            None => {
                                if hw::led_button(ui, "Calibrate gate", false, theme::EMBER, side)
                                    .on_hover_text("Measures your background noise, then your voice, and sets the gate threshold between them. Follow the prompts.")
                                    .clicked()
                                {
                                    self.start_calibration();
                                }
                            }
                            Some(cal) => {
                                let msg = match cal.phase {
                                    CalPhase::Quiet => "Stay quiet...",
                                    CalPhase::Talk => "Now talk normally...",
                                };
                                if hw::led_button(ui, msg, true, theme::EMBER, side).on_hover_text("Click to cancel.").clicked() {
                                    self.calibration = None;
                                }
                            }
                        }
                    });
                });
            });

            // -- Presets ---------------------------------------------------
            ui.add_space(14.0);
            hw::rack_panel(ui, "PRESETS", theme::EMBER, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let presets = self.presets.clone();
                    if presets.is_empty() {
                        hw::silk_label(ui, "no presets yet - save one, or import in Setup", 11.0);
                    }
                    for preset in presets {
                        let w = (preset.name.len() as f32 * 7.4 + 36.0).max(90.0);
                        if hw::led_button(ui, &preset.name, false, theme::EMBER, w).clicked() {
                            self.load_preset(&preset);
                        }
                    }
                    ui.add_space(12.0);
                    ui.add(egui::TextEdit::singleline(&mut self.new_preset_name).hint_text("new preset name").desired_width(140.0));
                    if hw::led_button(ui, "Save", false, theme::GOOD, 70.0).clicked() && !self.new_preset_name.trim().is_empty() {
                        self.capture_vst_states(false);
let preset = Preset::new(self.new_preset_name.trim(), self.graph.clone());
                        self.status = match preset.save() {
                            Ok(_) => format!("saved '{}'", preset.name),
                            Err(e) => format!("save failed: {e}"),
                        };
                        self.new_preset_name.clear();
                        self.presets = Preset::load_all();
                    }
                });
            });

            // -- Channel strip: one module per chain node, in signal order --
            ui.add_space(14.0);
            let ids: Vec<NodeId> = self
                .graph
                .exec_order()
                .into_iter()
                .filter(|id| !matches!(self.graph.kind_of(*id), Some(NodeKind::Input) | Some(NodeKind::Output)))
                .collect();
            hw::rack_panel(ui, "CHANNEL STRIP", theme::CYAN, |ui| {
                if ids.is_empty() {
                    hw::silk_label(ui, "empty chain - add nodes in the Nodes tab", 11.0);
                }
                egui::ScrollArea::horizontal().id_salt("strip").show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        for id in ids {
                            self.channel(ui, id);
                        }
                    });
                    ui.add_space(6.0);
                });
            });
            ui.add_space(8.0);
        });
    }

    /// One channel module for a chain node: name plate (click to edit in
    /// Nodes), on and solo buttons, and its main control as a knob.
    fn channel(&mut self, ui: &mut egui::Ui, id: NodeId) {
        let Some(node) = self.graph.node(id).cloned() else { return };
        let accent = node_accent(node.params.kind());
        let label = node_label(&node.params).to_uppercase();
        ui.push_id(id, |ui| {
            hw::faceplate(ui, None, accent, |ui| {
                ui.set_width(104.0);
                ui.set_min_height(212.0);
                ui.vertical_centered(|ui| {
                    let name = ui
                        .add(egui::Label::new(RichText::new(&label).color(accent).strong().size(12.5)).sense(Sense::click()).truncate())
                        .on_hover_text(format!("{}\n\nClick to edit this node in the Nodes tab.", kind_help(node.params.kind())));
                    if name.clicked() {
                        self.selected = Some(id);
                        self.tab = Tab::Nodes;
                    }
                    ui.add_space(4.0);
                    if hw::led_toggle_named(ui, "ON", &format!("{} on", node_label(&node.params)), !node.bypass, theme::GOOD, 104.0).on_hover_text("Switch this node in or out of the chain.").clicked() {
                        if let Some(n) = self.graph.node_mut(id) {
                            n.bypass = !n.bypass;
                        }
                    }
                    if hw::led_toggle_named(ui, "SOLO", &format!("{} solo", node_label(&node.params)), node.solo, theme::EMBER, 104.0)
                        .on_hover_text("Hear only this node's output, to audition it in isolation.")
                        .clicked()
                    {
                        self.graph.set_solo(id, !node.solo);
                    }
                    ui.add_space(8.0);

                    let mut params = node.params.clone();
                    let mut changed = false;
                    match crate::controls::primary_knob(&mut params) {
                        Some((value, spec, help)) => {
                            changed |= hw::knob(ui, value, &spec, accent, 70.0).on_hover_text(help).changed();
                        }
                        None => {
                            ui.add_space(40.0);
                            let hint = if matches!(params, NodeParams::Vst3 { .. }) { "edit in Nodes" } else { "no controls" };
                            hw::silk_label(ui, hint, 10.5);
                        }
                    }
                    // The gate's lookahead is tuned often, so expose it here too.
                    if let NodeParams::Gate { lookahead_ms, .. } = &mut params {
                        let spec = hw::KnobSpec {
                            label: "look",
                            min: 0.0,
                            max: 40.0,
                            default: 10.0,
                            log: false,
                            bipolar: false,
                            unit: "ms",
                            decimals: 0,
                        };
                        changed |= hw::knob(ui, lookahead_ms, &spec, accent, 52.0)
                            .on_hover_text("Lookahead: opens the gate just before a word starts so onsets aren't clipped. 10-15 ms is a good balance.")
                            .changed();
                    }
                    if changed {
                        if let Some(n) = self.graph.node_mut(id) {
                            n.params = params;
                        }
                    }
                });
            });
        });
        ui.add_space(4.0);
    }
}

/// Spectrum bars for the master screen, low frequencies on the left. Lit bars
/// glow; the unlit part of each column shows as a faint grid, like a real
/// segment display.
fn paint_spectrum(p: &egui::Painter, rect: Rect, bands: &[f32]) {
    let n = bands.len().max(1);
    let gap = 2.0;
    let bw = ((rect.width() - gap * (n as f32 - 1.0)) / n as f32).max(1.0);
    let top = rect.top() + 44.0; // leave room for the readouts
    let height = (rect.bottom() - top).max(10.0);
    for (i, &v) in bands.iter().enumerate() {
        let v = v.clamp(0.0, 1.0);
        let x = rect.left() + i as f32 * (bw + gap);
        let col = theme::lerp(theme::CYAN, theme::EMBER, v);
        let column = Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + bw, rect.bottom()));
        p.rect_filled(column, CornerRadius::same(1), theme::lerp(Color32::from_rgb(7, 10, 12), theme::CYAN, 0.05));
        let h = v * height;
        if h > 0.5 {
            let bar = Rect::from_min_max(Pos2::new(x, rect.bottom() - h), Pos2::new(x + bw, rect.bottom()));
            p.rect_filled(bar.expand(1.0), CornerRadius::same(1), col.gamma_multiply(0.2));
            p.rect_filled(bar, CornerRadius::same(1), col);
        }
    }
}

fn mode_help(mode: MuteMode) -> &'static str {
    match mode {
        MuteMode::Vad => "Open the mic automatically when you talk, using AI voice detection. Hands-free.",
        MuteMode::PushToTalk => "Mic is open only while you hold the push-to-talk key (set it in Setup → Hotkeys).",
        MuteMode::Toggle => "Press the toggle key to mute/unmute (set it in Setup → Hotkeys).",
        MuteMode::AlwaysOpen => "Mic is always open - no gating at all.",
    }
}
