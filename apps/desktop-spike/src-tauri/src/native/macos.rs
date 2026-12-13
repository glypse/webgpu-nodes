//! macOS: the preview is an `NSView` (mode B) or the window's content view (mode A), placed
//! with the web view's own frame. The web view is found by class name, not assumed to fill the
//! content view.

use std::ffi::{c_char, c_void};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSView, NSWindowOrderingMode};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::WebviewWindow;

use super::Layout;
use crate::stats::{Rect, STATS};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceGetName(space: *const c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringGetCStringPtr(string: *const c_void, encoding: u32) -> *const c_char;
}

const UTF8: u32 = 0x0800_0100;

/// The window's content view. Leaked by Tauri for the life of the window.
#[derive(Clone, Copy)]
pub struct Host {
    content: usize,
}

/// Mode B's view, a subview of the content view placed over the pane.
#[derive(Clone, Copy)]
pub struct Child {
    view: usize,
}

// The pointers are only dereferenced on the main thread, where AppKit objects belong.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}
unsafe impl Send for Child {}
unsafe impl Sync for Child {}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "DesktopSpikePaneView"]
    struct PaneView;

    impl PaneView {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            forward(self, "down", event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            forward(self, "drag", event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            forward(self, "up", event);
        }
    }
);

/// Input over the child view never reaches the web view, so the view forwards it here.
fn forward(view: &PaneView, kind: &str, event: &NSEvent) {
    let location = event.locationInWindow();
    let point = view.convertPoint_fromView(location, None);
    STATS.pointer("native", kind, point.x, point.y);
}

/// The view a window's surface is drawn into (its content view), for the colour-space probe.
pub fn view_pointer(window: &impl HasWindowHandle) -> usize {
    match window.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::AppKit(handle)) => handle.ns_view.as_ptr() as usize,
        _ => 0,
    }
}

impl Host {
    /// The page's top inset below the web view, in points. See `page_inset`.
    pub fn page_inset(&self, viewport_h: f64) -> f64 {
        page_inset(self.content(), viewport_h)
    }

    pub fn new(window: &WebviewWindow) -> Result<Self, String> {
        let content = window.ns_view().map_err(|e| e.to_string())?;
        Ok(Self {
            content: content as usize,
        })
    }

    /// The content view's and web view's geometry, for checking the pane mapping by numbers.
    pub fn describe(&self) -> String {
        let content = self.content();
        let bounds = content.bounds();
        let web = match web_view(content) {
            Some(web) => {
                let frame = web.frame();
                format!(
                    "web view {} frame ({:.1}, {:.1}, {:.1} x {:.1}) flipped {}",
                    web.class().name().to_string_lossy(),
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                    web.isFlipped(),
                )
            }
            None => "no web view among the content view's subviews".into(),
        };
        format!(
            "content view {:.1} x {:.1} flipped {}; {web}",
            bounds.size.width,
            bounds.size.height,
            content.isFlipped(),
        )
    }

    fn content(&self) -> &NSView {
        // SAFETY: the content view belongs to the window, which lives as long as the app.
        unsafe { &*(self.content as *const NSView) }
    }

    /// Adds mode B's child view above the web view. Main thread only.
    pub fn add_child(&self) -> Result<Child, String> {
        let mtm =
            MainThreadMarker::new().ok_or("the child view must be made on the main thread")?;
        let content = self.content();
        let view: Retained<PaneView> =
            unsafe { objc2::msg_send![PaneView::alloc(mtm), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, None);
        Ok(Child {
            view: Retained::into_raw(view) as usize,
        })
    }

    /// Frames the child over the pane. Main thread only.
    pub fn place(&self, child: Child, pane: Rect, viewport: (f64, f64), _dpr: f64) {
        let content = self.content();
        let frame = pane_in_content(content, pane, page_inset(content, viewport.1));
        // SAFETY: the child was made as a subview of the content view and is never removed.
        let view = unsafe { &*(child.view as *const NSView) };
        view.setFrame(frame);
    }

    /// The surface covers the content view. The pane is given in its top-left coordinates.
    /// Main thread only, since it reads view geometry.
    pub fn layout(&self, pane: Rect, viewport: (f64, f64), dpr: f64) -> Layout {
        let content = self.content();
        let bounds = content.bounds();
        let frame = pane_in_content(content, pane, page_inset(content, viewport.1));
        let y = if content.isFlipped() {
            frame.origin.y - bounds.origin.y
        } else {
            bounds.origin.y + bounds.size.height - (frame.origin.y + frame.size.height)
        };
        Layout {
            surface: (bounds.size.width, bounds.size.height),
            pane: Rect {
                x: frame.origin.x - bounds.origin.x,
                y,
                w: frame.size.width,
                h: frame.size.height,
            },
            dpr,
        }
    }
}

impl Child {
    pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
        let view =
            std::ptr::NonNull::new(self.view as *mut c_void).ok_or("the child view is null")?;
        let display = raw_window_handle::AppKitDisplayHandle::new();
        let window = raw_window_handle::AppKitWindowHandle::new(view);
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(raw_window_handle::RawDisplayHandle::AppKit(display)),
            raw_window_handle: raw_window_handle::RawWindowHandle::AppKit(window),
        };
        // SAFETY: the child view lives as long as the window does, and the renderer only
        // uses the surface while the app runs.
        unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
    }

    /// The view's pointer, which crosses to the main thread for the colour-space read.
    pub fn view_pointer(&self) -> usize {
        self.view
    }
}

