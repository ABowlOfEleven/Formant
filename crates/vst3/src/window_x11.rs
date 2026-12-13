//! Linux: a top-level X11 window that hosts a plugin's `IPlugView`
//! (`kPlatformTypeX11EmbedWindowID`), the host `IPlugFrame` + `IRunLoop`, and
//! the pump that drives both.
//!
//! VST3 on Linux has no shared event loop: the plugin parents its own X window
//! into ours and asks the host (through `IRunLoop`, which it gets from the
//! `IPlugFrame` we pass to `setFrame`) to watch file descriptors and run
//! timers for it. The app calls [`pump`] once per UI frame, so everything here
//! is serviced from that call: our own X events, ready plugin fds, due timers.
//!
//! The X connection goes through `$DISPLAY`, which is XWayland in a Wayland
//! session. Plugin callbacks are always made with no lock held, because a
//! plugin may call back into the run loop or `resizeView` from inside them.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, IRunLoop, IRunLoopTrait, ITimerHandler,
    ITimerHandlerTrait, TimerInterval,
};
use vst3::Steinberg::{
    kInvalidArgument, kPlatformTypeX11EmbedWindowID, kResultFalse, kResultOk, kResultTrue,
    tresult, FIDString, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewTrait, ViewRect,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper};
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub const PLATFORM_TYPE: FIDString = kPlatformTypeX11EmbedWindowID;
pub const PLATFORM_NAME: &str = "X11 embedding";

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DIALOG,
    }
}

/// The host's X connection and the editor windows on it.
struct Display {
    conn: RustConnection,
    screen: usize,
    atoms: Atoms,
    windows: HashMap<u32, HostWindow>,
}

struct HostWindow {
    view: ComPtr<IPlugView>,
    width: i32,
    height: i32,
    can_resize: bool,
}

/// Opened on the first `open()` of any editor. A failed connect is not cached,
/// so a later `open()` tries again (for example after `DISPLAY` appears).
static DISPLAY: Mutex<Option<Display>> = Mutex::new(None);

/// Registrations made by plugins through `IRunLoop`. Kept apart from the X
/// connection so the run loop works even while no window is open.
struct RunLoop {
    fds: Vec<FdEntry>,
    timers: Vec<TimerEntry>,
}

struct FdEntry {
    frame: u64,
    fd: FileDescriptor,
    handler: ComPtr<IEventHandler>,
}

struct TimerEntry {
    frame: u64,
    interval: Duration,
    next: Instant,
    handler: ComPtr<ITimerHandler>,
}

static RUN_LOOP: Mutex<RunLoop> = Mutex::new(RunLoop { fds: Vec::new(), timers: Vec::new() });

/// Tags run-loop registrations with the editor that made them, so `close` can
/// drop anything a plugin forgot to unregister while its code is still loaded.
static NEXT_FRAME: AtomicU64 = AtomicU64::new(1);

/// A panic inside a plugin callback must not make the host unusable, so a
/// poisoned lock is taken over as is.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn display(slot: &mut Option<Display>) -> Result<&mut Display> {
    if slot.is_none() {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| {
            anyhow!("cannot open the plugin editor: no X11 display ({e}). The editor needs an X server or XWayland and DISPLAY set")
        })?;
        let atoms = Atoms::new(&conn)?.reply()?;
        *slot = Some(Display { conn, screen, atoms, windows: HashMap::new() });
    }
    Ok(slot.as_mut().expect("set above"))
}

pub struct Window {
    id: u32,
    frame_id: u64,
    frame: ComPtr<IPlugFrame>,
}

