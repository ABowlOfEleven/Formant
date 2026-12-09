//! The PipeWire duplex engine (Linux): capture -> process -> fan out.
//!
//! Topology, all inside one PipeWire main loop on one thread:
//! - One **capture** stream reads the mic as mono, runs the DSP callback once per
//!   buffer, and pushes the stereo result into one lock-free ring per output.
//! - One **playback** stream per output drains its ring. An output is either a
//!   real sink (the monitor, for the user's headphones), which gets the monitor
//!   signal, or the built-in virtual microphone, which gets the main signal.
//!
//! The virtual microphone is a stream with `media.class = Audio/Source`. PipeWire
//! shows such a stream to other apps as a recording device, so there is no
//! separate virtual-cable product to install. It exists while Formant runs.
//!
//! PipeWire converts sample rate and channel layout at the device edge, so every
//! stream here asks for 48 kHz float and the DSP never sees another format. The
//! rings and the drift resampler are the same as in the WASAPI engine (see
//! [`crate::feed`]): capture and playback callbacks are not called in a fixed
//! order, and a consumer of the virtual microphone can start and stop at any
//! time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::stream::{StreamBox, StreamFlags, StreamListener, StreamState};
use rtrb::{Producer, RingBuffer};

use formant_core::backend::{AudioBackend, AudioBlock, Frame, OutputRole, ProcessFn};
use formant_core::types::{Sample, SAMPLE_RATE};

use crate::feed::{OutputFeed, RING_FRAMES};
use crate::pipewire_devices::{VIRTUAL_MIC_ID, VIRTUAL_MIC_NAME, VIRTUAL_MIC_NODE};
use crate::stats::Stats;

/// Channels in each playback stream: left and right.
const OUT_CHANNELS: usize = 2;

/// Bytes in one f32 sample.
const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();

/// The buffer size we ask PipeWire for, in frames at 48 kHz (about 5 ms). The
/// server can give a larger one; this only says we want low latency. Each
/// stream adds one buffer of delay, and a person who hears their own voice
/// late starts to stumble over words, so it is kept short.
const LATENCY_FRAMES: u32 = 256;

/// Frames to write when PipeWire does not say how many it wants.
const FALLBACK_FRAMES: usize = 1024;

/// How long `start` waits for the audio thread to connect.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Message to the audio thread: stop the loop.
struct Quit;

/// State owned by the capture stream's callbacks.
struct CaptureData {
    process: ProcessFn,
    producers: Vec<(Producer<Frame>, OutputRole)>,
    mono: Vec<Sample>,
    main: Vec<Frame>,
    monitor: Vec<Frame>,
    stats: Arc<Stats>,
}

/// State owned by one playback stream's callbacks.
struct PlaybackData {
    feed: OutputFeed,
    role: OutputRole,
    stats: Arc<Stats>,
}

impl PlaybackData {
    /// Fill `out` (interleaved f32 bytes, `OUT_CHANNELS` channels) from the ring.
    /// Returns the number of frames written, which is always all of them.
    fn fill(&mut self, out: &mut [u8]) -> usize {
        let frames = out.len() / (SAMPLE_BYTES * OUT_CHANNELS);
        // PipeWire plays this buffer in the next cycle: one buffer of delay.
        self.stats.device_frames[self.role.index()].store(frames as u32, Ordering::Relaxed);

        if !self.feed.begin(frames) {
            out.fill(0);
            return frames;
        }
        for frame in out.as_chunks_mut::<{ SAMPLE_BYTES * OUT_CHANNELS }>().0 {
            let [left, right] = self.feed.next();
            frame[..SAMPLE_BYTES].copy_from_slice(&left.to_le_bytes());
            frame[SAMPLE_BYTES..].copy_from_slice(&right.to_le_bytes());
        }
        self.feed.end();
        frames
    }
}

