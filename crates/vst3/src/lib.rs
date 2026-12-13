//! `formant-vst3` - VST3 plugin discovery (and, later, hosting).
//!
//! Discovery reads the `moduleinfo.json` that VST3 SDK 3.7+ bundles ship in
//! `Contents/Resources/`. That metadata gives us the plugin name, vendor, class
//! id, and sub-categories **without loading the DLL or touching Steinberg's COM
//! interfaces** - so this module is pure, safe Rust with no licensing footprint.
//!
//! Actual audio hosting (loading the module, the COM factory, `IAudioProcessor`)
//! is a separate, heavier step that lives behind a feature/module once the
//! binding approach is settled.

use std::path::{Path, PathBuf};

use serde::Deserialize;

mod cache;
mod component_handler;
mod connection;
pub mod editor;
mod host_context;
pub mod host;
mod loader;
mod message;
mod module;
mod param_changes;
mod stream;

// The native window that holds a plugin editor: a Win32 HWND on Windows, an
// X11 window (X server or XWayland) elsewhere.
#[cfg(windows)]
#[path = "window_win32.rs"]
mod window;
#[cfg(unix)]
#[path = "window_x11.rs"]
mod window;

pub use editor::{pump, PluginEditor};
pub use host::{Layout, ParamDesc, PluginInstance, Transport, DEFAULT_TEMPO_BPM, TEMPO_RANGE_BPM};
pub use stream::{from_hex, to_hex, PluginState, MAX_STATE_BYTES};

/// A factory class as read from a loaded module.
pub struct RawClass {
    pub category: String,
    pub name: String,
    pub cid_hex: String,
    pub sub_categories: Vec<String>,
    pub vendor: String,
}

/// Enumerate a module's classes by loading it (COM factory).
fn load_classes(binary: &Path) -> Vec<RawClass> {
    loader::load_classes(binary)
}

/// A discovered VST3 plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub vendor: String,
    /// The `.vst3` bundle directory.
    pub bundle: PathBuf,
    /// The actual binary inside the bundle (`Contents/x86_64-win/...` on
    /// Windows, `Contents/x86_64-linux/...` on Linux).
    pub binary: PathBuf,
    /// Class id of the audio-module class (32 hex chars), for instantiation.
    pub cid_hex: String,
    /// VST3 sub-categories, e.g. `["Fx", "Dynamics"]`.
    pub categories: Vec<String>,
    /// True for synths/instruments (vs effects).
    pub is_instrument: bool,
}

impl Plugin {
    /// Whether this is an effect (the kind that makes sense as a chain node).
    pub fn is_effect(&self) -> bool {
        !self.is_instrument
    }
}

// --- moduleinfo.json (JSON5) ------------------------------------------------

#[derive(Deserialize)]
struct ModuleInfo {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Factory Info")]
    factory: Option<FactoryInfo>,
    #[serde(rename = "Classes")]
    classes: Vec<ClassInfo>,
}

#[derive(Deserialize)]
struct FactoryInfo {
    #[serde(rename = "Vendor", default)]
    vendor: String,
}

#[derive(Deserialize)]
struct ClassInfo {
    #[serde(rename = "CID")]
    cid: String,
    #[serde(rename = "Category")]
    category: String,
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Sub Categories", default)]
    sub_categories: Vec<String>,
}

/// Standard Windows VST3 search directories.
#[cfg(windows)]
pub fn standard_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(common) = std::env::var_os("CommonProgramFiles") {
        dirs.push(PathBuf::from(common).join("VST3"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Programs").join("Common").join("VST3"));
    }
    dirs
}

/// Standard Linux VST3 search directories: the three from the VST3 spec, each
/// directory in `$VST3_PATH` (colon separated), and the NixOS profile folders
/// (packages are not installed into /usr there).
#[cfg(unix)]
pub fn standard_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute());
    let mut dirs = Vec::new();
    if let Some(home) = &home {
        dirs.push(home.join(".vst3"));
    }
    dirs.push(PathBuf::from("/usr/lib/vst3"));
    dirs.push(PathBuf::from("/usr/local/lib/vst3"));
    if let Some(list) = std::env::var_os("VST3_PATH") {
        // Relative entries would depend on the working directory, which makes
        // the trust check in `trusted_binary` meaningless, so skip them.
        dirs.extend(std::env::split_paths(&list).filter(|p| p.is_absolute()));
    }
    if let Some(home) = &home {
        dirs.push(home.join(".nix-profile").join("lib").join("vst3"));
    }
    if let Some(user) = std::env::var_os("USER").filter(|u| !u.is_empty()) {
        // A user name with a slash would escape the profiles folder.
        if !user.to_string_lossy().contains('/') {
            dirs.push(PathBuf::from("/etc/profiles/per-user").join(user).join("lib").join("vst3"));
        }
    }
    dirs.push(PathBuf::from("/run/current-system/sw/lib/vst3"));
    let mut seen = Vec::new();
    dirs.retain(|d| {
        let new = !seen.contains(d);
        seen.push(d.clone());
        new
    });
    dirs
}

