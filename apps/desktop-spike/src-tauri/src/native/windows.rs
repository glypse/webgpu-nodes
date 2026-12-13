//! Windows: mode B's child is a `WS_CHILD` window of the main window, placed over the pane
//! and above the WebView2 child. The main window is the host; mode A is not supported here.

use std::num::NonZeroIsize;
use std::ptr::{null, null_mut};

use raw_window_handle::{
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOP, RegisterClassW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetWindowPos, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_VISIBLE,
};

use tauri::WebviewWindow;

use super::Layout;
use crate::stats::Rect;

/// The main window's HWND.
#[derive(Clone, Copy)]
pub struct Host {
    window: isize,
}

/// The child window's HWND.
#[derive(Clone, Copy)]
pub struct Child {
    hwnd: isize,
}

pub fn view_pointer(_window: &impl HasWindowHandle) -> usize {
    0
}

/// There is no colour-space probe on Windows yet.
pub fn layer_colour_space(_view: usize) -> String {
    "n/a".into()
}

impl Host {
    /// Neither platform overlays the page's top with the title bar, so the page starts at the
    /// parent's origin. Not checked on hardware.
    pub fn page_inset(&self, _viewport_h: f64) -> f64 {
        0.0
    }

    pub fn describe(&self) -> String {
        format!("main window hwnd {:#x}", self.window)
    }

    pub fn new(window: &WebviewWindow) -> Result<Self, String> {
        match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Win32(handle) => Ok(Self {
                window: handle.hwnd.get(),
            }),
            other => Err(format!("expected a Win32 window, got {other:?}")),
        }
    }

    /// Makes a child window of the main window, shown at 1x1 until the first placement.
    pub fn add_child(&self) -> Result<Child, String> {
        // Class names are per process, and registering the same one twice just fails, so the
        // result is ignored: CreateWindowExW below reports a missing class.
        let class: Vec<u16> = "desktop-spike-preview\0".encode_utf16().collect();
        // SAFETY: plain Win32 calls with valid, NUL-terminated class and module handles.
        unsafe {
            let instance = GetModuleHandleW(null());
            let mut class_info: WNDCLASSW = std::mem::zeroed();
            class_info.lpfnWndProc = Some(DefWindowProcW);
            class_info.hInstance = instance;
            class_info.lpszClassName = class.as_ptr();
            RegisterClassW(&class_info);

            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                self.window as HWND,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err("CreateWindowExW failed for the preview child window".into());
            }
            Ok(Child {
                hwnd: hwnd as isize,
            })
        }
    }

    /// Positions the child over the pane. The pane is in CSS pixels; the child is positioned in
    /// device pixels of the main window's client area.
    pub fn place(&self, child: Child, pane: Rect, _viewport: (f64, f64), dpr: f64) {
        let px = |css: f64| (css * dpr).round() as i32;
        // SAFETY: the child window was made by `add_child` and lives as long as the main window.
        unsafe {
            SetWindowPos(
                child.hwnd as HWND,
                HWND_TOP,
                px(pane.x),
                px(pane.y),
                px(pane.w).max(1),
                px(pane.h).max(1),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// The surface is the main window's client area, so the pane is given in its coordinates.
    pub fn layout(&self, pane: Rect, viewport: (f64, f64), dpr: f64) -> Layout {
        Layout {
            surface: viewport,
            pane,
            dpr,
        }
    }
}

impl Child {
    pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
        let hwnd = NonZeroIsize::new(self.hwnd).ok_or("the child window handle is null")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)),
        };
        // SAFETY: the child window lives as long as the main window, which lives as long as the app.
        unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
    }

    pub fn view_pointer(&self) -> usize {
        0
    }
}
