//! The WASAPI duplex engine: capture -> process -> fan out to render devices.
//!
//! Topology (all shared-mode, event-driven):
//! - One **capture** thread reads the mic, downmixes to mono, runs the DSP
//!   callback once, and pushes the stereo result into one lock-free ring per
//!   output: the main signal for a virtual cable, the monitor signal for the
//!   user's own headphones.
//! - One **render** thread per output drains its ring into the device.
//!
//! Capture and render run on independent device clocks; the rings absorb the
//! jitter (see [`crate::feed`]). Sample-rate conversion comes later: every
//! endpoint is assumed to be at 48 kHz (the shared mix format here).
//!
//! Delay matters more than anything else in this file. A person who hears
//! their own voice late starts to stumble over words. Three things keep it
//! short: the smallest period the driver allows, a ring that holds one block
//! plus a small margin, and a device buffer that holds one period and not all
//! that fits.
//!
//! Threads receive device **id strings** (Send) and re-resolve the device in
//! their own COM apartment, so no COM pointer ever crosses a thread boundary.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use anyhow::Result;
use rtrb::{Producer, RingBuffer};

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClient, IAudioClient3, IAudioRenderClient, IMMDevice,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};

use formant_core::backend::{AudioBackend, AudioBlock, Frame, OutputRole, ProcessFn};
use formant_core::types::{Sample, SAMPLE_RATE};

use crate::com::ComGuard;
use crate::devices::{device_by_id, enumerator};
use crate::feed::{OutputFeed, RING_FRAMES};
use crate::stats::Stats;

/// WASAPI's "this buffer is silence" flag (AUDCLNT_BUFFERFLAGS_SILENT).
const BUFFERFLAGS_SILENT: u32 = 0x2;

/// How long a thread blocks on its stream event before re-checking the running
/// flag, so `stop()` is observed promptly even if the device goes quiet.
const EVENT_TIMEOUT_MS: u32 = 200;

/// Frames in one millisecond.
const MS: u32 = SAMPLE_RATE / 1000;

/// The shortest engine period we ask for, in frames (2.5 ms). A driver can
/// offer less, but the gain is small and the CPU cost is not.
const MIN_PERIOD_FRAMES: u32 = 120;

/// Frames a render device holds above one period when a stream starts. It
/// grows by itself if the device runs dry.
const DEVICE_MARGIN: u32 = 2 * MS;

/// True unless the user asked for the long, default buffers. Set the
/// `FORMANT_AUDIO_SAFE` environment variable if a driver crackles with the
/// short ones.
fn short_periods_allowed() -> bool {
    std::env::var_os("FORMANT_AUDIO_SAFE").is_none()
}

/// Asks Windows to schedule this thread as real-time audio work, so a busy
/// system does not make it late. Reverts on drop.
struct ProAudio(Option<HANDLE>);

