//! Linux, under X11 or Wayland. The session decides which: an Xlib window gets X11 children, a
//! Wayland window gets `wl_subsurface`s (see `wayland.rs`).
//!
//! X11: mode B's child is an X11 window under the main window's X window, mapped above
//! WebKitGTK's drawing. The X calls use the display connection GTK opened. GTK calls
//! `XInitThreads`, so the renderer thread can present through the same connection.
//!
//! Wayland: mode A's child is a subsurface placed under the page, and mode B's is one placed
//! over the pane. Mode C's renderer window gets one covering its content.

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::sync::Mutex;

use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WaylandWindowHandle,
    XlibWindowHandle,
};

use std::time::Duration;

use tauri::{AppHandle, Window, WebviewWindow};

use super::Layout;
use crate::stats::Rect;

#[path = "wayland.rs"]
mod wayland;

/// The main window's native container: its X window, or its Wayland toplevel.
#[derive(Clone, Copy)]
pub enum Host {
    X11(X11Host),
    Wayland(wayland::Host),
}

/// A native child the preview draws into: an X11 window or a Wayland subsurface.
#[derive(Clone, Copy)]
pub enum Child {
    X11(X11Child),
    Wayland(wayland::Child),
}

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
    fn XMapWindow(display: *mut c_void, window: c_ulong) -> c_int;
    fn XMoveWindow(display: *mut c_void, window: c_ulong, x: c_int, y: c_int) -> c_int;
    fn XResizeWindow(display: *mut c_void, window: c_ulong, width: c_uint, height: c_uint) -> c_int;
    fn XFlush(display: *mut c_void) -> c_int;
}

/// The main window's X window and the GTK display connection it was made on.
#[derive(Clone, Copy)]
pub struct X11Host {
    window: c_ulong,
    display: usize,
    screen: c_int,
}

/// An X11 child, as an index into `X11_SLOTS`. Its two windows: `clip` is a child of the parent
/// window, moved over the pane and sized to the need; `window` is the surface, a child of `clip`
/// at (0,0), sized to a bucket. The clip hides what the surface draws beyond the need, so a
/// resize only reconfigures the swapchain when the bucket changes.
#[derive(Clone, Copy)]
pub struct X11Child {
    slot: usize,
}

struct X11Slot {
    display: usize,
    clip: c_ulong,
    window: c_ulong,
    /// The last sizes set, in device pixels, so unchanged sizes make no X request.
    clip_px: (u32, u32),
    window_px: (u32, u32),
}

static X11_SLOTS: Mutex<Vec<X11Slot>> = Mutex::new(Vec::new());

fn with_slot<T>(child: X11Child, f: impl FnOnce(&mut X11Slot) -> T) -> T {
    let mut slots = X11_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut slots[child.slot])
}

pub fn view_pointer(_window: &impl HasWindowHandle) -> usize {
    0
}

/// There is no colour-space probe on Linux yet.
pub fn layer_colour_space(_view: usize) -> String {
    "n/a".into()
}

impl Host {
    /// The web view's origin in the window, in points. Under X11 the page starts at the
    /// parent's origin (not checked on hardware); under Wayland it is measured.
    pub fn page_inset(&self, _viewport_h: f64) -> f64 {
        match self {
            Self::X11(_) => 0.0,
            Self::Wayland(host) => host.origin().1,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::X11(host) => format!("main window X11 {:#x}, screen {}", host.window, host.screen),
            Self::Wayland(host) => host.describe(),
        }
    }

