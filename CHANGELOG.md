# Changelog

This file records all notable changes to Formant. The format follows Keep a
Changelog. The project uses semantic versioning.

## [Unreleased]

### Added

- Node editor: the Delete key removes the selected node, and a right-click on
  a node gives a menu. The menu can bypass or solo the node, open a plugin
  editor, duplicate the node, insert an effect after it, split the left and
  right sides after it, remove its input or output wires, and delete it with
  or without joining the nodes around it.
- Node editor: Ctrl+D duplicates the selected node. A right-click on the empty
  canvas adds a node at that spot.
- Two new nodes: **Take L/R** keeps one side of the signal, and **Pan** moves
  the signal to the left or the right. With them you can give the left and the
  right side their own effects. This is optional: a normal chain does not
  change.
- VST3 plugins get a host transport, for plugins that follow the host tempo
  (synced delays, LFOs). Set the tempo with **Tempo** in the VST3 plugins card
  of the Inspector. The default is 120 BPM, and Formant saves the value.
- A `tempo_test` example in the VST3 crate measures if a plugin follows the
  host tempo.
- Stereo VST3 plugins: a plugin with a stereo output now makes the signal
  stereo, as the stereo reverb and chorus do. The node shows if the plugin is
  mono or stereo, and the Inspector shows its inputs and outputs.
- A **Mix output to mono** option for a stereo plugin node, so the effects
  after it use less CPU.

### Changed

- The VST3 plugin scan runs in the background, so the window stays usable.
  Formant remembers what it learned, so a scan after the first one is fast,
  and the plugin list is there when Formant starts.
- A new node goes to the middle of the node editor view, clear of other nodes.

### Fixed

- Plugins that send data between their two halves, such as the LSP plugins,
  now show their meters and graphs. Formant did not give them the message
  objects they need and cut the link between the halves.
- A new node was put out of view when the node editor was zoomed.
- The Inspector changed width when a plugin had long parameter names.
- A plugin that was removed from the chain was shut down on the audio thread.
- After an audio device change or loss, the engine restart no longer resets
  the mic mode, mute and bypass.
- Formant now asks each VST3 plugin which channels it uses. A mono plugin, or
  a plugin with a side-chain input or extra outputs, now gets the buses it
  expects. A plugin with more than two channels on its main bus does not load.

## [1.2.1]

### Added

- A user guide in `docs/guide`.
- A filter box in the VST3 plugin list of the node editor.

### Fixed

- Linux: the editor window of a VST3 plugin stayed empty or black, and its
  close button did nothing. Formant did not run the timers and the display
  events that a plugin editor needs on Linux.
- A VST3 file that holds more than one plugin showed as one plugin, and
  Formant always loaded the first plugin in the file. LSP Plugins ships all
  of its plugins in one file. Each plugin now has its own entry in the list,
  and a node keeps which plugin it is. Older presets load as before.

## [1.2.0]

### Added

- Five voice-changer presets: Robot, Radio, Giant, Helium and Cave. Formant
  writes them on the next start. Your own presets are not changed.
- Presets and the session now keep the full state of each VST3 plugin, not
  only its parameters. Settings that a plugin holds outside its parameters,
  such as a loaded file or a drawn curve, come back when you load the preset.
  Older presets load as before. A state above 4 MB for one plugin is not
  saved.
- Two stereo effects: Stereo Reverb and Stereo Chorus. Each one makes a
  different left and right from your voice, so the sound is wide in
  headphones and in apps that take a stereo microphone. Add them in the node
  editor, near the end of the chain. An effect that comes after a stereo
  effect runs one time for each side. A VST3 plugin stays mono.
- A soundboard, on the new Sounds page. Add WAV, MP3, OGG or FLAC files and
  click a pad to play one. The sound goes to other apps and to your
  headphones, and not through your effect chain. Up to eight sounds play
  together. Each sound has its own level slider, and one slider sets the
  level of all sounds. A sound can be two minutes long.
  Each sound can have its own global hotkey, which you set on the Sounds
  page. A MIDI pad or `formant do sound NAME` plays a sound too.
- MIDI control. A key, a pad or a knob can mute the microphone, hold
  push-to-talk, load a preset, switch the headphones, set the headphone level
  and run the voice test. In Setup, under Remote control, pick a command,
  click Learn and press the control. Formant listens on all MIDI inputs.
- A command line for a Stream Deck or a script: `formant do mute toggle`,
  `formant do preset Robot`. It sends the command to the Formant that is
  running. The README lists the commands.
