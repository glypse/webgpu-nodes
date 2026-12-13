//! Wayland: each preview is a `wl_subsurface` of a window's toplevel `wl_surface`. GTK keeps
//! drawing the toplevel, and wgpu's swapchain gets a surface of its own, so the two never attach
//! buffers to the same `wl_surface` (the cause of the protocol error the spike hit when wgpu
//! took the toplevel directly).
//!
//! The connection is GDK's `wl_display`, wrapped with `Backend::from_foreign_display`, not a
//! new connection. The registry and the objects made here live on their own event queue, so
//! events for GDK's objects stay on GDK's queue and only this module dispatches its own.
//!
//! Everything here runs on the main thread: the session is thread-local, and the objects are
//! only touched from the main thread (`make_surface` and `place` run there).

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

use gtk::prelude::*;
use raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle, WaylandWindowHandle,
};
use tauri::{Window, WebviewWindow};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor, wl_registry::WlRegistry,
        wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

use crate::stats::Rect;

/// Where a window's content sits inside its toplevel `wl_surface`, in logical points. GTK's
/// client-side decorations put a shadow around the content and the page below the header bar,
/// so the content origin is not the surface origin.
#[derive(Clone, Copy, Debug)]
pub struct Host {
    /// The toplevel `wl_surface` (a `wl_proxy` pointer), used as the subsurface parent.
    parent: usize,
    /// Where the web view's origin sits in the toplevel surface, in logical points.
    origin: (f64, f64),
    /// The window's scale factor, from GDK.
    scale: i32,
}

/// A subsurface, as an index into the session's slots (so it can be copied like the X11 one).
#[derive(Clone, Copy, Debug)]
pub struct Child {
    slot: usize,
}

struct State;

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSubcompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlSubsurface);
delegate_noop!(State: ignore WpViewporter);
delegate_noop!(State: ignore WpViewport);

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// One subsurface and the toplevel it is attached to.
struct Slot {
    parent: WlSurface,
    surface: WlSurface,
    subsurface: WlSubsurface,
    /// Maps the swapchain's pixels to the subsurface's size in points.
    viewport: WpViewport,
}

struct Session {
    /// The `wl_display` the connection wraps, as an address.
    display: usize,
    conn: Connection,
    /// Kept alive: the objects made on it dispatch here, never on GDK's queue.
    _queue: EventQueue<State>,
    qh: QueueHandle<State>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    slots: Vec<Slot>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn with_session<T>(f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
    SESSION.with(|cell| {
        let mut slot = cell.borrow_mut();
        let session = slot
            .as_mut()
            .ok_or("the Wayland session is not connected")?;
        f(session)
    })
}

/// Connects on GDK's display, once. Later calls must name the same display.
fn connect(display: NonNull<c_void>) -> Result<(), String> {
    SESSION.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(session) = slot.as_ref() {
            return if session.display == display.as_ptr() as usize {
                Ok(())
            } else {
                Err("the window's Wayland display changed".into())
            };
        }
        // SAFETY: the display is GDK's, open for the life of the app; the backend only borrows it.
        let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let compositor: WlCompositor = globals
            .bind(&qh, 1..=6, ())
            .map_err(|e| format!("no wl_compositor: {e}"))?;
        let subcompositor: WlSubcompositor = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("no wl_subcompositor: {e}"))?;
        let viewporter: WpViewporter = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("no wp_viewporter: {e}"))?;
        queue.roundtrip(&mut State).map_err(|e| e.to_string())?;
        *slot = Some(Session {
            display: display.as_ptr() as usize,
            conn,
            _queue: queue,
            qh,
            compositor,
            subcompositor,
            viewporter,
            slots: Vec::new(),
        });
        Ok(())
    })
}

/// The window's Wayland display and toplevel surface, from its raw handles.
fn handles(window: &impl HasWindowHandle, display: RawDisplayHandle) -> Result<(NonNull<c_void>, usize), String> {
    let RawDisplayHandle::Wayland(display) = display else {
        return Err("the window's display is not Wayland".into());
    };
    let RawWindowHandle::Wayland(WaylandWindowHandle { surface, .. }) =
        window.window_handle().map_err(|e| e.to_string())?.as_raw()
    else {
        return Err("the window's handle is not Wayland".into());
    };
    Ok((display.display, surface.as_ptr() as usize))
}

/// The GTK window's scale factor and the content's offset inside its toplevel surface. With
/// client-side decorations the surface is bigger than the content, by the shadow, split evenly.
fn content_offset(gtk: &gtk::ApplicationWindow) -> (f64, f64, i32) {
    let scale = gtk.window().map_or(1, |w| w.scale_factor().max(1));
    let (surface_w, surface_h) = gtk
        .window()
        .map_or((0, 0), |w| (w.width(), w.height()));
    let alloc = gtk.allocation();
    let x = f64::from((surface_w - alloc.width()).max(0)) / 2.0;
    let y = f64::from((surface_h - alloc.height()).max(0)) / 2.0;
    (x, y, scale)
}

