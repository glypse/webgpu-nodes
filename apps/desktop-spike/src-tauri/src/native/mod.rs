//! The native side of the preview: the main window's native container (`Host`) and the child
//! mode B draws into (`Child`). Each platform has its own file; the rest of the spike uses only
//! the items here.
//!
//! Everything that touches a native view or window runs on the main thread. Layouts are in
//! points (CSS pixels) with a top-left origin, relative to the top-left of the surface.

use std::sync::Mutex;

use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle};
use tauri::WebviewWindow;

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
    Ok(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
        Box::new(Display(raw)),
    ))
}