- A mute switch on the Mixer. It silences the microphone for other apps and
  for your headphones in every microphone mode.
- A voice test on the Mixer: Test my voice. Click it, say something, then
  click again. Formant plays the recording in your headphones, so you hear
  what other people hear. Other apps do not get the playback. A recording
  can be 15 seconds long.
- A headphone switch and level on the Mixer. They change only what you hear
  of your own voice. Other apps get your voice in both cases.

### Changed

- The default chain adds about half the delay. Noise reduction now costs
  10 ms and not 20 ms when the audio device works in 10 ms blocks, which is
  the usual case on Windows. The gate looks ahead 5 ms and not 12 ms. On
  Windows the chain went from 32 ms to 15 ms. The delay figure on the Mixer
  shows the value for your device. A preset that you saved before keeps its
  own gate lookahead; set it to 5 ms in the gate controls to get the shorter
  delay.
- The gate cuts fewer word starts. When the voice detection is not sure yet,
  the gate also opens if the level is above the threshold. On the test
  recordings, 5 of 21 word starts lost more than 1 dB before. Now 3 do, with
  less than half the lookahead.
- You hear your own voice sooner. Formant now holds much less audio between
  the microphone and your headphones. On the test machine the delay from
  microphone to headphones went from 79 ms to about 60 ms on Windows, and
  from 72 ms to 47 ms on Linux. If a device
  cannot keep up, Formant holds a little more by itself. To get the old, long
  buffers on Windows, set the environment variable `FORMANT_AUDIO_SAFE`.
- The audio engine output is now stereo, and the headphones and the virtual
  microphone each get their own signal. A chain with no stereo effect sounds
  the same as before.
- On a surround device, Formant now plays on the front left and right speakers
  only. Before, it played the voice on every speaker.
- On Linux, Formant now needs the ALSA library (`libasound2`) for MIDI.
  Almost all desktops have it. A build from source needs the ALSA
  development files.

### Fixed

- A preset did not apply its plugin settings when a plugin was already loaded
  in the same position of the chain. Formant now loads the plugins of a preset
  again each time you load it.

## [1.1.0]

Formant now runs on Linux.

### Added

- Linux support (x86_64, PipeWire). The interface, the chain, the node editor,
  presets, the tray icon, start at login, global hotkeys and VST3 hosting work
  the same as on Windows.
