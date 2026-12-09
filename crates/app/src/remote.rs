//! Remote control: the `formant do` command line and MIDI.
//!
//! Both end in a [`Command`] on one channel, which the window reads at the
//! start of each frame.
//!
//! `formant do mute toggle` does not start a second Formant. It sends the
//! command to the Formant that is running and exits. The running Formant
//! listens on a local TCP port (127.0.0.1 only). It writes the port and a
//! random key to `control.port` in its data folder, which only the user can
//! read, and a command without the key is refused.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use formant_core::command::{midi_action, Command, MidiBinding, MidiEvent, MidiTrigger};

/// Longest command line the listener reads.
const MAX_LINE: u64 = 1024;

fn port_file() -> Option<PathBuf> {
    formant_core::paths::data_dir().map(|dir| dir.join("control.port"))
}

/// 128 random bits as text. The standard library seeds each `RandomState`
/// from the system's random source.
fn random_key() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

/// The window's end of the remote control.
pub struct Remote {
    pub commands: Receiver<Command>,
    pub midi: Arc<MidiShared>,
    /// Global hotkeys that run a command, as (virtual-key code, command).
    /// The window fills it from the soundboard.
    pub keys: Arc<Mutex<Vec<(u16, Command)>>>,
    /// While true the hotkeys run nothing: the window is asking for a key.
    pub keys_paused: Arc<AtomicBool>,
}

/// Start the command listener and the MIDI thread.
pub fn start(bindings: Vec<MidiBinding>) -> Remote {
    let (tx, commands) = mpsc::channel();
    if let Err(e) = listen(tx.clone()) {
        crate::logging::line(&format!("remote control: the command listener did not start: {e:#}"));
    }
    let midi = Arc::new(MidiShared { bindings: Mutex::new(bindings), ..Default::default() });
    spawn_midi(Arc::clone(&midi), tx.clone());
    let keys = Arc::new(Mutex::new(Vec::new()));
    let keys_paused = Arc::new(AtomicBool::new(false));
    spawn_keys(Arc::clone(&keys), Arc::clone(&keys_paused), tx);
    Remote { commands, midi, keys, keys_paused }
}

fn listen(tx: Sender<Command>) -> anyhow::Result<()> {
    let file = port_file().ok_or_else(|| anyhow!(formant_core::paths::NO_DATA_DIR))?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let key = random_key();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_private(&file, &format!("{port} {key}\n"))?;

    std::thread::Builder::new().name("formant-remote".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream, &key, &tx);
        }
    })?;
    Ok(())
}

/// Write a file that only the user can read.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // On Windows the data folder is in the user's profile, which other
    // users cannot read.
    options.open(path)?.write_all(text.as_bytes())
}

/// Handle one connection: one line in, one line out.
fn answer(stream: TcpStream, key: &str, tx: &Sender<Command>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    use std::io::Read;
    BufReader::new((&stream).take(MAX_LINE)).read_line(&mut line)?;
    let reply = match line.trim_end().split_once(' ') {
        Some((given, text)) if given == key => match Command::parse(text) {
            Ok(command) => {
                let _ = tx.send(command);
                "ok".to_string()
            }
            Err(e) => format!("error: {e}"),
        },
        _ => "error: wrong key".to_string(),
    };
    writeln!(&stream, "{reply}")
}

/// The `formant do ...` side: send one command to the running Formant.
pub fn send(text: &str) -> anyhow::Result<()> {
    // Find mistakes here, where the user sees the message.
    Command::parse(text).map_err(|e| anyhow!(e))?;
    let file = port_file().ok_or_else(|| anyhow!(formant_core::paths::NO_DATA_DIR))?;
    let contents = std::fs::read_to_string(&file).context("Formant is not running")?;
    let (port, key) = contents.trim().split_once(' ').ok_or_else(|| anyhow!("{} is damaged", file.display()))?;
    let port: u16 = port.parse().with_context(|| format!("{} is damaged", file.display()))?;

    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(2)).context("Formant is not running")?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    writeln!(stream, "{key} {text}")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    match reply.trim() {
        "ok" => Ok(()),
        // The port in the file can belong to some other program after a crash.
        "" | "error: wrong key" => bail!("Formant is not running"),
        other => bail!("{}", other.trim_start_matches("error: ")),
    }
}

