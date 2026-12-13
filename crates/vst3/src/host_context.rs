//! The host context plugins receive in `initialize`: `IHostApplication`,
//! which gives the host name and makes the message objects a plugin uses to
//! talk between its processor and its controller.
//!
//! On Linux the same object is also the host run loop (`IRunLoop`). A plugin
//! that has no window open can still need a timer, for example to send meter
//! data from its processor, and it asks this object or the factory's context
//! for one.

use std::ffi::c_void;

use vst3::Steinberg::Vst::{
    IAttributeList, IAttributeList_iid, IHostApplication, IHostApplicationTrait, IMessage, IMessage_iid, String128,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, tresult, FUnknown, TUID};
use vst3::{Class, ComPtr, ComWrapper};

struct HostApp {
    /// Tags this context's run-loop registrations, so they go when it goes.
    #[cfg(unix)]
    run_loop_id: u64,
}

impl Class for HostApp {
    #[cfg(not(unix))]
    type Interfaces = (IHostApplication,);
    #[cfg(unix)]
    type Interfaces = (IHostApplication, vst3::Steinberg::Linux::IRunLoop);
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        let buf = &mut *name;
        let chars: Vec<u16> = "Formant".encode_utf16().collect();
        let n = chars.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&chars[..n]);
        buf[n] = 0;
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if cid.is_null() || iid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        *obj = std::ptr::null_mut();
        // The plugin names the class and the interface it wants; for these
        // two objects both are the interface id.
        let made = if *cid == IMessage_iid && *iid == IMessage_iid {
            crate::message::new_message().map(|m| m.into_raw() as *mut c_void)
        } else if *cid == IAttributeList_iid && *iid == IAttributeList_iid {
            crate::message::new_attributes().map(|a| a.into_raw() as *mut c_void)
        } else {
            None
        };
        match made {
            Some(ptr) => {
                *obj = ptr;
                kResultOk
            }
            None => kResultFalse,
        }
    }
}

#[cfg(unix)]
mod run_loop {
    use super::HostApp;
    use crate::window::run_loop as rl;
    use vst3::Steinberg::Linux::{FileDescriptor, IEventHandler, IRunLoopTrait, ITimerHandler, TimerInterval};
    use vst3::Steinberg::tresult;

    impl IRunLoopTrait for HostApp {
        unsafe fn registerEventHandler(&self, handler: *mut IEventHandler, fd: FileDescriptor) -> tresult {
            rl::register_fd(self.run_loop_id, handler, fd)
        }
        unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
            rl::unregister_fd(handler)
        }
        unsafe fn registerTimer(&self, handler: *mut ITimerHandler, ms: TimerInterval) -> tresult {
            rl::register_timer(self.run_loop_id, handler, ms)
        }
        unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
            rl::unregister_timer(handler)
        }
    }

    impl Drop for HostApp {
        fn drop(&mut self) {
            // Nothing holds this context now, so what was registered through
            // it has no owner left.
            rl::purge(self.run_loop_id);
        }
    }
}

fn host_app() -> HostApp {
    HostApp {
        #[cfg(unix)]
        run_loop_id: crate::window::run_loop::new_id(),
    }
}

/// Create a host context, returned as the `FUnknown` passed to `initialize`.
/// Keep it alive for the plugin instance's lifetime.
pub fn new() -> Option<ComPtr<FUnknown>> {
    ComWrapper::new(host_app()).to_com_ptr::<FUnknown>()
}

/// The context given to plugin factories (`IPluginFactory3::setHostContext`).
/// A factory lives as long as its module and can keep the pointer without a
/// reference, so there is one context for the whole process and it is never
/// freed.
pub fn for_factories() -> *mut FUnknown {
    static CONTEXT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CONTEXT.get_or_init(|| new().map(|c| c.into_raw() as usize).unwrap_or(0)) as *mut FUnknown
}

// The two message interfaces are named here so a change of the binding that
// drops one fails to compile and not at run time.
const _: fn() = || {
    let _: Option<ComPtr<IMessage>> = None;
    let _: Option<ComPtr<IAttributeList>> = None;
};