impl ProAudio {
    fn new() -> Self {
        let mut task_index = 0u32;
        // SAFETY: a plain call; the handle is reverted in Drop.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) };
        // Not fatal: the thread then runs at normal priority, as it did before.
        Self(handle.ok())
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: the handle came from AvSetMmThreadCharacteristicsW.
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

/// A live shared-mode WASAPI stream and the facts we need to drive it.
struct Stream {
    client: IAudioClient,
    event: HANDLE,
    buffer_frames: u32,
    /// Frames the audio engine moves per wake-up for this stream.
    period_frames: u32,
    channels: usize,
}

/// Try to open a device with a period shorter than the default 10 ms.
/// `Ok(None)` means the driver has no shorter period, or refused it.
///
/// # Safety
/// Caller must hold an initialized COM apartment for this thread.
unsafe fn open_short_period(device: &IMMDevice) -> Result<Option<(IAudioClient, u32, usize)>> {
    let client: IAudioClient3 = device.Activate(CLSCTX_ALL, None)?;
    let mix = client.GetMixFormat()?;
    let channels = (*mix).nChannels as usize;

    let (mut default, mut fundamental, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
    let known = client
        .GetSharedModeEnginePeriod(mix, &mut default, &mut fundamental, &mut min, &mut max)
        .is_ok();

    let mut opened = None;
    if known && fundamental > 0 && min < default {
        // Valid periods are `min` plus a whole number of `fundamental` steps.
        let mut period = min;
        while period < MIN_PERIOD_FRAMES && period + fundamental < default {
            period += fundamental;
        }
        if client
            .InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, period, mix, None)
            .is_ok()
        {
            opened = Some((client.cast::<IAudioClient>()?, period, channels));
        }
    }
    CoTaskMemFree(Some(mix as *const _));
    Ok(opened)
}

/// Open a device in shared, event-driven mode using its own mix format.
/// With `short_period`, use the smallest period the driver offers.
///
/// # Safety
/// Caller must hold an initialized COM apartment for this thread.
unsafe fn open_shared(device: &IMMDevice, short_period: bool) -> Result<Stream> {
    let short = if short_period && short_periods_allowed() {
        // A driver that fails here still works with the default period.
        open_short_period(device).unwrap_or(None)
    } else {
        None
    };

    let (client, period_frames, channels) = match short {
        Some(opened) => opened,
        None => {
            // A fresh client: one that failed to initialize cannot be reused.
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            let channels = (*mix).nChannels as usize;
            let rate = (*mix).nSamplesPerSec as i64;
            let initialized = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                0, // default buffer duration
                0, // periodicity must be 0 in shared mode
                mix,
                None,
            );
            CoTaskMemFree(Some(mix as *const _));
            initialized?;

            // The period comes in 100 ns units.
            let mut period_hns = 0i64;
            client.GetDevicePeriod(Some(&mut period_hns), None)?;
            let period = ((period_hns * rate + 5_000_000) / 10_000_000).max(1) as u32;
            (client, period, channels)
        }
    };

    let event = CreateEventW(None, false, false, PCWSTR::null())?;
    client.SetEventHandle(event)?;
    let buffer_frames = client.GetBufferSize()?;

    Ok(Stream { client, event, buffer_frames, period_frames: period_frames.min(buffer_frames), channels })
}

/// Write one stereo frame to one device frame of any channel count.
#[inline]
fn write_frame(out: &mut [f32], frame: Frame) {
    match out {
        [] => {}
        [mono] => *mono = (frame[0] + frame[1]) * 0.5,
        [left, right, rest @ ..] => {
            *left = frame[0];
            *right = frame[1];
            rest.fill(0.0);
        }
    }
}

/// Capture loop: mic -> mono -> DSP callback -> every output ring.
fn run_capture(
    id: String,
    mut process: ProcessFn,
    mut producers: Vec<(Producer<Frame>, OutputRole)>,
    running: Arc<AtomicBool>,
    stats: Arc<Stats>,
) -> Result<()> {
    let _com = ComGuard::new()?;
    let _priority = ProAudio::new();
    let device = device_by_id(&enumerator()?, &id)?;

    // SAFETY: COM is initialized above; the stream lives for this function.
    unsafe {
        let stream = open_shared(&device, true)?;
        let capture: IAudioCaptureClient = stream.client.GetService()?;
        stats.capture_block.store(stream.period_frames, Ordering::Relaxed);
        stream.client.Start()?;

        // Sized for the largest packet a device normally gives, so the loop
        // does not allocate after it starts.
        let room = stream.buffer_frames as usize;
        let mut mono: Vec<Sample> = Vec::with_capacity(room);
        let mut main: Vec<Frame> = Vec::with_capacity(room);
        let mut monitor: Vec<Frame> = Vec::with_capacity(room);

        while running.load(Ordering::Acquire) {
            WaitForSingleObject(stream.event, EVENT_TIMEOUT_MS);

            loop {
                if capture.GetNextPacketSize()? == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize;

                mono.clear();
                if n > 0 && (flags & BUFFERFLAGS_SILENT) == 0 {
                    let interleaved =
                        std::slice::from_raw_parts(data as *const f32, n * stream.channels);
                    let scale = 1.0 / stream.channels as f32;
                    mono.extend(
                        interleaved
                            .chunks_exact(stream.channels)
                            .map(|frame| frame.iter().sum::<f32>() * scale),
                    );
                } else {
                    mono.resize(n, 0.0);
                }
                capture.ReleaseBuffer(frames)?;

                main.clear();
                main.resize(n, [0.0; 2]);
                monitor.clear();
                monitor.resize(n, [0.0; 2]);
                process(AudioBlock { input: &mono, main: &mut main, monitor: &mut monitor });

                for (producer, role) in producers.iter_mut() {
                    let signal = match role {
                        OutputRole::Main => &main,
                        OutputRole::Monitor => &monitor,
                    };
                    // An output that is not running has a full ring. Drop the
                    // whole block then; the output drops the old audio too
                    // when it comes back.
                    if let Ok(chunk) = producer.write_chunk_uninit(n) {
                        chunk.fill_from_iter(signal.iter().copied());
                    }
                }
                stats.captured_frames.fetch_add(n as u64, Ordering::Relaxed);
            }
        }

        stream.client.Stop()?;
        CloseHandle(stream.event)?;
    }
    Ok(())
}

/// Render loop: drain one ring into one device.
fn run_render(
    id: String,
    role: OutputRole,
    mut feed: OutputFeed,
    running: Arc<AtomicBool>,
    stats: Arc<Stats>,
) -> Result<()> {
    let _com = ComGuard::new()?;
    let _priority = ProAudio::new();
    let device = device_by_id(&enumerator()?, &id)?;

    // SAFETY: COM is initialized above; the stream lives for this function.
    unsafe {
        // Only the monitor gets the short period. It is the path the user
        // hears their own voice on. A virtual cable has a long buffer of its
        // own, so a short period there costs CPU and gains little.
        let stream = open_shared(&device, role == OutputRole::Monitor)?;
        let render: IAudioRenderClient = stream.client.GetService()?;
        let period = stream.period_frames;
        let channels = stream.channels;

        // The device plays what is in its buffer, oldest first, so everything
        // in the buffer is delay. Windows only needs one period there each
        // time it wakes us. The monitor holds one period plus a margin, not
        // all that fits. A virtual cable takes its audio in less regular
        // steps and drops out with so little, so it gets the full buffer.
        let headroom = stream.buffer_frames - period;
        let mut margin = match role {
            OutputRole::Monitor => DEVICE_MARGIN.min(headroom),
            OutputRole::Main => headroom,
        };

        // Pre-roll silence so the engine has something to play.
        let preroll = period + margin;
        let ptr = render.GetBuffer(preroll)?;
        std::slice::from_raw_parts_mut(ptr as *mut f32, preroll as usize * channels).fill(0.0);
        render.ReleaseBuffer(preroll, 0)?;

        stream.client.Start()?;

        while running.load(Ordering::Acquire) {
            WaitForSingleObject(stream.event, EVENT_TIMEOUT_MS);

            let padding = stream.client.GetCurrentPadding()?;
            if padding == 0 {
                // The device played everything it had: we were late. Hold
                // more from now on.
                margin = (margin + MS).min(headroom);
            }
            let want = (period + margin).saturating_sub(padding);
            if want == 0 {
                continue;
            }

            let ptr = render.GetBuffer(want)?;
            let buf = std::slice::from_raw_parts_mut(ptr as *mut f32, want as usize * channels);
            if feed.begin(want as usize) {
                for frame in buf.chunks_exact_mut(channels) {
                    write_frame(frame, feed.next());
                }
                feed.end();
            } else {
                buf.fill(0.0);
            }
            render.ReleaseBuffer(want, 0)?;

            // A frame in the middle of this block plays after what was there
            // before it and half of the block.
            stats.device_frames[role.index()].store(padding + want / 2, Ordering::Relaxed);
            stats.rendered_frames.fetch_add(want as u64, Ordering::Relaxed);
        }

        stream.client.Stop()?;
        CloseHandle(stream.event)?;
    }
    Ok(())
}

/// Windows WASAPI backend: one mic in, fanned out to one or more render devices.
pub struct WasapiBackend {
    capture_id: String,
    outputs: Vec<(String, OutputRole)>,
    running: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    stats: Arc<Stats>,
}

impl WasapiBackend {
    /// Build a backend that captures from `capture_id` and renders to every
    /// device in `outputs`. The role of an output says which signal it gets.
    pub fn new(capture_id: String, outputs: Vec<(String, OutputRole)>) -> Self {
        Self {
            capture_id,
            outputs,
            running: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            stats: Arc::new(Stats::default()),
        }
    }

