//! Commands that control Formant from outside the window.
//!
//! One set of commands serves every remote control: the `formant do` command
//! line (for a Stream Deck or a script) and MIDI. A command has a text form,
//! such as `mute toggle` or `preset Robot`, which is also how the config file
//! stores it.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::control::{MONITOR_MAX_DB, MONITOR_MIN_DB};
use crate::MuteMode;

/// On, off, or the opposite of the current value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

impl Switch {
    /// The new value, given the current one.
    pub fn apply(self, current: bool) -> bool {
        match self {
            Switch::On => true,
            Switch::Off => false,
            Switch::Toggle => !current,
        }
    }

    fn parse(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Switch::On),
            "off" => Some(Switch::Off),
            "toggle" | "" => Some(Switch::Toggle),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Switch::On => "on",
            Switch::Off => "off",
            Switch::Toggle => "toggle",
        }
    }
}

/// A step of the voice test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStep {
    Record,
    Play,
    Stop,
    /// What a click on the Mixer button does: record, then play, then stop.
    Next,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Silence the microphone for other apps and for the headphones.
    Mute(Switch),
    /// Pass the raw microphone through, with no processing.
    Bypass(Switch),
    /// Set the microphone mode. `None` moves to the next mode.
    Mode(Option<MuteMode>),
    /// Push-to-talk key down (`true`) or up.
    Ptt(bool),
    /// The user's own headphones.
    Headphones(Switch),
    /// Headphone level in decibels.
    HeadphoneLevel(f32),
    /// Load a preset by name.
    Preset(String),
    VoiceTest(TestStep),
    /// Play a soundboard sound by name.
    Sound(String),
    /// Stop all soundboard sounds.
    StopSounds,
}

impl Command {
    /// Read a command from its text form. The error is a sentence for the
    /// user.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (verb, rest) = match text.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (text, ""),
        };
        let verb = verb.to_ascii_lowercase();
        let word = rest.to_ascii_lowercase();
        let switch = || Switch::parse(&word).ok_or_else(|| format!("'{verb}' takes on, off or toggle, not '{rest}'"));
        let name = || {
            if rest.is_empty() {
                Err(format!("'{verb}' needs a name"))
            } else {
                Ok(rest.to_string())
            }
        };
        match verb.as_str() {
            "mute" => Ok(Command::Mute(switch()?)),
            "bypass" => Ok(Command::Bypass(switch()?)),
            "headphones" => Ok(Command::Headphones(switch()?)),
            "mode" => match word.as_str() {
                "vad" => Ok(Command::Mode(Some(MuteMode::Vad))),
                "ptt" => Ok(Command::Mode(Some(MuteMode::PushToTalk))),
                "toggle" => Ok(Command::Mode(Some(MuteMode::Toggle))),
                "open" => Ok(Command::Mode(Some(MuteMode::AlwaysOpen))),
                "next" | "" => Ok(Command::Mode(None)),
                _ => Err(format!("'mode' takes vad, ptt, toggle, open or next, not '{rest}'")),
            },
            "ptt" => match word.as_str() {
                "down" => Ok(Command::Ptt(true)),
                "up" => Ok(Command::Ptt(false)),
                _ => Err(format!("'ptt' takes down or up, not '{rest}'")),
            },
            "headphone-level" => match word.parse::<f32>() {
                Ok(db) if db.is_finite() => Ok(Command::HeadphoneLevel(db.clamp(MONITOR_MIN_DB, MONITOR_MAX_DB))),
                _ => Err(format!("'headphone-level' takes a number of decibels, not '{rest}'")),
            },
            "preset" => Ok(Command::Preset(name()?)),
            "test" => match word.as_str() {
                "record" => Ok(Command::VoiceTest(TestStep::Record)),
                "play" => Ok(Command::VoiceTest(TestStep::Play)),
                "stop" => Ok(Command::VoiceTest(TestStep::Stop)),
                "next" | "" => Ok(Command::VoiceTest(TestStep::Next)),
                _ => Err(format!("'test' takes record, play, stop or next, not '{rest}'")),
            },
            "sound" => Ok(Command::Sound(name()?)),
            "stop-sounds" => Ok(Command::StopSounds),
            "" => Err("no command given".to_string()),
            _ => Err(format!("unknown command '{verb}'")),
        }
    }

    /// A short name for a list in the window.
    pub fn label(&self) -> String {
        match self {
            Command::Mute(_) => "Mute".into(),
            Command::Bypass(_) => "Global bypass".into(),
            Command::Mode(None) => "Next microphone mode".into(),
            Command::Mode(Some(m)) => format!("Mode: {}", m.label()),
            Command::Ptt(_) => "Push-to-talk (hold)".into(),
            Command::Headphones(_) => "Headphones on/off".into(),
            Command::HeadphoneLevel(_) => "Headphone level".into(),
            Command::Preset(name) => format!("Preset: {name}"),
            Command::VoiceTest(_) => "Test my voice".into(),
            Command::Sound(name) => format!("Sound: {name}"),
            Command::StopSounds => "Stop all sounds".into(),
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Command::Mute(s) => write!(f, "mute {}", s.word()),
            Command::Bypass(s) => write!(f, "bypass {}", s.word()),
            Command::Headphones(s) => write!(f, "headphones {}", s.word()),
            Command::Mode(mode) => f.write_str(match mode {
                Some(MuteMode::Vad) => "mode vad",
                Some(MuteMode::PushToTalk) => "mode ptt",
                Some(MuteMode::Toggle) => "mode toggle",
                Some(MuteMode::AlwaysOpen) => "mode open",
                None => "mode next",
            }),
            Command::Ptt(true) => f.write_str("ptt down"),
            Command::Ptt(false) => f.write_str("ptt up"),
            Command::HeadphoneLevel(db) => write!(f, "headphone-level {db}"),
            Command::Preset(name) => write!(f, "preset {name}"),
            Command::VoiceTest(step) => f.write_str(match step {
                TestStep::Record => "test record",
                TestStep::Play => "test play",
                TestStep::Stop => "test stop",
                TestStep::Next => "test next",
            }),
            Command::Sound(name) => write!(f, "sound {name}"),
            Command::StopSounds => f.write_str("stop-sounds"),
        }
    }
}