/// The bundle sub-folder that holds the binary for this platform.
#[cfg(windows)]
const ARCH_DIR: &str = "x86_64-win";
#[cfg(all(unix, target_arch = "aarch64"))]
const ARCH_DIR: &str = "aarch64-linux";
#[cfg(all(unix, not(target_arch = "aarch64")))]
const ARCH_DIR: &str = "x86_64-linux";

/// Whether `path` has a plugin-binary file extension for this platform.
/// Windows bundles may hold the module as `.vst3` or `.dll` (see
/// `find_binary`); Linux bundles hold a `.so`.
fn is_binary_ext(path: &Path) -> bool {
    path.extension().is_some_and(|x| {
        if cfg!(windows) {
            x.eq_ignore_ascii_case("vst3") || x.eq_ignore_ascii_case("dll")
        } else {
            x == "so"
        }
    })
}

/// Check that `binary` is a plugin module inside one of [`standard_dirs`] and
/// return its canonical path.
///
/// Presets name plugin binaries by path, and presets are shared files. Without
/// this check a preset could make Formant load (and run the initialisers of)
/// any library, including one on a remote share.
///
/// On Linux a binary is accepted when its real (symlink-resolved) path is under
/// a real scan root, or when the path as given is under a scan root, has no
/// `..` component and has the bundle shape `X.vst3/Contents/<arch>/Y.so`. The
/// second rule exists for NixOS: `~/.nix-profile/lib/vst3/X.vst3` and the other
/// profile folders are symlinks into `/nix/store`, so the real path is never
/// under the real scan root. Following those links is safe because only the
/// owner of the scan folder (or root, for the system profile) can place them;
/// a preset can only name a path, not create a link. `/nix/store` as a whole is
/// NOT trusted, because it holds every library on the system.
pub fn trusted_binary(binary: &Path) -> anyhow::Result<PathBuf> {
    check_binary(binary, &standard_dirs())
}

fn check_binary(binary: &Path, dirs: &[PathBuf]) -> anyhow::Result<PathBuf> {
    check_path_shape(binary)?;
    if !is_binary_ext(binary) {
        anyhow::bail!("not a plugin binary: {}", binary.display());
    }
    let real = binary
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("plugin not found: {} ({e})", binary.display()))?;
    let roots: Vec<PathBuf> = dirs.iter().filter_map(|d| d.canonicalize().ok()).collect();
    let inside_real = roots.iter().any(|d| real.starts_with(d));
    if !inside_real && !inside_via_links(binary, dirs, &roots) {
        anyhow::bail!("plugin is outside the VST3 folders: {}", binary.display());
    }
    Ok(real)
}

/// Refuse UNC and device paths before touching the filesystem: resolving a
/// path on a remote share already sends credentials to that host.
#[cfg(windows)]
fn check_path_shape(binary: &Path) -> anyhow::Result<()> {
    use std::path::{Component, Prefix};
    match binary.components().next() {
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => Ok(()),
        _ => anyhow::bail!("plugin path is not on a local drive: {}", binary.display()),
    }
}

/// Relative paths depend on the working directory; refuse them.
#[cfg(unix)]
fn check_path_shape(binary: &Path) -> anyhow::Result<()> {
    if !binary.is_absolute() {
        anyhow::bail!("plugin path is not absolute: {}", binary.display());
    }
    Ok(())
}