    /// Shared runtime counters (frames captured/rendered, underflows).
    pub fn stats(&self) -> Arc<Stats> {
        Arc::clone(&self.stats)
    }
}

impl AudioBackend for WasapiBackend {
    fn start(
        &mut self,
        callback: ProcessFn,
    ) -> Result<()> {
        if self.outputs.is_empty() {
            anyhow::bail!("WasapiBackend needs at least one render output");
        }
        self.running.store(true, Ordering::Release);

        // One SPSC ring per output: capture is the sole producer into each.
        let mut producers = Vec::with_capacity(self.outputs.len());
        let mut feeds = Vec::with_capacity(self.outputs.len());
        for (_, role) in &self.outputs {
            let (p, c) = RingBuffer::<Frame>::new(RING_FRAMES);
            producers.push((p, *role));
            let label = match role {
                OutputRole::Monitor => "monitor",
                OutputRole::Main => "virtual cable",
            };
            feeds.push(OutputFeed::new(c, *role, label, Arc::clone(&self.stats)));
        }

        // Capture thread owns the DSP callback.
        {
            let id = self.capture_id.clone();
            let running = Arc::clone(&self.running);
            let stats = Arc::clone(&self.stats);
            let err_stats = Arc::clone(&self.stats);
            self.threads.push(thread::spawn(move || {
                if let Err(e) = run_capture(id, callback, producers, running, stats) {
                    err_stats.device_lost.store(true, Ordering::Release);
                    eprintln!("[formant-audio] capture thread error: {e:?}");
                }
            }));
        }

        // One render thread per output.
        for ((id, role), feed) in self.outputs.iter().cloned().zip(feeds) {
            let running = Arc::clone(&self.running);
            let stats = Arc::clone(&self.stats);
            let err_stats = Arc::clone(&self.stats);
            self.threads.push(thread::spawn(move || {
                if let Err(e) = run_render(id, role, feed, running, stats) {
                    err_stats.device_lost.store(true, Ordering::Release);
                    eprintln!("[formant-audio] render thread error: {e:?}");
                }
            }));
        }

        Ok(())
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}
