//! Host a single VST3 effect, split across threads:
//! - [`PluginInstance`] (this file) - the **processor** half, moved to the audio
//!   thread; `process()` and queued parameter automation.
//! - [`crate::editor::PluginEditor`] - the **controller/editor** half, kept on the
//!   UI thread; parameters and the plugin's own GUI window.
//!
//! Both share the loaded [`Module`] via `Arc`.
//!
//! Channels: the main input and output bus each have one or two channels, as
//! the plugin agrees at load time (see [`Layout`]). Other buses (side-chain
//! inputs, aux outputs) stay inactive, but get buffers as the VST3 rules
//! require.

use std::ptr;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use vst3::ComPtr;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusInfo, IAudioProcessor, IAudioProcessorTrait, IComponent,
    IComponentTrait, IComponent_iid, IConnectionPoint, IEditController, IEditControllerTrait,
    IEditController_iid, ParameterInfo, ProcessContext, ProcessData, ProcessSetup, SpeakerArrangement,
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
const K_STEREO: SpeakerArrangement = 3;
/// kSpeakerM: one center speaker.
const K_MONO: SpeakerArrangement = 1 << 19;
/// BusTypes::kMain.
const K_MAIN_BUS: i32 = 0;
const K_AUDIO: i32 = 0;
const K_INPUT: i32 = 0;
const K_OUTPUT: i32 = 1;
const T_TRUE: u8 = 1;
const T_FALSE: u8 = 0;
/// The tempo a plugin gets until the host sets one.
pub const DEFAULT_TEMPO_BPM: f64 = 120.0;
/// The tempo range [`Transport::set_tempo`] accepts.
pub const TEMPO_RANGE_BPM: std::ops::RangeInclusive<f64> = 20.0..=300.0;
/// kPlaying, kProjectTimeMusicValid, kBarPositionValid, kTempoValid,
/// kTimeSigValid, kContTimeValid.
const TRANSPORT_FLAGS: u32 = 2 | 512 | 2048 | 1024 | 8192 | 131_072;
/// Quarter notes in one 4/4 bar.
const BAR_QUARTERS: f64 = 4.0;

/// The transport plugins see: it always plays, in 4/4, at a tempo the host
/// can change. The musical position is kept as a running count of quarter
/// notes, so a tempo change does not make it jump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transport {
    tempo: f64,
    /// Samples processed so far.
    samples: i64,
    /// Quarter notes played so far.
    quarters: f64,
}

impl Default for Transport {
    fn default() -> Self {
        Self { tempo: DEFAULT_TEMPO_BPM, samples: 0, quarters: 0.0 }
    }
}

impl Transport {
    /// Set the tempo in BPM, clamped to [`TEMPO_RANGE_BPM`]. The position
    /// does not change; the next blocks advance at the new tempo.
    pub fn set_tempo(&mut self, bpm: f64) {
        let bpm = if bpm.is_finite() { bpm } else { DEFAULT_TEMPO_BPM };
        self.tempo = bpm.clamp(*TEMPO_RANGE_BPM.start(), *TEMPO_RANGE_BPM.end());
    }

    pub fn tempo(&self) -> f64 {
        self.tempo
    }

    /// Samples processed so far.
    pub fn samples(&self) -> i64 {
        self.samples
    }

    /// The position in quarter notes at the start of the next block.
    pub fn quarters(&self) -> f64 {
        self.quarters
    }

    /// The start of the current bar, in quarter notes.
    pub fn bar_start(&self) -> f64 {
        (self.quarters / BAR_QUARTERS).floor() * BAR_QUARTERS
    }

    /// Move the position on by one block of `n` samples at the current tempo.
    pub fn advance(&mut self, n: usize, sample_rate: f64) {
        self.samples += n as i64;
        if sample_rate > 0.0 {
            self.quarters += n as f64 / sample_rate * self.tempo / 60.0;
        }
    }

    /// The VST3 process context for the block that starts now.
    fn context(&self, sample_rate: f64) -> ProcessContext {
        // SAFETY: ProcessContext is plain data; all zero is a valid value.
        let mut context: ProcessContext = unsafe { std::mem::zeroed() };
        context.state = TRANSPORT_FLAGS;
        context.sampleRate = sample_rate;
        context.projectTimeSamples = self.samples;
        context.continousTimeSamples = self.samples;
        context.projectTimeMusic = self.quarters;
        context.barPositionMusic = self.bar_start();
        context.tempo = self.tempo;
        context.timeSigNumerator = 4;
        context.timeSigDenominator = 4;
        context
    }
}

/// The channel layout a plugin agreed to at load time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Channels of the main input bus: 1 or 2.
    pub inputs: usize,
    /// Channels of the main output bus: 1 or 2.
    pub outputs: usize,
    /// All audio input buses, the main one included.
    pub input_buses: usize,
    /// All audio output buses, the main one included.
    pub output_buses: usize,
}