/// Windows keeps the strict rule: only the real path counts.
#[cfg(windows)]
fn inside_via_links(_binary: &Path, _dirs: &[PathBuf], _roots: &[PathBuf]) -> bool {
    false
}

/// The path as given (symlinks not resolved) is a bundle binary under a scan
/// root. See [`trusted_binary`] for why this is safe.
#[cfg(unix)]
fn inside_via_links(binary: &Path, dirs: &[PathBuf], roots: &[PathBuf]) -> bool {
    use std::path::Component;
    // `..` after a symlink resolves against the link target, not lexically,
    // so a lexical prefix check means nothing once `..` is present.
    if binary.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let under_root = dirs.iter().chain(roots).any(|d| binary.starts_with(d));
    // X.vst3/Contents/<arch>/Y.so
    let mut up = binary.ancestors().skip(1);
    let arch = up.next().and_then(Path::file_name);
    let contents = up.next().and_then(Path::file_name);
    let bundle = up.next();
    under_root
        && arch.is_some_and(|a| a == ARCH_DIR)
        && contents.is_some_and(|c| c == "Contents")
        && bundle.is_some_and(|b| b.extension().is_some_and(|x| x == "vst3"))
}

/// Scan the standard directories for installed VST3 plugins.
pub fn scan() -> Vec<Plugin> {
    scan_cached(None)
}

