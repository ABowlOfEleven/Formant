//! Last-session persistence - remembers the working graph between launches.

use std::path::PathBuf;

use crate::graph::Graph;

/// `session.ron` in the Formant data folder.
fn session_path() -> Option<PathBuf> {
    crate::paths::data_dir().map(|dir| dir.join("session.ron"))
}

/// Persist the current graph as the session to restore next launch.
pub fn save(graph: &Graph) -> anyhow::Result<()> {
    let path = session_path().ok_or_else(|| anyhow::anyhow!(crate::paths::NO_DATA_DIR))?;
    let text = ron::ser::to_string_pretty(graph, ron::ser::PrettyConfig::default())?;
    crate::persist::write_backup(&path, &text)?;
    Ok(())
}

/// Load the last session's graph, if one was saved and still parses.
pub fn load() -> Option<Graph> {
    let path = session_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    Graph::from_ron(&text).ok()
}