impl Layout {
    pub fn stereo_in(&self) -> bool {
        self.inputs == 2
    }

    pub fn stereo_out(&self) -> bool {
        self.outputs == 2
    }

    /// The layout in words, for example "Stereo in, mono out".
    pub fn describe(&self) -> String {
        let word = |c: usize| if c == 2 { "stereo" } else { "mono" };
        let mut text = format!("{} in, {} out", word(self.inputs), word(self.outputs));
        text[..1].make_ascii_uppercase();
        text
    }
}

/// The buffers of every audio bus in one direction. All of it is made at load
/// time, so the process call does not allocate. `buses` points into `ptrs`,
/// and `ptrs` points into `bufs`; the inner vectors never grow, so the
/// pointers stay valid when the struct moves.
struct BusSet {
    bufs: Vec<Vec<f32>>,
    /// Kept only so the pointer lists live as long as `buses`.
    _ptrs: Vec<Vec<*mut f32>>,
    buses: Vec<AudioBusBuffers>,
    /// Index in `bufs` of the first channel of the main bus.
    main_first: usize,
    main_channels: usize,
}

impl BusSet {
    /// `channels` holds the channel count of each bus, as its arrangement
    /// says. Every channel gets a buffer, also on an inactive bus, so a
    /// plugin that reads or writes one anyway touches valid memory.
    fn new(channels: &[usize], main: usize, max_block: usize) -> Self {
        let mut bufs: Vec<Vec<f32>> = Vec::new();
        let mut main_first = 0;
        for (bus, &count) in channels.iter().enumerate() {
            if bus == main {
                main_first = bufs.len();
            }
            for _ in 0..count {
                bufs.push(vec![0.0; max_block]);
            }
        }
        let mut ptrs: Vec<Vec<*mut f32>> = Vec::with_capacity(channels.len());
        let mut next = 0;
        for &count in channels {
            let mut list = Vec::with_capacity(count.max(1));
            for _ in 0..count {
                list.push(bufs[next].as_mut_ptr());
                next += 1;
            }
            ptrs.push(list);
        }
        let buses = ptrs
            .iter_mut()
            .zip(channels)
            .map(|(list, &count)| AudioBusBuffers {
                numChannels: count as i32,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 { channelBuffers32: list.as_mut_ptr() },
            })
            .collect();
        Self { bufs, _ptrs: ptrs, buses, main_first, main_channels: channels[main] }
    }

    fn main_channel(&mut self, ch: usize) -> &mut [f32] {
        &mut self.bufs[self.main_first + ch]
    }

