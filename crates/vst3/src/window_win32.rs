//! Windows: a plain top-level Win32 window that hosts a plugin's `IPlugView`
//! (`kPlatformTypeHWND`), and the message pump.

use std::sync::Once;

use anyhow::{bail, Result};
use vst3::ComPtr;
use vst3::Steinberg::{kPlatformTypeHWND, kResultOk, FIDString, IPlugView, IPlugViewTrait, ViewRect};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRect, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    PeekMessageW, RegisterClassW, ShowWindow, TranslateMessage, CW_USEDEFAULT, MSG, PM_REMOVE,
    SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

pub const PLATFORM_TYPE: FIDString = kPlatformTypeHWND;
pub const PLATFORM_NAME: &str = "HWND";

pub struct Window {
    hwnd: HWND,
}

impl Window {
    /// Create a window sized to the view, attach the view, and show it.
    pub unsafe fn attach(view: &ComPtr<IPlugView>, title: &str) -> Result<Window> {
        let mut rect = ViewRect { left: 0, top: 0, right: 600, bottom: 400 };
        view.getSize(&mut rect);
        let w = (rect.right - rect.left).max(200);
        let h = (rect.bottom - rect.top).max(120);

        let hwnd = create_window(title, w, h)?;
        if view.attached(hwnd.0, kPlatformTypeHWND) != kResultOk {
            let _ = DestroyWindow(hwnd);
            bail!("plugin editor failed to attach");
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        Ok(Window { hwnd })
    }

    /// Show the window again after the user closed (hid) it.
    pub fn show(&self) {
        // SAFETY: the window is alive until `close`.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
        }
    }

    /// Detach the view (if any), then destroy the window.
    pub unsafe fn close(self, view: Option<&ComPtr<IPlugView>>) {
        if let Some(view) = view {
            view.removed();
        }
        let _ = DestroyWindow(self.hwnd);
    }
}

/// Drain pending window messages (so plugin editor windows render/respond).
/// Safe to call every UI frame.
pub fn pump() {
    // SAFETY: standard non-blocking message drain on the calling thread.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

const CLASS_NAME: PCWSTR = w!("FormantVstHost");
static REGISTER: Once = Once::new();

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // WM_CLOSE = 0x0010: hide instead of destroy (the app owns lifecycle).
    if msg == 0x0010 {
        let _ = ShowWindow(hwnd, SW_HIDE);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn register_class() {
    // SAFETY: one-time window class registration with a static class name.
    REGISTER.call_once(|| unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(hinstance.0),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassW(&wc);
    });
}

fn create_window(title: &str, width: i32, height: i32) -> Result<HWND> {
    register_class();
    let title = HSTRING::from(title);
    let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
    // SAFETY: standard top-level window creation.
    unsafe {
        let _ = AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false);
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(HINSTANCE(hinstance.0)),
            None,
        )?;
        Ok(hwnd)
    }
}
