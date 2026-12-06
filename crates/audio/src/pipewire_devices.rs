//! PipeWire endpoint enumeration (Linux).
//!
//! Each call makes a short-lived PipeWire connection, reads the registry, and
//! closes it again. That is cheap (a few milliseconds) and the UI only asks when
//! the user opens Setup, so there is no long-lived watcher to keep in sync.
//!
//! A device id is the PipeWire `node.name`, which is stable across restarts.
//! The name shown to the user is the `node.description`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use pipewire as pw;
use pw::metadata::Metadata;
use pw::types::ObjectType;

use crate::devices::{DeviceInfo, Direction};

/// The id of the virtual microphone that Formant makes itself. It is listed as a
/// render device: the user "plays into" it the same way as into a virtual cable
/// on Windows, and other apps then find it in their microphone list.
pub const VIRTUAL_MIC_ID: &str = "formant:virtual-mic";

/// The name of the built-in virtual microphone, as the user and other apps see it.
pub const VIRTUAL_MIC_NAME: &str = "Formant Virtual Microphone";

/// The PipeWire `node.name` of the virtual microphone. Used to keep our own
/// output out of the microphone list (a feedback loop if it was selected).
pub(crate) const VIRTUAL_MIC_NODE: &str = "formant_virtual_mic";

/// How long to wait for the PipeWire server before giving up on a query.
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);

/// One audio node, as seen in the registry.
#[derive(Debug, Clone)]
struct Node {
    name: String,
    description: String,
    is_source: bool,
    is_sink: bool,
}

/// The audio nodes plus the default sink and source names.
#[derive(Debug, Default)]
struct Snapshot {
    nodes: Vec<Node>,
    default_sink: Option<String>,
    default_source: Option<String>,
}

/// Read the audio nodes and the defaults from the PipeWire server.
fn snapshot() -> Result<Snapshot> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None).context("PipeWire main loop")?;
    let context = pw::context::ContextRc::new(&mainloop, None).context("PipeWire context")?;
    let core = context
        .connect_rc(None)
        .context("cannot connect to PipeWire (is the pipewire service running?)")?;
    let registry = core.get_registry_rc().context("PipeWire registry")?;

    let snap = Rc::new(RefCell::new(Snapshot::default()));
    // Metadata proxies and their listeners must stay alive until the loop ends.
    let keep: Rc<RefCell<Vec<(Metadata, pw::metadata::MetadataListener)>>> =
        Rc::new(RefCell::new(Vec::new()));

    let _registry_listener = registry
        .add_listener_local()
        .global({
            let snap = Rc::clone(&snap);
            let keep = Rc::clone(&keep);
            let registry = registry.clone();
            move |global| {
                let Some(props) = global.props else { return };
                match global.type_ {
                    ObjectType::Node => {
                        let class = props.get("media.class").unwrap_or("");
                        let is_source = matches!(
                            class,
                            "Audio/Source" | "Audio/Source/Virtual" | "Audio/Duplex"
                        );
                        let is_sink = matches!(class, "Audio/Sink" | "Audio/Duplex");
                        if !is_source && !is_sink {
                            return;
                        }
                        let Some(name) = props.get("node.name") else { return };
                        let description = props
                            .get("node.description")
                            .or_else(|| props.get("node.nick"))
                            .unwrap_or(name);
                        snap.borrow_mut().nodes.push(Node {
                            name: name.to_string(),
                            description: description.to_string(),
                            is_source,
                            is_sink,
                        });
                    }
                    ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                        let Ok(metadata) = registry.bind::<Metadata, _>(global) else { return };
                        let listener = metadata
                            .add_listener_local()
                            .property({
                                let snap = Rc::clone(&snap);
                                move |_subject, key, _type, value| {
                                    let name = value.and_then(json_name);
                                    match key {
                                        Some("default.audio.sink") => {
                                            snap.borrow_mut().default_sink = name
                                        }
                                        Some("default.audio.source") => {
                                            snap.borrow_mut().default_source = name
                                        }
                                        _ => {}
                                    }
                                    0
                                }
                            })
                            .register();
                        keep.borrow_mut().push((metadata, listener));
                    }
                    _ => {}
                }
            }
        })
        .register();

    // Two round trips: the first delivers the registry globals (and so binds the
    // metadata object), the second delivers that object's properties.
    let rounds_left = Rc::new(Cell::new(2u32));
    let pending = Rc::new(Cell::new(core.sync(0).context("PipeWire sync")?));
    let finished = Rc::new(Cell::new(false));
    let _core_listener = core
        .add_listener_local()
        .done({
            let core = core.clone();
            let mainloop = mainloop.clone();
            let rounds_left = Rc::clone(&rounds_left);
            let pending = Rc::clone(&pending);
            let finished = Rc::clone(&finished);
            move |id, seq| {
                if id != pw::core::PW_ID_CORE || seq != pending.get() {
                    return;
                }
                let left = rounds_left.get().saturating_sub(1);
                rounds_left.set(left);
                if left > 0 {
                    if let Ok(next) = core.sync(0) {
                        pending.set(next);
                        return;
                    }
                }
                finished.set(true);
                mainloop.quit();
            }
        })
        .register();

    // Do not hang the UI if the server stops answering.
    let timer = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });
    let _ = timer.update_timer(Some(QUERY_TIMEOUT), None);

    mainloop.run();

    if !finished.get() {
        return Err(anyhow!("PipeWire did not answer in time"));
    }
    let result = std::mem::take(&mut *snap.borrow_mut());
    Ok(result)
}

