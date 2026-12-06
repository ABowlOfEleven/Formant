//! Platform integration: single-instance lock, message boxes, opening links,
//! and login autostart. Each function has a Windows body and a Linux body.

/// True if this is the first running instance. On Windows it holds a named
/// mutex for the process lifetime; on Linux, a locked file in the runtime
/// folder. A second launch returns false.
pub fn is_first_instance() -> bool {
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;
        let name = HSTRING::from("Local\\FormantSingleInstance");
        // SAFETY: standard named-mutex creation; we intentionally leak the handle
        // on success so the mutex lives until the process exits.
        unsafe {
            match CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
                Ok(handle) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        let _ = CloseHandle(handle);
                        false
                    } else {
                        true
                    }
                }
                Err(_) => true,
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::sync::OnceLock;
        // The lock belongs to the open file, so the file must stay open until
        // the process ends. The kernel releases it then, also after a crash.
        static LOCK: OnceLock<std::fs::File> = OnceLock::new();

        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(formant_core::paths::data_dir);
        let Some(dir) = dir else { return true };
        let _ = std::fs::create_dir_all(&dir);
        let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("formant.lock"))
        else {
            // Cannot tell. Starting twice is better than not starting.
            return true;
        };
        // SAFETY: flock on a file descriptor we own; LOCK_NB makes it return at
        // once in place of waiting for the other instance.
        let locked = unsafe {
            use std::os::fd::AsRawFd;
            libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0
        };
        if locked {
            let _ = LOCK.set(file);
        }
        locked
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        true
    }
}

/// Whether the window can be hidden and shown again, which "close to tray"
/// needs. Wayland has no call for it, so Formant asks for X11 on Linux (see
/// `main.rs`), and this is false only when it runs as a native Wayland client.
pub fn can_hide_window() -> bool {
    #[cfg(target_os = "linux")]
    {
        !crate::NATIVE_WAYLAND.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Show a simple informational message box.
pub fn notify(title: &str, message: &str) {
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
        let text = HSTRING::from(message);
        let caption = HSTRING::from(title);
        // SAFETY: valid wide strings; no owner window needed for a modal box.
        unsafe {
            MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(caption.as_ptr()), MB_OK | MB_ICONINFORMATION);
        }
    }
    #[cfg(not(windows))]
    {
        // The portal backend has no message box of its own; rfd runs the
        // desktop's dialog tool. With none installed this shows nothing, so
        // the text also goes to stderr.
        eprintln!("{title}: {message}");
        let _ = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(message)
            .set_level(rfd::MessageLevel::Info)
            .show();
    }
}

/// Open a URL (or path) in the user's default handler, e.g. the web browser.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = HSTRING::from("open");
        let target = HSTRING::from(url);
        // SAFETY: ShellExecuteW with a static "open" verb and a valid wide string;
        // the returned instance handle is informational and ignored.
        unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(not(windows))]
    {
        // Only web links are opened here, and `url` never comes from a file the
        // user loaded, so there is nothing for xdg-open to run by mistake.
        let _ = std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// The XDG autostart entry: `~/.config/autostart/formant.desktop`.
#[cfg(target_os = "linux")]
fn autostart_file() -> Option<std::path::PathBuf> {
    // data_dir() is `<config>/formant`; the autostart folder is beside it.
    let config = formant_core::paths::data_dir()?.parent()?.to_path_buf();
    Some(config.join("autostart").join("formant.desktop"))
}

/// The command to put in the autostart entry.
///
/// If `formant` is on the PATH the plain name is used. That matters on NixOS,
/// where the full path of the binary is in the Nix store and changes with each
/// update, so an entry with the full path would go stale.
#[cfg(target_os = "linux")]
fn autostart_command() -> std::io::Result<String> {
    let on_path = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join("formant").is_file()))
        .unwrap_or(false);
    if on_path {
        return Ok("formant".to_string());
    }
    let exe = std::env::current_exe()?;
    // Quote for the desktop-entry Exec key: wrap in double quotes and escape
    // the characters the spec lists.
    let mut quoted = String::from("\"");
    for ch in exe.to_string_lossy().chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    Ok(quoted)
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Formant";

/// Whether "start Formant at login" is currently enabled: an HKCU Run entry on
/// Windows, an XDG autostart file on Linux.
pub fn autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN_KEY)
            .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
            .is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        autostart_file().is_some_and(|f| f.is_file())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Add/remove the login-autostart entry pointing at this program.
pub fn set_autostart(enabled: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
        if enabled {
            let exe = std::env::current_exe()?;
            key.set_value(RUN_VALUE, &format!("\"{}\"", exe.display()))?;
        } else {
            let _ = key.delete_value(RUN_VALUE);
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let file = autostart_file().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, formant_core::paths::NO_DATA_DIR)
        })?;
        if enabled {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let entry = format!(
                "[Desktop Entry]\nType=Application\nName=Formant\nComment=Real-time vocal processor\nExec={}\nIcon=formant\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                autostart_command()?
            );
            std::fs::write(file, entry)
        } else {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = enabled;
        Ok(())
    }
}