/// The commands to run for one reading of the keyboard. A key runs its
/// command one time when it goes down. `was_down` holds the keys that were
/// down at the last reading.
fn key_presses(bindings: &[(u16, Command)], down: &[bool], was_down: &mut Vec<u16>) -> Vec<Command> {
    let mut fired = Vec::new();
    let mut now_down = Vec::new();
    for ((vk, command), is_down) in bindings.iter().zip(down) {
        if *is_down {
            if !was_down.contains(vk) && !now_down.contains(vk) {
                fired.push(command.clone());
            }
            now_down.push(*vk);
        }
    }
    *was_down = now_down;
    fired
}

/// Poll the keyboard for the hotkeys in `keys`.
fn spawn_keys(keys: Arc<Mutex<Vec<(u16, Command)>>>, paused: Arc<AtomicBool>, tx: Sender<Command>) {
    let spawned = std::thread::Builder::new().name("formant-keys".into()).spawn(move || {
        let mut was_down = Vec::new();
        loop {
            let bindings = keys.lock().map(|k| k.clone()).unwrap_or_default();
            if bindings.is_empty() {
                was_down.clear();
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let codes: Vec<u16> = bindings.iter().map(|(vk, _)| *vk).collect();
            let down = formant_audio::hotkeys::keys_down(&codes);
            let fired = key_presses(&bindings, &down, &mut was_down);
            if !paused.load(Ordering::Relaxed) {
                for command in fired {
                    let _ = tx.send(command);
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    });
    if let Err(e) = spawned {
        crate::logging::line(&format!("remote control: the hotkey thread did not start: {e}"));
    }
}

/// MIDI state shared between the window and the MIDI thread.
#[derive(Default)]
pub struct MidiShared {
    /// The bindings in use. The window changes them; the config file holds a copy.
    pub bindings: Mutex<Vec<MidiBinding>>,
    /// Names of the MIDI inputs that are connected.
    pub inputs: Mutex<Vec<String>>,
    /// While true, the next press goes to `learned` and runs no command.
    pub learning: AtomicBool,
    pub learned: Mutex<Option<MidiTrigger>>,
}

impl MidiShared {
    /// One MIDI message from any input.
    fn on_message(&self, msg: &[u8], down: &Mutex<HashMap<MidiTrigger, bool>>, tx: &Sender<Command>) {
        let Some(event) = MidiEvent::from_bytes(msg) else { return };
        let pressed = match event.trigger {
            MidiTrigger::Note(_) => event.value > 0,
            MidiTrigger::Control(_) => event.value >= 64,
        };
        let was_down = down.lock().ok().and_then(|mut d| d.insert(event.trigger, pressed)).unwrap_or(false);

        if self.learning.load(Ordering::Relaxed) {
            // A knob sends many values as it turns; any of them names it.
            if pressed || matches!(event.trigger, MidiTrigger::Control(_)) {
                if let Ok(mut learned) = self.learned.lock() {
                    *learned = Some(event.trigger);
                }
                self.learning.store(false, Ordering::Relaxed);
            }
            return;
        }
        let Ok(bindings) = self.bindings.lock() else { return };
        for binding in bindings.iter().filter(|b| b.trigger == event.trigger) {
            if let Ok(bound) = Command::parse(&binding.command) {
                if let Some(command) = midi_action(&bound, event, was_down) {
                    let _ = tx.send(command);
                }
            }
        }
    }
}

/// Connect to every MIDI input, and look for new ones every two seconds.
fn spawn_midi(shared: Arc<MidiShared>, tx: Sender<Command>) {
    let spawned = std::thread::Builder::new().name("formant-midi".into()).spawn(move || {
        let down = Arc::new(Mutex::new(HashMap::new()));
        let mut open: HashMap<String, midir::MidiInputConnection<()>> = HashMap::new();
        loop {
            let Ok(scan) = midir::MidiInput::new("Formant") else {
                // No MIDI system on this machine at this time.
                std::thread::sleep(Duration::from_secs(10));
                continue;
            };
            let ports = scan.ports();
            let names: Vec<String> = ports.iter().filter_map(|p| scan.port_name(p).ok()).collect();
            open.retain(|name, _| names.contains(name));
            for (port, name) in ports.iter().zip(&names) {
                if open.contains_key(name) {
                    continue;
                }
                let Ok(mut input) = midir::MidiInput::new("Formant") else { continue };
                input.ignore(midir::Ignore::All);
                let (shared, down, tx) = (Arc::clone(&shared), Arc::clone(&down), tx.clone());
                let connection =
                    input.connect(port, "formant-in", move |_, msg, _| shared.on_message(msg, &down, &tx), ());
                if let Ok(connection) = connection {
                    open.insert(name.clone(), connection);
                }
            }
            if let Ok(mut inputs) = shared.inputs.lock() {
                let mut connected: Vec<String> = open.keys().cloned().collect();
                connected.sort();
                *inputs = connected;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        crate::logging::line(&format!("remote control: the MIDI thread did not start: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Send one line to a listener that answers one connection.
    fn exchange(line: &str) -> (String, Option<Command>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel();
        let server = std::thread::spawn(move || answer(listener.accept().unwrap().0, "secret", &tx));
        let mut stream = TcpStream::connect(address).unwrap();
        writeln!(stream, "{line}").unwrap();
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).unwrap();
        server.join().unwrap().unwrap();
        (reply.trim().to_string(), rx.try_recv().ok())
    }

    #[test]
    fn a_command_with_the_key_is_passed_on() {
        let (reply, command) = exchange("secret preset Deep Voice");
        assert_eq!(reply, "ok");
        assert_eq!(command, Some(Command::Preset("Deep Voice".into())));
    }

    #[test]
    fn a_command_without_the_key_is_refused() {
        for line in ["wrong mute toggle", "mute toggle", ""] {
            let (reply, command) = exchange(line);
            assert_eq!(reply, "error: wrong key", "{line:?}");
            assert_eq!(command, None);
        }
    }

    #[test]
    fn a_wrong_command_gets_the_reason_back() {
        let (reply, command) = exchange("secret fly away");
        assert_eq!(reply, "error: unknown command 'fly'");
        assert_eq!(command, None);
    }

    #[test]
    fn a_hotkey_runs_its_command_one_time_for_each_press() {
        let bindings = vec![(0x74, Command::Sound("Horn".into())), (0x75, Command::StopSounds)];
        let mut was_down = Vec::new();
        assert_eq!(key_presses(&bindings, &[true, false], &mut was_down), vec![Command::Sound("Horn".into())]);
        assert_eq!(key_presses(&bindings, &[true, false], &mut was_down), vec![], "held, not pressed again");
        assert_eq!(key_presses(&bindings, &[true, true], &mut was_down), vec![Command::StopSounds]);
        assert_eq!(key_presses(&bindings, &[false, false], &mut was_down), vec![]);
        assert_eq!(key_presses(&bindings, &[true, false], &mut was_down).len(), 1);
    }

    #[test]
    fn midi_runs_bindings_and_learn_takes_the_next_press() {
        let shared = MidiShared {
            bindings: Mutex::new(vec![MidiBinding { trigger: MidiTrigger::Note(36), command: "mute toggle".into() }]),
            ..Default::default()
        };
        let down = Mutex::new(HashMap::new());
        let (tx, rx) = mpsc::channel();
        shared.on_message(&[0x90, 36, 100], &down, &tx);
        shared.on_message(&[0x80, 36, 0], &down, &tx);
        shared.on_message(&[0x90, 40, 100], &down, &tx); // not bound
        assert_eq!(rx.try_iter().count(), 1);

        shared.learning.store(true, Ordering::Relaxed);
        shared.on_message(&[0x90, 36, 100], &down, &tx);
        assert_eq!(*shared.learned.lock().unwrap(), Some(MidiTrigger::Note(36)));
        assert!(!shared.learning.load(Ordering::Relaxed));
        assert_eq!(rx.try_iter().count(), 0, "a press during learn runs no command");
    }
}
