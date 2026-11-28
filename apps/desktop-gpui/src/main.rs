//! The desktop app on native GPUI (branch `gpui-port`), over the same backend as the Tauri app (`desktop-core`).
//!
//! Run it with the Tauri app closed: both own the watch link and write the same files.
//!
//! ```text
//! cargo run -p spatial-gesture-gpui
//! ```

mod backend;
mod chrome;
mod data;
mod floating;
mod input;
mod invoke;
mod nav;
mod pages;
mod paint;
mod platform;
mod recipe_model;
mod recordings;
mod shell;
mod theme;
mod ui;

use std::sync::Arc;

use desktop_core::lifecycle;
use gpui::{
    App, AppContext, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions,
    WindowBounds, WindowOptions, actions, px, size,
};
use tracing::error;

use backend::Shared;
use shell::Shell;

actions!(spatial_gesture, [Quit]);

fn main() {
    lifecycle::init_logging();
    let shared = Arc::new(Shared::default());
    let host = match backend::host(&shared) {
        Ok(host) => host,
        Err(error) => {
            error!(%error, "the app's folders could not be found");
            std::process::exit(1);
        }
    };
    lifecycle::manage_runtimes(&host);

    Application::new().run(move |cx: &mut App| {
        theme::load_fonts(cx);
        input::bind_keys(cx);
        // Cmd+Q and the menu's Quit end through the backend, which releases the watch link first.
        let quit_host = host.clone();
        cx.on_action(move |_: &Quit, cx| {
            if lifecycle::torn_down() {
                cx.quit();
            } else {
                lifecycle::exit_gracefully(quit_host.clone(), "quit requested");
            }
        });
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.set_menus(vec![Menu {
            name: "Spatial Gesture Control".into(),
            items: vec![MenuItem::action("Quit", Quit)],
        }]);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Maximized(Bounds::centered(
                None,
                size(px(1180.), px(820.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Spatial Gesture Control".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(720.), px(620.))),
            app_id: Some(backend::IDENTIFIER.into()),
            ..Default::default()
        };
        let shell_host = host.clone();
        let shell_shared = Arc::clone(&shared);
        let main = cx
            .open_window(options, |window, cx| {
                cx.new(|cx| Shell::new(shell_host, shell_shared, window, cx))
            })
            .expect("open the main window");
        // Closing the main window ends the app, through the same graceful path as quitting.
        let close_host = host.clone();
        main.update(cx, |_, window, cx| {
            window.on_window_should_close(cx, move |_, _| {
                if lifecycle::torn_down() {
                    return true;
                }
                lifecycle::exit_gracefully(close_host.clone(), "window closed");
                false
            });
        })
        .ok();

        if let Err(error) = lifecycle::start(&host) {
            error!(%error, "the backend did not start");
        }
        cx.activate(true);
    });
}
