//! Platform code for mode B: a native view laid over the pane. Only macOS is implemented;
//! the other platforms report that mode B is unavailable.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{c_char, c_void};
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{NSEvent, NSView, NSWindowOrderingMode};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use raw_window_handle::{
        AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    use crate::stats::{STATS, Rect};

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceGetName(space: *const c_void) -> *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCStringPtr(string: *const c_void, encoding: u32) -> *const c_char;
    }

    const UTF8: u32 = 0x0800_0100;

    /// The child view's pointer, and the window's content view it sits in. Both are leaked
    /// on purpose: the views live as long as the window does.
    #[derive(Clone, Copy)]
    pub struct ChildView {
        view: usize,
        content: usize,
    }

    // The pointers are only dereferenced on the main thread, where AppKit objects belong.
    unsafe impl Send for ChildView {}
    unsafe impl Sync for ChildView {}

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

    pub fn add_child_view(content: *mut c_void) -> Result<ChildView, String> {
        let mtm = MainThreadMarker::new().ok_or("the child view must be made on the main thread")?;
        let content_view = unsafe { &*(content as *const NSView) };
        let view: Retained<PaneView> =
            unsafe { msg_send![PaneView::alloc(mtm), initWithFrame: NSRect::ZERO] };
        view.setWantsLayer(true);
        content_view.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Above, None);
        Ok(ChildView {
            view: Retained::into_raw(view) as usize,
            content: content as usize,
        })
    }

    /// Frames the child view at `rect` (CSS pixels, top-left origin) in the content view.
    pub fn place(child: ChildView, rect: Rect) {
        let content = unsafe { &*(child.content as *const NSView) };
        let view = unsafe { &*(child.view as *const NSView) };
        let height = content.bounds().size.height;
        let y = if content.isFlipped() {
            rect.y
        } else {
            height - rect.y - rect.h
        };
        view.setFrame(NSRect::new(
            NSPoint::new(rect.x, y),
            NSSize::new(rect.w, rect.h),
        ));
    }

    pub fn child_surface(
        instance: &wgpu::Instance,
        child: ChildView,
    ) -> Result<wgpu::Surface<'static>, String> {
        let view = NonNull::new(child.view as *mut c_void).ok_or("the child view is null")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::AppKit(AppKitDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(view)),
        };
        unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())
    }

    /// The view a surface was made on, as a pointer that can cross to the main thread.
    pub fn child_view_ptr(child: ChildView) -> usize {
        child.view
    }

    /// The colour space of the Metal layer wgpu attached to a view, as CoreGraphics names it.
    /// wgpu adds a `CAMetalLayer` as a sublayer of the view's own layer, so the sublayers are
    /// searched. Only meaningful once the surface is configured.
    pub fn layer_colour_space(view: usize) -> String {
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
                let has_colour_space: bool =
                    msg_send![sublayer, respondsToSelector: sel!(colorspace)];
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
                return std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned();
            }
            format!("no metal layer among {count} sublayers")
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::ffi::c_void;

    use crate::stats::Rect;

    #[derive(Clone, Copy)]
    pub struct ChildView;

    const UNAVAILABLE: &str = "mode B has a native child view on macOS only; Windows (child HWND) and Linux (subsurface or gtk overlay) are not implemented in this spike";

    pub fn add_child_view(_content: *mut c_void) -> Result<ChildView, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn place(_child: ChildView, _rect: Rect) {}

    pub fn child_surface(
        _instance: &wgpu::Instance,
        _child: ChildView,
    ) -> Result<wgpu::Surface<'static>, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn child_view_ptr(_child: ChildView) -> usize {
        0
    }

    pub fn layer_colour_space(_view: usize) -> String {
        "n/a".into()
    }
}

pub use imp::{ChildView, add_child_view, child_surface, child_view_ptr, layer_colour_space, place};
