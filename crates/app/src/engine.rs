//! The audio engine wired for the UI: backend + chain callback + shared state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::Result;
use formant_audio::hotkeys::{self, SharedBindings};
use formant_audio::{Backend, Stats};
use formant_core::backend::{AudioBackend, AudioBlock};
use formant_core::voice_test::{VoiceTest, VoiceTestTape};
use formant_core::{AudioEffect, Config, Controls, Graph, GraphProcessor, Meters, MuteMode, NodeId};

/// Command sent from the UI thread to the audio thread to (un)install the effect
/// backing a `Vst3` node. Plugins are instantiated on the UI thread (slow load)
/// and handed across here, never blocking the audio callback.
enum EffectCommand {
    Install { id: NodeId, effect: Box<dyn AudioEffect> },
    Remove { id: NodeId },
    SetParam { id: NodeId, param: u32, value: f64 },
    /// The host tempo in BPM for all plugins.
    SetTempo { bpm: f64 },
    PlaySound { id: u64, data: formant_core::soundboard::SoundData, gain: f32 },
    StopSounds,
}

/// Owns the running audio backend and every handle the UI needs to observe or
/// drive it. Dropping it stops everything.
pub struct Engine {
    backend: Backend,
    pub controls: Arc<Controls>,
    pub meters: Arc<Meters>,
    pub bindings: Arc<SharedBindings>,
    pub stats: Arc<Stats>,
    /// Records what other apps get and plays it back to the headphones.
    pub voice_test: Arc<VoiceTest>,
    pub mic_name: String,
    pub output_names: Vec<String>,
    graph: Arc<Mutex<Graph>>,
    graph_dirty: Arc<AtomicBool>,
    effect_tx: Sender<EffectCommand>,
    retired_rx: mpsc::Receiver<Box<dyn AudioEffect>>,
    hotkey_running: Arc<AtomicBool>,
    hotkey_handle: Option<JoinHandle<()>>,
}

impl Engine {
    /// Resolve devices, start the duplex backend with the graph, and launch the
    /// hotkey listener. The live controls start fresh.
    pub fn start(config: &Config, initial_graph: Graph) -> Result<Self> {
        Self::start_with(config, initial_graph, None)
    }

