//! Host a single VST3 effect, split across threads:
//! - [`PluginInstance`] (this file) - the **processor** half, moved to the audio
//!   thread; `process()` and queued parameter automation.
//! - [`crate::editor::PluginEditor`] - the **controller/editor** half, kept on the
//!   UI thread; parameters and the plugin's own GUI window.
//!
//! Both share the loaded [`Module`] via `Arc`. Mono bridge: present the plugin a
//! stereo bus, feed mono to both channels, take the left channel out.

use std::ptr;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use vst3::ComPtr;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, IAudioProcessor, IAudioProcessorTrait, IComponent,
    IComponentTrait, IComponent_iid, IConnectionPoint, IEditController,
    IEditControllerTrait, IEditController_iid, ParameterInfo, ProcessContext, ProcessData, ProcessSetup,
};
use vst3::Steinberg::{
    kResultOk, FUnknown, IPluginBaseTrait, IPluginFactory, IPluginFactory3, IPluginFactory3Trait, IPluginFactoryTrait,
    PClassInfo, TUID,
};

use crate::connection::Link;

use crate::editor::PluginEditor;
use crate::module::Module;
use crate::stream::{HostStream, PluginState};
use crate::{component_handler, host_context, param_changes};

/// A plugin parameter the UI can edit (normalized 0..1).
#[derive(Debug, Clone)]
pub struct ParamDesc {
    pub id: u32,
    pub name: String,
    pub default: f64,
    pub steps: i32,
}

// VST3 ABI constants (fixed by the spec).
const K_REALTIME: i32 = 0;
const K_SAMPLE32: i32 = 0;
const K_STEREO: u64 = 3;
const K_AUDIO: i32 = 0;
const K_INPUT: i32 = 0;
const K_OUTPUT: i32 = 1;
const T_TRUE: u8 = 1;
const T_FALSE: u8 = 0;
const TRANSPORT_BPM: f64 = 120.0;
/// kPlaying, kProjectTimeMusicValid, kTempoValid, kTimeSigValid, kContTimeValid.
const TRANSPORT_FLAGS: u32 = 2 | 512 | 1024 | 8192 | 131_072;

/// The processor half - runs on the audio thread.
pub struct PluginInstance {
    _module: Arc<Module>,
    _host_context: Option<ComPtr<FUnknown>>,
    component: Option<ComPtr<IComponent>>,
    processor: Option<ComPtr<IAudioProcessor>>,
    /// Shared with the editor half, which reads the component's state from
    /// the UI thread. Set to false, under the lock, before the component is
    /// terminated, so the editor never calls into a dead component.
    alive: Arc<Mutex<bool>>,
    /// The message link to the controller, if the plugin has one. Closed
    /// before the component shuts down.
    link: Option<Arc<Link>>,
    pending: Vec<(u32, f64)>,
    max_block: usize,
    sample_rate: f64,
    /// Samples processed so far: the clock of the transport plugins see.
    samples_done: i64,
    in_l: Vec<f32>,
    in_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
}

// VST3 process objects are plain vtable objects, not OLE-apartment-bound.
unsafe impl Send for PluginInstance {}

impl PluginInstance {
    /// Load a plugin, returning the processor half and the editor half.
    /// `state`, if given, is restored before the plugin starts to process.
    /// `class` is the class id of the plugin in the file (see
    /// [`crate::Plugin::cid_hex`]); `None` or empty means the first plugin.
    pub fn load(
        binary: &std::path::Path,
        class: Option<&str>,
        max_block: usize,
        sample_rate: f64,
        state: Option<&PluginState>,
    ) -> Result<(Self, PluginEditor)> {
        let (module, factory) = Module::load(binary)?;
        // SAFETY: builds both halves; on error the Arc<Module> drops and unloads.
        unsafe { build(module, factory, class, max_block, sample_rate, state) }
    }

    /// Queue a normalized (0..1) parameter edit; delivered on the next block.
    pub fn set_param(&mut self, id: u32, value: f64) {
        self.pending.push((id, value.clamp(0.0, 1.0)));
    }

    /// Process a mono block in place. On any failure, passes input through.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(self.max_block);
        let Some(processor) = self.processor.as_ref() else {
            output.copy_from_slice(input);
            return;
        };

        self.in_l[..n].copy_from_slice(&input[..n]);
        self.in_r[..n].copy_from_slice(&input[..n]);

        let changes = param_changes::build(&self.pending);
        let in_changes = changes.as_ref().map(|c| c.as_ptr()).unwrap_or(ptr::null_mut());

