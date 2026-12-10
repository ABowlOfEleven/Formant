# Remote control

You can control Formant from a MIDI device, a Stream Deck, or a script.

## MIDI

Formant listens on all MIDI inputs. A device that you connect later is found
in a few seconds.

1. Open Setup and find the **Remote control** panel.
2. Select a command in the list.
3. Click **Learn**.
4. Press the key or pad, or turn the knob.

The binding shows in the list, where you can remove it. A key or pad starts a
command. A knob is the right control for the headphone level. For
push-to-talk, the microphone is open while you hold the key.

## The command line

Run Formant with the word `do` and a command. It tells the Formant that is
running what to do, and then it exits.

```
formant do mute toggle
formant do preset Robot
formant do sound Airhorn
```

| Command | Values | What it does |
|---|---|---|
| `mute` | `on`, `off`, `toggle` | The mute switch |
| `bypass` | `on`, `off`, `toggle` | All effects off or on |
| `headphones` | `on`, `off`, `toggle` | The headphone switch |
| `headphone-level` | a number of decibels, -40 to 6 | The headphone level |
| `mode` | `vad`, `ptt`, `toggle`, `open`, `next` | The microphone mode |
| `ptt` | `down`, `up` | Hold and release push-to-talk |
| `preset` | a preset name | Loads the preset |
| `test` | `record`, `play`, `stop`, `next` | The voice test |
| `sound` | a sound name | Plays the sound |
| `stop-sounds` | | Stops all sounds |

The command exits with code 0 when Formant accepted it. It exits with code 1
when Formant does not run or does not know the command.

In Setup, the Remote control panel shows the full command for the action that
you selected. Click **Copy** to put it on the clipboard.

## Stream Deck

Use the **System: Open** action (or "Run" in other button software).

- Windows: `"C:\Program Files\Formant\formant.exe" do mute toggle`
- Linux: `formant do mute toggle`

Make one button for each command.

## Scope

The commands go to the Formant on the same computer, for the same user.
Formant does not listen on the network.
