//! The editor half of a hosted plugin (UI thread): the edit controller, the
//! host component handler, and the plugin's own `IPlugView` in a native window.
//!
//! The native window itself (Win32 or X11) lives in `crate::window`; this file
//! is shared by both platforms.

use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use vst3::ComPtr;
use vst3::Steinberg::Vst::{
    IComponent, IComponentHandler, IComponentTrait, IEditController, IEditControllerTrait,
};
use vst3::Steinberg::{kResultOk, FUnknown, IPluginBaseTrait, IPlugView, IPlugViewTrait};

use crate::component_handler::Edits;
use crate::module::Module;
use crate::stream::{HostStream, PluginState};
use crate::window::{self, Window};
use crate::ParamDesc;

/// Drain pending window and run-loop events (so plugin editor windows render
/// and respond). Call once per UI frame on the UI thread.
pub use crate::window::pump;

/// The processor's component, for state reads from the UI thread. VST3 has
/// the host call `getState` there while the audio thread processes. `alive`
/// goes false when the processor half shuts the component down.
pub(crate) struct StateSource {
    pub(crate) component: ComPtr<IComponent>,
    pub(crate) alive: Arc<Mutex<bool>>,
}

/// The editor side of a plugin instance. Lives on the UI thread.
pub struct PluginEditor {
    _host_context: Option<ComPtr<FUnknown>>,
    controller: ComPtr<IEditController>,
    controller_separate: bool,
    _handler: ComPtr<IComponentHandler>,
    edits: Edits,
    params: Vec<ParamDesc>,
    view: Option<ComPtr<IPlugView>>,
    window: Option<Window>,
    name: String,
    state_source: StateSource,
    /// The message link to the processor, if the plugin has one. Closed
    /// before the controller shuts down.
    link: Option<Arc<crate::connection::Link>>,
    // Last field so it drops last: every COM pointer above points into the
    // module's code and must be released before the library can unload.
    _module: Arc<Module>,
}

impl PluginEditor {
    // One argument per piece of the VST3 editor setup; host.rs is the only caller.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        module: Arc<Module>,
        host_context: Option<ComPtr<FUnknown>>,
        controller: ComPtr<IEditController>,
        controller_separate: bool,
        handler: ComPtr<IComponentHandler>,
        edits: Edits,
        params: Vec<ParamDesc>,
        name: String,
        state_source: StateSource,
        link: Option<Arc<crate::connection::Link>>,
    ) -> Self {
        Self {
            _module: module,
            _host_context: host_context,
            controller,
            controller_separate,
            _handler: handler,
            edits,
            params,
            view: None,
            window: None,
            name,
            state_source,
            link,
        }
    }

    pub fn params(&self) -> &[ParamDesc] {
        &self.params
    }

    /// Pull and clear edits made in the plugin's GUI since the last call.
    pub fn take_edits(&self) -> Vec<(u32, f64)> {
        self.edits
            .lock()
            .map(|mut e| std::mem::take(&mut *e))
            .unwrap_or_default()
    }

    /// Format a normalized value as the plugin's own display string, e.g.
    /// "-3.2 dB" or "2.5 : 1". Empty if the plugin doesn't provide one.
    pub fn param_string(&self, id: u32, value: f64) -> String {
        let mut buf: [u16; 128] = [0; 128];
        // SAFETY: controller is valid; `buf` is a String128.
        unsafe {
            if self.controller.getParamStringByValue(id, value, &mut buf as *mut _) == kResultOk {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                String::from_utf16_lossy(&buf[..n])
            } else {
                String::new()
            }
        }
    }

    /// The controller's current normalized value of a parameter.
    pub fn param_value(&self, id: u32) -> f64 {
        // SAFETY: controller is valid for this instance's lifetime.
        unsafe { self.controller.getParamNormalized(id) }
    }

    /// The plugin's full state: what the processor holds and what the
    /// controller holds. `None` if the processor half is gone, the plugin
    /// gives no state, or the state is over the size limit.
    pub fn state(&self) -> Option<PluginState> {
        let alive = self.state_source.alive.lock().ok()?;
        if !*alive {
            return None;
        }
        // SAFETY: the lock holds the component alive for these calls, and the
        // streams outlive them.
        unsafe {
            let stream = HostStream::new(Vec::new())?;
            if IComponentTrait::getState(&self.state_source.component, stream.as_ptr()) != kResultOk {
                return None;
            }
            let component = stream.into_bytes()?;

            let mut controller = Vec::new();
            if self.controller_separate {
                let stream = HostStream::new(Vec::new())?;
                if IEditControllerTrait::getState(&self.controller, stream.as_ptr()) == kResultOk {
                    controller = stream.into_bytes().unwrap_or_default();
                }
            }
            let state = PluginState { component, controller };
            (!state.is_empty()).then_some(state)
        }
    }

    /// Mirror a Formant-side parameter edit into the controller (so the plugin
    /// GUI reflects it).
    pub fn set_param(&self, id: u32, value: f64) {
        // SAFETY: controller is valid for this instance's lifetime.
        unsafe {
            self.controller.setParamNormalized(id, value.clamp(0.0, 1.0));
        }
    }

    /// True while the editor window exists, including when the user closed
    /// (hid) it with the window's close button.
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    /// Create the plugin's editor view in a native window (or show it again).
    pub fn open(&mut self) -> Result<()> {
        if let Some(window) = &self.window {
            window.show();
            return Ok(());
        }
        // SAFETY: standard IPlugView host sequence; `Window::attach` does the
        // platform-specific part (window, frame, `attached`).
        unsafe {
            let view = ComPtr::<IPlugView>::from_raw(
                self.controller.createView(c"editor".as_ptr()),
            )
            .ok_or_else(|| anyhow!("plugin has no editor view"))?;

            if view.isPlatformTypeSupported(window::PLATFORM_TYPE) != kResultOk {
                bail!("plugin editor does not support {}", window::PLATFORM_NAME);
            }

            let window = Window::attach(&view, &self.name)?;
            self.view = Some(view);
            self.window = Some(window);
        }
        Ok(())
    }

    pub fn close(&mut self) {
        let view = self.view.take();
        if let Some(window) = self.window.take() {
            // SAFETY: the view is still alive; `close` detaches it before the
            // window goes away.
            unsafe { window.close(view.as_ref()) };
        }
    }
}

impl Drop for PluginEditor {
    fn drop(&mut self) {
        self.close();
        // No message reaches the controller after this.
        if let Some(link) = &self.link {
            link.close();
        }
        // SAFETY: detach the handler and terminate a separate controller.
        unsafe {
            self.controller.setComponentHandler(std::ptr::null_mut());
            if self.controller_separate {
                self.controller.terminate();
            }
        }
    }
}