/// Pull the `name` value out of a default-device metadata value, which is a
/// small JSON object such as `{"name":"alsa_output.pci-0000_00_05.0.analog-stereo"}`.
/// Node names do not contain quotes or escapes, so a scan is enough and saves a
/// JSON dependency.
fn json_name(value: &str) -> Option<String> {
    let after_key = value.split("\"name\"").nth(1)?;
    let after_colon = after_key.split_once(':')?.1;
    let start = after_colon.find('"')? + 1;
    let rest = &after_colon[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn to_info(node: &Node, direction: Direction, default: Option<&str>) -> DeviceInfo {
    DeviceInfo {
        id: node.name.clone(),
        name: node.description.clone(),
        direction,
        is_default: default == Some(node.name.as_str()),
    }
}

/// Devices for one direction, from an existing snapshot.
fn devices_from(snap: &Snapshot, direction: Direction) -> Vec<DeviceInfo> {
    match direction {
        Direction::Capture => snap
            .nodes
            .iter()
            .filter(|n| n.is_source && n.name != VIRTUAL_MIC_NODE)
            .map(|n| to_info(n, direction, snap.default_source.as_deref()))
            .collect(),
        Direction::Render => {
            let mut out: Vec<DeviceInfo> = snap
                .nodes
                .iter()
                .filter(|n| n.is_sink)
                .map(|n| to_info(n, direction, snap.default_sink.as_deref()))
                .collect();
            // The built-in virtual microphone is always available as an output.
            out.push(DeviceInfo {
                id: VIRTUAL_MIC_ID.to_string(),
                name: VIRTUAL_MIC_NAME.to_string(),
                direction,
                is_default: false,
            });
            out
        }
    }
}

/// List all active endpoints in the given direction.
pub fn list(direction: Direction) -> Result<Vec<DeviceInfo>> {
    Ok(devices_from(&snapshot()?, direction))
}

/// List endpoints with a state label. PipeWire only shows nodes that exist, so
/// every entry is "active"; the function is here so the diagnostics are the
/// same on each system.
pub fn list_all_states(direction: Direction) -> Result<Vec<(String, &'static str)>> {
    Ok(list(direction)?.into_iter().map(|d| (d.name, "active")).collect())
}

/// The system default endpoint for a direction.
///
/// If the session manager gives no default (it can take a moment after login),
/// the first real device is used, so a fresh start still has a mic and an output.
pub fn default_info(direction: Direction) -> Result<DeviceInfo> {
    let snap = snapshot()?;
    let devices = devices_from(&snap, direction);
    let real = |d: &&DeviceInfo| d.id != VIRTUAL_MIC_ID;
    devices
        .iter()
        .find(|d| d.is_default)
        .or_else(|| devices.iter().find(real))
        .cloned()
        .ok_or_else(|| match direction {
            Direction::Capture => anyhow!("PipeWire has no audio source"),
            Direction::Render => anyhow!("PipeWire has no audio sink"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_name_from_default_metadata() {
        assert_eq!(
            json_name(r#"{"name":"alsa_output.pci-0000_00_05.0.analog-stereo"}"#).as_deref(),
            Some("alsa_output.pci-0000_00_05.0.analog-stereo")
        );
        assert_eq!(json_name(r#"{ "name" : "x" }"#).as_deref(), Some("x"));
        assert_eq!(json_name("{}"), None);
        assert_eq!(json_name(""), None);
    }

    #[test]
    fn own_virtual_mic_is_not_offered_as_a_microphone() {
        let snap = Snapshot {
            nodes: vec![
                Node { name: "mic".into(), description: "USB Mic".into(), is_source: true, is_sink: false },
                Node {
                    name: VIRTUAL_MIC_NODE.into(),
                    description: VIRTUAL_MIC_NAME.into(),
                    is_source: true,
                    is_sink: false,
                },
                Node { name: "spk".into(), description: "Speakers".into(), is_source: false, is_sink: true },
            ],
            default_sink: Some("spk".into()),
            default_source: Some("mic".into()),
        };
        let mics = devices_from(&snap, Direction::Capture);
        assert_eq!(mics.len(), 1);
        assert_eq!(mics[0].name, "USB Mic");
        assert!(mics[0].is_default);

        let outs = devices_from(&snap, Direction::Render);
        assert_eq!(outs.len(), 2);
        assert!(outs[0].is_default);
        assert_eq!(outs[1].id, VIRTUAL_MIC_ID);
    }
}
