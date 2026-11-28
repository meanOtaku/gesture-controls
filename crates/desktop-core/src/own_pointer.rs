//! The app's own pointer: a dot in a small click-through window, at the spot the head faces, when a head pointer is
//! set to draw one ([`automation::PointerEvent::Point`]). It covers the main screen (the one with the menu bar), the
//! same one its touches land on.
//!
//! How the window is lifted above everything, placed and shown is the host's ([`crate::host::Windows::place`]): on a
//! Mac that is AppKit directly, since Tauri's own calls keep a window at the floating level (below the menu bar and the
//! Dock), which is how the dot first hid behind both.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::host::Host;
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

pub fn prepare_window(app: &Host) -> Result<(), String> {
    app.windows().prepare_floating(POINTER_WINDOW, true)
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
pub fn show_at(app: &Host, x: f64, y: f64) {
    let windows = app.windows();
    let monitor = match windows.primary_monitor() {
        Ok(Some(monitor)) => monitor,
        _ => return,
    };
    let scale = monitor.scale_factor;
    let origin = (
        monitor.position.0 as f64 / scale,
        monitor.position.1 as f64 / scale,
    );
    let size = (monitor.size.0 as f64 / scale, monitor.size.1 as f64 / scale);
    let (left, top) = window_origin(origin, size, x, y);
    if let Ok(mut last) = LAST.lock() {
        *last = Some((x, y));
    }
    let first = !SHOWN.swap(true, Ordering::Relaxed);
    if let Err(error) = windows.place(POINTER_WINDOW, left, top, first) {
        if first {
            SHOWN.store(false, Ordering::Relaxed);
        }
        warn!(%error, "could not move the app's own pointer");
    }
}

pub fn hide(app: &Host) {
    if !SHOWN.swap(false, Ordering::Relaxed) {
        return;
    }
    if let Err(error) = app.windows().put_away(POINTER_WINDOW) {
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
