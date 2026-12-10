# Troubleshooting

## Other people do not hear me

- In the other application, make sure the input device is the virtual
  microphone ("CABLE Output" with VB-CABLE, "Formant Virtual Microphone" on
  Linux).
- In Setup, make sure one output is the virtual cable ("CABLE Input"), then
  click **Apply & restart**.
- On the Mixer, make sure **Mute mic** is off.
- Look at the microphone mode. In Push-to-talk and Toggle, the microphone is
  closed until you press the key. Select **Always open** to test.
- Look at the OUT meter while you talk. If IN moves and OUT does not, the gate
  is closed: click **Calibrate gate**, or lower the gate threshold.

## I do not hear myself

- On the Mixer, make sure the headphone switch is on and the level is up.
- In Setup, make sure the first **out** list shows your headphones.

## The start of my words is cut off

- Click **Calibrate gate** on the Mixer.
- Lower the gate **thresh**, or make **hold** longer.
- A preset that you saved before version 1.2 keeps a gate lookahead of 12 ms,
  which is fine. If you set it lower than 5 ms, word starts can be cut.

## My voice comes late in my headphones

- Read **Added delay** on the Mixer. The pitch effects, the limiter lookahead
  and the gate lookahead add delay. Remove the effects that you do not need.
- In a preset that you saved before version 1.2, set the gate **look** to 5 ms.
- Wireless headphones add a large delay of their own. Use wired headphones if
  the delay disturbs you, or switch the headphones off on the Mixer.

## Crackles or dropouts

- Close applications that use much CPU.
- On Windows, set the environment variable `FORMANT_AUDIO_SAFE` to `1` and
  start Formant again. Formant then uses longer buffers, which adds delay and
  is more tolerant.
- Use the same sample rate, 48 kHz, for your microphone and your headphones in
  the sound settings of the system.

## My voice sounds thin or robotic

- Switch off noise suppression and echo cancellation in the other application.
  Two noise reducers in a row damage the voice.
- Click **Processing** on the Mixer to compare with the raw microphone. If the
  raw sound is bad too, the cause is the microphone or its position.

## Hotkeys do nothing

- Windows: while a program that runs as administrator has focus, Windows can
  hide the keys from Formant. If that is the cause, run Formant as
  administrator too.
- Linux: add your user to the `input` group, then log out and log in. The Setup
  page tells you when Formant cannot read the keyboard.

## A sound does not play

- The file was moved or deleted. Remove the sound and add it again.
- The file is not WAV, MP3, OGG or FLAC, or it is damaged. Formant shows the
  reason when you add the file.

## A VST3 plugin does not show or does not load

- Click **Scan** again in the node editor.
- Formant loads 64-bit VST3 plugins only. VST2 plugins do not work.
- Look in the log file for the reason.

## `formant do` does nothing

- Formant must be running. The command talks to the Formant that runs.
- On Windows the command prints nothing. Check the exit code: 0 means that
  Formant accepted the command.

## The log file and your settings

Formant keeps all its files in one folder:

- Windows: `%APPDATA%\Formant`
- Linux: `~/.config/formant`

| File | Contents |
|---|---|
| `log.txt` | What Formant did, and the errors. Attach it to a bug report. |
| `config.ron` | Devices, hotkeys, MIDI bindings and the soundboard. |
| `presets` folder | One `.ron` file for each preset. |

To start again from zero, close Formant and rename this folder. Formant makes
a new one.

## Report a problem

Open an issue at <https://github.com/ABowlOfEleven/Formant/issues>. Give your
system, the Formant version (Setup, **About**), what you did, and the log file.