/// The MIDI message that fires a binding. The channel is not looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiTrigger {
    /// A key or a pad, by note number.
    Note(u8),
    /// A knob, a fader or a button that sends a control change.
    Control(u8),
}

impl fmt::Display for MidiTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiTrigger::Note(n) => write!(f, "Note {n}"),
            MidiTrigger::Control(c) => write!(f, "CC {c}"),
        }
    }
}

/// One MIDI binding in the config file. The command is kept as text so that
/// a file from a newer version with a command this version does not know
/// still loads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiBinding {
    pub trigger: MidiTrigger,
    pub command: String,
}

/// A MIDI message that Formant can act on: the trigger and its value (the
/// velocity of a note, 0 for a note off, or the value of a control).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    pub trigger: MidiTrigger,
    pub value: u8,
}

impl MidiEvent {
    /// Read a raw MIDI message. System messages and the other channel
    /// messages give `None`.
    pub fn from_bytes(msg: &[u8]) -> Option<Self> {
        let (&status, data) = msg.split_first()?;
        let (&a, &b) = (data.first()?, data.get(1)?);
        if a > 127 || b > 127 {
            return None;
        }
        match status & 0xF0 {
            0x90 => Some(Self { trigger: MidiTrigger::Note(a), value: b }),
            0x80 => Some(Self { trigger: MidiTrigger::Note(a), value: 0 }),
            0xB0 => Some(Self { trigger: MidiTrigger::Control(a), value: b }),
            _ => None,
        }
    }
}

