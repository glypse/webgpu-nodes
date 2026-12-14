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
use std::sync::Mutex;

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
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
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
    /// The window and web view widgets, as an index into `WIDGETS`: the origin is measured
    /// from them at each placement, since the layout changes after the window is built.
    widgets: usize,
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
delegate_noop!(State: ignore WpFractionalScaleManagerV1);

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

/// The user data of a `wp_fractional_scale_v1`: the slot it belongs to.
impl Dispatch<WpFractionalScaleV1, usize> for State {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(preferred) = SCALES.lock().unwrap_or_else(|e| e.into_inner()).get_mut(*slot)
        {
            *preferred = Some(scale);
        }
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
    /// Our own queue: only this module dispatches it (`pump`), on the main thread.
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    viewporter: WpViewporter,
    /// The fractional-scale manager, when the compositor offers `wp_fractional_scale_manager_v1`.
    fractional: Option<WpFractionalScaleManagerV1>,
    slots: Vec<Slot>,
}

/// Each subsurface's viewport, indexed like the session's slots, so the render thread can crop
/// the buffer (`set_crop`). A request on a proxy is queued on the display it was made on, so a
/// crop sent just before a present applies with that frame's commit.
static VIEWPORTS: Mutex<Vec<WpViewport>> = Mutex::new(Vec::new());

/// Each subsurface's size in points, indexed like the slots. The renderer thread reads it to
/// size the swapchain to the subsurface, so the buffer and the destination agree.
static SIZES: Mutex<Vec<(f64, f64)>> = Mutex::new(Vec::new());