impl Window {
    /// Create a top-level X window sized to the view, give the view our
    /// `IPlugFrame`, attach it, and map the window.
    pub unsafe fn attach(view: &ComPtr<IPlugView>, title: &str) -> Result<Window> {
        let mut rect = ViewRect { left: 0, top: 0, right: 600, bottom: 400 };
        view.getSize(&mut rect);
        let w = (rect.right - rect.left).max(200);
        let h = (rect.bottom - rect.top).max(120);
        let can_resize = view.canResize() == kResultTrue;

        let id = {
            let mut slot = lock(&DISPLAY);
            let d = display(&mut slot)?;
            let id = create_window(d, title, w, h, can_resize)?;
            // Registered before `attached`: plugins may call `resizeView` from
            // inside `attached`, and that looks the window up here.
            d.windows.insert(id, HostWindow { view: view.clone(), width: w, height: h, can_resize });
            id
        };

        let frame_id = NEXT_FRAME.fetch_add(1, Ordering::Relaxed);
        let frame = ComWrapper::new(HostFrame { window: id, frame_id }).to_com_ptr::<IPlugFrame>();
        let Some(frame) = frame else {
            destroy_window(id);
            bail!("could not create the host frame");
        };
        view.setFrame(frame.as_ptr());
        // The X11 embed type takes the parent window id in place of a pointer.
        if view.attached(id as usize as *mut c_void, kPlatformTypeX11EmbedWindowID) != kResultOk {
            view.setFrame(std::ptr::null_mut());
            purge_run_loop(frame_id);
            destroy_window(id);
            bail!("plugin editor failed to attach");
        }

        let window = Window { id, frame_id, frame };
        window.show();
        Ok(window)
    }

    /// Map (show) the window, also after the user closed (hid) it.
    pub fn show(&self) {
        let slot = lock(&DISPLAY);
        if let Some(d) = slot.as_ref() {
            let _ = d.conn.map_window(self.id);
            let _ = d.conn.flush();
        }
    }

    /// Detach the view (if any), drop the plugin's run-loop registrations,
    /// then destroy the window.
    pub unsafe fn close(self, view: Option<&ComPtr<IPlugView>>) {
        if let Some(view) = view {
            view.removed();
            view.setFrame(std::ptr::null_mut());
        }
        purge_run_loop(self.frame_id);
        destroy_window(self.id);
        drop(self.frame);
    }
}

fn create_window(d: &Display, title: &str, w: i32, h: i32, can_resize: bool) -> Result<u32> {
    let screen = &d.conn.setup().roots[d.screen];
    let id = d.conn.generate_id()?;
    d.conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        id,
        screen.root,
        0,
        0,
        clamp_u16(w),
        clamp_u16(h),
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .event_mask(EventMask::STRUCTURE_NOTIFY),
    )?;
    let a = &d.atoms;
    d.conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, a.UTF8_STRING, title.as_bytes())?;
    d.conn.change_property8(PropMode::REPLACE, id, a._NET_WM_NAME, a.UTF8_STRING, title.as_bytes())?;
    d.conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"formant\0Formant\0")?;
    // Ask for WM_DELETE_WINDOW so the close button sends us a message we can
    // turn into "hide" (the app owns the editor's lifetime), as on Windows.
    d.conn.change_property32(PropMode::REPLACE, id, a.WM_PROTOCOLS, AtomEnum::ATOM, &[a.WM_DELETE_WINDOW])?;
    // A dialog-type window floats in tiling window managers (Hyprland, i3),
    // which keeps the plugin UI at the size it asked for.
    d.conn.change_property32(PropMode::REPLACE, id, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[a._NET_WM_WINDOW_TYPE_DIALOG])?;
    size_hints(w, h, can_resize).set_normal_hints(&d.conn, id)?;
    d.conn.flush()?;
    Ok(id)
}

/// A fixed-size plugin gets min = max, so the window manager does not offer
/// a resize the plugin cannot follow.
fn size_hints(w: i32, h: i32, can_resize: bool) -> WmSizeHints {
    let mut hints = WmSizeHints::new();
    if !can_resize {
        hints.min_size = Some((w, h));
        hints.max_size = Some((w, h));
    }
    hints
}

fn clamp_u16(v: i32) -> u16 {
    v.clamp(1, u16::MAX as i32) as u16
}

fn destroy_window(id: u32) {
    let removed = {
        let mut slot = lock(&DISPLAY);
        let Some(d) = slot.as_mut() else { return };
        let _ = d.conn.destroy_window(id);
        let _ = d.conn.flush();
        d.windows.remove(&id)
    };
    // Released outside the lock: the release runs plugin code.
    drop(removed);
}

/// Drop every run-loop registration made through one editor's frame.
fn purge_run_loop(frame: u64) {
    let (fds, timers) = {
        let mut rl = lock(&RUN_LOOP);
        let (fds, keep): (Vec<_>, Vec<_>) = rl.fds.drain(..).partition(|e| e.frame == frame);
        rl.fds = keep;
        let (timers, keep): (Vec<_>, Vec<_>) = rl.timers.drain(..).partition(|e| e.frame == frame);
        rl.timers = keep;
        (fds, timers)
    };
    // Released outside the lock: a plugin destructor may call unregister*.
    drop(fds);
    drop(timers);
}