/// Build the stream format parameter: 48 kHz float, mono or stereo.
fn format_pod(channels: u32) -> Result<Vec<u8>> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(SAMPLE_RATE);
    info.set_channels(channels);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    if channels == 1 {
        position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    } else {
        position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
        position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    }
    info.set_position(position);

    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|e| anyhow!("cannot build the audio format: {e:?}"))?
    .0
    .into_inner();
    Ok(bytes)
}

/// Report a stream that went into the error state as a lost device.
fn watch_state(label: &'static str, stats: &Arc<Stats>) -> impl FnMut(StreamState, StreamState) {
    let stats = Arc::clone(stats);
    move |_old, new| {
        if let StreamState::Error(message) = new {
            eprintln!("[formant-audio] {label} stream error: {message}");
            stats.device_lost.store(true, Ordering::Release);
        }
    }
}

/// Create and connect the capture stream.
fn open_capture<'c>(
    core: &'c pw::core::CoreRc,
    target: &str,
    data: CaptureData,
) -> Result<(StreamBox<'c>, StreamListener<CaptureData>)> {
    let stats = Arc::clone(&data.stats);
    let props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Production",
        *pw::keys::APP_NAME => "Formant",
        *pw::keys::NODE_NAME => "formant_capture",
        *pw::keys::NODE_DESCRIPTION => "Formant microphone input",
        *pw::keys::NODE_LATENCY => format!("{LATENCY_FRAMES}/{SAMPLE_RATE}"),
        "target.object" => target,
    };
    let stream = StreamBox::new(core, "Formant capture", props).context("capture stream")?;

    let mut on_state = watch_state("capture", &stats);
    let listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(move |_, _, old, new| on_state(old, new))
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(block) = datas.first_mut() else { return };
            let offset = block.chunk().offset() as usize;
            let size = block.chunk().size() as usize;
            let Some(bytes) = block.data() else { return };
            let end = offset.saturating_add(size).min(bytes.len());
            let bytes = &bytes[offset.min(end)..end];

            // The stream is mono, so one f32 is one frame.
            data.mono.clear();
            data.mono.extend(
                bytes.as_chunks::<SAMPLE_BYTES>().0.iter().map(|b| f32::from_le_bytes(*b)),
            );
            let frames = data.mono.len();
            if frames == 0 {
                return;
            }

            data.stats.capture_block.store(frames as u32, Ordering::Relaxed);

            data.main.clear();
            data.main.resize(frames, [0.0; 2]);
            data.monitor.clear();
            data.monitor.resize(frames, [0.0; 2]);
            (data.process)(AudioBlock {
                input: &data.mono,
                main: &mut data.main,
                monitor: &mut data.monitor,
            });

            for (producer, role) in data.producers.iter_mut() {
                let signal = match role {
                    OutputRole::Main => &data.main,
                    OutputRole::Monitor => &data.monitor,
                };
                // An output that is not running has a full ring. Drop the
                // whole block then; the output drops the old audio too when
                // it comes back.
                if let Ok(chunk) = producer.write_chunk_uninit(frames) {
                    chunk.fill_from_iter(signal.iter().copied());
                }
            }
            data.stats.captured_frames.fetch_add(frames as u64, Ordering::Relaxed);
        })
        .register()
        .context("capture stream listener")?;

    let format = format_pod(1)?;
    let pod = spa::pod::Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?;
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut [pod],
        )
        .context("connect the capture stream")?;
    Ok((stream, listener))
}

