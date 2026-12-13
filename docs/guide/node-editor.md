# The node editor

The **Nodes** page shows the chain as boxes (nodes) and wires. The sound goes
from the **Input** node (your microphone) on the left to the **Output** node on
the right. A node that has no path to the Output is not heard.

## Move around

- Drag the background to move the view.
- Turn the mouse wheel to zoom.
- Drag a node to move it.
- Click a node to select it. Its controls show in the Inspector on the right.

## Nodes

- **Add a node:** click its name under **Add node** in the Inspector. Or
  right-click the empty canvas and pick **Add node here**. The node goes where
  you clicked.
- **Remove a node:** select it and press Delete, or click **Delete node**.
- **Copy a node:** select it and press Ctrl+D. The copy has the same settings
  and no wires. A copy of a VST3 node starts with the same plugin settings.

### The node menu

Right-click a node to open its menu. It shows only the items that apply to
that node.

- **Bypass** or **Enable**, and **Solo** or **Unsolo**.
- **Open plugin editor**, for a VST3 node.
- **Duplicate:** the same as Ctrl+D.
- **Insert after:** pick an effect. Formant puts it on every wire that leaves
  this node. If no wire leaves the node, the new node is connected after it.
- **Split L / R after this node:** see
  [Split left and right](#split-left-and-right).
- **Remove input wires** and **Remove output wires**.
- **Delete, keep the chain connected:** removes the node and connects the
  nodes before it to the nodes after it.
- **Delete node:** removes the node and its wires.

You can undo each item in the menu with Ctrl+Z.
- **Undo and redo:** the two buttons, or Ctrl+Z and Ctrl+Y.
- **Reset to default chain** replaces the chain with the Standard Vocal chain.

## Wires

Each node has an input jack on its left side and an output jack on its right
side.

- **Connect:** drag from an output jack to the input jack of a different node.
- **Remove a wire:** click the handle in the middle of the wire.
- **Remove all wires into a node:** click its input jack.

One output can go to more than one node. To bring more than one wire together,
use a **Mix** node.

## Parallel paths

This is how to build parallel compression:

1. Add a **Mix** node and a second **Compressor**.
2. Connect the node before the split to the Mix node. This is the dry path.
3. Connect the same node to the new Compressor, and the Compressor to the Mix
   node. This is the compressed path.
4. Connect the Mix node to the rest of the chain.
5. To set the balance, put a **Gain** node in a path.

Load the **Parallel Vibe** preset to see a finished example with three paths.

## Split left and right

This is optional. A normal chain is one path, and you do not need it.

The signal has a left and a right side. They are the same until a stereo
effect makes them different. To give each side its own effects, right-click
a node and pick **Split L / R after this node**. Formant adds these nodes after
it:

- **Take L**, then a **Pan** set fully left (-1).
- **Take R**, then a **Pan** set fully right (+1).
- A **Mix** that joins the two paths. The wires that left the node now leave
  the Mix.

With no other nodes in the two paths, the sound does not change. Put effects
between a Take node and its Pan to change one side only. Each Take node makes
its path mono, so the effects in it run one time.

You can also build the split yourself from **Take L/R**, **Pan** and **Mix**
nodes. See [Effects](effects.md#take-lr).

## The Inspector

The Inspector shows all controls of the selected node, a **solo** switch, and
**Delete node**. Solo lets you hear the output of that node only.

## VST3 plugins

1. In the Inspector, find **VST3 plugins** and click **Scan**. Formant lists
   the plugins that are installed.
2. Click **+** next to a plugin to add it as a node. If the list is long, type
   a part of the name or the vendor in the filter box.
3. Connect it like any other node.
4. Select it and click **Open plugin editor** to open the plugin's own window.

Formant saves the full state of each plugin in your presets and in the
session. Only effect plugins are of use; an instrument plugin makes no sound
from a voice.

A plugin can be mono or stereo. The small text under the node name shows it,
and the Inspector shows the plugin's inputs and outputs. A stereo plugin makes
the signal after it stereo, so the effects after it run one time for each
side. To save CPU, select **Mix output to mono** in the Inspector.

Some plugins follow the host tempo, for example a delay with its time set in
notes, or an LFO in sync mode. Formant gives them a tempo that you set with
**Tempo** in the VST3 plugins card. The default is 120 BPM. Many plugins
follow the tempo only when their sync switch is on.

On Linux, Formant looks for plugins in the folders that the
[README](../../README.md#linux-notes) lists.