        // SAFETY: pointers reference our buffers, valid for the call's duration.
        let ok = unsafe {
            let mut in_ptrs = [self.in_l.as_mut_ptr(), self.in_r.as_mut_ptr()];
            let mut out_ptrs = [self.out_l.as_mut_ptr(), self.out_r.as_mut_ptr()];
            let mut in_bus = AudioBusBuffers {
                numChannels: 2,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 { channelBuffers32: in_ptrs.as_mut_ptr() },
            };
            let mut out_bus = AudioBusBuffers {
                numChannels: 2,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 { channelBuffers32: out_ptrs.as_mut_ptr() },
            };
            // A voice chain has no song, but plugins that follow the host
            // tempo (delays, LFOs) need a transport to follow. They get one
            // that always plays at 120 BPM in 4/4.
            let mut context: ProcessContext = std::mem::zeroed();
            context.state = TRANSPORT_FLAGS;
            context.sampleRate = self.sample_rate;
            context.projectTimeSamples = self.samples_done;
            context.continousTimeSamples = self.samples_done;
            context.tempo = TRANSPORT_BPM;
            context.projectTimeMusic = self.samples_done as f64 / self.sample_rate * TRANSPORT_BPM / 60.0;
            context.timeSigNumerator = 4;
            context.timeSigDenominator = 4;
            let mut data = ProcessData {
                processMode: K_REALTIME,
                symbolicSampleSize: K_SAMPLE32,
                numSamples: n as i32,
                numInputs: 1,
                numOutputs: 1,
                inputs: &mut in_bus,
                outputs: &mut out_bus,
                inputParameterChanges: in_changes,
                outputParameterChanges: ptr::null_mut(),
                inputEvents: ptr::null_mut(),
                outputEvents: ptr::null_mut(),
                processContext: &mut context,
            };
            processor.process(&mut data) == kResultOk
        };
        self.samples_done += n as i64;

        self.pending.clear();
        drop(changes);

        if ok {
            output[..n].copy_from_slice(&self.out_l[..n]);
        } else {
            output[..n].copy_from_slice(&input[..n]);
        }
        if output.len() > n {
            output[n..].copy_from_slice(&input[n..]);
        }
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        // SAFETY: deactivate and release; the module unloads when the last Arc
        // (this half and the editor half) drops.
        unsafe {
            // Wait for a state read on the UI thread to finish, then stop any
            // later one.
            let mut alive = self.alive.lock().unwrap_or_else(|e| e.into_inner());
            *alive = false;
            // No message reaches the component after this.
            if let Some(link) = &self.link {
                link.close();
            }
            if let Some(processor) = &self.processor {
                processor.setProcessing(T_FALSE);
            }
            if let Some(component) = &self.component {
                component.setActive(T_FALSE);
                component.terminate();
            }
            self.processor.take();
            self.component.take();
        }
    }
}

/// Build both halves from a loaded module + factory.
unsafe fn build(
    module: Arc<Module>,
    factory: ComPtr<IPluginFactory>,
    class: Option<&str>,
    max_block: usize,
    sample_rate: f64,
    state: Option<&PluginState>,
) -> Result<(PluginInstance, PluginEditor)> {
    let class = class.filter(|c| !c.trim().is_empty());
    let (cid, name) = audio_class(&factory, class).ok_or_else(|| match class {
        Some(c) => anyhow!("the file does not hold the plugin with class id {c}"),
        None => anyhow!("no audio module class"),
    })?;

    // Component + processor.
    let mut obj: *mut std::ffi::c_void = ptr::null_mut();
    if factory.createInstance(cid.as_ptr(), IComponent_iid.as_ptr(), &mut obj) != kResultOk
        || obj.is_null()
    {
        bail!("createInstance(component) failed");
    }
    let component = ComPtr::<IComponent>::from_raw(obj as *mut IComponent)
        .ok_or_else(|| anyhow!("null component"))?;

    // A factory can want the host too: on Linux this is where a plugin finds
    // the run loop for work that is not tied to an editor window.
    if let Some(factory3) = factory.cast::<IPluginFactory3>() {
        let context = host_context::for_factories();
        if !context.is_null() {
            factory3.setHostContext(context);
        }
    }

    let host_context = host_context::new();
    let host_ptr = host_context.as_ref().map(|c| c.as_ptr()).unwrap_or(ptr::null_mut());
    component.initialize(host_ptr);

    let processor = component.cast::<IAudioProcessor>().ok_or_else(|| anyhow!("no IAudioProcessor"))?;
    let mut ins = [K_STEREO];
    let mut outs = [K_STEREO];
    processor.setBusArrangements(ins.as_mut_ptr(), 1, outs.as_mut_ptr(), 1);
    component.activateBus(K_AUDIO, K_INPUT, 0, T_TRUE);
    component.activateBus(K_AUDIO, K_OUTPUT, 0, T_TRUE);
    let mut setup = ProcessSetup {
        processMode: K_REALTIME,
        symbolicSampleSize: K_SAMPLE32,
        maxSamplesPerBlock: max_block as i32,
        sampleRate: sample_rate,
    };
    if processor.setupProcessing(&mut setup) != kResultOk {
        bail!("setupProcessing rejected");
    }
    // Restore the processor's saved state while it is still inactive.
    let component_state = state.filter(|s| !s.component.is_empty());
    if let Some(saved) = component_state {
        if let Some(stream) = HostStream::new(saved.component.clone()) {
            IComponentTrait::setState(&component, stream.as_ptr());
        }
    }
    component.setActive(T_TRUE);
    processor.setProcessing(T_TRUE);

    // Controller.
    let (controller, separate) = acquire_controller(&factory, &component);
    let controller = controller.ok_or_else(|| anyhow!("no edit controller"))?;
    // The two halves stay linked for as long as both live: plugins send
    // meter and graph data, and more, as messages over this link. The link
    // goes through the host, which stops it when one half shuts down (see
    // `connection.rs`).
    let mut link = None;
    if separate {
        controller.initialize(host_ptr);
        if let (Some(cp_comp), Some(cp_ctrl)) =
            (component.cast::<IConnectionPoint>(), controller.cast::<IConnectionPoint>())
        {
            link = Link::open(cp_comp, cp_ctrl);
        }
    }

    // Give the controller the same state, so its parameters and its editor
    // agree with the processor, then its own state (editor-only settings).
    if let Some(saved) = component_state {
        if let Some(stream) = HostStream::new(saved.component.clone()) {
            controller.setComponentState(stream.as_ptr());
        }
    }
    if let Some(saved) = state.filter(|s| separate && !s.controller.is_empty()) {
        if let Some(stream) = HostStream::new(saved.controller.clone()) {
            IEditControllerTrait::setState(&controller, stream.as_ptr());
        }
    }

    // Host component handler so GUI edits flow back to us.
    let (handler, edits) = component_handler::new().ok_or_else(|| anyhow!("handler"))?;
    controller.setComponentHandler(handler.as_ptr());
    let params = enumerate_params(Some(&controller));

    let alive = Arc::new(Mutex::new(true));
    let state_source = crate::editor::StateSource { component: component.clone(), alive: Arc::clone(&alive) };
    let processor_half = PluginInstance {
        _module: Arc::clone(&module),
        _host_context: host_context.clone(),
        component: Some(component),
        processor: Some(processor),
        alive,
        link: link.clone(),
        pending: Vec::new(),
        max_block,
        sample_rate,
        samples_done: 0,
        in_l: vec![0.0; max_block],
        in_r: vec![0.0; max_block],
        out_l: vec![0.0; max_block],
        out_r: vec![0.0; max_block],
    };
    let editor_half = PluginEditor::new(module, host_context, controller, separate, handler, edits, params, name, state_source, link);

    Ok((processor_half, editor_half))
}

