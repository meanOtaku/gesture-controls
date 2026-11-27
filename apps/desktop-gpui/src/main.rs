//! GPUI spike of the desktop app (branch `gpui-port`): the main window with live watch telemetry, the transparent
//! volume overlay and the click-through wrist pointer, on the same `watch-bridge` crate the Tauri app uses.
//!
//! Run with the Tauri app closed (both bind the watch listener and the Bluetooth link):
//!
//! ```text
//! cargo run -p spatial-gesture-gpui                     # Bluetooth, like the Tauri default
//! SPIKE_SOURCE=wifi cargo run -p spatial-gesture-gpui   # Wi-Fi WebSocket
//! SPIKE_SOURCE=demo cargo run -p spatial-gesture-gpui   # synthetic 100 Hz motion, no watch
//! SPIKE_OPEN=overlay,pointer cargo run -p spatial-gesture-gpui   # open those windows at start too
//! ```

mod chart;
mod platform;
mod telemetry;
mod views;

use std::sync::{Arc, Mutex};

use gpui::{AppContext, Application};
use tracing_subscriber::EnvFilter;

use views::{MainView, Shared};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let source = telemetry::Source::from_env();
    let shared = Arc::new(Shared {
        telemetry: telemetry::start(source),
        pointer_center: Mutex::new(None),
    });

    Application::new().run(move |cx| {
        let options = MainView::options(cx);
        let main = cx
            .open_window(options, |_, cx| cx.new(|cx| MainView::new(shared, cx)))
            .expect("open the main window");
        let main_id = main.window_id();
        // `SPIKE_OPEN=overlay,pointer` opens those windows at start, as if their buttons were pressed.
        let open = std::env::var("SPIKE_OPEN").unwrap_or_default();
        main.update(cx, |view, _, cx| {
            if open.split(',').any(|w| w == "overlay") {
                view.toggle_overlay(cx);
            }
            if open.split(',').any(|w| w == "pointer") {
                view.toggle_pointer(cx);
            }
        })
        .ok();
        // Closing the main window quits, as in the Tauri app, even with the overlay or pointer still up.
        cx.on_window_closed(move |cx| {
            if !cx
                .windows()
                .iter()
                .any(|window| window.window_id() == main_id)
            {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
