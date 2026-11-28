//! The Tauri shell around [`desktop_core`]: it builds the [`Host`] from Tauri's `AppHandle` and windows, registers the
//! backend's commands with the webview, and owns the window and quit events. Everything else is the backend's.

use desktop_core::host::{Host, HostConfig, Monitor, Windows};
use desktop_core::{lifecycle, miss_recorder};
use tauri::{AppHandle, Emitter, Manager};
use tracing::warn;

const MAIN_WINDOW: &str = "main";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    lifecycle::init_logging();
    // One Tokio runtime for the process: Tauri's commands run on the backend's.
    tauri::async_runtime::set(desktop_core::runtime::handle().clone());

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .invoke_handler(tauri::generate_handler![
            desktop_core::calibration::get_calibration_state,
            desktop_core::drone::get_drone_state,
            desktop_core::drone::drone_frame,
            desktop_core::drone::drone_calibrate_gyro,
            desktop_core::drone::drone_heartbeat,
            desktop_core::drone::drone_set_hold,
            desktop_core::drone::drone_set_headless,
            desktop_core::drone::drone_set_return,
            desktop_core::drone::drone_reset_drift,
            desktop_core::drone::drone_connect,
            desktop_core::drone::drone_disconnect,
            desktop_core::drone::drone_arm,
            desktop_core::drone::drone_take_off,
            desktop_core::drone::drone_land,
            desktop_core::drone::drone_stop,
            desktop_core::label_runtime::get_label_runtime_status,
            desktop_core::miss_recorder::mark_miss,
            desktop_core::permissions::get_permissions,
            desktop_core::permissions::request_permission,
            desktop_core::permissions::open_permission_settings,
            desktop_core::permissions::reset_accessibility,
            desktop_core::pointer_simulator::get_pointer_simulation,
            desktop_core::pointer_simulator::set_pointer_simulation,
            desktop_core::pointer_simulator::simulate_look,
            desktop_core::pointer_simulator::simulate_labels,
            desktop_core::model_lab::attach_miss_camera,
            desktop_core::label_runtime::get_hand_steadiness,
            desktop_core::label_runtime::get_label_readiness,
            desktop_core::label_runtime::get_label_registry_usage,
            desktop_core::label_runtime::list_training_history,
            desktop_core::label_runtime::delete_label_history,
            desktop_core::label_runtime::import_label_model,
            desktop_core::label_runtime::list_label_models,
            desktop_core::label_runtime::set_label_model_threshold,
            desktop_core::label_runtime::combine_multi_gesture_copies,
            desktop_core::label_runtime::inspect_label_model,
            desktop_core::label_runtime::set_label_model_state,
            desktop_core::label_runtime::activate_label_model,
            desktop_core::label_runtime::delete_label_model,
            desktop_core::label_runtime::rename_label_model,
            desktop_core::label_runtime::set_label_model_live_override,
            desktop_core::label_runtime::deactivate_label_model,
            desktop_core::label_runtime::rollback_label_model,
            desktop_core::label_runtime::set_label_runtime_mode,
            desktop_core::label_runtime::start_shadow_model,
            desktop_core::label_runtime::stop_shadow_model,
            desktop_core::label_runtime::get_shadow_model,
            desktop_core::label_training::plan_label_training,
            desktop_core::label_training::list_training_start_points,
            desktop_core::label_training::find_same_session_recordings,
            desktop_core::label_training::check_label_trainer,
            desktop_core::label_training::suggest_label_offset,
            desktop_core::label_training::start_label_training,
            desktop_core::label_training::cancel_label_training,
            desktop_core::label_training::get_label_training_status,
            desktop_core::automation::get_automation_state,
            desktop_core::automation::report_camera_gestures,
            desktop_core::automation::set_camera_armed,
            desktop_core::automation::set_recipe_enabled,
            desktop_core::automation::save_recipe,
            desktop_core::automation::delete_recipe,
            desktop_core::calibration::capture_calibration_target,
            desktop_core::calibration::add_calibration_location,
            desktop_core::calibration::remove_calibration_location,
            desktop_core::calibration::update_calibration_config,
            desktop_core::overlay::get_overlay_state,
            desktop_core::overlay::hide_overlay,
            desktop_core::overlay::adjust_system_volume,
            desktop_core::overlay::refresh_system_volume,
            desktop_core::watch::get_watch_status,
            desktop_core::watch::get_watch_link_diagnostics,
            desktop_core::watch::set_watch_theme,
            desktop_core::watch::start_measurement,
            desktop_core::watch::stop_measurement,
            desktop_core::watch::set_sensor_enabled,
            desktop_core::watch::buzz_watch,
            desktop_core::watch_power::get_watch_power,
            desktop_core::watch_power::start_watch_measurement,
            desktop_core::watch_power::stop_watch_measurement,
            desktop_core::watch_power::list_watch_measurements,
            desktop_core::watch_power::delete_watch_measurement,
            desktop_core::settings::get_settings,
            desktop_core::settings::update_settings,
            desktop_core::settings::reset_settings,
            desktop_core::head_pose::get_head_tracker_provider,
            desktop_core::model_lab::import_model_dataset,
            desktop_core::model_lab::import_model_dataset_folder,
            desktop_core::model_lab::export_dataset_folder,
            desktop_core::export_copies::scan_export_copies,
            desktop_core::export_copies::trash_export_copies,
            desktop_core::labelling::open_labelling_recording,
            desktop_core::labelling::open_labelling_recording_packed,
            desktop_core::labelling::labelling_camera_evidence,
            desktop_core::labelling::labelling_haptics,
            desktop_core::labelling::save_labelling_version,
            desktop_core::labelling::save_labelling_original,
            desktop_core::labelling::export_labelling_recording,
            desktop_core::labelling::labelling_model_replay,
            desktop_core::model_lab::set_datasets_sealed,
            desktop_core::model_lab::set_datasets_group,
            desktop_core::group_settings::get_group_settings,
            desktop_core::group_settings::set_group_label_columns,
            desktop_core::model_lab::set_dataset_name,
            desktop_core::model_lab::set_dataset_review,
            desktop_core::sealed_test::test_model_on_sealed,
            desktop_core::sealed_test::list_sealed_tests,
            desktop_core::mistakes::model_mistakes,
            desktop_core::mistakes::threshold_sweep,
            desktop_core::mistakes::compare_models,
            desktop_core::model_lab::convert_datasets_to_folders,
            desktop_core::model_lab::list_model_datasets,
            desktop_core::model_lab::delete_model_dataset,
            desktop_core::recording_bundle::save_recording_bundle,
            desktop_core::recording_bundle::import_recording_from_raw_csv,
            desktop_core::recording_bundle::import_recording_from_folder,
            desktop_core::recording_bundle::list_recording_bundles,
            desktop_core::recording_bundle::load_recording_bundle,
            desktop_core::recording_bundle::delete_recording_bundle,
            desktop_core::recording_bundle::get_raw_recording_window,
            desktop_core::recording_bundle::get_raw_recording_derivative_window,
            desktop_core::recording_bundle::get_compact_observation_window,
            desktop_core::recording_bundle::get_recording_quality_summary,
            desktop_core::recording_bundle::set_interval_curation_status,
            desktop_core::recording_bundle::get_recording_camera_evidence,
            desktop_core::recording_bundle::add_recording_to_training_data,
            desktop_core::recording_bundle::remove_label_from_recording,
            desktop_core::recording_bundle::add_camera_proposed_intervals,
            desktop_core::gesture_library::list_gesture_definitions,
            desktop_core::gesture_library::save_gesture_definition,
            desktop_core::gesture_library::delete_gesture_definition,
            desktop_core::gesture_samples::list_gesture_samples,
            desktop_core::gesture_samples::save_gesture_samples,
            desktop_core::label_registry::list_model_labels,
            desktop_core::label_registry::create_model_label,
            desktop_core::label_registry::add_gesture_phases,
            desktop_core::label_registry::update_model_label,
            desktop_core::label_registry::set_model_label_archived,
            desktop_core::label_registry::save_label_archive_log,
            desktop_core::label_registry::delete_model_label,
            desktop_core::watch::get_watch_transport_status,
            desktop_core::watch::set_watch_transport,
            desktop_core::watch::rescan_watch_ble,
        ])
        .on_window_event(|window, event| {
            if window.label() == MAIN_WINDOW
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                lifecycle::exit_gracefully(host(window.app_handle()), "window closed");
            }
        })
        .setup(|app| {
            let host = tauri_host(app.handle()).map_err(std::io::Error::other)?;
            app.manage(host.clone());
            lifecycle::manage_runtimes(&host);
            register_miss_shortcut(app.handle(), &host);
            lifecycle::start(&host).map_err(std::io::Error::other)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Spatial Gesture Control")
        .run(|handle, event| {
            // Cmd+Q and the app menu's Quit ask to exit without going through a window; hold
            // them until the transports are released, then let the exit through.
            if let tauri::RunEvent::ExitRequested { api, .. } = event
                && !lifecycle::torn_down()
            {
                api.prevent_exit();
                lifecycle::exit_gracefully(host(handle), "quit requested");
            }
        });
}

/// The [`Host`] made in `setup`.
fn host(app: &AppHandle) -> Host {
    app.state::<Host>().inner().clone()
}

fn tauri_host(app: &AppHandle) -> Result<Host, String> {
    let paths = app.path();
    let events = app.clone();
    let main_thread = app.clone();
    let exit = app.clone();
    Ok(Host::new(HostConfig {
        identifier: app.config().identifier.clone(),
        app_data_dir: paths.app_data_dir().map_err(|error| error.to_string())?,
        app_config_dir: paths.app_config_dir().map_err(|error| error.to_string())?,
        events: Box::new(move |name, payload| {
            events
                .emit(name, payload)
                .map_err(|error| error.to_string())
        }),
        main_thread: Box::new(move |run| {
            main_thread
                .run_on_main_thread(run)
                .map_err(|error| error.to_string())
        }),
        windows: Box::new(TauriWindows(app.clone())),
        exit: Box::new(move |code| exit.exit(code)),
    }))
}

/// The key that marks a miss from any app: Ctrl+Alt+M (Control-Option-M on a Mac).
fn register_miss_shortcut(app: &AppHandle, host: &Host) {
    use tauri_plugin_global_shortcut::{
        Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
    };

    let shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyM);
    let host = host.clone();
    let plugin = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(move |_, pressed, event| {
            if pressed == &shortcut && event.state() == ShortcutState::Pressed {
                miss_recorder::mark_from_shortcut(&host);
            }
        })
        .build();
    if let Err(error) = app.plugin(plugin) {
        warn!(%error, "the key that marks a miss is unavailable");
        return;
    }
    if let Err(error) = app.global_shortcut().register(shortcut) {
        warn!(%error, "Ctrl+Alt+M could not be taken as the key that marks a miss");
    }
}