/// Each subsurface's preferred scale in 120ths, indexed like the slots, as the compositor last
/// sent it. Set by the event queue on the main thread; `scale` reads it on the render thread.
static SCALES: Mutex<Vec<Option<u32>>> = Mutex::new(Vec::new());

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// Each host's GTK window and, for the main window, its web view widget. Kept on the main
    /// thread.
    static WIDGETS: RefCell<Vec<(gtk::ApplicationWindow, Option<gtk::Widget>)>> = const { RefCell::new(Vec::new()) };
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
        // Optional: without it the page's device pixel ratio sizes the swapchain.
        let fractional: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
        queue.roundtrip(&mut State).map_err(|e| e.to_string())?;
        *slot = Some(Session {
            display: display.as_ptr() as usize,
            conn,
            queue,
            qh,
            compositor,
            subcompositor,
            viewporter,
            fractional,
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

/// The content's offset inside its toplevel surface. With client-side decorations the surface
/// is bigger than the window's allocation by the shadow, split evenly.
fn content_offset(gtk: &gtk::ApplicationWindow) -> (f64, f64) {
    let (surface_w, surface_h) = gtk
        .window()
        .map_or((0, 0), |w| (w.width(), w.height()));
    let alloc = gtk.allocation();
    let x = f64::from((surface_w - alloc.width()).max(0)) / 2.0;
    let y = f64::from((surface_h - alloc.height()).max(0)) / 2.0;
    (x, y)
}

/// The web view's widget, found by its GType name in the widget tree.
fn find_webview(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.type_().name().contains("WebKitWebView") {
        return Some(widget.clone());
    }
    let container = widget.downcast_ref::<gtk::Container>()?;
    container.children().iter().find_map(find_webview)
}

/// Where the web view's origin sits in the toplevel surface now, in points.
fn measure(widgets: usize) -> (f64, f64) {
    WIDGETS.with(|cell| {
        let list = cell.borrow();
        let Some((gtk, webview)) = list.get(widgets) else {
            return (0.0, 0.0);
        };
        let Some(webview) = webview else {
            return (0.0, 0.0);
        };
        let (inner_x, inner_y) = webview.translate_coordinates(gtk, 0, 0).unwrap_or((0, 0));
        let (shadow_x, shadow_y) = content_offset(gtk);
        if std::env::var_os("SPIKE_LOG").is_some() {
            let surface = gtk.window().map(|w| (w.width(), w.height(), w.scale_factor()));
            let alloc = gtk.allocation();
            let web = webview.allocation();
            eprintln!(
                "[spike] surface {surface:?}, window alloc {},{} {}x{}, web view alloc {},{} {}x{}, translated {inner_x},{inner_y}, shadow {shadow_x},{shadow_y}",
                alloc.x(), alloc.y(), alloc.width(), alloc.height(),
                web.x(), web.y(), web.width(), web.height(),
            );
        }
        (shadow_x + f64::from(inner_x), shadow_y + f64::from(inner_y))
    })
}

/// Connects on the main window's display and keeps its widgets to measure the web view's
/// place in its toplevel surface.
pub fn host(window: &WebviewWindow) -> Result<Host, String> {
    let (display, parent) = handles(window, window.display_handle().map_err(|e| e.to_string())?.as_raw())?;
    connect(display)?;
    let gtk = window.gtk_window().map_err(|e| e.to_string())?;
    let webview = find_webview(gtk.upcast_ref()).ok_or("no WebKit view in the window")?;
    let widgets = WIDGETS.with(|cell| {
        let mut list = cell.borrow_mut();
        list.push((gtk, Some(webview)));
        list.len() - 1
    });
    Ok(Host { parent, widgets })
}

impl Host {
    /// The web view's origin in the toplevel surface, in points: the page inset.
    pub fn origin(&self) -> (f64, f64) {
        measure(self.widgets)
    }

    pub fn describe(&self) -> String {
        let origin = self.origin();
        format!(
            "main window Wayland surface {:#x}, web view origin ({:.1}, {:.1}) pt",
            self.parent, origin.0, origin.1
        )
    }

    /// A subsurface of the main window's toplevel, under the page (`below`) or over it.
    pub fn child(&self, below: bool) -> Result<Child, String> {
        make_child(self.parent, below)
    }

    /// Moves the subsurface to `pane` (points, from the web view's origin).
    pub fn place(&self, child: Child, pane: Rect) {
        let origin = self.origin();
        place_child(
            child,
            (origin.0 + pane.x, origin.1 + pane.y),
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
        let slot = session.slots.len();
        // The preferred scale arrives as an event on this object (user data: the slot). The
        // proxy needs no handle of its own: it lives until the session ends.
        if let Some(manager) = session.fractional.as_ref() {
            manager.get_fractional_scale(&surface, &session.qh, slot);
        }
        // Desynchronised: the preview's own commits (its frames) apply at once, not at the
        // toplevel's next commit.
        subsurface.set_desync();
        if below {
            subsurface.place_below(&parent);
        } else {
            subsurface.place_above(&parent);
        }
        session.conn.flush().map_err(|e| e.to_string())?;
        VIEWPORTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(viewport.clone());
        SIZES.lock().unwrap_or_else(|e| e.into_inner()).push((0.0, 0.0));
        SCALES.lock().unwrap_or_else(|e| e.into_inner()).push(None);
        session.slots.push(Slot {
            parent,
            surface,
            subsurface,
            viewport,
        });
        Ok(Child { slot })
    })
}

/// Places the subsurface at `(x, y)` and sizes it to `size`, both in points. The viewport maps
/// the swapchain's device pixels onto that size, so fractional scale factors work.
fn place_child(child: Child, (x, y): (f64, f64), (w, h): (f64, f64)) {
    if let Some(size) = SIZES.lock().unwrap_or_else(|e| e.into_inner()).get_mut(child.slot) {
        *size = (w, h);
    }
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

/// Crops the subsurface's buffer to its top-left `w` x `h` pixels: `wp_viewport.set_source`, in
/// buffer pixels. The render thread calls it just before presenting, so it applies with that
/// frame's commit.
pub fn set_crop(child: Child, w: u32, h: u32) {
    let viewports = VIEWPORTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(viewport) = viewports.get(child.slot) {
        viewport.set_source(0.0, 0.0, f64::from(w), f64::from(h));
    }
}

/// The subsurface's `wl_surface` as a `wl_proxy` pointer, for wgpu.
pub fn surface_ptr(child: Child) -> Result<NonNull<c_void>, String> {
    with_session(|session| {
        NonNull::new(session.slots[child.slot].surface.id().as_ptr().cast())
            .ok_or_else(|| "the subsurface was destroyed".into())
    })
}

/// The content area of a renderer window: the box that holds the web view container, which GTK
/// lays out below the header bar and inside the shadow. As `(x, y, w, h)` in points from the
/// toplevel surface's origin.
fn content_rect(gtk: &gtk::ApplicationWindow) -> (f64, f64, f64, f64) {
    let alloc = gtk.allocation();
    let (shadow_x, shadow_y) = content_offset(gtk);
    let Some(content) = gtk.child() else {
        return (shadow_x, shadow_y, f64::from(alloc.width()), f64::from(alloc.height()));
    };
    let area = content.allocation();
    let (x, y) = content
        .translate_coordinates(gtk, 0, 0)
        .unwrap_or((area.x(), area.y()));
    (
        shadow_x + f64::from(x),
        shadow_y + f64::from(y),
        f64::from(area.width()),
        f64::from(area.height()),
    )
}

/// Places a renderer window's subsurface over its content area, as measured now.
fn place_content(child: Child, gtk: &gtk::ApplicationWindow) {
    let (x, y, w, h) = content_rect(gtk);
    if std::env::var_os("SPIKE_LOG").is_some() {
        eprintln!("[spike] renderer content at {x},{y} {w}x{h} pt");
    }
    place_child(child, (x, y), (w, h));
}

/// A subsurface over a renderer window's content area (below its header bar), for mode C. It
/// is re-measured and re-placed on every size allocation, since the layout is not final at
/// setup.
pub fn content_child(window: &Window) -> Result<Child, String> {
    let gtk = window.gtk_window().map_err(|e| e.to_string())?;
    let (display, parent) = handles(window, window.display_handle().map_err(|e| e.to_string())?.as_raw())?;
    connect(display)?;
    let child = make_child(parent, false)?;
    place_content(child, &gtk);
    gtk.connect_size_allocate(move |gtk, _| place_content(child, gtk));
    Ok(child)
}

/// Dispatches the session's queue, so a preferred scale the compositor has sent is recorded.
/// Runs on the main thread, from `keep_events_flowing`.
pub fn pump() {
    let _ = with_session(|session| {
        session
            .queue
            .dispatch_pending(&mut State)
            .map(|_| ())
            .map_err(|e| e.to_string())
    });
}

/// The subsurface's preferred fractional scale, when the compositor has sent one: the swapchain
/// is sized at points x scale. `None` until the event arrives (or without the protocol).
pub fn scale(child: Child) -> Option<f64> {
    SCALES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(child.slot)
        .copied()
        .flatten()
        .map(|preferred| f64::from(preferred) / 120.0)
}

/// The subsurface's size in points, as last placed.
pub fn size(child: Child) -> (f64, f64) {
    SIZES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(child.slot)
        .copied()
        .unwrap_or((0.0, 0.0))
}