    /// Like [`Self::start`], but keeps the given live controls (mic mode,
    /// mute, bypass) when there are some. A restart uses this, so a new
    /// device does not change what the user set.
    pub fn start_with(config: &Config, initial_graph: Graph, controls: Option<Arc<Controls>>) -> Result<Self> {
        let routing = formant_audio::resolve(&config.devices)?;
        let mic_name = routing.mic.name.clone();
        let output_names = routing.outputs.iter().map(|o| o.name.clone()).collect();

        let mut backend = Backend::new(routing.mic.id.clone(), routing.backend_outputs());
        let stats = backend.stats();

        let controls = controls_for(config, controls);
        let meters = Arc::new(Meters::default());
        let graph = Arc::new(Mutex::new(initial_graph.clone()));
        let graph_dirty = Arc::new(AtomicBool::new(true));
        let bindings = SharedBindings::new(&config.bindings);

        let (effect_tx, effect_rx) = mpsc::channel::<EffectCommand>();
        // Effects that the audio thread took out of the chain go back to the
        // UI thread, which shuts them down.
        let (retired_tx, retired_rx) = mpsc::channel::<Box<dyn AudioEffect>>();

        let mut processor = GraphProcessor::new(&initial_graph);
        // Plugins installed after the start get this tempo too.
        processor.set_tempo(config.plugin_tempo());
        let mut loudness = formant_core::dsp::Loudness::new(formant_core::SAMPLE_RATE);
        let cb_graph = Arc::clone(&graph);
        let cb_dirty = Arc::clone(&graph_dirty);
        let cb_controls = Arc::clone(&controls);
        let cb_meters = Arc::clone(&meters);
        let mut left: Vec<f32> = Vec::with_capacity(4096);
        let mut right: Vec<f32> = Vec::with_capacity(4096);
        // The two sides mixed, for the meters.
        let mut voice: Vec<f32> = Vec::with_capacity(4096);
        // Headphone gain at the end of the last block. The gain moves to its
        // new value across one block, so a change does not click.
        let mut monitor_gain = controls.monitor_gain();
        // 1 when live, 0 when muted. It moves across one block.
        let mut live_gain = if controls.muted() { 0.0 } else { 1.0 };
        let voice_test = VoiceTest::new();
        let mut tape = VoiceTestTape::new(Arc::clone(&voice_test));
        let mut sounds = formant_core::soundboard::SoundPlayer::new();
        backend.start(Box::new(move |block: AudioBlock<'_>| {
            let AudioBlock { input, main, monitor } = block;

            // Drain pending VST install/remove handoffs.
            while let Ok(cmd) = effect_rx.try_recv() {
                match cmd {
                    EffectCommand::Install { id, effect } => {
                        if let Some(old) = processor.install_effect(id, effect) {
                            let _ = retired_tx.send(old);
                        }
                    }
                    EffectCommand::Remove { id } => {
                        if let Some(old) = processor.remove_effect(id) {
                            let _ = retired_tx.send(old);
                        }
                    }
                    EffectCommand::SetParam { id, param, value } => {
                        processor.set_effect_param(id, param, value)
                    }
                    EffectCommand::SetTempo { bpm } => processor.set_tempo(bpm),
                    EffectCommand::PlaySound { id, data, gain } => sounds.play(id, data, gain),
                    EffectCommand::StopSounds => sounds.stop_all(),
                }
            }

            // Apply edited graph when flagged - never block the audio thread.
            if cb_dirty.swap(false, Ordering::Acquire) {
                match cb_graph.try_lock() {
                    Ok(g) => processor.apply_graph(&g),
                    Err(_) => cb_dirty.store(true, Ordering::Release), // retry next block
                }
            }

            let n = input.len();
            left.clear();
            left.resize(n, 0.0);
            right.clear();
            right.resize(n, 0.0);
            if cb_controls.global_bypass() {
                left.copy_from_slice(input); // dry passthrough
                right.copy_from_slice(input);
            } else {
                processor.gate_override = cb_controls.gate_override();
                processor.process_stereo(input, &mut left, &mut right);
            }
            let live_target = if cb_controls.muted() { 0.0 } else { 1.0 };
            if live_gain != live_target || live_target == 0.0 {
                let step = (live_target - live_gain) / n.max(1) as f32;
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    live_gain += step;
                    *l *= live_gain;
                    *r *= live_gain;
                }
                live_gain = live_target;
            }
            voice.clear();
            voice.extend(left.iter().zip(right.iter()).map(|(l, r)| 0.5 * (l + r)));

            // Other apps get the signal as it is. The user's headphones get
            // it at the headphone level, or not at all.
            let target = cb_controls.monitor_gain();
            let step = (target - monitor_gain) / n.max(1) as f32;
            for (((out, mon), &l), &r) in main.iter_mut().zip(monitor.iter_mut()).zip(left.iter()).zip(right.iter()) {
                monitor_gain += step;
                *out = [l, r];
                *mon = [l * monitor_gain, r * monitor_gain];
            }
            monitor_gain = target;
            // Soundboard sounds go to other apps and to the headphones. They
            // play in the headphones also when the headphone switch is off.
            if sounds.active() > 0 {
                sounds.mix(main, monitor, cb_controls.monitor_level());
                for frame in main.iter_mut().chain(monitor.iter_mut()) {
                    frame[0] = frame[0].clamp(-1.0, 1.0);
                    frame[1] = frame[1].clamp(-1.0, 1.0);
                }
            }
            // A voice test plays at the headphone level also when the
            // headphones are off: the user asked to hear it.
            tape.process(main, monitor, cb_controls.monitor_level());

            cb_meters.set_in_peak(peak(input));
            cb_meters.set_out_peak(peak(&voice));
            cb_meters.set_vad(processor.vad());
            cb_meters.set_gain_reduction_db(processor.gain_reduction_db());
            cb_meters.set_lufs(loudness.process(&voice));
            cb_meters.push_scope(&voice);
        }))?;

        let hotkey_running = Arc::new(AtomicBool::new(true));
        let hotkey_handle = Some(hotkeys::spawn(
            Arc::clone(&controls),
            Arc::clone(&bindings),
            Arc::clone(&hotkey_running),
        ));

        Ok(Self {
            backend,
            controls,
            meters,
            bindings,
            stats,
            voice_test,
            mic_name,
            output_names,
            graph,
            graph_dirty,
            effect_tx,
            retired_rx,
            hotkey_running,
            hotkey_handle,
        })
    }

    /// True once a capture/render thread has died (device unplugged/invalidated).
    /// The UI watches this to restart the engine and recover.
    pub fn device_lost(&self) -> bool {
        self.stats.device_lost.load(Ordering::Relaxed)
    }

    /// Push an edited graph to the audio thread.
    pub fn push_graph(&self, g: &Graph) {
        if let Ok(mut guard) = self.graph.lock() {
            *guard = g.clone();
            self.graph_dirty.store(true, Ordering::Release);
        }
    }

    /// Hand a freshly-instantiated VST effect to the audio thread for a node.
    pub fn install_effect(&self, id: NodeId, effect: Box<dyn AudioEffect>) {
        let _ = self.effect_tx.send(EffectCommand::Install { id, effect });
    }

    /// Tell the audio thread to take the effect of a node out of the chain.
    /// The effect comes back through [`Self::drop_retired_effects`].
    pub fn remove_effect(&self, id: NodeId) {
        let _ = self.effect_tx.send(EffectCommand::Remove { id });
    }

    /// Shut down the effects that the audio thread handed back. Call from the
    /// UI thread, each frame.
    pub fn drop_retired_effects(&self) {
        while let Ok(effect) = self.retired_rx.try_recv() {
            drop(effect);
        }
    }

    /// Set a VST node's normalized parameter value.
    pub fn set_effect_param(&self, id: NodeId, param: u32, value: f64) {
        let _ = self.effect_tx.send(EffectCommand::SetParam { id, param, value });
    }

    /// Set the host tempo in BPM that all plugins follow, now and when they
    /// are installed later.
    pub fn set_plugin_tempo(&self, bpm: f64) {
        let _ = self.effect_tx.send(EffectCommand::SetTempo { bpm });
    }

    /// Play a soundboard sound. A second call with the same id starts the
    /// sound again.
    pub fn play_sound(&self, id: u64, data: formant_core::soundboard::SoundData, gain: f32) {
        let _ = self.effect_tx.send(EffectCommand::PlaySound { id, data, gain });
    }

    pub fn stop_sounds(&self) {
        let _ = self.effect_tx.send(EffectCommand::StopSounds);
    }

    pub fn stop(&mut self) {
        self.hotkey_running.store(false, Ordering::SeqCst);
        if let Some(h) = self.hotkey_handle.take() {
            let _ = h.join();
        }
        self.backend.stop();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The live controls for an engine: the given ones, or new ones. The
/// headphone switch and level always follow the config.
fn controls_for(config: &Config, keep: Option<Arc<Controls>>) -> Arc<Controls> {
    let controls = keep.unwrap_or_else(|| Controls::new(MuteMode::Vad));
    controls.set_monitor_on(config.monitor.on);
    controls.set_monitor_db(config.monitor.level_db);
    controls
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_controls_hold_live_state_and_follow_monitor_config() {
        let mut config = Config::default();
        let old = Controls::new(MuteMode::Vad);
        old.set_mode(MuteMode::PushToTalk);
        old.set_muted(true);
        old.set_global_bypass(true);
        config.monitor.on = false;
        config.monitor.level_db = -6.0;

        let kept = controls_for(&config, Some(Arc::clone(&old)));
        assert!(Arc::ptr_eq(&kept, &old));
        assert_eq!(kept.mode(), MuteMode::PushToTalk);
        assert!(kept.muted());
        assert!(kept.global_bypass());
        assert!(!kept.monitor_on());
        assert!((kept.monitor_level() - 10f32.powf(-6.0 / 20.0)).abs() < 1e-6);

        let fresh = controls_for(&config, None);
        assert_eq!(fresh.mode(), MuteMode::Vad);
        assert!(!fresh.muted());
        assert!(!fresh.monitor_on());
    }
}