/// The overlay and pointer windows declared in `tauri.conf.json`.
struct TauriWindows(AppHandle);

impl TauriWindows {
    fn window(&self, label: &str) -> Result<tauri::WebviewWindow, String> {
        self.0
            .get_webview_window(label)
            .ok_or_else(|| format!("the {label} window is not configured"))
    }
}

fn monitor(monitor: tauri::Monitor) -> Monitor {
    let work_area = monitor.work_area();
    Monitor {
        position: (monitor.position().x, monitor.position().y),
        size: (monitor.size().width, monitor.size().height),
        work_area_position: (work_area.position.x, work_area.position.y),
        work_area_size: (work_area.size.width, work_area.size.height),
        scale_factor: monitor.scale_factor(),
    }
}

impl Windows for TauriWindows {
    fn prepare_floating(&self, label: &str, above_everything: bool) -> Result<(), String> {
        let window = self.window(label)?;
        window
            .set_focusable(false)
            .map_err(|error| error.to_string())?;
        window
            .set_ignore_cursor_events(true)
            .map_err(|error| error.to_string())?;
        #[cfg(target_os = "macos")]
        if above_everything {
            return macos::above_everything(&window);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = above_everything;
        window
            .set_always_on_top(true)
            .map_err(|error| error.to_string())
    }

    fn show(&self, label: &str) -> Result<(), String> {
        self.window(label)?
            .show()
            .map_err(|error| error.to_string())
    }

    fn hide(&self, label: &str) -> Result<(), String> {
        self.window(label)?
            .hide()
            .map_err(|error| error.to_string())
    }

    fn logical_size(&self, label: &str) -> Result<(f64, f64), String> {
        let window = self.window(label)?;
        let scale = window.scale_factor().map_err(|error| error.to_string())?;
        let size = window
            .outer_size()
            .map_err(|error| error.to_string())?
            .to_logical::<f64>(scale);
        Ok((size.width, size.height))
    }

    fn monitor_near_main(&self, label: &str) -> Result<Option<Monitor>, String> {
        let main = self
            .0
            .get_webview_window(MAIN_WINDOW)
            .map(|main| main.current_monitor())
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        if main.is_some() {
            return Ok(main.map(monitor));
        }
        let window = self.window(label)?;
        Ok(window
            .current_monitor()
            .map_err(|error| error.to_string())?
            .or(window
                .primary_monitor()
                .map_err(|error| error.to_string())?)
            .map(monitor))
    }

    fn primary_monitor(&self) -> Result<Option<Monitor>, String> {
        Ok(self
            .0
            .primary_monitor()
            .map_err(|error| error.to_string())?
            .map(monitor))
    }

    fn set_physical_position(&self, label: &str, x: i32, y: i32) -> Result<(), String> {
        self.window(label)?
            .set_position(tauri::PhysicalPosition::new(x, y))
            .map_err(|error| error.to_string())
    }

    fn place(&self, label: &str, left: f64, top: f64, first: bool) -> Result<(), String> {
        let window = self.window(label)?;
        #[cfg(target_os = "macos")]
        {
            // AppKit counts up from the bottom of the main screen.
            let screen = self.primary_monitor()?.ok_or("no primary screen")?;
            let screen_height = screen.size.1 as f64 / screen.scale_factor;
            let (_, height) = self.logical_size(label)?;
            let bottom = screen_height - top - height;
            self.0
                .run_on_main_thread(move || macos::place(&window, left, bottom, first))
                .map_err(|error| error.to_string())
        }
        #[cfg(not(target_os = "macos"))]
        {
            window
                .set_position(tauri::LogicalPosition::new(left, top))
                .map_err(|error| error.to_string())?;
            if first {
                window.show().map_err(|error| error.to_string())?;
            }
            Ok(())
        }
    }

    fn put_away(&self, label: &str) -> Result<(), String> {
        let window = self.window(label)?;
        #[cfg(target_os = "macos")]
        {
            self.0
                .run_on_main_thread(move || macos::put_away(&window))
                .map_err(|error| error.to_string())
        }
        #[cfg(not(target_os = "macos"))]
        {
            window.hide().map_err(|error| error.to_string())
        }
    }
}

#[cfg(target_os = "macos")]
/// The app's own pointer, placed straight through AppKit: Tauri keeps a window at the floating level, below the menu
/// bar and the Dock, which is how the dot first hid behind both.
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