    pub fn new(window: &WebviewWindow) -> Result<Self, String> {
        match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
            RawWindowHandle::Xlib(_) => X11Host::new(window).map(Self::X11),
            RawWindowHandle::Wayland(_) => wayland::host(window).map(Self::Wayland),
            _ => Err("the window is neither X11 nor Wayland".into()),
        }
    }

    /// Mode B's child, over the pane.
    pub fn add_child(&self) -> Result<Child, String> {
        match self {
            Self::X11(host) => make_child(host.display, host.window).map(Child::X11),
            Self::Wayland(host) => host.child(false).map(Child::Wayland),
        }
    }

    /// Whether mode A can draw here. Under X11 it cannot: the preview would draw on the main X
    /// window, the same window WebKitGTK paints the page into, and a child window would cover the
    /// page rather than sit under it.
    pub fn mode_a_supported(&self) -> bool {
        match self {
            Self::X11(_) => false,
            Self::Wayland(_) => true,
        }
    }

    /// Mode A's child under the page. X11 has none: mode A draws on the main window there.
    pub fn under_page_child(&self) -> Result<Option<Child>, String> {
        match self {
            Self::X11(_) => Ok(None),
            Self::Wayland(host) => host.child(true).map(|child| Some(Child::Wayland(child))),
        }
    }

    /// Positions the child over `pane`, in points from the web view's origin.
    pub fn place(&self, child: Child, pane: Rect, _viewport: (f64, f64), dpr: f64) {
        match (self, child) {
            (Self::X11(_), Child::X11(child)) => place_x11(child, pane, dpr),
            (Self::Wayland(host), Child::Wayland(child)) => host.place(child, pane),
            _ => {}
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

/// Runs `wayland::pump` on the main thread every 100 ms (see `native::keep_events_flowing`).
pub fn keep_events_flowing(app: AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("wayland-pump".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                if app.run_on_main_thread(wayland::pump).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("[spike] could not start the Wayland pump: {error}");
    }
}

/// A child covering a renderer window's content (mode C): a subsurface on Wayland, an X11 child
/// window on X11 (the surface is never the window itself).
pub fn content_child(window: &Window) -> Result<Option<Child>, String> {
    match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
        RawWindowHandle::Wayland(_) => wayland::content_child(window).map(|child| Some(Child::Wayland(child))),
        RawWindowHandle::Xlib(handle) => {
            let RawDisplayHandle::Xlib(display) = super::instance_display()? else {
                return Err("the instance's display is not Xlib".into());
            };
            let display = display.display.ok_or("the X display is null")?;
            make_child(display.as_ptr() as usize, handle.window).map(|child| Some(Child::X11(child)))
        }
        _ => Ok(None),
    }
}

/// Makes the two X11 windows of a child under `parent`, on `display`. Mapped at 1x1 until the
/// first placement and fit.
fn make_child(display: usize, parent: c_ulong) -> Result<X11Child, String> {
    let ptr = display as *mut c_void;
    // SAFETY: the display connection is open while the app runs, and the parent is a live window
    // on it.
    let clip = unsafe { XCreateSimpleWindow(ptr, parent, 0, 0, 1, 1, 0, 0, 0) };
    if clip == 0 {
        return Err("XCreateSimpleWindow failed for the preview's clip window".into());
    }
    let window = unsafe { XCreateSimpleWindow(ptr, clip, 0, 0, 1, 1, 0, 0, 0) };
    if window == 0 {
        return Err("XCreateSimpleWindow failed for the preview's surface window".into());
    }
    unsafe {
        XMapRaised(ptr, clip);
        XMapWindow(ptr, window);
        XFlush(ptr);
    }
    let mut slots = X11_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots.push(X11Slot {
        display,
        clip,
        window,
        clip_px: (1, 1),
        window_px: (1, 1),
    });
    Ok(X11Child {
        slot: slots.len() - 1,
    })
}

impl X11Host {
    pub fn new(window: &WebviewWindow) -> Result<Self, String> {
        let RawWindowHandle::Xlib(handle) =
            window.window_handle().map_err(|e| e.to_string())?.as_raw()
        else {
            return Err("mode B needs an X11 window".into());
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
}

/// Moves an X11 child's clip over the pane. X positions are device pixels of the parent; the
/// size follows in `fit`.
fn place_x11(child: X11Child, pane: Rect, dpr: f64) {
    let px = |css: f64| (css * dpr).round() as c_int;
    with_slot(child, |slot| {
        // SAFETY: the windows were made on this display and are never destroyed.
        unsafe {
            XMoveWindow(slot.display as *mut c_void, slot.clip, px(pane.x), px(pane.y));
            XFlush(slot.display as *mut c_void);
        }
    });
}

impl Child {
    /// Sizes the child for a frame: `need` is the drawn size in device pixels, `bucket` the surface's.
    /// X11 resizes its clip to the need and its surface window to the bucket (only when either
    /// changes). Wayland sizes its subsurface in `place` and crops in `set_crop`.
    pub fn fit(&self, need: (u32, u32), bucket: (u32, u32)) {
        if let Self::X11(child) = self {
            with_slot(*child, |slot| {
                let display = slot.display as *mut c_void;
                // SAFETY: as in `place_x11`.
                unsafe {
                    if slot.clip_px != need {
                        XResizeWindow(display, slot.clip, need.0.max(1), need.1.max(1));
                        slot.clip_px = need;
                    }
                    if slot.window_px != bucket {
                        XResizeWindow(display, slot.window, bucket.0.max(1), bucket.1.max(1));
                        slot.window_px = bucket;
                    }
                    XFlush(display);
                }
            });
        }
    }

    /// The surface uses the instance's display handle, which wgpu requires to match the
    /// instance's. The X window is an XID and the subsurface a `wl_proxy`; both are valid on
    /// the connection the instance was made on.
    pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
        let raw_window_handle = match self {
            Self::X11(child) => {
                RawWindowHandle::Xlib(XlibWindowHandle::new(with_slot(*child, |slot| slot.window)))
            }
            Self::Wayland(child) => {
                RawWindowHandle::Wayland(WaylandWindowHandle::new(wayland::surface_ptr(*child)?))
            }
        };
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(super::instance_display()?),
            raw_window_handle,
        };
        // SAFETY: the child and the display connection outlive the surface.
        unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
    }

    pub fn view_pointer(&self) -> usize {
        0
    }

    /// The pixel scale the child's swapchain is sized at, when the compositor has given one.
    pub fn pixel_scale(&self) -> Option<f64> {
        match self {
            Self::X11(_) => None,
            Self::Wayland(child) => wayland::scale(*child),
        }
    }

    /// The child's size in points, as last placed. Mode C's renderer sizes its swapchain to it
    /// (X11 children are sized by the window, so they report nothing here).
    pub fn size(&self) -> (f64, f64) {
        match self {
            Self::X11(_) => (0.0, 0.0),
            Self::Wayland(child) => wayland::size(*child),
        }
    }

    /// Crops the child's buffer to its top-left `w` x `h` pixels for the next present. X11
    /// children keep exact sizes, so there is nothing to crop.
    pub fn set_crop(&self, w: u32, h: u32) {
        match self {
            Self::X11(_) => {}
            Self::Wayland(child) => wayland::set_crop(*child, w, h),
        }
    }
}