/// Create and connect one playback stream: a real sink, or the virtual mic.
fn open_playback<'c>(
    core: &'c pw::core::CoreRc,
    target: &str,
    index: usize,
    data: PlaybackData,
) -> Result<(StreamBox<'c>, StreamListener<PlaybackData>)> {
    let stats = Arc::clone(&data.stats);
    let virtual_mic = target == VIRTUAL_MIC_ID;

    let (props, flags, label) = if virtual_mic {
        // No AUTOCONNECT: a source is not linked to anything until another app
        // records from it.
        let props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::APP_NAME => "Formant",
            *pw::keys::NODE_NAME => VIRTUAL_MIC_NODE,
            *pw::keys::NODE_DESCRIPTION => VIRTUAL_MIC_NAME,
            *pw::keys::NODE_LATENCY => format!("{LATENCY_FRAMES}/{SAMPLE_RATE}"),
        };
        (props, StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS, "virtual microphone")
    } else {
        let props = properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Production",
            *pw::keys::APP_NAME => "Formant",
            *pw::keys::NODE_NAME => format!("formant_monitor_{index}"),
            *pw::keys::NODE_DESCRIPTION => "Formant monitor output",
            *pw::keys::NODE_LATENCY => format!("{LATENCY_FRAMES}/{SAMPLE_RATE}"),
            "target.object" => target,
        };
        (
            props,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            "monitor",
        )
    };
    let stream = StreamBox::new(core, "Formant output", props).context("playback stream")?;

    let mut on_state = watch_state(label, &stats);
    let listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(move |_, _, old, new| on_state(old, new))
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let datas = buffer.datas_mut();
            let Some(block) = datas.first_mut() else { return };
            let stride = SAMPLE_BYTES * OUT_CHANNELS;

            let frames = match block.data() {
                Some(bytes) => {
                    let room = bytes.len() / stride;
                    let wanted = if requested > 0 { requested } else { FALLBACK_FRAMES };
                    let frames = wanted.min(room);
                    data.fill(&mut bytes[..frames * stride])
                }
                None => 0,
            };

            let chunk = block.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = (frames * stride) as _;
            data.stats.rendered_frames.fetch_add(frames as u64, Ordering::Relaxed);
        })
        .register()
        .context("playback stream listener")?;

    let format = format_pod(OUT_CHANNELS as u32)?;
    let pod = spa::pod::Pod::from_bytes(&format).ok_or_else(|| anyhow!("bad format pod"))?;
    stream
        .connect(spa::utils::Direction::Output, None, flags, &mut [pod])
        .with_context(|| format!("connect the {label} stream"))?;
    Ok((stream, listener))
}

/// Everything the audio thread needs, moved into it at start.
struct ThreadArgs {
    capture_id: String,
    render_ids: Vec<String>,
    process: ProcessFn,
    producers: Vec<(Producer<Frame>, OutputRole)>,
    feeds: Vec<(OutputFeed, OutputRole)>,
    stats: Arc<Stats>,
    quit: pw::channel::Receiver<Quit>,
    ready: mpsc::Sender<Result<()>>,
}

/// The audio thread: connect, open the streams, run the loop until told to quit.
fn run(args: ThreadArgs) {
    let ThreadArgs {
        capture_id,
        render_ids,
        process,
        producers,
        feeds,
        stats,
        quit,
        ready,
    } = args;

    pw::init();

    // Setup is a closure so `?` can be used and every failure goes to `ready`.
    // It returns the objects that must stay alive while the loop runs.
    let setup = || -> Result<_> {
        let mainloop = pw::main_loop::MainLoopRc::new(None).context("PipeWire main loop")?;
        let context = pw::context::ContextRc::new(&mainloop, None).context("PipeWire context")?;
        let core = context
            .connect_rc(None)
            .context("cannot connect to PipeWire (is the pipewire service running?)")?;
        Ok((mainloop, context, core))
    };
    let (mainloop, _context, core) = match setup() {
        Ok(parts) => parts,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };

    // A dropped server connection ends the engine; the app then restarts it.
    let _core_listener = core
        .add_listener_local()
        .error({
            let stats = Arc::clone(&stats);
            let mainloop = mainloop.clone();
            move |id, _seq, res, message| {
                if id == pw::core::PW_ID_CORE {
                    eprintln!("[formant-audio] PipeWire connection error {res}: {message}");
                    stats.device_lost.store(true, Ordering::Release);
                    mainloop.quit();
                }
            }
        })
        .register();

    let capture = open_capture(
        &core,
        &capture_id,
        CaptureData {
            process,
            producers,
            // Sized for the largest buffer PipeWire normally gives, so the
            // real-time callback does not allocate after the first run.
            mono: Vec::with_capacity(8192),
            main: Vec::with_capacity(8192),
            monitor: Vec::with_capacity(8192),
            stats: Arc::clone(&stats),
        },
    );
    let _capture = match capture {
        Ok(parts) => parts,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };

    let mut playbacks = Vec::with_capacity(render_ids.len());
    for (index, (id, (feed, role))) in render_ids.iter().zip(feeds).enumerate() {
        let data = PlaybackData { feed, role, stats: Arc::clone(&stats) };
        match open_playback(&core, id, index, data) {
            Ok(parts) => playbacks.push(parts),
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        }
    }

    let _quit = quit.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |_: Quit| mainloop.quit()
    });

    let _ = ready.send(Ok(()));
    mainloop.run();
    // Streams, listeners, core and context drop here, in reverse order.
}