/// Scan, with a cache file for the slow part.
///
/// A plugin with no `moduleinfo.json` must be loaded to read its classes, and
/// a large plugin takes seconds to load. The cache keeps the classes of each
/// such binary with its size and change time, so a binary is loaded again only
/// after it changes. The cache holds names and class ids only; a binary is
/// still checked by [`trusted_binary`] before Formant loads it into a chain.
pub fn scan_cached(cache_file: Option<&Path>) -> Vec<Plugin> {
    let mut cache = cache_file.map(cache::Cache::read).unwrap_or_default();
    let mut out = Vec::new();
    for dir in standard_dirs() {
        scan_dir(&dir, 1, &mut cache, &mut out);
    }
    if let Some(file) = cache_file {
        cache.write(file);
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    // Two scan roots can reach the same binary (on NixOS the user and system
    // profiles both link into /nix/store), so compare real paths too.
    out.dedup_by(|a, b| a.cid_hex == b.cid_hex && (a.binary == b.binary || same_file(&a.binary, &b.binary)));
    out
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Recurse `depth` levels into non-bundle subdirectories (e.g. a vendor folder
/// like `MuseFX/` holding many `.vst3` bundles).
fn scan_dir(dir: &Path, depth: u32, cache: &mut cache::Cache, out: &mut Vec<Plugin>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_vst3 = path.extension().is_some_and(|x| x == "vst3");
        if path.is_dir() {
            if is_vst3 {
                out.extend(parse_bundle(&path, cache));
            } else if depth > 0 {
                scan_dir(&path, depth - 1, cache, out);
            }
        } else if is_vst3 && cfg!(windows) {
            // Single-file plugin (the older non-bundle form, Windows only).
            out.extend(load_plugins(&path, &path, cache));
        }
    }
}

/// The plugins of a bundle: prefer the cheap `moduleinfo.json`, else load the
/// binary. One bundle can hold many plugins (LSP ships all of its plugins in
/// one), so each audio class is its own entry.
fn parse_bundle(bundle: &Path, cache: &mut cache::Cache) -> Vec<Plugin> {
    let Some(binary) = find_binary(bundle) else {
        return Vec::new();
    };
    let info_path = bundle.join("Contents").join("Resources").join("moduleinfo.json");
    if let Ok(text) = std::fs::read_to_string(&info_path) {
        if let Ok(info) = json5::from_str::<ModuleInfo>(&text) {
            let vendor = info.factory.map(|f| f.vendor).unwrap_or_default();
            let plugins: Vec<Plugin> = info
                .classes
                .iter()
                .filter(|c| c.category == AUDIO_CLASS)
                .map(|c| Plugin {
                    // Older files give the classes no name of their own.
                    name: if c.name.is_empty() { info.name.clone() } else { c.name.clone() },
                    vendor: vendor.clone(),
                    bundle: bundle.to_path_buf(),
                    binary: binary.clone(),
                    cid_hex: c.cid.clone(),
                    categories: c.sub_categories.clone(),
                    is_instrument: is_instrument(&c.sub_categories),
                })
                .collect();
            if !plugins.is_empty() {
                return plugins;
            }
        }
    }
    // No usable metadata - fall back to loading the module.
    load_plugins(&binary, bundle, cache)
}

/// Discover plugins by loading the module and reading the factory's audio
/// classes.
fn load_plugins(binary: &Path, bundle: &Path, cache: &mut cache::Cache) -> Vec<Plugin> {
    let classes = match cache.get(binary) {
        Some(classes) => classes,
        None => {
            let classes: Vec<cache::CachedClass> = load_classes(binary)
                .into_iter()
                .filter(|c| c.category == AUDIO_CLASS)
                .map(|c| cache::CachedClass { cid_hex: c.cid_hex, name: c.name, vendor: c.vendor, categories: c.sub_categories })
                .collect();
            cache.put(binary, classes.clone());
            classes
        }
    };
    classes
        .into_iter()
        .map(|c| Plugin {
            is_instrument: is_instrument(&c.categories),
            name: c.name,
            vendor: c.vendor,
            bundle: bundle.to_path_buf(),
            binary: binary.to_path_buf(),
            cid_hex: c.cid_hex,
            categories: c.categories,
        })
        .collect()
}

const AUDIO_CLASS: &str = "Audio Module Class";

fn is_instrument(sub_categories: &[String]) -> bool {
    sub_categories
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Instrument") || s.eq_ignore_ascii_case("Synth"))
}

/// Whether the 16 raw bytes of a class id are the id that `hex` names.
///
/// A class id has two text forms. The plain form is the bytes in order. The
/// COM form, which `moduleinfo.json` uses on Windows, has the first three
/// groups byte-swapped. Both are accepted, on each platform.
pub(crate) fn cid_matches(raw: &[u8; 16], hex: &str) -> bool {
    let Some(want) = from_hex(hex.trim()).filter(|b| b.len() == 16) else {
        return false;
    };
    const COM: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    want[..] == raw[..] || COM.iter().zip(&want).all(|(&i, &b)| raw[i] == b)
}

fn find_binary(bundle: &Path) -> Option<PathBuf> {
    let arch = bundle.join("Contents").join(ARCH_DIR);
    std::fs::read_dir(arch)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| is_binary_ext(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_id_matches_in_plain_and_com_form() {
        let raw: [u8; 16] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10];
        assert!(cid_matches(&raw, "0102030405060708090A0B0C0D0E0F10"));
        assert!(cid_matches(&raw, "0102030405060708090a0b0c0d0e0f10"));
        assert!(cid_matches(&raw, "0403020106050807090A0B0C0D0E0F10"));
        assert!(!cid_matches(&raw, "FF02030405060708090A0B0C0D0E0F10"));
        assert!(!cid_matches(&raw, ""));
        assert!(!cid_matches(&raw, "0102"));
        assert!(!cid_matches(&raw, "not hex"));
    }

    /// A bundle with two effects and one instrument gives three entries, each
    /// with its own name and class id.
    #[test]
    fn each_audio_class_of_a_bundle_is_a_plugin() {
        let root = temp_dir("multi");
        let bundle = root.join("Many.vst3");
        let arch = bundle.join("Contents").join(ARCH_DIR);
        std::fs::create_dir_all(&arch).unwrap();
        std::fs::write(arch.join(BIN), b"").unwrap();
        let res = bundle.join("Contents").join("Resources");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::write(
            res.join("moduleinfo.json"),
            r#"{
              "Name": "Many",
              "Factory Info": { "Vendor": "V" },
              "Classes": [
                { "CID": "AA000000000000000000000000000001", "Category": "Audio Module Class", "Name": "Flanger", "Sub Categories": ["Fx"] },
                { "CID": "AA000000000000000000000000000002", "Category": "Component Controller Class", "Name": "Flanger UI" },
                { "CID": "AA000000000000000000000000000003", "Category": "Audio Module Class", "Name": "Chorus", "Sub Categories": ["Fx"] },
                { "CID": "AA000000000000000000000000000004", "Category": "Audio Module Class", "Sub Categories": ["Instrument"] },
              ],
            }"#,
        )
        .unwrap();
        let plugins = parse_bundle(&bundle, &mut cache::Cache::default());
        let names: Vec<&str> = plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Flanger", "Chorus", "Many"]);
        assert_eq!(plugins[1].cid_hex, "AA000000000000000000000000000003");
        assert!(plugins[0].is_effect() && plugins[1].is_effect() && !plugins[2].is_effect());
        assert!(plugins.iter().all(|p| p.vendor == "V"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// File names with this platform's plugin-binary extension.
    const BIN: &str = if cfg!(windows) { "Good.vst3" } else { "Good.so" };
    const EVIL: &str = if cfg!(windows) { "Evil.vst3" } else { "Evil.so" };

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("formant-vst3-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn binaries_inside_the_vst3_folders_are_trusted() {
        let root = temp_dir("inside");
        let bin = root.join("Vendor").join(BIN);
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, b"").unwrap();
        assert!(check_binary(&bin, std::slice::from_ref(&root)).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn preset_supplied_paths_outside_the_folders_are_refused() {
        let root = temp_dir("root");
        let elsewhere = temp_dir("elsewhere");
        let dirs = [root.clone()];
        // A real file, right extension, wrong folder.
        let stray = elsewhere.join(EVIL);
        std::fs::write(&stray, b"").unwrap();
        assert!(check_binary(&stray, &dirs).is_err());
        // Escaping the folder with `..` resolves outside it.
        let dotdot = root.join("..").join(elsewhere.file_name().unwrap()).join(EVIL);
        assert!(check_binary(&dotdot, &dirs).is_err());
        #[cfg(windows)]
        {
            // A system DLL: wrong folder.
            assert!(check_binary(Path::new(r"C:\Windows\System32\version.dll"), &dirs).is_err());
            // Remote shares and device paths are refused before any file access.
            assert!(check_binary(Path::new(r"\\attacker\share\x.vst3"), &dirs).is_err());
            assert!(check_binary(Path::new(r"\\?\UNC\attacker\share\x.vst3"), &dirs).is_err());
            assert!(check_binary(Path::new(r"\\.\pipe\x.vst3"), &dirs).is_err());
        }
        #[cfg(unix)]
        {
            // A system library: wrong folder.
            assert!(check_binary(Path::new("/usr/lib/libc.so"), &dirs).is_err());
        }
        // Relative paths are refused.
        assert!(check_binary(Path::new(BIN), &dirs).is_err());
        // Wrong extension inside the folder.
        let txt = root.join("notes.txt");
        std::fs::write(&txt, b"").unwrap();
        assert!(check_binary(&txt, &dirs).is_err());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(elsewhere);
    }

    /// NixOS layout: the scan root holds a symlink to a bundle elsewhere (the
    /// Nix store). The bundle binary is accepted through the link; other files
    /// reached through a link, and `..` tricks, are not.
    #[cfg(unix)]
    #[test]
    fn symlinked_bundles_are_trusted_only_in_bundle_shape() {
        use std::os::unix::fs::symlink;
        let root = temp_dir("nixroot");
        let store = temp_dir("nixstore");
        let arch = store.join("X.vst3").join("Contents").join(ARCH_DIR);
        std::fs::create_dir_all(&arch).unwrap();
        std::fs::write(arch.join("X.so"), b"").unwrap();
        std::fs::write(store.join("libother.so"), b"").unwrap();
        symlink(store.join("X.vst3"), root.join("X.vst3")).unwrap();
        symlink(&store, root.join("lib")).unwrap();
        let dirs = [root.clone()];

        let good = root.join("X.vst3").join("Contents").join(ARCH_DIR).join("X.so");
        assert_eq!(check_binary(&good, &dirs).unwrap(), arch.join("X.so").canonicalize().unwrap());
        // Any library reached through a link that is not a bundle binary.
        assert!(check_binary(&root.join("lib").join("libother.so"), &dirs).is_err());
        // `..` after a link resolves against the link target.
        let dotdot = root.join("X.vst3").join("..").join("libother.so");
        assert!(check_binary(&dotdot, &dirs).is_err());
        // The store itself is not a scan root.
        assert!(check_binary(&arch.join("X.so"), &dirs).is_err());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(store);
    }
}