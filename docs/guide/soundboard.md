# The soundboard

The **Sounds** page plays sound files into your microphone signal and your
headphones. A sound does not go through your effect chain.

## Add sounds

Click **Add sounds...** and select one or more files. Formant reads WAV, MP3,
OGG and FLAC. A sound can be two minutes long. From a longer file, Formant
plays the first two minutes.

Formant reads each file from where it is. It does not copy the file. If you
move or delete the file, the sound does not play.

## Play

Click a pad to play its sound. Up to eight sounds play together. **Stop all**
stops all sounds.

A long name is cut on the pad. Hold the pointer on the pad to read the full
name.

## Levels

- The **All sounds** slider sets the level of every sound.
- In **Edit sounds**, each sound has its own slider.

A change of level applies the next time a sound starts. In your headphones, a
sound plays at the headphone level of the Mixer, also when the headphone switch
is off.

## Edit sounds

Each row has the name, the level, the hotkey and the file name.

- Type in the name box to change the name. The name is the one that you use
  for `formant do sound NAME`.
- Click **Set key** and press a key to give the sound a hotkey. Press Esc to
  cancel. **Clear** removes the hotkey. The hotkey works while a different
  application has focus.
- **Remove** takes the sound off the soundboard. The file stays on your disk.

You can also play a sound from a MIDI pad or a Stream Deck. See
[Remote control](remote-control.md).

On Linux, the hotkeys need your user in the `input` group.