/// Linux PipeWire backend: one mic in, fanned out to one or more outputs.
pub struct PipewireBackend {
    capture_id: String,
    outputs: Vec<(String, OutputRole)>,
    running: Arc<AtomicBool>,
    quit: Option<pw::channel::Sender<Quit>>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<Stats>,
}

impl PipewireBackend {
    /// Build a backend that captures from `capture_id` and plays to every
    /// output in `outputs`. An id is a PipeWire node name, or
    /// [`VIRTUAL_MIC_ID`](crate::devices::VIRTUAL_MIC_ID) for the built-in
    /// virtual microphone. The role of an output says which signal it gets.
    pub fn new(capture_id: String, outputs: Vec<(String, OutputRole)>) -> Self {
        Self {
            capture_id,
            outputs,
            running: Arc::new(AtomicBool::new(false)),
            quit: None,
            thread: None,
            stats: Arc::new(Stats::default()),
        }
    }

    /// Shared runtime counters (frames captured/rendered, underflows).
    pub fn stats(&self) -> Arc<Stats> {
        Arc::clone(&self.stats)
    }
}

impl AudioBackend for PipewireBackend {
    fn start(&mut self, callback: ProcessFn) -> Result<()> {
        if self.outputs.is_empty() {
            anyhow::bail!("PipewireBackend needs at least one output");
        }
        if self.running.swap(true, Ordering::AcqRel) {
            anyhow::bail!("PipewireBackend is already running");
        }

        // One SPSC ring per output: capture is the sole producer into each.
        let mut producers = Vec::with_capacity(self.outputs.len());
        let mut feeds = Vec::with_capacity(self.outputs.len());
        for (id, role) in &self.outputs {
            let (p, c) = RingBuffer::<Frame>::new(RING_FRAMES);
            producers.push((p, *role));
            let label = if id == VIRTUAL_MIC_ID { "virtual microphone" } else { "monitor" };
            feeds.push((OutputFeed::new(c, *role, label, Arc::clone(&self.stats)), *role));
        }

        let (quit_tx, quit_rx) = pw::channel::channel::<Quit>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let args = ThreadArgs {
            capture_id: self.capture_id.clone(),
            render_ids: self.outputs.iter().map(|(id, _)| id.clone()).collect(),
            process: callback,
            producers,
            feeds,
            stats: Arc::clone(&self.stats),
            quit: quit_rx,
            ready: ready_tx,
        };
        let handle = thread::Builder::new()
            .name("formant-pipewire".into())
            .spawn(move || run(args))
            .context("start the audio thread")?;

        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => {
                self.quit = Some(quit_tx);
                self.thread = Some(handle);
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = handle.join();
                self.running.store(false, Ordering::Release);
                Err(e)
            }
            Err(_) => {
                // The thread is stuck in setup. Leave it; it holds no device.
                self.running.store(false, Ordering::Release);
                Err(anyhow!("PipeWire did not answer in time"))
            }
        }
    }

    fn stop(&mut self) {
        if let Some(quit) = self.quit.take() {
            let _ = quit.send(Quit);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.running.store(false, Ordering::Release);
    }
}

impl Drop for PipewireBackend {
    fn drop(&mut self) {
        self.stop();
    }
}