/// The host side of one editor: `IPlugFrame` (resize requests) and `IRunLoop`
/// (fd watches and timers).
struct HostFrame {
    window: u32,
    frame_id: u64,
}

impl Class for HostFrame {
    type Interfaces = (IPlugFrame, IRunLoop);
}

impl IPlugFrameTrait for HostFrame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        let (Some(view), false) = (ComRef::from_raw(view), new_size.is_null()) else {
            return kInvalidArgument;
        };
        let r = *new_size;
        let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
        {
            let mut slot = lock(&DISPLAY);
            let Some(d) = slot.as_mut() else { return kResultFalse };
            let Some(win) = d.windows.get_mut(&self.window) else { return kResultFalse };
            // Record the size first so the ConfigureNotify this causes is not
            // passed on as a second `onSize`.
            win.width = w;
            win.height = h;
            let can_resize = win.can_resize;
            let aux = ConfigureWindowAux::new().width(w as u32).height(h as u32);
            let _ = size_hints(w, h, can_resize).set_normal_hints(&d.conn, self.window);
            let _ = d.conn.configure_window(self.window, &aux);
            let _ = d.conn.flush();
        }
        // The SDK sequence: the host resizes its window, then calls onSize.
        view.onSize(new_size);
        kResultTrue
    }
}

impl IRunLoopTrait for HostFrame {
    unsafe fn registerEventHandler(&self, handler: *mut IEventHandler, fd: FileDescriptor) -> tresult {
        run_loop::register_fd(self.frame_id, handler, fd)
    }

    unsafe fn unregisterEventHandler(&self, handler: *mut IEventHandler) -> tresult {
        run_loop::unregister_fd(handler)
    }

    unsafe fn registerTimer(&self, handler: *mut ITimerHandler, ms: TimerInterval) -> tresult {
        run_loop::register_timer(self.frame_id, handler, ms)
    }

    unsafe fn unregisterTimer(&self, handler: *mut ITimerHandler) -> tresult {
        run_loop::unregister_timer(handler)
    }
}

/// The run loop as plain functions, for each host object that is an
/// `IRunLoop`: the frame of an editor window and the host context.
pub(crate) mod run_loop {
    use super::*;

    /// A new owner id for registrations (see [`purge`]).
    pub(crate) fn new_id() -> u64 {
        NEXT_FRAME.fetch_add(1, Ordering::Relaxed)
    }

    /// Drop every registration that `owner` made.
    pub(crate) fn purge(owner: u64) {
        purge_run_loop(owner);
    }

    pub(crate) unsafe fn register_fd(owner: u64, handler: *mut IEventHandler, fd: FileDescriptor) -> tresult {
        let Some(handler) = ComRef::from_raw(handler) else { return kInvalidArgument };
        lock(&RUN_LOOP).fds.push(FdEntry { frame: owner, fd, handler: handler.to_com_ptr() });
        kResultTrue
    }

    pub(crate) unsafe fn unregister_fd(handler: *mut IEventHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        let removed: Vec<FdEntry> = {
            let mut rl = lock(&RUN_LOOP);
            let (gone, keep) = rl.fds.drain(..).partition(|e| e.handler.as_ptr() == handler);
            rl.fds = keep;
            gone
        };
        if removed.is_empty() {
            kResultFalse
        } else {
            kResultTrue
        }
    }

    pub(crate) unsafe fn register_timer(owner: u64, handler: *mut ITimerHandler, ms: TimerInterval) -> tresult {
        let Some(handler) = ComRef::from_raw(handler) else { return kInvalidArgument };
        // A zero interval would fire on every pump; one UI frame is the
        // finest resolution we have anyway.
        let interval = Duration::from_millis(ms.max(1));
        lock(&RUN_LOOP).timers.push(TimerEntry {
            frame: owner,
            interval,
            next: Instant::now() + interval,
            handler: handler.to_com_ptr(),
        });
        kResultTrue
    }

