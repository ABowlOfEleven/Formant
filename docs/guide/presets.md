# Presets

A preset is a full chain: the effects, their settings, their connections, and
the state of each VST3 plugin.

## Load and save

On the Mixer, the **Presets** panel shows one button for each preset. Click a
button to load that preset. The chain that you had is replaced, so save it
first if you want to keep it.

To save your chain, type a name in the box and click **Save**. If you use the
name of a preset that exists, the new chain replaces it.

## The ten presets

For daily use:

| Preset | Sound |
|---|---|
| Standard Vocal | The basic chain: high-pass, noise reduction, gate, de-esser, compressor, EQ, makeup gain. |
| Broadcast | Tighter and more present, like a news reader. |
| Warm | Fuller and softer, with parallel compression and light saturation. |
| Podcast | Even and clear for long sessions, with tighter noise control. |
| Parallel Vibe | Three parallel paths: dry, heavily compressed, and saturated. A good example of parallel routing. |

Voice changers:

| Preset | Sound |
|---|---|
| Robot | A flat, metallic machine voice. |
| Radio | A small, overdriven speaker. |
| Giant | Pitch and vocal tract moved down. |
| Helium | Pitch and vocal tract moved up. |
| Cave | Far away in a large stone space. |

A preset with a pitch effect can add more delay than the daily presets. The
Mixer display shows the figure.

## Share and back up

In Setup, the **Presets** panel has these buttons:

- **Export...** saves the selected preset to a `.ron` file.
- **Import...** adds a `.ron` file to your presets.
- **Delete** removes the selected preset.
- **Refresh** reads the preset folder again.

A preset with a VST3 plugin needs the same plugin on the other computer.

If one of the ten presets is missing when Formant starts, Formant writes it
again. Formant does not overwrite a preset file that exists, so your changes
to a preset and your own presets stay as they are after an update.
