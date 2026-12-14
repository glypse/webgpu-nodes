//! The native side of the preview: the main window's native container (`Host`) and the child
//! mode B draws into (`Child`). Each platform has its own file; the rest of the spike uses only
//! the items here.
//!
//! Everything that touches a native view or window runs on the main thread. Layouts are in
//! points (CSS pixels) with a top-left origin, relative to the top-left of the surface.

use std::sync::Mutex;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
};
use tauri::{AppHandle, WebviewWindow};

use crate::stats::Rect;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
compile_error!("desktop-spike runs on macOS, Windows and Linux only");

pub use platform::{Child, Host, layer_colour_space, view_pointer};

/// Mode A's child under the page, where mode A needs one: Wayland, whose main window is the
/// toplevel that GTK draws. Elsewhere mode A draws on the main window itself.
pub fn under_page_child(host: &Host) -> Result<Option<Child>, String> {
    #[cfg(target_os = "linux")]
    {
        host.under_page_child()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = host;
        Ok(None)
    }
}

/// Whether mode A can draw in this host's window. Only X11 says no (see `Host::mode_a_supported`).
pub fn mode_a_supported(host: &Host) -> bool {
    #[cfg(target_os = "linux")]
    {
        host.mode_a_supported()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = host;
        true
    }
}

/// The pixel scale a child's swapchain is sized at, when the compositor has said which (the
/// preferred fractional scale on Wayland). `None` elsewhere, and until the compositor says.
pub fn pixel_scale(child: Child) -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        child.pixel_scale()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = child;
        None
    }
}

/// Keeps the Wayland session's events dispatched: the preferred scale arrives on the session's
/// own queue, which only the main thread may dispatch, so a timer on the main thread does it.
/// Does nothing on other platforms, and nothing on X11 (no session).
pub fn keep_events_flowing(app: &AppHandle) {
    #[cfg(target_os = "linux")]
    platform::keep_events_flowing(app.clone());
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
    }
}

/// Mode C's child covering the renderer window's content, where a window's surface must not
/// be the wgpu target directly (Wayland). Elsewhere the window itself is the target.
pub fn content_child(window: &tauri::Window) -> Result<Option<Child>, String> {
    #[cfg(target_os = "linux")]
    {
        platform::content_child(window)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        Ok(None)
    }
}

/// Where the preview is drawn: the surface's size, and the pane inside it, both in points.
/// `dpr` is the device pixel ratio the pane was measured at.
#[derive(Clone, Copy, Debug, Default)]
pub struct Layout {
    pub surface: (f64, f64),
    pub pane: Rect,
    pub dpr: f64,
}

/// The latest layout. The main thread writes it when the page reports the pane; the renderer
/// reads it every frame.
pub static LAYOUT: Mutex<Layout> = Mutex::new(Layout {
    surface: (0.0, 0.0),
    pane: Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    },
    dpr: 1.0,
});

/// The window's display connection, for the instance. Raw handles hold pointers, so they are
/// not `Send` on their own; the connection belongs to the main window and lives as long as the app.
#[derive(Debug)]
struct Display(RawDisplayHandle);

// SAFETY: the display connection is owned by the main window, which outlives the renderer thread.
unsafe impl Send for Display {}
unsafe impl Sync for Display {}

impl HasDisplayHandle for Display {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the handle came from the main window, which is alive while the app runs.
        Ok(unsafe { DisplayHandle::borrow_raw(self.0) })
    }
}

/// The wgpu instance description for a window's platform. The display handle lets wgpu choose
/// the surface extensions it needs (Xlib, Wayland, Win32 or Metal).
pub fn instance_descriptor(window: &WebviewWindow) -> Result<wgpu::InstanceDescriptor, String> {
    let raw = window.display_handle().map_err(|e| e.to_string())?.as_raw();
    *INSTANCE_DISPLAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Display(raw));
    Ok(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
        Box::new(Display(raw)),
    ))
}

/// The display handle the instance was made with. Surfaces must use it too: wgpu compares the
/// two, and a window's own display handle can name a different connection (on X11 it did).
static INSTANCE_DISPLAY: Mutex<Option<Display>> = Mutex::new(None);

/// The display handle the instance was made with, for a surface on any window of the app.
pub fn instance_display() -> Result<RawDisplayHandle, String> {
    INSTANCE_DISPLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|d| d.0)
        .ok_or_else(|| "the instance has no display handle".to_string())
}

/// A surface for a window, on the instance's display connection.
pub fn window_surface(
    instance: &wgpu::Instance,
    window: &impl HasWindowHandle,
) -> Result<wgpu::Surface<'static>, String> {
    let display = instance_display()?;
    let raw_window_handle = window.window_handle().map_err(|e| e.to_string())?.as_raw();
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(display),
        raw_window_handle,
    };
    // SAFETY: the window and the display connection outlive the surface: the windows live as
    // long as the app, and the display is the main window's.
    unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
}