    /// Clear the flags a plugin set in the last block.
    fn reset_flags(&mut self) {
        for bus in &mut self.buses {
            bus.silenceFlags = 0;
        }
    }
}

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
    /// The transport plugins see: tempo and position.
    transport: Transport,
    layout: Layout,
    inputs: BusSet,
    outputs: BusSet,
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

    /// Set the host tempo in BPM (clamped to [`TEMPO_RANGE_BPM`]). Applies
    /// from the next block. The musical position stays continuous.
    pub fn set_tempo(&mut self, bpm: f64) {
        self.transport.set_tempo(bpm);
    }

    /// The host tempo in BPM.
    pub fn tempo(&self) -> f64 {
        self.transport.tempo()
    }

    /// The channel layout the plugin agreed to.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Process a mono block. For a plugin with a stereo output, the result is
    /// the mean of its left and right output. On any failure, passes input
    /// through.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let n = input.len().min(self.max_block).min(output.len());
        let ok = self.processor.is_some() && {
            self.load_input(input, input, n);
            self.run(n)
        };
        if ok {
            if self.outputs.main_channels == 2 {
                let (l, r) = (&self.outputs.bufs[self.outputs.main_first], &self.outputs.bufs[self.outputs.main_first + 1]);
                for ((o, a), b) in output[..n].iter_mut().zip(&l[..n]).zip(&r[..n]) {
                    *o = 0.5 * (a + b);
                }
            } else {
                output[..n].copy_from_slice(&self.outputs.bufs[self.outputs.main_first][..n]);
            }
        } else {
            output[..n].copy_from_slice(&input[..n]);
        }
        let rest = output.len().min(input.len());
        if rest > n {
            output[n..rest].copy_from_slice(&input[n..rest]);
        }
    }

    /// Process a stereo block. A plugin with a mono input gets the mean of
    /// left and right; a plugin with a mono output sends it to both sides.
    /// On any failure, passes the input through. All four slices have the
    /// same length.
    pub fn process_stereo(&mut self, in_l: &[f32], in_r: &[f32], out_l: &mut [f32], out_r: &mut [f32]) {
        let len = in_l.len().min(in_r.len()).min(out_l.len()).min(out_r.len());
        let n = len.min(self.max_block);
        let ok = self.processor.is_some() && {
            self.load_input(in_l, in_r, n);
            self.run(n)
        };
        if ok {
            let first = self.outputs.main_first;
            let right = if self.outputs.main_channels == 2 { first + 1 } else { first };
            out_l[..n].copy_from_slice(&self.outputs.bufs[first][..n]);
            out_r[..n].copy_from_slice(&self.outputs.bufs[right][..n]);
        } else {
            out_l[..n].copy_from_slice(&in_l[..n]);
            out_r[..n].copy_from_slice(&in_r[..n]);
        }
        if len > n {
            out_l[n..len].copy_from_slice(&in_l[n..len]);
            out_r[n..len].copy_from_slice(&in_r[n..len]);
        }
    }

    /// Fill the main input bus: two channels as they are, or one channel
    /// with the mean of both.
    fn load_input(&mut self, in_l: &[f32], in_r: &[f32], n: usize) {
        if self.inputs.main_channels == 2 {
            self.inputs.main_channel(0)[..n].copy_from_slice(&in_l[..n]);
            self.inputs.main_channel(1)[..n].copy_from_slice(&in_r[..n]);
        } else {
            for ((m, l), r) in self.inputs.main_channel(0)[..n].iter_mut().zip(&in_l[..n]).zip(&in_r[..n]) {
                *m = 0.5 * (l + r);
            }
        }
    }

    /// Run the plugin over the first `n` samples of the bus buffers. Returns
    /// false if the plugin is gone or reports an error.
    fn run(&mut self, n: usize) -> bool {
        let Some(processor) = self.processor.as_ref() else {
            return false;
        };
        self.inputs.reset_flags();
        self.outputs.reset_flags();

        let changes = param_changes::build(&self.pending);
        let in_changes = changes.as_ref().map(|c| c.as_ptr()).unwrap_or(ptr::null_mut());

        // SAFETY: the bus structs point at our own buffers, made at load time
        // for the plugin's bus arrangement; all of it lives for the call.
        let ok = unsafe {
            // A voice chain has no song, but plugins that follow the host
            // tempo (delays, LFOs) need a transport to follow. They get one
            // that always plays in 4/4 at the tempo the host set.
            let mut context = self.transport.context(self.sample_rate);
            let mut data = ProcessData {
                processMode: K_REALTIME,
                symbolicSampleSize: K_SAMPLE32,
                numSamples: n as i32,
                numInputs: self.inputs.buses.len() as i32,
                numOutputs: self.outputs.buses.len() as i32,
                inputs: self.inputs.buses.as_mut_ptr(),
                outputs: self.outputs.buses.as_mut_ptr(),
                inputParameterChanges: in_changes,
                outputParameterChanges: ptr::null_mut(),
                inputEvents: ptr::null_mut(),
                outputEvents: ptr::null_mut(),
                processContext: &mut context,
            };
            processor.process(&mut data) == kResultOk
        };
        self.transport.advance(n, self.sample_rate);

        self.pending.clear();
        drop(changes);
        ok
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
    let (layout, in_channels, out_channels, main_in, main_out) = negotiate_buses(&component, &processor)?;
    for (dir, count, main) in [(K_INPUT, in_channels.len(), main_in), (K_OUTPUT, out_channels.len(), main_out)] {
        for bus in 0..count {
            let on = if bus == main { T_TRUE } else { T_FALSE };
            component.activateBus(K_AUDIO, dir, bus as i32, on);
        }
    }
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
        transport: Transport::default(),
        layout,
        inputs: BusSet::new(&in_channels, main_in, max_block),
        outputs: BusSet::new(&out_channels, main_out, max_block),
    };
    let editor_half = PluginEditor::new(module, host_context, controller, separate, handler, edits, params, name, state_source, link);

    Ok((processor_half, editor_half))
}

/// The audio buses of a plugin in one direction: the index of the main bus,
/// and how many there are.
unsafe fn audio_buses(component: &ComPtr<IComponent>, dir: i32) -> (Option<usize>, usize) {
    let count = component.getBusCount(K_AUDIO, dir).max(0) as usize;
    let mut main = None;
    for i in 0..count {
        let mut info: BusInfo = std::mem::zeroed();
        if component.getBusInfo(K_AUDIO, dir, i as i32, &mut info) == kResultOk && info.busType == K_MAIN_BUS {
            main = Some(i);
            break;
        }
    }
    // A plugin that marks no bus as main uses the first one.
    (main.or(if count > 0 { Some(0) } else { None }), count)
}