    pub(crate) unsafe fn unregister_timer(handler: *mut ITimerHandler) -> tresult {
        if handler.is_null() {
            return kInvalidArgument;
        }
        let removed: Vec<TimerEntry> = {
            let mut rl = lock(&RUN_LOOP);
            let (gone, keep) = rl.timers.drain(..).partition(|e| e.handler.as_ptr() == handler);
            rl.timers = keep;
            gone
        };
        if removed.is_empty() {
            kResultFalse
        } else {
            kResultTrue
        }
    }
}

/// Service plugin editors: our X events, ready plugin fds, due plugin timers.
/// Non-blocking; call once per UI frame on the UI thread.
pub fn pump() {
    pump_x_events();
    pump_fds();
    pump_timers();
}

fn pump_x_events() {
    let mut resized: Vec<(ComPtr<IPlugView>, ViewRect)> = Vec::new();
    {
        let mut slot = lock(&DISPLAY);
        let Some(d) = slot.as_mut() else { return };
        let mut lost = false;
        loop {
            let event = match d.conn.poll_for_event() {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(_) => {
                    lost = true;
                    break;
                }
            };
            match event {
                Event::ClientMessage(e)
                    if e.type_ == d.atoms.WM_PROTOCOLS
                        && e.format == 32
                        && e.data.as_data32()[0] == d.atoms.WM_DELETE_WINDOW
                        && d.windows.contains_key(&e.window) =>
                {
                    // Close button: hide, like WM_CLOSE on Windows.
                    let _ = d.conn.unmap_window(e.window);
                }
                Event::ConfigureNotify(e) => {
                    if let Some(win) = d.windows.get_mut(&e.window) {
                        let (w, h) = (i32::from(e.width), i32::from(e.height));
                        if (w, h) != (win.width, win.height) {
                            win.width = w;
                            win.height = h;
                            if win.can_resize {
                                let rect = ViewRect { left: 0, top: 0, right: w, bottom: h };
                                resized.push((win.view.clone(), rect));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if lost {
            // The X server went away. Forget the connection (released outside
            // the lock, as it holds plugin views); open editors are dead, but
            // the app keeps running and a later open() reconnects.
            let gone = slot.take();
            drop(slot);
            drop(gone);
            return;
        }
        let _ = d.conn.flush();
    }
    for (view, mut rect) in resized {
        // SAFETY: the view is kept alive by the clone; no lock is held.
        unsafe {
            view.onSize(&mut rect);
        }
    }
}

fn pump_fds() {
    let watched: Vec<(ComPtr<IEventHandler>, FileDescriptor)> =
        lock(&RUN_LOOP).fds.iter().map(|e| (e.handler.clone(), e.fd)).collect();
    if watched.is_empty() {
        return;
    }
    let mut pfds: Vec<libc::pollfd> = watched
        .iter()
        .map(|&(_, fd)| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
        .collect();
    // SAFETY: `pfds` is a valid array of `pfds.len()` pollfd structs; zero
    // timeout, so this never blocks the UI thread.
    let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 0) };
    if n <= 0 {
        return;
    }
    for ((handler, fd), p) in watched.iter().zip(&pfds) {
        // POLLNVAL (fd closed under us) is skipped: calling the plugin for it
        // would repeat every frame.
        if p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
            continue;
        }
        // An earlier callback in this loop may have unregistered it.
        let still = lock(&RUN_LOOP).fds.iter().any(|e| e.handler.as_ptr() == handler.as_ptr() && e.fd == *fd);
        if still {
            // SAFETY: the handler is kept alive by the clone; no lock is held.
            unsafe { handler.onFDIsSet(*fd) };
        }
    }
}

fn pump_timers() {
    let now = Instant::now();
    let due: Vec<ComPtr<ITimerHandler>> = {
        let mut rl = lock(&RUN_LOOP);
        rl.timers
            .iter_mut()
            .filter(|t| now >= t.next)
            .map(|t| {
                // From now, not from the old deadline: after a stall (window
                // drag, slow frame) a timer fires once, not in a burst.
                t.next = now + t.interval;
                t.handler.clone()
            })
            .collect()
    };
    for handler in due {
        let still = lock(&RUN_LOOP).timers.iter().any(|e| e.handler.as_ptr() == handler.as_ptr());
        if still {
            // SAFETY: the handler is kept alive by the clone; no lock is held.
            unsafe { handler.onTimer() };
        }
    }
}
