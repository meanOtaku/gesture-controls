//! The app's own pointer: a dot in a small click-through window, at the spot the head faces, when a head pointer is
//! set to draw one ([`automation::PointerEvent::Point`]). It covers the main screen (the one with the menu bar), the
//! same one its touches land on.
//!
//! On a Mac the window is placed and shown straight through AppKit. Tauri's own calls keep a window at the floating
//! level (below the menu bar and the Dock) and below the menu bar, which is how the dot first hid behind both.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};
use tracing::warn;

pub const POINTER_WINDOW: &str = "pointer";
/// The window's width and height in points; the dot is drawn in its middle.
const SIZE: f64 = 40.0;

static SHOWN: AtomicBool = AtomicBool::new(false);
/// Where the pointer was last put, as fractions of the main screen, for the debug build's control channel.
static LAST: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);

/// Whether the pointer is shown, and where it was last put.
#[cfg(debug_assertions)]
pub fn last_shown() -> Option<(f64, f64)> {
    if !SHOWN.load(Ordering::Relaxed) {
        return None;
    }
    LAST.lock().ok().and_then(|last| *last)
}

pub fn prepare_window(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window(POINTER_WINDOW)
        .ok_or("the pointer window is not configured")?;
    window.set_focusable(false).map_err(|e| e.to_string())?;
    window
        .set_ignore_cursor_events(true)
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    macos::above_everything(&window)?;
    #[cfg(not(target_os = "macos"))]
    window.set_always_on_top(true).map_err(|e| e.to_string())?;
    Ok(())
}

/// The top left of the window with its middle at `x`, `y` (fractions of a screen at `origin` of `size`, in points,
/// y down).
fn window_origin(origin: (f64, f64), size: (f64, f64), x: f64, y: f64) -> (f64, f64) {
    (
        origin.0 + x.clamp(0.0, 1.0) * size.0 - SIZE / 2.0,
        origin.1 + y.clamp(0.0, 1.0) * size.1 - SIZE / 2.0,
    )
}

/// Shows the pointer at these fractions of the main screen.
pub fn show_at(app: &AppHandle, x: f64, y: f64) {
    let Some(window) = app.get_webview_window(POINTER_WINDOW) else {
        return;
    };
    let monitor = match window.primary_monitor() {
        Ok(Some(monitor)) => monitor,
        _ => return,
    };
    let scale = monitor.scale_factor();
    let origin = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);
    let (left, top) = window_origin((origin.x, origin.y), (size.width, size.height), x, y);
    if let Ok(mut last) = LAST.lock() {
        *last = Some((x, y));
    }
    let first = !SHOWN.swap(true, Ordering::Relaxed);
    #[cfg(target_os = "macos")]
    {
        // AppKit counts up from the bottom of the main screen.
        let bottom = size.height - top - SIZE;
        let moved = window.clone();
        if let Err(error) =
            app.run_on_main_thread(move || macos::place(&moved, left, bottom, first))
        {
            warn!(%error, "could not move the app's own pointer");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Err(error) = window.set_position(tauri::LogicalPosition::new(left, top)) {
            warn!(%error, "could not move the app's own pointer");
        }
        if first && let Err(error) = window.show() {
            SHOWN.store(false, Ordering::Relaxed);
            warn!(%error, "could not show the app's own pointer");
        }
    }
}

pub fn hide(app: &AppHandle) {
    if !SHOWN.swap(false, Ordering::Relaxed) {
        return;
    }
    let Some(window) = app.get_webview_window(POINTER_WINDOW) else {
        return;
    };
    #[cfg(target_os = "macos")]
    if let Err(error) = app.run_on_main_thread(move || macos::put_away(&window)) {
        warn!(%error, "could not hide the app's own pointer");
    }
    #[cfg(not(target_os = "macos"))]
    if let Err(error) = window.hide() {
        warn!(%error, "could not hide the app's own pointer");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSPoint;
    use tauri::WebviewWindow;
    use tracing::warn;

    /// NSScreenSaverWindowLevel: above the menu bar, the Dock, menus and full-screen apps.
    const LEVEL: isize = 1000;
    /// Can join all spaces (1), stationary (16), ignores cycling (64), full-screen auxiliary (256).
    const BEHAVIOUR: usize = 1 | 16 | 64 | 256;
    /// No title bar: a window with one is kept out from under the menu bar.
    const BORDERLESS: usize = 0;

    fn ns_window(window: &WebviewWindow) -> Option<&AnyObject> {
        let pointer = window.ns_window().ok()?.cast::<AnyObject>();
        // SAFETY: the NSWindow lives as long as the Tauri window it belongs to.
        (!pointer.is_null()).then(|| unsafe { &*pointer })
    }

    /// On the main thread.
    fn lift(ns_window: &AnyObject) {
        // SAFETY: setters NSWindow understands, with the types they take, on the main thread.
        unsafe {
            let _: () = msg_send![ns_window, setStyleMask: BORDERLESS];
            let _: () = msg_send![ns_window, setLevel: LEVEL];
            let _: () = msg_send![ns_window, setCollectionBehavior: BEHAVIOUR];
            let _: () = msg_send![ns_window, setHasShadow: false];
            let _: () = msg_send![ns_window, setIgnoresMouseEvents: true];
        }
    }

    pub fn above_everything(window: &WebviewWindow) -> Result<(), String> {
        let ns_window = ns_window(window).ok_or("the pointer window has no native window")?;
        lift(ns_window);
        Ok(())
    }

    /// Puts the window's bottom left at (`left`, `bottom`) in AppKit's coordinates; on `first`, lifts it above
    /// everything again and shows it without taking focus. On the main thread.
    pub fn place(window: &WebviewWindow, left: f64, bottom: f64, first: bool) {
        let Some(ns_window) = ns_window(window) else {
            warn!("the app's own pointer has no native window");
            return;
        };
        // SAFETY: as in `lift`.
        unsafe {
            if first {
                lift(ns_window);
            }
            let _: () = msg_send![ns_window, setFrameOrigin: NSPoint::new(left, bottom)];
            if first {
                let _: () = msg_send![ns_window, orderFrontRegardless];
            }
        }
    }

    pub fn put_away(window: &WebviewWindow) {
        if let Some(ns_window) = ns_window(window) {
            // SAFETY: as in `lift`.
            unsafe {
                let _: () = msg_send![ns_window, orderOut: std::ptr::null::<AnyObject>()];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_sits_on_the_spot_and_never_leaves_the_screen() {
        assert_eq!(
            window_origin((0.0, 0.0), (1440.0, 900.0), 0.5, 0.5),
            (700.0, 430.0)
        );
        assert_eq!(
            window_origin((100.0, 0.0), (1000.0, 800.0), 2.0, -1.0),
            (1080.0, -20.0)
        );
    }
}
