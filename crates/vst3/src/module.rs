//! A loaded VST3 module, shared (via `Arc`) between the processor half (audio
//! thread) and the editor half (UI thread). The library stays mapped until both
//! halves drop.
//!
//! Only the OS-level part (open the library, look up a symbol, the module
//! entry/exit calls, unload) differs per OS; it lives in the `sys` modules
//! below. Everything that talks to the plugin factory is shared.

use std::ffi::c_void;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use vst3::ComPtr;
use vst3::Steinberg::IPluginFactory;

type GetFactoryProc = unsafe extern "system" fn() -> *mut IPluginFactory;

pub struct Module {
    lib: sys::Library,
}

// The handle refers to a process-wide loaded module; sharing it across the
// processor (audio) and editor (UI) threads is sound.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Module {
    /// Load an installed plugin (path checked by `trusted_binary`), run its
    /// module entry, and return the module plus its factory.
    pub fn load(binary: &Path) -> Result<(Arc<Module>, ComPtr<IPluginFactory>)> {
        // The path can come from a preset file; only load installed plugins.
        let binary = crate::trusted_binary(binary)?;
        let (module, factory) = Self::open(&binary)?;
        Ok((Arc::new(module), factory))
    }

    /// Load `binary` without the trust check. Only for paths that the scanner
    /// found under the scan roots itself.
    ///
    /// The caller must drop the factory before the module.
    pub(crate) fn open(binary: &Path) -> Result<(Module, ComPtr<IPluginFactory>)> {
        // SAFETY: standard module load + factory retrieval. On any error the
        // `Module` drops, which runs the module exit and unloads the library.
        unsafe {
            let lib = sys::Library::open(binary)?;
            let module = Module { lib };
            let get_factory = module
                .lib
                .symbol(c"GetPluginFactory")
                .ok_or_else(|| anyhow!("no GetPluginFactory export"))?;
            let get_factory: GetFactoryProc = std::mem::transmute::<*mut c_void, GetFactoryProc>(get_factory);
            let factory = ComPtr::<IPluginFactory>::from_raw(get_factory())
                .ok_or_else(|| anyhow!("null plugin factory"))?;
            Ok((module, factory))
        }
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: balances `open`; runs only when the last Arc clone drops. The
        // library itself unloads when `self.lib` drops right after this.
        unsafe { self.lib.exit() }
    }
}

#[cfg(windows)]
mod sys {
    //! Windows: `LoadLibraryW`, optional `InitDll`/`ExitDll`, `FreeLibrary`.

    use std::ffi::{c_void, CStr};
    use std::path::Path;

    use anyhow::{anyhow, Result};
    use windows::core::{HSTRING, PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    type DllProc = unsafe extern "system" fn() -> bool;

    pub struct Library(HMODULE);

    impl Library {
        /// Load the DLL and call `InitDll` if the module exports it.
        pub unsafe fn open(binary: &Path) -> Result<Self> {
            let wide = HSTRING::from(binary.as_os_str());
            let handle = LoadLibraryW(PCWSTR(wide.as_ptr())).map_err(|e| anyhow!("LoadLibrary failed: {e}"))?;
            let lib = Library(handle);
            if let Some(init) = lib.symbol(c"InitDll") {
                let init: DllProc = std::mem::transmute::<*mut c_void, DllProc>(init);
                // The result is ignored, as before: some modules return false
                // here and still work.
                init();
            }
            Ok(lib)
        }

        pub unsafe fn symbol(&self, name: &CStr) -> Option<*mut c_void> {
            GetProcAddress(self.0, PCSTR(name.as_ptr().cast())).map(|f| f as *mut c_void)
        }

        /// Call `ExitDll` if exported. The DLL unloads on drop.
        pub unsafe fn exit(&self) {
            if let Some(exit) = self.symbol(c"ExitDll") {
                let exit: DllProc = std::mem::transmute::<*mut c_void, DllProc>(exit);
                exit();
            }
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: the handle came from LoadLibraryW and is freed once.
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }

}

#[cfg(unix)]
mod sys {
    //! Linux: `dlopen`, `ModuleEntry(handle)`/`ModuleExit()`, `dlclose`.

    use std::ffi::{c_void, CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use anyhow::{anyhow, bail, Result};

    type EntryProc = unsafe extern "C" fn(*mut c_void) -> bool;
    type ExitProc = unsafe extern "C" fn() -> bool;

    pub struct Library(*mut c_void);

    impl Library {
        /// `dlopen` the shared object and call `ModuleEntry` with its handle.
        pub unsafe fn open(binary: &Path) -> Result<Self> {
            let path = CString::new(binary.as_os_str().as_bytes())
                .map_err(|_| anyhow!("plugin path contains a NUL byte"))?;
            // RTLD_LOCAL: each plugin keeps its own symbols, so two plugins
            // built from the same framework do not bind to each other's code.
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                bail!("dlopen failed: {}", dl_error());
            }
            let lib = Library(handle);
            // The SDK requires ModuleEntry on Linux, but some modules omit it
            // and work anyway, so only a `false` return is an error.
            if let Some(entry) = lib.symbol(c"ModuleEntry") {
                let entry: EntryProc = std::mem::transmute::<*mut c_void, EntryProc>(entry);
                if !entry(handle) {
                    // ModuleEntry failed: the SDK says not to call ModuleExit.
                    // Drop unloads the library.
                    bail!("ModuleEntry returned false");
                }
            }
            Ok(lib)
        }

        pub unsafe fn symbol(&self, name: &CStr) -> Option<*mut c_void> {
            let p = libc::dlsym(self.0, name.as_ptr());
            (!p.is_null()).then_some(p)
        }

        /// Call `ModuleExit` if exported. The library unloads on drop.
        pub unsafe fn exit(&self) {
            if let Some(exit) = self.symbol(c"ModuleExit") {
                let exit: ExitProc = std::mem::transmute::<*mut c_void, ExitProc>(exit);
                exit();
            }
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: the handle came from dlopen and is closed once.
            unsafe {
                libc::dlclose(self.0);
            }
        }
    }


    unsafe fn dl_error() -> String {
        let e = libc::dlerror();
        if e.is_null() {
            "unknown error".into()
        } else {
            CStr::from_ptr(e).to_string_lossy().into_owned()
        }
    }
}
