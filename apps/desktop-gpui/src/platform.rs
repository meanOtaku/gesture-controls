//! What GPUI 0.2.2 cannot do to a window itself: let clicks pass through it, and move it.
//!
//! The Tauri app gets both from `tauri::WebviewWindow` (`set_ignore_cursor_events`, `set_position`). Here they go
//! through the window's native handle. Only macOS is done in this spike; Windows (`WS_EX_TRANSPARENT`,
//! `SetWindowPos`) and Linux (X11 input shape, no Wayland positioning at all) are the same size of work each.

use gpui::{Pixels, Point, Window};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSPoint, NSRect};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    fn ns_window(window: &gpui::Window) -> Option<*mut AnyObject> {
        // GPUI has its own `window_handle()`; this is the raw-window-handle one.
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: `ns_view` is the live NSView GPUI renders into; `-window` returns its NSWindow or nil.
        let ns_window: *mut AnyObject = unsafe { msg_send![view, window] };
        (!ns_window.is_null()).then_some(ns_window)
    }

    pub fn set_click_through(window: &gpui::Window, through: bool) {
        if let Some(ns_window) = ns_window(window) {
            // SAFETY: a live NSWindow; called on the main thread (GPUI renders there).
            unsafe {
                let _: () = msg_send![ns_window, setIgnoresMouseEvents: Bool::new(through)];
            }
        }
    }

    unsafe extern "C" {
        static _dispatch_main_q: std::ffi::c_void;
        fn dispatch_async_f(
            queue: *const std::ffi::c_void,
            context: *mut std::ffi::c_void,
            work: extern "C" fn(*mut std::ffi::c_void),
        );
    }

    struct Move {
        ns_window: *mut AnyObject,
        x: f64,
        y: f64,
    }

    /// `x`, `y`: the window's top-left corner in GPUI's screen space (top-left origin, primary display).
    ///
    /// Moving an NSWindow calls GPUI's `windowDidMove:` handler at once, which borrows the app state; called from
    /// inside a render that is already borrowed ("RefCell already borrowed", every frame). So the move is queued on
    /// the main thread and runs once GPUI has finished the frame.
    pub fn move_top_left(window: &gpui::Window, x: f64, y: f64) {
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        // SAFETY: keep the window alive until the queued move has run (it may close in between).
        let _: *mut AnyObject = unsafe { msg_send![ns_window, retain] };
        let context = Box::into_raw(Box::new(Move { ns_window, x, y }));
        // SAFETY: `_dispatch_main_q` is the main queue (`dispatch_get_main_queue()` is a macro for it); `run` takes
        // back ownership of `context`.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, context.cast(), run) };

        extern "C" fn run(context: *mut std::ffi::c_void) {
            // SAFETY: the box made above, run once, on the main thread.
            let Move { ns_window, x, y } = *unsafe { Box::from_raw(context.cast::<Move>()) };
            unsafe {
                if let Some(screen_class) = AnyClass::get(c"NSScreen") {
                    let screens: *mut AnyObject = msg_send![screen_class, screens];
                    let primary: *mut AnyObject = msg_send![screens, firstObject];
                    if !primary.is_null() {
                        // AppKit's screen space has its origin at the bottom-left of the primary display.
                        let frame: NSRect = msg_send![primary, frame];
                        let point = NSPoint::new(x, frame.size.height - y);
                        let _: () = msg_send![ns_window, setFrameTopLeftPoint: point];
                    }
                }
                let _: () = msg_send![ns_window, release];
            }
        }
    }
}

pub fn set_click_through(window: &Window, through: bool) {
    #[cfg(target_os = "macos")]
    mac::set_click_through(window, through);
    #[cfg(not(target_os = "macos"))]
    let _ = (window, through);
}

pub fn move_top_left(window: &Window, top_left: Point<Pixels>) {
    #[cfg(target_os = "macos")]
    mac::move_top_left(window, f64::from(top_left.x), f64::from(top_left.y));
    #[cfg(not(target_os = "macos"))]
    let _ = (window, top_left);
}