/// The web view's widget, found by its GType name in the widget tree.
fn find_webview(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.type_().name().contains("WebKitWebView") {
        return Some(widget.clone());
    }
    let container = widget.downcast_ref::<gtk::Container>()?;
    container.children().iter().find_map(find_webview)
}

/// Connects on the main window's display and measures where its web view sits in its toplevel
/// surface.
pub fn host(window: &WebviewWindow) -> Result<Host, String> {
    let (display, parent) = handles(window, window.display_handle().map_err(|e| e.to_string())?.as_raw())?;
    connect(display)?;
    let gtk = window.gtk_window().map_err(|e| e.to_string())?;
    let webview = find_webview(gtk.upcast_ref()).ok_or("no WebKit view in the window")?;
    let (inner_x, inner_y) = webview
        .translate_coordinates(&gtk, 0, 0)
        .ok_or("the web view is not inside its window")?;
    let (shadow_x, shadow_y, scale) = content_offset(&gtk);
    Ok(Host {
        parent,
        origin: (
            shadow_x + f64::from(inner_x),
            shadow_y + f64::from(inner_y),
        ),
        scale,
    })
}

impl Host {
    /// The web view's origin in the toplevel surface, in points: the page inset.
    pub fn origin(&self) -> (f64, f64) {
        self.origin
    }

    pub fn describe(&self) -> String {
        format!(
            "main window Wayland surface {:#x}, web view origin ({:.1}, {:.1}) pt, scale {}",
            self.parent, self.origin.0, self.origin.1, self.scale
        )
    }

    /// A subsurface of the main window's toplevel, under the page (`below`) or over it.
    pub fn child(&self, below: bool) -> Result<Child, String> {
        make_child(self.parent, below)
    }

    /// Moves the subsurface to `pane` (points, from the web view's origin).
    pub fn place(&self, child: Child, pane: Rect) {
        place_child(
            child,
            (self.origin.0 + pane.x, self.origin.1 + pane.y),
            (pane.w, pane.h),
        );
    }
}

fn make_child(parent: usize, below: bool) -> Result<Child, String> {
    with_session(|session| {
        // SAFETY: the parent is the window's toplevel surface, alive while the app runs.
        let parent_id = unsafe {
            ObjectId::from_ptr(WlSurface::interface(), parent as *mut _)
        }
        .map_err(|_| "the toplevel is not a wl_surface")?;
        let parent = WlSurface::from_id(&session.conn, parent_id).map_err(|e| e.to_string())?;
        let surface = session.compositor.create_surface(&session.qh, ());
        let subsurface = session
            .subcompositor
            .get_subsurface(&surface, &parent, &session.qh, ());
        let viewport = session.viewporter.get_viewport(&surface, &session.qh, ());
        // Desynchronised: the preview's own commits (its frames) apply at once, not at the
        // toplevel's next commit.
        subsurface.set_desync();
        if below {
            subsurface.place_below(&parent);
        } else {
            subsurface.place_above(&parent);
        }
        session.conn.flush().map_err(|e| e.to_string())?;
        session.slots.push(Slot {
            parent,
            surface,
            subsurface,
            viewport,
        });
        Ok(Child {
            slot: session.slots.len() - 1,
        })
    })
}

/// Places the subsurface at `(x, y)` and sizes it to `size`, both in points. The viewport maps
/// the swapchain's device pixels onto that size, so fractional scale factors work.
fn place_child(child: Child, (x, y): (f64, f64), (w, h): (f64, f64)) {
    let _ = with_session(|session| {
        let slot = &session.slots[child.slot];
        slot.subsurface
            .set_position(x.round() as i32, y.round() as i32);
        slot.viewport
            .set_destination(w.round().max(1.0) as i32, h.round().max(1.0) as i32);
        slot.parent.commit();
        session.conn.flush().map_err(|e| e.to_string())
    });
}

/// The subsurface's `wl_surface` as a `wl_proxy` pointer, for wgpu.
pub fn surface_ptr(child: Child) -> Result<NonNull<c_void>, String> {
    with_session(|session| {
        NonNull::new(session.slots[child.slot].surface.id().as_ptr().cast())
            .ok_or_else(|| "the subsurface was destroyed".into())
    })
}

/// A subsurface covering a window's whole content, for mode C's renderer window. Its origin
/// is the content's offset in the toplevel surface.
pub fn content_child(window: &Window) -> Result<Child, String> {
    let gtk = window.gtk_window().map_err(|e| e.to_string())?;
    let (display, parent) = handles(window, window.display_handle().map_err(|e| e.to_string())?.as_raw())?;
    connect(display)?;
    let (x, y, _) = content_offset(&gtk);
    let alloc = gtk.allocation();
    let child = make_child(parent, false)?;
    place_child(
        child,
        (x, y),
        (f64::from(alloc.width()), f64::from(alloc.height())),
    );
    Ok(child)
}
