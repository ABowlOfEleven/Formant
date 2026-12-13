//! Small helpers that more than one tab uses: node help text, accent
//! colour, label and pan readout.

use eframe::egui::Color32;
use formant_core::{NodeKind, NodeParams};

use crate::theme;

/// Plain-language explanation of what each node does (hover tooltip).
pub(super) fn kind_help(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Input => "Your microphone - the start of the chain.",
        NodeKind::Output => "The processed signal sent to your monitor and the virtual mic apps use.",
        NodeKind::HighPass => "Removes low-frequency rumble (handling noise, thumps, AC hum) below the cutoff. Almost always worth having first.",
        NodeKind::Denoise => "AI noise reduction (RNNoise): removes steady background noise - fans, hiss, room tone - while keeping your voice.",
        NodeKind::Gate => "Silences the mic when you're not talking, so background noise doesn't leak through between words.",
        NodeKind::DeEsser => "Tames harsh 'sss' and 'shh' sounds (sibilance) without dulling the rest of your voice.",
        NodeKind::Compressor => "Evens out your volume - brings quiet parts up and loud parts down - for a steadier, fuller, more 'pro' sound.",
        NodeKind::Eq => "Tone control: boost or cut lows, mids, and highs to shape your voice.",
        NodeKind::Saturator => "Adds warmth and subtle harmonics like analog gear - gentle at low drive, gritty at high.",
        NodeKind::PitchShift => "High-quality pitch and formant shifting. Move your pitch up or down, or change the apparent size of your voice (formant) on its own. Preserve formants keeps it natural (no chipmunk). This is the one to use for musical or natural shifts.",
        NodeKind::Pitch => "Warp: the original, lo-fi phase-vocoder shifter. Grainier and more 'effected' than the Pitch node, which makes it fun for robotic, alien, and glitchy character voices.",
        NodeKind::Autotune => "Real-time pitch correction: detects the note you're singing and pulls it to the nearest note in a key/scale. Set the key and scale, then dial strength (how hard) and speed (fast for the robotic effect, slow for natural).",
        NodeKind::Reverb => "Adds the sense of a room or space around your voice. Subtle amounts add depth; large amounts sound cavernous.",
        NodeKind::Delay => "An echo. Short times thicken, longer times repeat. Feedback controls how many repeats.",
        NodeKind::Chorus => "Thickens and widens your voice by mixing in a slightly detuned, wobbling copy.",
        NodeKind::Limiter => "A safety ceiling: stops the output from ever getting too loud or clipping. Good as the last node.",
        NodeKind::Gain => "Simple volume trim - boost or cut the level at this point in the chain.",
        NodeKind::Makeup => "Final output volume - bring the processed signal back up to the level you want.",
        NodeKind::Mix => "Combines multiple wires into one by summing them. Wire several branches in for parallel chains: parallel compression, blend-in saturation, or dry/wet (control each branch's level with a Gain before it).",
        NodeKind::Vst3 => "A third-party VST3 plugin added to your chain. Open its editor for its own controls.",
        NodeKind::StereoReverb => "A reverb with a different tail on the left and the right, so the space sounds wide around your voice. Put it near the end of the chain: the effects after it run one time for each side.",
        NodeKind::StereoChorus => "A chorus that wobbles out of step on the left and the right, so your voice spreads across both sides. Put it near the end of the chain: the effects after it run one time for each side.",
        NodeKind::TakeSide => "Keeps the left or the right side of the signal and sends it to both sides. The signal after it is mono. Use it to give each side its own effects: right-click a node and pick Split L / R.",
        NodeKind::Pan => "Moves the signal to the left or the right. In the centre it changes nothing. Fully left makes the right side silent, fully right makes the left side silent.",
    }
}

/// Accent color for a node by kind.
pub(super) fn node_accent(kind: NodeKind) -> Color32 {
    match kind {
        NodeKind::Input | NodeKind::Output => theme::MUTED,
        NodeKind::Vst3 => theme::EMBER,
        NodeKind::Mix | NodeKind::TakeSide | NodeKind::Pan => theme::GOOD,
        _ => theme::CYAN,
    }
}

/// Display label for a node - the plugin name for VST nodes, else the kind.
pub(super) fn node_label(params: &NodeParams) -> String {
    match params {
        NodeParams::Vst3 { name, .. } => name.clone(),
        NodeParams::TakeSide { side: formant_core::graph::Side::Left } => "Take L".into(),
        NodeParams::TakeSide { side: formant_core::graph::Side::Right } => "Take R".into(),
        other => other.kind().label().to_string(),
    }
}

/// Where a Pan node puts the signal, in words.
pub(super) fn pan_readout(pan: f32) -> String {
    if pan.abs() < 0.005 {
        "centre".into()
    } else if pan < 0.0 {
        format!("L {:.0}%", -pan * 100.0)
    } else {
        format!("R {:.0}%", pan * 100.0)
    }
}
