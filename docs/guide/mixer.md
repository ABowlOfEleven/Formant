# The Mixer

The Mixer is the page for daily use. It has three panels: **Master**,
**Presets** and **Channel strip**.

## Master

**Meters.** Four meters show the input level, the output level, the voice
detection, and the gain reduction of the compressor.

**Display.** The screen shows the spectrum of your output and two figures:

- **Loudness**, in LUFS. For a stream or a call, a value between -20 and -12
  is good.
- **Added delay**, in milliseconds. This is the delay that the chain adds to
  your voice. It is green below 35 ms. Lookahead in the gate and the limiter,
  the noise reduction, and the pitch effects add delay.

**Processing.** This switch turns all effects off and sends your raw microphone
through. Use it to compare the processed voice with the raw voice.

**Mute mic.** This switch silences your microphone for other applications and
for your headphones. It works in every microphone mode.

## Microphone modes

| Mode | When the microphone is open |
|---|---|
| VAD | When Formant detects speech. This is the default. |
| Push-to-talk | While you hold the push-to-talk key. |
| Toggle | After you press the toggle key, until you press it again. |
| Always open | Always. |

**Calibrate gate** measures your background noise and then your voice. It sets
the gate threshold between the two. Do this one time for each room or
microphone.

## Headphones

The headphone switch and level control only what you hear of your own voice.
Other applications get your voice in both cases. If your own voice in your
ears disturbs you, switch the headphones off or turn the level down.

Soundboard sounds always play in your headphones, at the headphone level, also
when the switch is off.

## Test my voice

Click **Test my voice** and talk. Click again, and Formant plays the recording
in your headphones. Other applications do not get the playback. A recording
can be 15 seconds long.

## Channel strip

Each effect of the chain shows as one channel, with its most important knobs,
an on/off switch and a solo switch. Solo lets you hear the output of one effect
only. Click the name of a channel to open that effect in the node editor, where
all its controls are.

To turn a knob, drag it up or down. Hold the pointer on a knob to read what it
does. [Effects](effects.md) describes each control.

## Hotkeys

The hotkeys work while a different application has focus. These are the
defaults:

| Key | Action |
|---|---|
| F8 | Push-to-talk (hold) |
| F9 | Toggle mute |
| F10 | Global bypass |
| F7 | Go to the next microphone mode |

To change a key, open Setup, find the **Hotkeys** panel, click **Rebind** and
press the new key. **Clear** removes a key. **Reset defaults** brings the four
keys back.

On Linux, hotkeys need your user in the `input` group. See the Linux notes in
the [README](../../README.md#linux-notes).