/// What a bound command does for one MIDI event.
///
/// `was_down` is true if the last event of this trigger was a press. A note
/// with a velocity, or a control at 64 or more, is a press. Most commands fire
/// one time on a press. Push-to-talk follows the press and the release. The
/// headphone level follows the full range of a control.
pub fn midi_action(bound: &Command, event: MidiEvent, was_down: bool) -> Option<Command> {
    let down = match event.trigger {
        MidiTrigger::Note(_) => event.value > 0,
        MidiTrigger::Control(_) => event.value >= 64,
    };
    match bound {
        Command::Ptt(_) => (down != was_down).then_some(Command::Ptt(down)),
        Command::HeadphoneLevel(_) if matches!(event.trigger, MidiTrigger::Control(_)) => {
            let t = event.value as f32 / 127.0;
            Some(Command::HeadphoneLevel(MONITOR_MIN_DB + t * (MONITOR_MAX_DB - MONITOR_MIN_DB)))
        }
        other => (down && !was_down).then(|| other.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_reads_back_from_its_own_text() {
        let all = [
            Command::Mute(Switch::Toggle),
            Command::Mute(Switch::On),
            Command::Bypass(Switch::Off),
            Command::Headphones(Switch::Toggle),
            Command::Mode(None),
            Command::Mode(Some(MuteMode::PushToTalk)),
            Command::Mode(Some(MuteMode::AlwaysOpen)),
            Command::Ptt(true),
            Command::Ptt(false),
            Command::HeadphoneLevel(-6.5),
            Command::Preset("Deep Radio Voice".into()),
            Command::VoiceTest(TestStep::Next),
            Command::VoiceTest(TestStep::Record),
            Command::Sound("Air horn".into()),
            Command::StopSounds,
        ];
        for cmd in all {
            assert_eq!(Command::parse(&cmd.to_string()), Ok(cmd.clone()), "{cmd}");
        }
    }

    #[test]
    fn text_is_read_with_spare_spaces_and_any_case_but_names_keep_theirs() {
        assert_eq!(Command::parse("  MUTE   Toggle "), Ok(Command::Mute(Switch::Toggle)));
        assert_eq!(Command::parse("mute"), Ok(Command::Mute(Switch::Toggle)));
        assert_eq!(Command::parse("Preset  My Voice"), Ok(Command::Preset("My Voice".into())));
    }

    #[test]
    fn a_wrong_command_gives_a_sentence() {
        for bad in ["", "fly", "mute maybe", "mode loud", "ptt", "headphone-level loud", "preset", "sound "] {
            assert!(Command::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Command::parse("headphone-level 99"), Ok(Command::HeadphoneLevel(MONITOR_MAX_DB)));
    }

    #[test]
    fn midi_bytes_become_events() {
        let note = MidiTrigger::Note(60);
        assert_eq!(MidiEvent::from_bytes(&[0x93, 60, 100]), Some(MidiEvent { trigger: note, value: 100 }));
        assert_eq!(MidiEvent::from_bytes(&[0x83, 60, 64]), Some(MidiEvent { trigger: note, value: 0 }));
        assert_eq!(
            MidiEvent::from_bytes(&[0xB0, 7, 127]),
            Some(MidiEvent { trigger: MidiTrigger::Control(7), value: 127 })
        );
        assert_eq!(MidiEvent::from_bytes(&[0xF8]), None);
        assert_eq!(MidiEvent::from_bytes(&[0xE0, 0, 64]), None);
        assert_eq!(MidiEvent::from_bytes(&[0x90, 60]), None);
    }

    #[test]
    fn a_button_fires_one_time_for_each_press() {
        let bound = Command::Mute(Switch::Toggle);
        let press = MidiEvent { trigger: MidiTrigger::Note(60), value: 90 };
        let release = MidiEvent { trigger: MidiTrigger::Note(60), value: 0 };
        assert_eq!(midi_action(&bound, press, false), Some(bound.clone()));
        assert_eq!(midi_action(&bound, press, true), None);
        assert_eq!(midi_action(&bound, release, true), None);
    }

    #[test]
    fn push_to_talk_follows_the_key() {
        let bound = Command::Ptt(true);
        let press = MidiEvent { trigger: MidiTrigger::Control(64), value: 127 };
        let release = MidiEvent { trigger: MidiTrigger::Control(64), value: 0 };
        assert_eq!(midi_action(&bound, press, false), Some(Command::Ptt(true)));
        assert_eq!(midi_action(&bound, release, true), Some(Command::Ptt(false)));
        assert_eq!(midi_action(&bound, release, false), None);
    }

    #[test]
    fn a_knob_sets_the_headphone_level_across_its_range() {
        let bound = Command::HeadphoneLevel(0.0);
        let at = |value| midi_action(&bound, MidiEvent { trigger: MidiTrigger::Control(7), value }, false);
        assert_eq!(at(0), Some(Command::HeadphoneLevel(MONITOR_MIN_DB)));
        assert_eq!(at(127), Some(Command::HeadphoneLevel(MONITOR_MAX_DB)));
    }
}