- On Linux, Formant makes its own virtual microphone ("Formant Virtual
  Microphone"). No virtual cable is necessary.
- A Nix package and a development shell in `packaging/nix`.
- A Linux release archive (`Formant-<version>-linux-x86_64.tar.gz`) with an
  install script. A GitHub workflow builds it for each version tag.

### Fixed

- Screen readers can now switch between the Mixer, Nodes and Setup pages.
  The page tabs were reported as toggle buttons, so they could not be
  selected as tabs. They are now tabs that are read as "selected" or not.

## [1.0.0]

Formant 1.0. A rebuild of the autotune node, every built-in effect reworked
with more controls, a new studio-hardware look, screen reader and keyboard
support, a security pass, and updated dependencies. Existing presets load and
sound as before, except that the autotune correction is now more accurate.

### Added

- A Humanize control on the autotune node. On notes held longer than about a
  tenth of a second, the correction relaxes, so long notes keep their natural
  drift and vibrato. Short notes still snap to pitch. Older presets load with
  Humanize at 0, which is the old behavior.
- A test bench for the autotune node (`cargo run --release -p formant-core
  --example autotune_lab`). It makes test vocals, measures pitch accuracy,
  warble, wrong notes, clicks and roughness, and writes WAV files to listen to.

### Fixed

- The gate opened at the release speed and closed at the attack speed. With
  the default settings it took about 120 ms to open, which cut off the
  start of words.

### Changed

- The target note no longer flips between two notes when you sing near the
  midpoint between them. The note decision now follows your pitch without
  vibrato and switches only when the new note is clearly closer. Before this
  change, a note with vibrato across the midpoint went to the wrong note 43% of
  the time on the test bench. Now it is 0%.
- The pitch detector now reports every 1.3 ms instead of every 8 ms. It works
  on fractions of a sample, so the corrected note lands on pitch instead of up
  to 8 cents away. It reads voices up to 1100 Hz (was 550 Hz), so high voices
  are corrected to the correct note.
- Pitch information now lines up with the audio that is shifted. Before, the
  shift used a pitch reading from about 25 ms later, which smeared note
  changes.
- Grains are placed at their exact fractional positions, and pulse alignment no
  longer jumps between two peaks. Held notes sound smoother.
- The autotune node uses about 14 times less CPU.
- A new look styled after studio hardware. Panels are brushed metal with
  screws and bevels. Node controls on the Mixer are knobs with LED arcs: drag
  to turn, hold Shift for fine moves, scroll to nudge, and double-click to
  reset to the default. Buttons have LEDs, the meters are LED ladders with
  peak hold, and the spectrum and readouts sit behind glass. The Setup page
  and the node editor use the same style.
- A new app icon: a machined knob with an LED arc. The icon file now holds
  every size from 16 to 256 px, so it stays sharp in the tray and taskbar.
- Every built-in effect was reworked from published reference designs and
  expired patents, and all of them gained controls. Older presets load with
  their old behavior.
  - Compressor: Clean, FET, Opto and Bus characters, a peak or RMS
    detector, a sidechain high-pass, auto release and auto make-up.
  - Gate: an expander mode, a hysteresis control and sidechain filters.
  - De-esser: split or wideband, absolute or relative detection, band
    width, and a listen switch.
  - EQ: four bands, with shelf or bell edges, proportional Q and an output
    trim.
  - High-pass: slopes from 6 to 48 dB/oct.
  - Limiter: drive, auto release and a true-peak switch. The ceiling now
    holds without clipping.
  - Saturator: soft, hard, tube and tape types, bias, tone and output, with
    better anti-aliasing.
  - Reverb: a plate as well as the room, with pre-delay, modulation and low
    and high cuts.
  - Delay: a time control that glides, filtered and saturating repeats,
    wow and flutter.
  - Chorus: up to three voices, a base delay, feedback and a high cut.
- Turning any knob no longer clicks or zippers. Every control glides to its
  new value, and filters keep their state while they move. An effects test
  bench (`cargo run --release -p formant-core --example effects_lab`)
  measures this for each effect.
- The Nodes inspector shows each effect's controls as knobs and LED buttons.
- Accessibility:
  - Screen reader support (AccessKit) is turned on. Every knob, button,
    meter and display now has a role, a name and a value. For example, a
    channel's switch is read as "High-pass on" and a knob as "cutoff: 60 Hz".
  - Knobs work from the keyboard. Click or Tab to a knob, then use the arrow
    keys to nudge it (hold Shift for fine steps), Page Up or Page Down to
    jump, Home or End for the limits, and Delete to reset. Focused controls
    show a ring.
  - The mouse wheel turns a knob only after you click it. Scrolling a panel
    no longer changes every knob the pointer passes over.
  - The dim panel labels meet WCAG AA contrast and are at least 11.5 px.
- Updated dependencies: eframe/egui 0.36, windows 0.62, ron 0.12, tray-icon
  0.26, rfd 0.17, json5 1, rtrb 0.4 and winreg 0.56. Saved presets, sessions
  and settings are unchanged on disk.

### Security

- Formant loads VST3 plugins only from the standard VST3 folders. Before, a
  preset could name any DLL on the computer or on a network share, and
  loading the preset ran it. Plugins installed the normal way are not
  affected.
- Presets and the saved session that contain NaN or infinite numbers are
  refused. Before, one such value could crash audio processing or send noise
  to the output. As a second guard, the output never sends a NaN or infinite
  sample to the device.
- Gate and limiter lookahead from a preset is limited to the supported range,
  and a preset can hold at most 256 nodes.
- Importing a preset never replaces a preset that you already have. It gets a
  free name such as "Name (imported)", and save errors are shown.
- An audio device without a name no longer crashes the device list.

## [0.4.0]

A quality pass over the whole signal chain. Existing presets and sessions
continue to work. Every new setting defaults to the behavior that you already
had.

### Added

- A new Pitch node with higher quality. It uses a larger analysis frame, much
  more overlap, and formant preservation. Pitch and formant shifts sound cleaner
  and more natural.
- Nonlinear stages now run oversampled. The saturator creates harmonics above the
  audio band, and those harmonics used to alias back into the audible range as
  content unrelated to your voice. That alias is the harsh, metallic edge that
  made the sound digital. Oversampling gives the harmonics room, and a filter
  removes them before they alias.
- The compressor now has knee, attack, release, makeup, and mix controls. A mix
  below 1.0 gives you parallel compression. The loud parts come under control and
  the quiet detail stays untouched.
- The EQ is now fully parametric. Every band has its own frequency, and the mid
  band has a Q control. Boxiness sits at a different frequency on every
  microphone, and a fixed 3 kHz bell could not reach it.
- The high-pass filter can run at 24 dB/octave instead of 12. Rumble just below
  the cutoff is now gone, not merely quieter.
- The de-esser now has a range control. The control limits how far the de-esser
  can attenuate sibilance, so a hard "sss" cannot make a hole in the sound.
- The limiter now has lookahead and release controls.
- Three factory presets: Broadcast, Warm, and Podcast.
- The Mixer shows how much delay your chain adds. You can see at once whether
  monitoring your own voice will feel immediate.

### Changed

- Autotune now uses TD-PSOLA instead of the phase vocoder. It moves grains of
  your actual waveform instead of rebuilding the sound from moved frequency bins.
  Corrected singing keeps your vocal character and does not sound watery.
  TD-PSOLA preserves formants inherently, so the formant switch is gone. Unvoiced
  sounds pass through untouched, which keeps consonants intact.
- Pitch detection is much steadier. It now reports a confidence value, removes
  isolated octave errors, and holds a note through brief weak passages. Autotune
  no longer warbles when the detector is unsure.
- The Pitch node and the Warp node keep partials phase-locked to their spectral
  peaks, and they reset phase on transients. This removes most of the smeared,
  underwater quality of shifted voices. Consonants stay clear.
- The compressor now measures loudness (RMS) instead of the raw waveform. It also
  has a soft knee and a program-dependent release. Sample-by-sample waveform
  reading made the gain wobble within every cycle of a low voice. That wobble is
  the grabby, buzzy quality of a cheap compressor.
- The limiter looks ahead about two milliseconds and reduces the gain before a
  peak arrives. It no longer clamps the waveform flat at the peak. It also detects
  peaks between samples, so nothing overshoots after conversion. Plosives no
  longer distort.
- The de-esser now attenuates a band around your sibilance instead of everything
  above a crossover frequency. Heavy de-essing no longer dulls the air in your
  voice. When the de-esser is inactive, it is transparent.
- Default settings are more restrained. The stock compressor is gentler and the
  stock saturation is lighter. A preset that sounds impressive for one minute is
  not what you want for an hour.
- The original phase-vocoder shifter remains as a separate Warp node. Its
  grainier, more processed character suits robotic and glitchy voices.
- On first run, Formant now adopts the system default microphone and playback
  device. It also adopts a virtual audio cable if one is installed. A fresh
  install shows your actual hardware instead of placeholder device names.
- The lookahead control of the noise gate now also appears on its Mixer channel
  strip, not only in the node inspector.

## [0.3.1]

### Fixed

- Fixed an instant crash on startup on machines other than the developer's
  machine. The default device configuration named specific hardware. When no name
  matched, audio setup failed and the app exited immediately with no window.
  Device resolution now uses the system default microphone and speakers instead.
  A fresh install starts on any machine. Pick your real devices in the Setup tab.
- If startup fails, Formant now shows a dialog and writes the reason to the log.
  It no longer closes without a message.

## [0.3.0]

Pitch and correction. Existing presets, sessions, and config files continue to
work. The new fields default cleanly when Formant loads an older file.

### Added

- Autotune node: real-time pitch correction. It detects the sung note and moves
  it to the nearest note in a key and scale. The controls are key, scale
  (chromatic, major, minor, and both pentatonics), strength, retune speed,
  formant preservation, and a tuning reference. A fast retune speed gives the
  robotic effect and a slow speed sounds natural. The node uses the phase vocoder
  and a YIN pitch detector.

### Changed

- The Pitch node is better to use. A preserve-formants toggle gives natural pitch
  shifts without the chipmunk effect, and new nodes enable it by default. A
  dry/wet mix lets you place a shifted harmony under your voice.

### Fixed

- The noise gate no longer removes the start of sentences in voice-activity mode.
  A short lookahead opens the gate just before the onset of a word. The VAD
  decision now uses the same hold and hysteresis as the level gate, so gaps
  between words do not clip. The open threshold is also a little lower. The
  lookahead of the gate is adjustable from 0 to 40 ms, with a default of 12 ms.
- Some interface symbols rendered as empty boxes on systems whose default font
  lacked those glyphs. Formant now uses a Windows symbol font for those symbols.

## [0.2.0]

A large update to the creative features and to reliability. Existing presets,
sessions, and config files continue to work. The new fields default cleanly when
Formant loads an older file.

### Added

Creative voice nodes:

- Pitch and formant shifter, built on a streaming phase vocoder. You control
  pitch and formant separately, in semitones. You can raise or lower your pitch,
  change the apparent size of your voice without a pitch change, or do both. The
  node adds about one frame of latency, and only when it is in your chain.
- Reverb (Freeverb type), a feedback Delay (echo), and a Chorus. Each one has a
  dry/wet mix.

Metering:

- A live spectrum analyzer in the Mixer. It shows the frequency content of your
  processed voice.
- A momentary loudness readout in LUFS (ITU-R BS.1770 K-weighting). It turns
  green near common streaming and voice-chat targets. A non-blocking tap feeds
  both meters, so the audio thread never waits for the display.

Node editor:

- Per-node Solo toggles. Hear the output of one node in isolation while you
  adjust it.
- Wire removal. Hover over the midpoint of a connection and click the handle to
  delete it.
- Undo and redo (Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z, plus buttons). Formant debounces
  edits, so a slider drag is a single undo step.

Microphone and setup:

- Gate auto-calibration. It measures your background noise, then your voice, and
  sets the gate threshold between the two levels.
- Device selection now uses dropdowns of the detected audio devices. An Advanced
  section keeps the substring matching for power users.
- Formant detects whether a virtual audio cable (VB-CABLE, Voicemeeter, or VAC)
  is installed. If none is present, Formant shows a one-click link to install one
  and a small notice in the top bar.
- A first-run welcome screen that explains the routing. A one-time hint that a
  closed window keeps Formant in the tray. An About panel with the version and a
  Check-for-updates link. The link opens the Releases page. Formant never checks
  for updates on its own.

Reliability:

- Crash logging. Formant writes panics with a backtrace to a log in the config
  folder. It also shows a dialog that points to the log, instead of exiting
  silently.
- Safe saved files. Formant writes config, presets, and the session through a
  temp file, and keeps a backup of the previous contents. An interrupted write or
  a format change cannot lose your work.
- Audio device-loss recovery. If a device is unplugged, disabled, or the default
  device changes, Formant reconnects automatically. The loss of one output, for
  example your headphones, no longer stops the virtual audio cable.

Project:

- Third-party notices that credit RNNoise, Steinberg VST3, egui, and other
  dependencies. Contributor and security guides and issue templates.
- A rewritten README with screenshots, an origin story, and a routing diagram.

### Changed

- The README and SPEC now describe the shipped app instead of the original
  scaffold. The LICENSE file holds the full GPL-3.0 text.

## [0.1.0]

First public release.

### Audio

- Real-time microphone processing over WASAPI in shared, event-driven mode.
- Dual output: a monitor device and a virtual audio cable that other applications
  read as a microphone.
- Drift-compensated resampling in the render path, so long sessions stay free of
  underruns.

### Processing

- Built-in nodes: high-pass filter, RNNoise denoise, noise gate, de-esser,
  compressor, 3-band EQ, saturator, limiter, gain, and makeup.
- A node graph engine that runs a directed acyclic graph in topological order,
  with per-node bypass and a global bypass.
- A Mix node and signal fan-out for parallel routing: parallel compression,
  blended saturation, and dry/wet balance.
- VST3 hosting: discovery of installed plugins, addition of plugins as nodes,
  native editor windows, and persistent parameters.

### Control and interface

- Microphone gating with voice activity (default), push-to-talk, toggle, and
  always-open modes, on rebindable global hotkeys.
- An egui interface with a Mixer, a pan-and-zoom node editor, and a Setup tab.
- System tray with hide-to-tray, single-instance protection, an optional start
  with Windows, and restore of the last session.

### Presets and packaging

- Save, load, import, and export presets as RON files.
- Two factory presets on first run: Standard Vocal and Parallel Vibe.
- A per-user script installer, a portable zip, and an MSI installer.

[1.2.1]: https://github.com/ABowlOfEleven/Formant/releases/tag/v1.2.1
[1.2.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v1.2.0
[1.1.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v1.1.0
[1.0.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v1.0.0
[0.4.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v0.4.0
[0.3.1]: https://github.com/ABowlOfEleven/Formant/releases/tag/v0.3.1
[0.3.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v0.3.0
[0.2.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v0.2.0
[0.1.0]: https://github.com/ABowlOfEleven/Formant/releases/tag/v0.1.0
