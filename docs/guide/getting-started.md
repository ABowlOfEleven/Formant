# Getting started

Formant takes your microphone, processes it, and sends the result to two
places: your headphones, and a virtual microphone that other applications read.

## 1. Get a virtual microphone

**Windows.** Install a virtual audio cable. [VB-CABLE](https://vb-audio.com/Cable/)
is free, and Voicemeeter works too. If no cable is installed, the Setup page
shows a link to get one.

**Linux.** Do nothing. Formant makes a PipeWire source with the name "Formant
Virtual Microphone" while it runs.

## 2. Select your devices

Open the **Setup** page and find the **Devices** panel.

1. In the **mic** list, select your microphone.
2. In the first **out** list, select your headphones.
3. In the second **out** list, select the virtual cable (for VB-CABLE, this is
   "CABLE Input"). On Linux this output is there already.
4. Click **Apply & restart**. The audio stops for a moment and starts again
   with the new devices.

**+ output** adds one more device that gets the processed signal. **Rescan**
reads the device list again, for example after you connect a headset.

Use headphones, not speakers. With speakers, the microphone hears your own
processed voice and you get an echo.

## 3. Select the microphone in other applications

In Discord, OBS, or your game, set the input device to the virtual microphone:

- Windows with VB-CABLE: "CABLE Output".
- Linux: "Formant Virtual Microphone".

In Discord, also set the input sensitivity to manual and switch off Discord's
own noise suppression and echo cancellation. Formant already does this work,
and two noise reducers in a row make the voice sound thin.

## 4. Check the sound

1. Open the **Mixer** page and talk. The IN and OUT meters move.
2. Click **Test my voice**, say a sentence, and click again. Formant plays the
   recording in your headphones. This is what other people hear.
3. If the start of your words is cut off, or noise comes through, click
   **Calibrate gate** and follow the two prompts: stay quiet, then talk.
4. Load a preset in the **Presets** panel if you want a different sound. See
   [Presets](presets.md).

## Keep Formant running

When you close the window, Formant stays in the tray and the audio continues.
The tray menu has **Show Formant**, **Toggle bypass** and **Quit**.

In Setup, under **Startup**, you can make Formant start when you log in.
Formant opens with the chain and the settings that you left.
