//! The scan cache: the audio classes of each plugin binary that had to be
//! loaded to read them, keyed by the binary's path, size and change time.
//!
//! The file is plain text, one line for each class, fields separated by tabs:
//! `path, size, changed, class id, name, vendor, categories`. A binary with no
//! audio class has one line with an empty class id, so it is not loaded again
//! either. A line that does not parse is skipped.

use std::collections::HashMap;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq)]
pub struct CachedClass {
    pub cid_hex: String,
    pub name: String,
    pub vendor: String,
    pub categories: Vec<String>,
}

/// Size in bytes and change time in seconds of a binary.
type Stamp = (u64, u64);

#[derive(Default)]
pub struct Cache {
    /// What the file held.
    old: HashMap<String, (Stamp, Vec<CachedClass>)>,
    /// What this scan saw. Only this is written, so binaries that are gone
    /// leave the cache.
    seen: HashMap<String, (Stamp, Vec<CachedClass>)>,
}

fn stamp(binary: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(binary).ok()?;
    let changed = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((meta.len(), changed))
}

/// Tabs and line ends would break the file format.
fn clean(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

impl Cache {
    pub fn read(file: &Path) -> Cache {
        let mut cache = Cache::default();
        let Ok(text) = std::fs::read_to_string(file) else {
            return cache;
        };
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let [path, size, changed, cid, name, vendor, categories] = fields[..] else {
                continue;
            };
            let (Ok(size), Ok(changed)) = (size.parse::<u64>(), changed.parse::<u64>()) else {
                continue;
            };
            let entry = cache.old.entry(path.to_string()).or_insert(((size, changed), Vec::new()));
            if !cid.is_empty() {
                entry.1.push(CachedClass {
                    cid_hex: cid.to_string(),
                    name: name.to_string(),
                    vendor: vendor.to_string(),
                    categories: categories.split('|').filter(|c| !c.is_empty()).map(str::to_string).collect(),
                });
            }
        }
        cache
    }

    /// The cached classes of `binary`, if it has not changed since.
    pub fn get(&mut self, binary: &Path) -> Option<Vec<CachedClass>> {
        let key = binary.to_string_lossy().into_owned();
        let (old_stamp, classes) = self.old.get(&key)?;
        if Some(*old_stamp) != stamp(binary) {
            return None;
        }
        let classes = classes.clone();
        self.seen.insert(key, (*old_stamp, classes.clone()));
        Some(classes)
    }

    pub fn put(&mut self, binary: &Path, classes: Vec<CachedClass>) {
        if let Some(stamp) = stamp(binary) {
            self.seen.insert(binary.to_string_lossy().into_owned(), (stamp, classes));
        }
    }

    /// Write what this scan saw. A failure is not an error: the next scan is
    /// slow again, and nothing else is lost.
    pub fn write(&self, file: &Path) {
        let mut paths: Vec<&String> = self.seen.keys().collect();
        paths.sort();
        let mut text = String::new();
        for path in paths {
            let ((size, changed), classes) = &self.seen[path];
            let head = format!("{}\t{size}\t{changed}", clean(path));
            if classes.is_empty() {
                text.push_str(&format!("{head}\t\t\t\t\n"));
            }
            for c in classes {
                let categories: Vec<String> = c.categories.iter().map(|c| clean(c).replace('|', " ")).collect();
                text.push_str(&format!("{head}\t{}\t{}\t{}\t{}\n", clean(&c.cid_hex), clean(&c.name), clean(&c.vendor), categories.join("|")));
            }
        }
        let _ = std::fs::write(file, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_come_back_until_the_binary_changes() {
        let dir = std::env::temp_dir().join(format!("formant-vst3-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("Plug.vst3");
        let empty = dir.join("Empty.vst3");
        let file = dir.join("cache.tsv");
        std::fs::write(&binary, b"one").unwrap();
        std::fs::write(&empty, b"x").unwrap();

        let class = CachedClass {
            cid_hex: "AA".into(),
            name: "A\tname".into(),
            vendor: "V".into(),
            categories: vec!["Fx".into(), "Reverb".into()],
        };
        let mut cache = Cache::default();
        assert_eq!(cache.get(&binary), None);
        cache.put(&binary, vec![class.clone()]);
        cache.put(&empty, Vec::new());
        cache.write(&file);

        // A tab in a name is stored as a space.
        let stored = CachedClass { name: "A name".into(), ..class };
        let mut cache = Cache::read(&file);
        assert_eq!(cache.get(&binary), Some(vec![stored]));
        assert_eq!(cache.get(&empty), Some(Vec::new()));

        // A different size is a different binary.
        std::fs::write(&binary, b"changed").unwrap();
        let mut cache = Cache::read(&file);
        assert_eq!(cache.get(&binary), None);

        // A binary that the scan did not see leaves the file.
        cache.write(&file);
        assert!(Cache::read(&file).old.is_empty());

        // A damaged file gives an empty cache.
        std::fs::write(&file, "not\ta cache\n\n\t\t\t").unwrap();
        assert!(Cache::read(&file).old.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