/// The channel count of each bus, as the plugin's current arrangement says.
unsafe fn arrangements(processor: &ComPtr<IAudioProcessor>, dir: i32, count: usize) -> Vec<SpeakerArrangement> {
    (0..count)
        .map(|i| {
            let mut arr: SpeakerArrangement = 0;
            if processor.getBusArrangement(dir, i as i32, &mut arr) == kResultOk {
                arr
            } else {
                0
            }
        })
        .collect()
}

fn channel_count(arr: SpeakerArrangement) -> usize {
    arr.count_ones() as usize
}

/// Agree on a mono or stereo main input and output with the plugin. Tries
/// stereo in and out first, then the other mono and stereo pairs, and then
/// reads back what the plugin really has. Other buses keep the arrangement
/// the plugin gives them. Returns the layout, the channel count of every
/// input and output bus, and the main bus indices.
#[allow(clippy::type_complexity)]
unsafe fn negotiate_buses(
    component: &ComPtr<IComponent>,
    processor: &ComPtr<IAudioProcessor>,
) -> Result<(Layout, Vec<usize>, Vec<usize>, usize, usize)> {
    let (main_in, in_count) = audio_buses(component, K_INPUT);
    let (main_out, out_count) = audio_buses(component, K_OUTPUT);
    let main_in = main_in.ok_or_else(|| anyhow!("the plugin has no audio input, so it is not an effect"))?;
    let main_out = main_out.ok_or_else(|| anyhow!("the plugin has no audio output"))?;

    let mut ins = arrangements(processor, K_INPUT, in_count);
    let mut outs = arrangements(processor, K_OUTPUT, out_count);
    for (want_in, want_out) in [(K_STEREO, K_STEREO), (K_MONO, K_STEREO), (K_MONO, K_MONO), (K_STEREO, K_MONO)] {
        ins[main_in] = want_in;
        outs[main_out] = want_out;
        if processor.setBusArrangements(ins.as_mut_ptr(), in_count as i32, outs.as_mut_ptr(), out_count as i32)
            == kResultOk
        {
            break;
        }
        // A plugin that refuses can still have changed its buses; start the
        // next try from what it has now.
        ins = arrangements(processor, K_INPUT, in_count);
        outs = arrangements(processor, K_OUTPUT, out_count);
    }

    // What the plugin really has now.
    let in_channels: Vec<usize> = arrangements(processor, K_INPUT, in_count).into_iter().map(channel_count).collect();
    let out_channels: Vec<usize> =
        arrangements(processor, K_OUTPUT, out_count).into_iter().map(channel_count).collect();
    let (inputs, outputs) = (in_channels[main_in], out_channels[main_out]);
    if !(1..=2).contains(&inputs) || !(1..=2).contains(&outputs) {
        bail!("the plugin wants {inputs} input and {outputs} output channels; only mono and stereo work");
    }
    let layout = Layout { inputs, outputs, input_buses: in_count, output_buses: out_count };
    Ok((layout, in_channels, out_channels, main_in, main_out))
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

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    #[test]
    fn the_position_advances_at_the_tempo() {
        let mut t = Transport::default();
        assert_eq!(t.tempo(), DEFAULT_TEMPO_BPM);
        // One second at 120 BPM is two quarter notes.
        t.advance(48_000, RATE);
        assert!((t.quarters() - 2.0).abs() < 1e-9);
        assert_eq!(t.samples(), 48_000);
    }

    #[test]
    fn a_tempo_change_keeps_the_position_continuous() {
        let mut t = Transport::default();
        t.advance(48_000, RATE);
        let before = t.quarters();
        t.set_tempo(60.0);
        // The change itself does not move the position.
        assert_eq!(t.quarters(), before);
        // The next second adds one quarter note, at the new tempo.
        t.advance(48_000, RATE);
        assert!((t.quarters() - (before + 1.0)).abs() < 1e-9);
        assert_eq!(t.samples(), 96_000);
    }

    #[test]
    fn the_tempo_is_clamped() {
        let mut t = Transport::default();
        t.set_tempo(1.0);
        assert_eq!(t.tempo(), *TEMPO_RANGE_BPM.start());
        t.set_tempo(10_000.0);
        assert_eq!(t.tempo(), *TEMPO_RANGE_BPM.end());
        t.set_tempo(f64::NAN);
        assert_eq!(t.tempo(), DEFAULT_TEMPO_BPM);
    }

    #[test]
    fn the_context_has_the_bar_start() {
        let mut t = Transport::default();
        // 2.5 seconds at 120 BPM: 5 quarter notes, in the second bar.
        t.advance(120_000, RATE);
        let c = t.context(RATE);
        assert!((c.projectTimeMusic - 5.0).abs() < 1e-9);
        assert_eq!(c.barPositionMusic, 4.0);
        assert_eq!(c.tempo, 120.0);
        assert_eq!(c.projectTimeSamples, 120_000);
        assert_ne!(c.state & 2048, 0, "bar position valid");
    }
}
