//! What GPUI 0.2.2 cannot do itself: run a closure on the main thread from another one, let clicks pass through a
//! window, lift a window above the menu bar, and move a window.
//!
//! The Tauri app gets these from Tauri (`run_on_main_thread`, `set_ignore_cursor_events`, `set_position`) and AppKit.
//! Here they go through libdispatch and the window's native handle. Only macOS is done; Windows (`WS_EX_TRANSPARENT`,
//! `SetWindowPos`) and Linux (X11 input shape; Wayland cannot position windows at all) are the same size of work each.

use gpui::{Pixels, Point, Window};

#[cfg(target_os = "macos")]
mod mac {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSPoint, NSRect};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    unsafe extern "C" {
        static _dispatch_main_q: std::ffi::c_void;
        fn dispatch_async_f(
            queue: *const std::ffi::c_void,
            context: *mut std::ffi::c_void,
            work: extern "C" fn(*mut std::ffi::c_void),
        );
    }

    type Job = Box<dyn FnOnce() + Send>;

    /// Queues `job` on the main dispatch queue: it runs once the main thread is free, after the current frame.
    pub fn run_on_main(job: Job) {
        let context = Box::into_raw(Box::new(job));
        // SAFETY: `_dispatch_main_q` is the main queue (`dispatch_get_main_queue()` is a macro for it); `run` takes
        // back ownership of `context`, once.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, context.cast(), run) };

        extern "C" fn run(context: *mut std::ffi::c_void) {
            // SAFETY: the box made above.
            let job = *unsafe { Box::from_raw(context.cast::<Job>()) };
            job();
        }
    }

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

    /// An NSWindow kept alive across a hop to the main queue (the window may close in between).
    struct Retained(*mut AnyObject);
    // SAFETY: only ever used on the main thread, where the hop lands; sending the pointer there is the point.
    unsafe impl Send for Retained {}

    impl Retained {
        /// Through a method, so a closure captures the whole `Retained` (which is `Send`), not its pointer field.
        fn get(&self) -> *mut AnyObject {
            self.0
        }

        fn new(ns_window: *mut AnyObject) -> Self {
            // SAFETY: a live NSWindow.
            let _: *mut AnyObject = unsafe { msg_send![ns_window, retain] };
            Self(ns_window)
        }
    }

    impl Drop for Retained {
        fn drop(&mut self) {
            // SAFETY: balances the retain in `new`.
            let _: () = unsafe { msg_send![self.0, release] };
        }
    }

    /// Click-through, and (`above_everything`) above the menu bar, the Dock and full-screen apps, as the Tauri app's
    /// own pointer is.
    pub fn float(window: &gpui::Window, above_everything: bool) {
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        let window = Retained::new(ns_window);
        // Changing the level can call back into GPUI; after the frame, as for a move.
        run_on_main(Box::new(move || {
            /// NSScreenSaverWindowLevel.
            const LEVEL: isize = 1000;
            /// Can join all spaces (1), stationary (16), ignores cycling (64), full-screen auxiliary (256).
            const BEHAVIOUR: usize = 1 | 16 | 64 | 256;
            // SAFETY: setters NSWindow understands, with the types they take, on the main thread.
            unsafe {
                let _: () = msg_send![window.get(), setIgnoresMouseEvents: Bool::YES];
                if above_everything {
                    let _: () = msg_send![window.get(), setLevel: LEVEL];
                    let _: () = msg_send![window.get(), setCollectionBehavior: BEHAVIOUR];
                    let _: () = msg_send![window.get(), setHasShadow: Bool::NO];
                }
            }
        }));
    }

    /// `x`, `y`: the window's top-left corner in GPUI's screen space (top-left origin, primary display).
    ///
    /// Moving an NSWindow calls GPUI's `windowDidMove:` handler at once, which borrows the app state; from inside a
    /// render that is already borrowed ("RefCell already borrowed", every frame). So the move waits for the frame.
    pub fn move_top_left(window: &gpui::Window, x: f64, y: f64) {
        let Some(ns_window) = ns_window(window) else {
            return;
        };
        let window = Retained::new(ns_window);
        run_on_main(Box::new(move || {
            // SAFETY: AppKit class lookups and setters on live objects, on the main thread.
            unsafe {
                let Some(screen_class) = AnyClass::get(c"NSScreen") else {
                    return;
                };
                let screens: *mut AnyObject = msg_send![screen_class, screens];
                let primary: *mut AnyObject = msg_send![screens, firstObject];
                if primary.is_null() {
                    return;
                }
                // AppKit's screen space has its origin at the bottom-left of the primary display.
                let frame: NSRect = msg_send![primary, frame];
                let point = NSPoint::new(x, frame.size.height - y);
                let _: () = msg_send![window.get(), setFrameTopLeftPoint: point];
            }
        }));
    }
}

/// Runs `job` on the main thread, after the current frame. Off macOS it runs at once on the calling thread for now.
pub fn run_on_main(job: Box<dyn FnOnce() + Send>) {
    #[cfg(target_os = "macos")]
    mac::run_on_main(job);
    #[cfg(not(target_os = "macos"))]
    job();
}

/// Makes `window` click-through, and with `above_everything` lifts it above the menu bar and the Dock.
pub fn float(window: &Window, above_everything: bool) {
    #[cfg(target_os = "macos")]
    mac::float(window, above_everything);
    #[cfg(not(target_os = "macos"))]
    let _ = (window, above_everything);
}

pub fn move_top_left(window: &Window, top_left: Point<Pixels>) {
    #[cfg(target_os = "macos")]
    mac::move_top_left(window, f64::from(top_left.x), f64::from(top_left.y));
    #[cfg(not(target_os = "macos"))]
    let _ = (window, top_left);
}