/// The distance from the web view's top to the page's layout viewport. With a full-size content
/// view the page starts below the title bar, which the web view overlaps; the page is
/// `viewport_h` tall and the web view is as tall as the content view, so the gap is the difference.
/// The page's own height is the only page-side measure, so this is the figure the pane is placed by.
pub fn page_inset(content: &NSView, viewport_h: f64) -> f64 {
    match web_view(content) {
        Some(web) if viewport_h > 0.0 => (web.bounds().size.height - viewport_h).max(0.0),
        _ => 0.0,
    }
}

/// The rectangle of `pane` (top-left origin, in the page's coordinates) in the content view's
/// own coordinates. The web view's frame is used, and the page starts `inset` below its top.
fn pane_in_content(content: &NSView, pane: Rect, inset: f64) -> NSRect {
    let space = web_view(content).unwrap_or(content);
    let bounds = space.bounds();
    let y = if space.isFlipped() {
        bounds.origin.y + inset + pane.y
    } else {
        bounds.origin.y + bounds.size.height - inset - pane.y - pane.h
    };
    let rect = NSRect::new(
        NSPoint::new(bounds.origin.x + pane.x, y),
        NSSize::new(pane.w, pane.h),
    );
    content.convertRect_fromView(rect, Some(space))
}

/// The content view's web view: a subview whose class is WebKit's or wry's `...WebView`.
fn web_view(content: &NSView) -> Option<&NSView> {
    // SAFETY: the subviews array and its elements stay alive while the content view holds them.
    unsafe {
        let subviews: *mut AnyObject = msg_send![content, subviews];
        let count: usize = msg_send![subviews, count];
        for index in 0..count {
            let view: *mut AnyObject = msg_send![subviews, objectAtIndex: index];
            let class: &AnyClass = (*view).class();
            if class.name().to_string_lossy().contains("WebView") {
                return Some(&*(view as *const NSView));
            }
        }
        None
    }
}

/// The colour space of the Metal layer wgpu attached to a view, as CoreGraphics names it.
/// wgpu adds a `CAMetalLayer` as a sublayer of the view's own layer, so the sublayers are
/// searched. Only meaningful once the surface is configured.
pub fn layer_colour_space(view: usize) -> String {
    // SAFETY: `view` is a live view pointer from this process; only read-only messages are sent.
    unsafe {
        let view = &*(view as *const AnyObject);
        let layer: *mut AnyObject = msg_send![view, layer];
        if layer.is_null() {
            return "no layer".into();
        }
        let sublayers: *mut AnyObject = msg_send![layer, sublayers];
        if sublayers.is_null() {
            return "no sublayers".into();
        }
        let count: usize = msg_send![sublayers, count];
        for index in 0..count {
            let sublayer: *mut AnyObject = msg_send![sublayers, objectAtIndex: index];
            let has_colour_space: bool = msg_send![sublayer, respondsToSelector: sel!(colorspace)];
            if !has_colour_space {
                continue;
            }
            let space: *const c_void = msg_send![sublayer, colorspace];
            if space.is_null() {
                return "none set (system default)".into();
            }
            let name = CGColorSpaceGetName(space);
            if name.is_null() {
                return "unnamed".into();
            }
            let text = CFStringGetCStringPtr(name, UTF8);
            if text.is_null() {
                return "unnamed".into();
            }
            return std::ffi::CStr::from_ptr(text)
                .to_string_lossy()
                .into_owned();
        }
        format!("no metal layer among {count} sublayers")
    }
}