unsafe fn acquire_controller(
    factory: &ComPtr<IPluginFactory>,
    component: &ComPtr<IComponent>,
) -> (Option<ComPtr<IEditController>>, bool) {
    if let Some(c) = component.cast::<IEditController>() {
        return (Some(c), false);
    }
    let mut cid: TUID = [0; 16];
    if component.getControllerClassId(&mut cid as *mut TUID) != kResultOk {
        return (None, false);
    }
    let mut obj: *mut std::ffi::c_void = ptr::null_mut();
    if factory.createInstance(cid.as_ptr(), IEditController_iid.as_ptr(), &mut obj) == kResultOk
        && !obj.is_null()
    {
        (ComPtr::<IEditController>::from_raw(obj as *mut IEditController), true)
    } else {
        (None, false)
    }
}

unsafe fn enumerate_params(controller: Option<&ComPtr<IEditController>>) -> Vec<ParamDesc> {
    let Some(c) = controller else {
        return Vec::new();
    };
    let mut params = Vec::new();
    let count = c.getParameterCount();
    for i in 0..count {
        let mut info: ParameterInfo = std::mem::zeroed();
        if c.getParameterInfo(i, &mut info) == kResultOk {
            if info.flags & 2 != 0 {
                continue; // skip read-only
            }
            params.push(ParamDesc {
                id: info.id,
                name: utf16_to_string(&info.title),
                default: info.defaultNormalizedValue,
                steps: info.stepCount,
            });
        }
    }
    params
}

fn utf16_to_string(buf: &[u16]) -> String {
    let units: Vec<u16> = buf.iter().take_while(|&&c| c != 0).copied().collect();
    String::from_utf16_lossy(&units)
}

/// The audio class to instantiate: the one that `class` names, or the first
/// one in the file when no class is given.
unsafe fn audio_class(factory: &ComPtr<IPluginFactory>, class: Option<&str>) -> Option<(TUID, String)> {
    let count = factory.countClasses();
    for i in 0..count {
        let mut info: PClassInfo = std::mem::zeroed();
        if factory.getClassInfo(i, &mut info) != kResultOk || cstr(&info.category) != "Audio Module Class" {
            continue;
        }
        let wanted = match class {
            Some(hex) => crate::cid_matches(&info.cid.map(|b| b as u8), hex),
            None => true,
        };
        if wanted {
            return Some((info.cid, cstr(&info.name)));
        }
    }
    None
}

fn cstr(buf: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}
