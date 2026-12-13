# Effects

This page lists each effect and its controls. In Formant, hold the pointer on
a control to read the same description.

Each effect has an on/off switch and a solo switch. The usual order of a voice
chain is: high-pass, noise reduction, gate, de-esser, compressor, EQ, then
character effects, then a limiter last.

## Cleanup

### High-pass

Removes rumble below the cutoff: handling noise, thumps and mains hum. Put it
first.

- **cutoff**: 80 to 120 Hz removes rumble and keeps the body of a voice.

### Noise reduction

RNNoise removes steady background noise such as fans, hiss and room tone. It
has no controls. It adds 10 ms of delay on most Windows devices and up to 20 ms
on others.

### Gate

Closes the microphone when you do not talk, so noise does not come through
between words. **Calibrate gate** on the Mixer sets the threshold for you.

- **thresh**: how loud you must be to open the gate. Set it a little above your
  background noise.
- **hyst**: how far the level must fall below the threshold before the gate
  closes. This prevents chatter.
- **range**: how far the level goes down when the gate is closed.
- **ratio**: for the expander only. How steeply quiet sound goes down.
- **attack**, **hold**, **release**: how fast the gate opens, how long it stays
  open after you stop, and how fast it closes.
- **look**: the gate opens this much before a word starts, so word starts are
  not cut. It adds the same amount of delay. The default is 5 ms.
- **SC HPF**, **SC LPF**: the gate ignores sound below and above these
  frequencies when it decides to open. Use them when rumble or hiss opens the
  gate.
- **AI voice detect**: open on detected speech and not on level. Loud noise
  that is not a voice, such as a keyboard, does not open the gate.

### De-esser

Reduces harsh "sss" and "shh" sounds and leaves the rest of the voice as it is.

- **freq**: the centre of the band. 5 to 6 kHz for a low voice, 7 to 9 kHz for
  a high voice.
- **width Q**: how narrow the band is.
- **thresh**, **rel thresh**: how loud the band can become before it is
  reduced, as a fixed level or relative to the rest of the voice.
- **ratio**, **range**: how hard, and how much at most, the band is reduced.
- **listen**: you hear only the band that the de-esser watches. Move **freq**
  until the "sss" is loudest, then switch **listen** off.

## Level and tone

### Compressor

Makes loud parts quieter, so the voice is more even.

- **thresh**: the level where compression starts.
- **ratio**: how hard the loud parts go down. At 3:1, 3 dB above the threshold
  becomes 1 dB.
- **knee**: how gradually the compression starts.
- **attack**, **release**: how fast it reacts and how fast it lets go. A release
  that is too fast pumps.
- **SC HPF**: low thumps and plosives below this frequency do not cause
  compression.
- **makeup**: level that is added after the compression.
- **mix**: below 1, the untouched signal is mixed in (parallel compression).
- **auto release**, **auto makeup**: Formant sets these two for you.

### EQ

Four bands: **low**, **lo-mid**, **mid** and **high**. Each has a gain and a
frequency. The two middle bands also have a **Q** for the width.

- Cut the **lo-mid** band between 200 and 500 Hz to remove a muddy or boxy
  sound.
- Boost **mid** for presence. Cut it if the voice is harsh.
- Boost **high** for air.
- **low as bell**, **high as bell**: the band works around its frequency and
  not on everything below or above it.
- **proportional Q**: a band becomes narrower when you boost or cut more.
- **output**: the level after the EQ.

### Gain and Makeup

Each has one control, **gain**. Gain is a volume trim at a point in the chain.
Makeup sets the final level of the chain.

### Limiter

A ceiling for the output. Put it last.

- **ceiling**: no sound leaves louder than this.
- **drive**: pushes the level into the limiter. The output becomes louder and
  the ceiling still holds.
- **look**: how far ahead the limiter looks. It adds the same amount of delay.
- **release**, **auto release**: how fast the level comes back after a peak.
- **true peak**: also catches peaks between samples.

## Character

### Saturator

Adds harmonics, as analog equipment does. Low drive is warm and high drive is
rough. It has a selection of curves, which include Tube and Tape.

- **drive**, **bias**, **tone**, **output**, **mix**.

### Pitch

Shifts the pitch and the formants (the size of the voice) separately.

- **pitch**: in semitones. +12 is one octave up.
- **formant**: up sounds smaller, down sounds larger.
- **keep formants**: the character of the voice stays the same while the pitch
  moves.
- **mix**: below 1, your dry voice is mixed in.

### Warp

The first, lo-fi pitch shifter of Formant. It is grainier than Pitch. Use it
for robot and alien voices.

### Autotune

Detects the note that you sing and pulls it to the nearest note of a scale.

- **key** and scale: chromatic, major, minor, major pentatonic or minor
  pentatonic.
- **amount**: 1 is a full snap to the note.
- **speed**: a few milliseconds gives the hard effect. 100 ms and more sounds
  natural.
- **humanize**: long notes keep their natural movement.
- **ref A**: the tuning reference.

## Space

### Reverb and Stereo Reverb

Put a room around the voice.

- **size**: how long the tail is.
- **damping**: how fast the high frequencies of the tail fade.
- **pre-delay**: the gap before the reverb starts. 20 to 40 ms keeps the words
  clear.
- **low cut**, **high cut**: remove low and high frequencies from the tail.
- **mod**: for the plate type. It moves the tail a little, which removes a
  metallic ring.
- **mix**: the balance of dry and reverb.
- **width** (Stereo Reverb only): how far the tail spreads to the left and
  right.

### Delay

An echo.

- **time**, **feedback**, **mix**.
- **low cut**, **high cut**, **drive**: change the sound of the repeats.
- **wow**, **flutter**: slow and fast pitch movement, like a tape machine.

### Chorus and Stereo Chorus

Mix in copies of the voice that move in pitch. The voice becomes thicker.

- **voices**, **depth**, **rate**, **delay**, **feedback**, **high cut**,
  **mix**.
- **spread** (Stereo Chorus only): how far the left and right copies are out of
  step.

### About the stereo effects

Other people hear the stereo only if their application takes a stereo
microphone. Most voice chat is mono. Put a stereo effect near the end of the
chain: each effect after it runs one time for the left and one time for the
right. A VST3 plugin with a stereo output is a stereo effect too. The node
editor shows the width of each plugin node, and you can set a plugin node to
mix its output to mono.

## Routing

### Mix

Adds all its inputs together. Use it to join parallel paths. It has one
control, **output**. See [The node editor](node-editor.md).

### Take L/R

Keeps one side of the signal, **Left** or **Right**, and sends it to both
sides. The signal after it is mono, so the effects after it run one time. The
node shows as **Take L** or **Take R**. It has one control, **side**.

### Pan

Moves the signal to the left or the right. It has one control, **pan**, from
-1 (left only) to +1 (right only). At 0 it changes nothing. At -1 the right
side is silent, and at +1 the left side is silent. Between them, the far side
gets quieter. The text under the node shows the setting, for example `L 50%`.

Take L/R and Pan let you give each side its own effects. See
[Split left and right](node-editor.md#split-left-and-right).
