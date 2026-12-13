//! Linux, X11 only: mode B's child is an X11 window under the main window's X window, mapped
//! above WebKitGTK's drawing. On Wayland there is no such window; the matching route would be a
//! `wl_subsurface` attached to the toplevel's `wl_surface`, which this spike doesn't have yet, so
//! mode B reports an error there. Run under X11 with `GDK_BACKEND=x11`.
//!
//! The X calls use the display connection GTK opened. GTK calls `XInitThreads`, so the renderer
//! thread can present through the same connection.

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::ptr::NonNull;

use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, XlibDisplayHandle,
    XlibWindowHandle,
};

use tauri::WebviewWindow;

use super::Layout;
use crate::stats::Rect;

#[link(name = "X11")]
unsafe extern "C" {
    fn XCreateSimpleWindow(
        display: *mut c_void,
        parent: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        border_width: c_uint,
        border: c_ulong,
        background: c_ulong,
    ) -> c_ulong;
    fn XMapRaised(display: *mut c_void, window: c_ulong) -> c_int;
    fn XMoveResizeWindow(
        display: *mut c_void,
        window: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
    ) -> c_int;
    fn XFlush(display: *mut c_void) -> c_int;
}

/// The main window's X window and the GTK display connection it was made on.
#[derive(Clone, Copy)]
pub struct Host {
    window: c_ulong,
    display: usize,
    screen: c_int,
}

/// The X window mode B draws into.
#[derive(Clone, Copy)]
pub struct Child {
    window: c_ulong,
    display: usize,
    screen: c_int,
}

pub fn view_pointer(_window: &impl HasWindowHandle) -> usize {
    0
}

/// There is no colour-space probe on Linux yet.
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
        format!("main window X11 {:#x}, screen {}", self.window, self.screen)
    }

    pub fn new(window: &WebviewWindow) -> Result<Self, String> {
        let RawWindowHandle::Xlib(handle) =
            window.window_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err(
                "mode B needs an X11 window; run with GDK_BACKEND=x11 (Wayland has no child window here)"
                    .into(),
            );
        };
        let RawDisplayHandle::Xlib(display) =
            window.display_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err("mode B needs an Xlib display".into());
        };
        let pointer = display.display.ok_or("the X display is null")?;
        Ok(Self {
            window: handle.window,
            display: pointer.as_ptr() as usize,
            screen: display.screen,
        })
    }

    /// Makes an X child window of the main window, mapped at 1x1 until the first placement.
    pub fn add_child(&self) -> Result<Child, String> {
        let display = self.display as *mut c_void;
        // SAFETY: the display connection is GTK's and is open while the app runs.
        let window = unsafe { XCreateSimpleWindow(display, self.window, 0, 0, 1, 1, 0, 0, 0) };
        if window == 0 {
            return Err("XCreateSimpleWindow failed for the preview child window".into());
        }
        unsafe {
            XMapRaised(display, window);
            XFlush(display);
        }
        Ok(Child {
            window,
            display: self.display,
            screen: self.screen,
        })
    }

    /// Positions the child over the pane. X positions are device pixels of the parent.
    pub fn place(&self, child: Child, pane: Rect, _viewport: (f64, f64), dpr: f64) {
        let px = |css: f64| (css * dpr).round() as c_int;
        let display = child.display as *mut c_void;
        // SAFETY: the child was made on this display and is never destroyed.
        unsafe {
            XMoveResizeWindow(
                display,
                child.window,
                px(pane.x),
                px(pane.y),
                px(pane.w).max(1) as c_uint,
                px(pane.h).max(1) as c_uint,
            );
            XFlush(display);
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
        let display = NonNull::new(self.display as *mut c_void).ok_or("the X display is null")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Xlib(XlibDisplayHandle::new(
                Some(display),
                self.screen,
            ))),
            raw_window_handle: RawWindowHandle::Xlib(XlibWindowHandle::new(self.window)),
        };
        // SAFETY: the child window and the display connection outlive the surface.
        unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
    }

    pub fn view_pointer(&self) -> usize {
        0
    }
}
