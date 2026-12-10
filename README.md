# Formant

Formant processes your voice in real time on Windows and Linux. It uses the CPU
only. It
sends nothing to the network and it runs no background service. Formant cleans
your microphone signal, shapes your voice, and sends the result to Discord, OBS,
or a game as a second microphone.

[![CI](https://github.com/ABowlOfEleven/Formant/actions/workflows/ci.yml/badge.svg)](https://github.com/ABowlOfEleven/Formant/actions/workflows/ci.yml)
[![License: GPL v3](https://img.shields.io/badge/license-GPLv3-blue.svg)](LICENSE)
![Platform: Windows and Linux](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0a7bbb)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange)

[![Watch the 40-second introduction to Formant on YouTube](docs/intro-video.jpg)](https://youtu.be/oGoLjrb1zTA)

*Watch the 40-second introduction on YouTube. The voice in the video was recorded
through Formant.*

![The Formant node editor, showing the Parallel Vibe preset](docs/nodes.png)

*The node editor with the Parallel Vibe preset. The clean voice splits into a dry
path, a compressed path, and a saturated path. A Mix node combines the three
paths again.*

## Why it exists

Most people use Voicemod for two functions. They want a clean voice chain and
noise reduction. Voicemod charges VRAM for those two functions. It also keeps a
connection to a remote API, and it asks you to buy paid features.

Formant keeps only the part that matters. It runs a small RNNoise model and a set
of tuned effects on the CPU. No part of Formant connects to the network. A
virtual audio cable carries the output to any other application.

Formant started as a replacement for this daily workflow. It then got a node
editor. The simple case stays simple. The complex case is available when you want
it.

## How it works

```
your microphone  ->  the Formant chain  ->  your headphones  (you hear yourself)
                                       \->  a virtual audio cable  ->  Discord / OBS / game
```

Formant takes one mono input and processes it one time. It sends the result to
two places at the same time. The first place is your headphones. The second place
is a virtual microphone that other applications read. Set the microphone of an
application to that cable and the setup is complete.

On Linux there is no cable to install. Formant makes the virtual microphone
itself, as a PipeWire source with the name "Formant Virtual Microphone". It is
there while Formant runs.

## Features

![The Formant mixer, with meters, presets, and the channel strip](docs/mixer.png)

**The chain.** The chain contains a high-pass filter, RNNoise denoise, a gate, a
de-esser, a compressor, a parametric 4-band EQ, a saturator, a limiter, and gain.
This is enough to make a finished voice from a raw microphone signal. Every node
has a bypass switch, and a global bypass gives you a quick comparison. The Mixer
tab shows the chain as a channel strip with live meters.

The processing aims for the quality of commercial plugins, not only for correct
math. The compressor follows loudness instead of the waveform. It uses a soft
knee and a program-dependent release. The limiter looks ahead, so it reduces the
gain before a peak instead of clipping the peak flat. The limiter also catches
peaks between samples. The saturator runs oversampled, so its harmonics cannot
alias into content unrelated to your voice.

The de-esser attenuates a band around your sibilance. It does not attenuate
everything above a crossover frequency. A harsh "sss" comes under control and
your voice keeps its air.

**Pitch and space.** There is a pitch and formant shifter, an autotune node with
key, scale and a Humanize control, and Warp, the original lo-fi shifter. A
reverb, a delay and a chorus add space. A stereo reverb and a stereo chorus make
the sound wide. Add these nodes in the node editor.

**The node editor.** Pan, zoom, and connect the nodes as you want. A Mix node
sums its inputs, and any output can feed more than one node. You can build
parallel compression, blended saturation, and a dry/wet balance. The chain is not
limited to a single line of effects.

**VST3 plugin hosting.** Formant finds the VST3 plugins on your machine. Add them
as nodes and open their own editor windows. Formant saves their settings inside
your presets.

**Microphone control.** Voice-activity gating is the default. Push-to-talk,
toggle, and always-open are also available. All four modes use global hotkeys that
you can change or clear.

**Soundboard.** The Sounds page plays WAV, MP3, OGG and FLAC files into your
microphone signal and your headphones. Up to eight sounds play together. Each
sound has its own level and can have its own global hotkey.

**Hear what others hear.** Test my voice on the Mixer records your processed
voice and plays it back in your headphones. A headphone switch and level change
only what you hear, and a mute switch silences the microphone in every mode.

**Remote control.** A MIDI keyboard, pad or knob can mute the microphone, hold
push-to-talk, load a preset, set the headphone level and more. In Setup, pick a
command, click Learn and press the control. For a Stream Deck or a script, run
Formant with the word `do` and a command. It tells the Formant that is running
what to do, and then it exits:

```
formant do mute toggle
formant do preset Robot
formant do headphones off
```

The commands are `mute`, `bypass` and `headphones` (each with `on`, `off` or
`toggle`), `mode` (`vad`, `ptt`, `toggle`, `open` or `next`), `ptt` (`down` or
`up`), `headphone-level` (a number of decibels), `preset` (a preset name) and
`test` (`record`, `play`, `stop` or `next`), `sound` (a sound name) and
`stop-sounds`.

**Tray operation.** Close the window and the audio continues. Formant permits one
instance only. An optional setting starts Formant when you log in. Formant
reopens with the chain that you left.

**No dropouts.** A drift-compensated resampler on the output path holds the
capture clock and the playback clock in step. Long sessions do not drift into
crackle.

## Requirements

Windows:

- Windows 10 or 11.
- A virtual audio cable, so other applications can read Formant as a microphone.
  VB-CABLE (free) and Voicemeeter both work.

Linux:

- An x86_64 system with PipeWire as the audio server.
- An X server or XWayland. Formant runs in X11 and Wayland sessions.
- For global hotkeys, your user must be in the `input` group. See
  [Linux notes](#linux-notes).
- For the tray icon, a tray that supports StatusNotifierItem. KDE Plasma and
  Waybar do. GNOME needs the AppIndicator extension.

Both:

- Headphones or speakers, if you want to monitor your own voice.

## Install

Download the MSI from the
[Releases](https://github.com/ABowlOfEleven/Formant/releases) page for a standard
install. Download the portable zip if you do not want to run an installer.

To build from source, use these scripts. They install per user and need no
administrator rights.

```powershell
pwsh packaging/install.ps1            # build release, install, add a Start Menu shortcut
pwsh packaging/install.ps1 -Desktop   # also add a Desktop shortcut
pwsh packaging/uninstall.ps1          # remove Formant (add -Purge to delete config and presets)
pwsh packaging/build-portable.ps1     # build a portable zip in dist/
pwsh packaging/build-msi.ps1          # build the MSI in dist/
```

The script installer puts Formant in `%LOCALAPPDATA%\Programs\Formant`. The MSI
installs Formant in `Program Files`. Both keep config and presets in
`%APPDATA%\Formant`.

### Linux

Download `Formant-<version>-linux-x86_64.tar.gz` from the
[Releases](https://github.com/ABowlOfEleven/Formant/releases) page. Unpack it
and run the install script. It installs for your user, in `~/.local`, and needs
no root rights.

```sh
tar -xzf Formant-*-linux-x86_64.tar.gz
cd Formant-*-linux-x86_64
./install.sh
```

`./uninstall.sh` removes Formant again. Add `--purge` to delete config and
presets too. You can also run `./formant` from the unpacked folder with no
install.

The archive is built on Debian 12. It needs glibc 2.36 or newer and PipeWire
0.3.49 or newer. MIDI needs the ALSA library (`libasound2`), which almost all
desktops have. Debian 12, Ubuntu 24.04, Fedora 40, and current Arch and
openSUSE Tumbleweed meet this. For the links in Setup and for message boxes,
install `xdg-utils` and `zenity` if your desktop does not have them.

With Nix, build the package from a checkout:

```sh
nix-build -E 'with import <nixpkgs> { }; callPackage ./packaging/nix/package.nix { }'
./result/bin/formant
```

In a NixOS configuration, add the same `callPackage` expression to
`environment.systemPackages`.

To build from source on other distributions, use cargo. You need the PipeWire
and ALSA development files, `pkg-config` and `clang` (for bindgen).
`packaging/build-linux-tarball.sh` builds the release archive in `dist/`.

```sh
cargo build --release -p formant
install -Dm755 target/release/formant ~/.local/bin/formant
install -Dm644 packaging/linux/formant.desktop ~/.local/share/applications/formant.desktop
install -Dm644 packaging/linux/formant.png ~/.local/share/icons/hicolor/256x256/apps/formant.png
```

Formant keeps config, presets and its log in `~/.config/formant` (or in
`$XDG_CONFIG_HOME/formant`).

## User guide

The [user guide](docs/guide/README.md) describes each page of Formant, each
effect and its controls, the soundboard, remote control, and what to do when
something does not work.

## First run

1. Open the **Setup** tab.
2. Set the capture device to your microphone.
3. Set the monitor output to your headphones.
4. Set the second output to your virtual audio cable. On Linux, this is
   "Formant Virtual Microphone", and the first run adds it for you.
5. In Discord, OBS, or your game, set the microphone to that same cable.
6. Shape your sound in the **Mixer** tab and the **Nodes** tab, or load a preset.

Formant includes ten presets. Five are for daily use:

- **Standard Vocal** is the basic single chain. It has a high-pass filter,
  denoise, a gate, a de-esser, a compressor, an EQ, and makeup gain.
- **Broadcast** is tighter and more present. It sounds like a news reader.
- **Warm** is fuller and softer. It adds parallel compression for body and gentle
  saturation in place of hard control.
- **Podcast** stays even and clear over long sessions. It has tighter noise
  control and enough makeup gain for streaming loudness targets.
- **Parallel Vibe** splits the clean voice into three paths: a dry path, a
  heavily compressed path, and a saturated path. A Mix node combines the three
  paths again. This preset shows you how parallel routing works.

Five are voice changers:

- **Robot** is a flat, metallic machine voice.
- **Radio** is a small, overdriven speaker.
- **Giant** moves your pitch and your vocal tract down.
- **Helium** moves them up.
- **Cave** puts your voice far away in a large stone space.

The five daily presets are restrained. A preset that sounds impressive at the first
word usually becomes tiring after a minute. You also cannot remove heavy
processing later in the chain.

## Linux notes

**Hotkeys.** A Wayland session does not let an application see keys while
a different window has focus. Formant thus reads the key state from the kernel
input devices, which works in each session type. Those devices are readable
only by the `input` group:

```sh
sudo usermod -aG input "$USER"    # then log out and log in again
```

On NixOS, add `"input"` to `users.users.<name>.extraGroups`. A member of this
group can read all keyboard input, so add only users that you trust. Formant
asks the kernel which keys are down at that moment. It does not read the stream
of key events. Without the group, Formant runs and the hotkeys do nothing. The
Setup tab tells you when that is the case.

**Window backend.** Formant asks for X11 (XWayland in a Wayland session). Two
functions need it. Wayland has no call to hide a window and show it again, which
"close to tray" uses. VST3 plugin editors on Linux are X11 windows. To run as
a native Wayland client, set `FORMANT_WAYLAND=1`. Then the close button quits
Formant, and plugin editors still need XWayland.

**VST3 plugins.** Formant looks in `~/.vst3`, `/usr/lib/vst3`,
`/usr/local/lib/vst3`, each folder in `VST3_PATH`, and the NixOS profile folders
(`~/.nix-profile/lib/vst3`, `/etc/profiles/per-user/$USER/lib/vst3`,
`/run/current-system/sw/lib/vst3`).

**Sample rate.** Formant processes at 48 kHz. PipeWire converts at the device if
your hardware uses a different rate.

## Build and test

```sh
cargo test                              # core DSP, engine, and preset tests
cargo run -p formant -- --seconds 5     # headless: stream the microphone through the chain and report stats
cargo run -p formant                    # the full GUI
```

You can test the complete DSP and graph core without a microphone. This keeps the
math honest.

## Project layout

- `crates/core` (`formant-core`): DSP, the graph engine, routing, presets, and
  session state. This crate is pure and its unit tests need no audio device.
- `crates/audio` (`formant-audio`): the audio backends (WASAPI on Windows,
  PipeWire on Linux), device enumeration, and global hotkeys.
- `crates/vst3` (`formant-vst3`): VST3 discovery and hosting.
- `crates/app` (`formant`): the egui interface, the tray icon, and the code that
  connects them.

For more detail about the design and the architecture, see [SPEC.md](SPEC.md).

## License

Formant is free software under the GNU General Public License, version 3 or
later. For the full text, see [LICENSE](LICENSE).

Copyright (C) 2026 Ethan Belanger.

Formant uses GPLv3 because it hosts VST3 plugins through the Steinberg interface
definitions. Steinberg supplies those definitions under GPLv3 or under a separate
commercial license.

Formant uses open-source work from other people. This includes RNNoise for noise
reduction and egui for the interface. For credits, see
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). VST is a trademark of Steinberg
Media Technologies GmbH. Formant is an independent project and has no affiliation
with Steinberg.
