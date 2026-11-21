//! The app's own pointer: a dot in a small click-through window, at the spot the head faces, when a head pointer is
//! set to draw one ([`automation::PointerEvent::Point`]). It covers the main screen (the one with the menu bar), the
//! same one a click takes the mouse's pointer to.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, LogicalPosition, Manager};
use tracing::warn;

pub const POINTER_WINDOW: &str = "pointer";
/// The window's width and height in points; the dot is drawn in its middle.
const SIZE: f64 = 40.0;

static SHOWN: AtomicBool = AtomicBool::new(false);

pub fn prepare_window(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window(POINTER_WINDOW)
        .ok_or("the pointer window is not configured")?;
    window.set_focusable(false).map_err(|e| e.to_string())?;
    window
        .set_ignore_cursor_events(true)
        .map_err(|e| e.to_string())?;
    window.set_always_on_top(true).map_err(|e| e.to_string())?;
    if let Err(error) = window.set_visible_on_all_workspaces(true) {
        warn!(%error, "the app's own pointer shows on this desktop only");
    }
    #[cfg(target_os = "macos")]
    above_everything(&window)?;
    Ok(())
}

/// "Always on top" is only above ordinary windows: the menu bar, the Dock, menus and full-screen apps still cover it.
/// The pointer goes at the screen saver's level, above all of them, on every space and beside full-screen apps.
#[cfg(target_os = "macos")]
fn above_everything(window: &tauri::WebviewWindow) -> Result<(), String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    /// NSScreenSaverWindowLevel.
    const LEVEL: isize = 1000;
    /// Can join all spaces (1), stationary (16), ignores cycling (64), full-screen auxiliary (256).
    const BEHAVIOUR: usize = 1 | 16 | 64 | 256;
    let ns_window = window
        .ns_window()
        .map_err(|e| e.to_string())?
        .cast::<AnyObject>();
    if ns_window.is_null() {
        return Err("the pointer window has no native window".into());
    }
    // SAFETY: a live NSWindow, on the main thread (this runs from the app's setup), sent setters it understands.
    unsafe {
        let ns_window = &*ns_window;
        let _: () = msg_send![ns_window, setLevel: LEVEL];
        let _: () = msg_send![ns_window, setCollectionBehavior: BEHAVIOUR];
        let _: () = msg_send![ns_window, setHasShadow: false];
    }
    Ok(())
}

/// The middle of the window at `x`, `y` (fractions of a screen at `origin` of `size`, in points).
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
    if let Err(error) = window.set_position(LogicalPosition::new(left, top)) {
        warn!(%error, "could not move the app's own pointer");
        return;
    }
    if !SHOWN.swap(true, Ordering::Relaxed)
        && let Err(error) = window.show()
    {
        SHOWN.store(false, Ordering::Relaxed);
        warn!(%error, "could not show the app's own pointer");
    }
}

pub fn hide(app: &AppHandle) {
    if !SHOWN.swap(false, Ordering::Relaxed) {
        return;
    }
    if let Some(window) = app.get_webview_window(POINTER_WINDOW)
        && let Err(error) = window.hide()
    {
        warn!(%error, "could not hide the app's own pointer");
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
