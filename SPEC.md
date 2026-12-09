# Formant: design and architecture

Rust-native voice processing for Windows and Linux. Formant replaces the parts of Voicemod
that people use every day, which are a clean chain and noise reduction. It uses
the CPU only. It has grown into a node-based voice studio that also hosts VST3
plugins.

## Why

Voicemod is heavy for the work that it does. It costs VRAM and it keeps a
background API connection. Daily use amounts to a clean chain plus noise
reduction. Formant does the same work on the CPU with a small RNNoise model, and
it has no cloud dependency. A virtual microphone carries its output to any other
application. On Windows this is a virtual audio cable. On Linux, Formant makes the
virtual microphone itself.

## Decisions

| Area        | Decision                          | Why |
|-------------|-----------------------------------|-----|
| Virtual I/O | Windows: VB-Audio Cable as the transport. Linux: a PipeWire source that Formant makes | On Windows this needs no driver-signing work. A `Router` and `Sink` abstraction lets us add a bundled native driver later. On Linux, PipeWire lets an application make a source, so no cable is necessary. |
| Plugin host | VST3                              | It covers the largest number of installed plugins. Formant hosts plugins in Rust through the Steinberg interface definitions. |
| Backend     | Windows: WASAPI shared, event-driven. Linux: PipeWire streams | WASAPI shared mode is simple and avoids exclusive-mode device conflicts. PipeWire is the audio server of current Linux desktops. On both, a resampler corrects clock drift between capture and render. |
| Channels    | Mono in, stereo out               | A microphone is one channel. The output is stereo so that stereo effects and sounds mixed in after the chain keep their width. The monitor and the virtual microphone each get their own signal, so some audio can go to the headphones only. |
| Sample rate | 48 kHz internal                   | RNNoise requires it. If the hardware uses a different rate, the audio system converts at the device. |
| Hotkeys     | Windows: key state from the system. Linux: key state from the kernel input devices | A Wayland session does not let an application see keys while a different window has focus. The kernel devices work in each session type, but the user must be in the `input` group. |

### Microphone gating

- Modes: voice activity (default), push-to-talk, toggle, and always-open.
- Voice activity uses the voice-activity probability from RNNoise, which the
  denoiser produces at no extra cost. A hold time keeps word tails from clipping.
- Push-to-talk and toggle use hotkeys. They override voice activity while they
  are active.
- Bypass is available globally and per node.

## Architecture

```
UI thread (egui/eframe): meters, preset picker, node editor, per-node toggles
        |  sends graph and parameter edits to the audio thread
RT audio thread (no allocation, no locks): Capture -> Graph -> { Monitor, Cable }
        |  WASAPI or PipeWire, mono microphone in, stereo out to monitor and virtual microphone
```

The audio callback does not allocate, lock, or make blocking calls. The UI thread
sends graph and parameter changes to the audio thread. Meters return the same
way, so the audio thread never waits for the interface. A resampler in the render
path absorbs drift between the capture clock and the render clock. This is what
keeps the stream free of underruns over long sessions.

### Crates

| Crate           | Package         | Responsibility |
|-----------------|-----------------|----------------|
| `crates/core`   | `formant-core`  | DSP, the graph engine, routing, presets, session state, and the `AudioBackend` trait. This crate is pure and its tests need no device. |
| `crates/audio`  | `formant-audio` | The audio backends (WASAPI on Windows, PipeWire on Linux), device enumeration, dual-output routing, the virtual microphone on Linux, and global hotkeys. |
| `crates/vst3`   | `formant-vst3`  | VST3 plugin discovery, hosting, parameter control, and native editor windows (Win32 on Windows, X11 on Linux). |
| `crates/app`    | `formant`       | App wiring, the gate and mute state machine, the egui interface, the tray icon, start at login, and the single-instance check. `platform.rs` holds the parts that differ between Windows and Linux. |

### The graph engine

The chain is a directed acyclic graph of nodes, not a fixed line. Each node has a
kind and a set of parameters. The kinds are high-pass, denoise, gate, de-esser,
compressor, EQ, saturator, pitch, autotune, warp, reverb, stereo reverb, delay, chorus, stereo chorus, limiter,
gain, makeup, mix, and a hosted VST3 plugin.
The processor walks the graph in topological order. It gives every node its own
output buffer, so one signal can feed several destinations and recombine later.
Each buffer holds a left and a right side. The two sides are the same until a
stereo node makes them differ. After that node, each mono effect runs one time
for each side with separate state. A VST3 plugin gets the two sides mixed.

A Mix node sums all of the wires that feed it. Fan-out wires one output to
several inputs. Together they give parallel routing: parallel compression,
blended saturation, and dry/wet balance. Every other node takes a single input.
An unwired Output passes its input through instead of producing silence.

### Signal flow, default chain

```
microphone -> high-pass(85 Hz) -> RNNoise -> gate -> de-esser -> compressor -> EQ -> makeup -> { monitor, cable }
                                     |
                                     +-- voice-activity probability feeds the gate
```

### VST3 hosting

Formant discovers plugins in the standard VST3 folders of the system, and loads
plugins from those folders only. A hosted plugin
runs as a node in the graph. Its processor lives on the audio thread. Its
controller and native editor window live on the UI thread, and Formant routes
parameter changes between the two. Formant stores edited values in the preset, so
a plugin returns with its configuration.

## State and presets

- Presets are named snapshots of the whole graph. Formant stores them as RON
  under `%APPDATA%\Formant\presets` on Windows and `~/.config/formant/presets`
  on Linux. It writes ten factory presets on first run.
- Formant also saves the working graph as a session, so the app reopens exactly
  where you left it.
- Device choices and hotkey bindings live in the config file next to the presets.

## Testing

Formant tests the whole `formant-core` pipeline against synthetic buffers, and
those tests need no microphone. They cover the DSP math, the graph engine,
routing, and presets. The audio, VST3, and app crates depend on that core. Two
things still need real hardware: the latency feel of a real microphone, and
monitor-path timing.

## Ideas for later

- More virtual outputs, and control surfaces for OBS or Stream Deck.
- Sidechain inputs and more detailed metering.
- A bundled, signed native virtual audio driver for Windows, to remove the
  VB-CABLE dependency.
