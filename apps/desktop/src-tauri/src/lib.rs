use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use spatial_protocol::{BUTTON_STATE_DOWN, STEM_PRIMARY_BUTTON_ID};
use tauri::Manager;
use tracing::{error, info, warn};
use watch_bridge::{WatchBridgeServer, WatchEvent};

mod actuators;
mod automation;
mod calibration;
mod dataset_files;
mod detector_events;
#[cfg(debug_assertions)]
mod dev_control;
mod drone;
mod export_copies;
mod gesture_library;
mod gesture_samples;
mod group_settings;
mod head_pose;
mod keep_awake;
mod label_registry;
mod label_runtime;
mod label_training;
mod labelling;
mod latest_write;
mod litewing;
mod litewing_ground;
mod litewing_options;
mod miss_recorder;
mod mistakes;
mod model_lab;
mod overlay;
mod own_pointer;
mod permissions;
mod pointer_simulator;
mod recording_bundle;
mod recording_sequence;
mod sealed_test;
mod settings;
mod user_waiting;
mod watch;
mod watch_power;

const WATCH_WEBSOCKET_ADDRESS: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8766);
const WATCH_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(3);
const MAIN_WINDOW: &str = "main";
/// Upper bound on stopping both watch transports when the main window
/// closes (each is internally bounded, but nothing bounded the pair).
/// How long the watch transports get to disconnect before the app exits regardless. Shorter than
/// the launcher's own grace period (5 s), so a closed `npm start` finishes the teardown before it
/// would be killed.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(4);

/// A graceful exit has begun (the first caller of [`exit_gracefully`] wins).
static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The watch transports have been released; from here the runtime may exit.
static TORN_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Releases the watch transports (disconnecting Bluetooth, closing the listener), then exits.
///
/// Every way out goes through here: closing the window, Cmd+Q, and the signals a terminal or the
/// launcher sends (Ctrl+C, SIGTERM, SIGHUP). Dying without it leaves the Bluetooth connection to
/// the watch for the system to clean up eventually, and the watch can go on believing a desktop
/// is attached (it stops advertising while one is) so the next launch cannot find it.
fn exit_gracefully(handle: tauri::AppHandle, reason: &'static str) {
    use std::sync::atomic::Ordering;
    if EXITING.swap(true, Ordering::SeqCst) {
        return;
    }
    info!(reason, "shutting down: releasing the watch transports");
    tauri::async_runtime::spawn(async move {
        // Closing the link lands an armed drone first, so this comes before anything else goes away.
        let drone_link = handle.state::<drone::DroneRuntime>().shut_down();
        let litewing = handle.state::<litewing::LiteWingRuntime>().shut_down();
        let closing = tauri::async_runtime::spawn_blocking(move || {
            drop(drone_link);
            if let Some(litewing) = litewing {
                litewing.close();
            }
        });
        if tokio::time::timeout(TEARDOWN_TIMEOUT, closing)
            .await
            .is_err()
        {
            warn!(timeout = ?TEARDOWN_TIMEOUT, "closing the drone link timed out; exiting anyway");
        }
        if let Some(server) = handle.try_state::<Arc<WatchBridgeServer>>() {
            // Both transports are torn down regardless of which one is selected, so neither a
            // listener nor a GATT connection outlives the app. The whole teardown is bounded:
            // a hung transport must not be able to keep a closed app's process alive.
            let teardown = async {
                if let Err(error) = server.stop_ble().await {
                    warn!(%error, "failed to stop watch BLE transport during teardown");
                }
                if let Err(error) = server.stop().await {
                    warn!(%error, "failed to stop watch bridge server during teardown");
                }
            };
            if tokio::time::timeout(TEARDOWN_TIMEOUT, teardown)
                .await
                .is_err()
            {
                warn!(timeout = ?TEARDOWN_TIMEOUT, "watch transport teardown timed out; exiting anyway");
            }
        }
        TORN_DOWN.store(true, Ordering::SeqCst);
        handle.exit(0);
    });
}

/// The signals that mean "stop": Ctrl+C, a terminate request from the launcher or a shell, and a
/// hangup when the terminal goes away. Registered up front, so a signal that arrives before anyone
/// is waiting is not lost.
struct TerminationSignals {
    #[cfg(unix)]
    streams: [tokio::signal::unix::Signal; 3],
}

impl TerminationSignals {
    /// `async` on purpose: tokio's signal registration needs a running reactor and panics
    /// without one (as it did when this was called from the synchronous `setup` callback), so
    /// the signature forces every caller into an async context.
    async fn register() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                streams: [
                    signal(SignalKind::interrupt())?,
                    signal(SignalKind::terminate())?,
                    signal(SignalKind::hangup())?,
                ],
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    async fn wait(&mut self) {
        #[cfg(unix)]
        {
            let [interrupt, terminate, hangup] = &mut self.streams;
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
                _ = hangup.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// True when the watch event channel can never deliver again (every sender
/// dropped), as opposed to `Lagged`, which only means some events were
/// skipped.
fn watch_events_closed(error: &tokio::sync::broadcast::error::RecvError) -> bool {
    matches!(error, tokio::sync::broadcast::error::RecvError::Closed)
}

/// Where the desktop's log is kept, besides the terminal: `~/Library/Logs/<app id>/desktop.log` (`$HOME/.local/state` off
/// macOS). The run before is kept as `desktop.previous.log`, so a restart (a rebuild in development) does not lose the log
/// of what went wrong just before it.
fn log_file_path() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Logs")
    } else {
        home.join(".local/state")
    };
    Some(
        base.join("dev.meanotaku.spatial-gesture-control")
            .join("desktop.log"),
    )
}

/// The log goes to the terminal and to [`log_file_path`]: a watch link that dropped in a run started from an app icon,
/// or from a terminal long closed, can still be read afterwards.
fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let file = log_file_path().and_then(|path| {
        std::fs::create_dir_all(path.parent()?).ok()?;
        let _ = std::fs::rename(&path, path.with_file_name("desktop.previous.log"));
        std::fs::File::create(&path).ok()
    });
    let terminal = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_thread_ids(true);
    let file = file.map(|file| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_target(true)
            .with_writer(std::sync::Mutex::new(file))
    });
    tracing_subscriber::registry()
        .with(tracing_subscriber::filter::LevelFilter::INFO)
        .with(terminal)
        .with(file)
        .try_init()
        .ok();
    // A panic is written to the log as well as the terminal, so one that left part of the app silent can be found later.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(target: "panic", "{info}\n{}", std::backtrace::Backtrace::force_capture());
        previous(info);
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_logging();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .manage(automation::AutomationRuntime::default())
        .manage(pointer_simulator::PointerSimulator::default())
        .manage(drone::DroneRuntime::default())
        .manage(litewing::LiteWingRuntime::default())
        .manage(label_runtime::LabelRuntimeHost::default())
        .manage(label_training::LabelTrainingRuntime::default())
        .manage(calibration::CalibrationRuntime::default())
        .manage(overlay::OverlayRuntime::default())
        .manage(overlay::VolumeRuntime::default())
        .manage(watch::WatchRuntime::default())
        .manage(watch_power::WatchPower::default())
        .manage(model_lab::ModelLabRuntime::default())
        .manage(miss_recorder::MissRecorder::default())
        .manage(keep_awake::KeepAwake::default())
        .manage(label_registry::LabelRegistryRuntime::default())
        .manage(gesture_library::GestureLibraryRuntime::default())
        .manage(gesture_samples::GestureSamplesRuntime::default())
        .manage(recording_bundle::RawColumnCache::default())
        .invoke_handler(tauri::generate_handler![
            calibration::get_calibration_state,
            drone::get_drone_state,
            drone::drone_frame,
            drone::drone_calibrate_gyro,
            drone::drone_heartbeat,
            drone::drone_set_hold,
            drone::drone_set_headless,
            drone::drone_set_return,
            drone::drone_reset_drift,
            drone::drone_connect,
            drone::drone_disconnect,
            drone::drone_arm,
            drone::drone_take_off,
            drone::drone_land,
            drone::drone_stop,
            litewing::get_litewing_state,
            litewing::litewing_connect,
            litewing::litewing_disconnect,
            litewing::litewing_heartbeat,
            litewing::litewing_take_off,
            litewing::litewing_land,
            litewing::litewing_stop,
            litewing::litewing_set_setting,
            litewing::litewing_set_fence,
            litewing::litewing_step,
            litewing::litewing_stay,
            litewing::litewing_keep_hover_thrust,
            litewing::litewing_set_options,
            litewing::litewing_set_leds,
            litewing::litewing_command,
            litewing::litewing_route,
            litewing::litewing_set_dry_run,
            litewing::litewing_match_tracks,
            litewing::litewing_calibrate,
            litewing::litewing_record,
            litewing::litewing_put_settings_back,
            litewing::litewing_save_log,
            label_runtime::get_label_runtime_status,
            miss_recorder::mark_miss,
            permissions::get_permissions,
            permissions::request_permission,
            permissions::open_permission_settings,
            permissions::reset_accessibility,
            pointer_simulator::get_pointer_simulation,
            pointer_simulator::set_pointer_simulation,
            pointer_simulator::simulate_look,
            pointer_simulator::simulate_labels,
            model_lab::attach_miss_camera,
            label_runtime::get_hand_steadiness,
            label_runtime::get_label_readiness,
            label_runtime::get_label_registry_usage,
            label_runtime::list_training_history,
            label_runtime::delete_label_history,
            label_runtime::import_label_model,
            label_runtime::list_label_models,
            label_runtime::set_label_model_threshold,
            label_runtime::combine_multi_gesture_copies,
            label_runtime::inspect_label_model,
            label_runtime::set_label_model_state,
            label_runtime::activate_label_model,
            label_runtime::delete_label_model,
            label_runtime::rename_label_model,
            label_runtime::set_label_model_live_override,
            label_runtime::deactivate_label_model,
            label_runtime::rollback_label_model,
            label_runtime::set_label_runtime_mode,
            label_runtime::start_shadow_model,
            label_runtime::stop_shadow_model,
            label_runtime::get_shadow_model,
            label_training::plan_label_training,
            label_training::list_training_start_points,
            label_training::find_same_session_recordings,
            label_training::check_label_trainer,
            label_training::suggest_label_offset,
            label_training::start_label_training,
            label_training::cancel_label_training,
            label_training::get_label_training_status,
            automation::get_automation_state,
            automation::report_camera_gestures,
            automation::set_camera_armed,
            automation::set_recipe_enabled,
            automation::save_recipe,
            automation::delete_recipe,
            calibration::capture_calibration_target,
            calibration::add_calibration_location,
            calibration::remove_calibration_location,
            calibration::update_calibration_config,
            overlay::get_overlay_state,
            overlay::hide_overlay,
            overlay::adjust_system_volume,
            overlay::refresh_system_volume,
            watch::get_watch_status,
            watch::get_watch_link_diagnostics,
            watch::set_watch_theme,
            watch::start_measurement,
            watch::stop_measurement,
            watch::set_sensor_enabled,
            watch::buzz_watch,
            watch_power::get_watch_power,
            watch_power::start_watch_measurement,
            watch_power::stop_watch_measurement,
            watch_power::list_watch_measurements,
            watch_power::delete_watch_measurement,
            settings::get_settings,
            settings::update_settings,
            settings::reset_settings,
            head_pose::get_head_tracker_provider,
            model_lab::import_model_dataset,
            model_lab::import_model_dataset_folder,
            model_lab::export_dataset_folder,
            export_copies::scan_export_copies,
            export_copies::trash_export_copies,
            labelling::open_labelling_recording,
            labelling::open_labelling_recording_packed,
            labelling::labelling_camera_evidence,
            labelling::labelling_haptics,
            labelling::save_labelling_version,
            labelling::save_labelling_original,
            labelling::export_labelling_recording,
            labelling::labelling_model_replay,
            model_lab::set_datasets_sealed,
            model_lab::set_datasets_group,
            group_settings::get_group_settings,
            group_settings::set_group_label_columns,
            model_lab::set_dataset_name,
            model_lab::set_dataset_review,
            sealed_test::test_model_on_sealed,
            sealed_test::list_sealed_tests,
            mistakes::model_mistakes,
            mistakes::threshold_sweep,
            mistakes::compare_models,
            model_lab::convert_datasets_to_folders,
            model_lab::list_model_datasets,
            model_lab::delete_model_dataset,
            recording_bundle::save_recording_bundle,
            recording_bundle::import_recording_from_raw_csv,
            recording_bundle::import_recording_from_folder,
            recording_bundle::list_recording_bundles,
            recording_bundle::load_recording_bundle,
            recording_bundle::delete_recording_bundle,
            recording_bundle::get_raw_recording_window,
            recording_bundle::get_raw_recording_derivative_window,
            recording_bundle::get_compact_observation_window,
            recording_bundle::get_recording_quality_summary,
            recording_bundle::set_interval_curation_status,
            recording_bundle::get_recording_camera_evidence,
            recording_bundle::add_recording_to_training_data,
            recording_bundle::remove_label_from_recording,
            recording_bundle::add_camera_proposed_intervals,
            gesture_library::list_gesture_definitions,
            gesture_library::save_gesture_definition,
            gesture_library::delete_gesture_definition,
            gesture_samples::list_gesture_samples,
            gesture_samples::save_gesture_samples,
            label_registry::list_model_labels,
            label_registry::create_model_label,
            label_registry::add_gesture_phases,
            label_registry::update_model_label,
            label_registry::set_model_label_archived,
            label_registry::save_label_archive_log,
            label_registry::delete_model_label,
            watch::get_watch_transport_status,
            watch::set_watch_transport,
            watch::rescan_watch_ble,
        ])
        .on_window_event(|window, event| {
            if window.label() == MAIN_WINDOW
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                exit_gracefully(window.app_handle().clone(), "window closed");
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            app.manage(settings::SettingsRuntime::load(&handle));
            handle.state::<calibration::CalibrationRuntime>().load(&handle);
            handle.state::<automation::AutomationRuntime>().load(&handle);
            handle.state::<label_runtime::LabelRuntimeHost>().load(&handle);
            if let Ok(settings) = handle.state::<settings::SettingsRuntime>().get() {
                handle
                    .state::<label_runtime::LabelRuntimeHost>()
                    .set_steadiness_gate(settings.steady_starts_only);
                handle
                    .state::<label_runtime::LabelRuntimeHost>()
                    .set_motion_warning(settings.readiness_motion.into());
            }
            label_registry::prune_legacy_builtins(&handle);
            // Core Audio and DisplayServices each take seconds on their first call in a process; take that now, off
            // the main thread, rather than on the first gesture.
            let _ = std::thread::Builder::new()
                .name("prepare-controls".to_string())
                .spawn(|| {
                    volume_control::prepare_volume();
                    system_control::prepare_brightness();
                });
            label_runtime::spawn_timer(handle.clone());
            miss_recorder::register_shortcut(&handle);
            automation::AutomationRuntime::spawn_front_app_watcher(handle.clone());
            overlay::prepare_window(&handle).map_err(std::io::Error::other)?;
            #[cfg(debug_assertions)]
            dev_control::spawn(handle.clone());
            if let Err(error) = own_pointer::prepare_window(&handle) {
                tracing::warn!(%error, "the app's own pointer is unavailable");
            }
            head_pose::spawn(handle.clone());
            // Read the recordings for training in the background, so Model Lab's first plan does not wait on it.
            label_training::warm_caches(&handle);
            drone::spawn_auto_connect(handle.clone());
            litewing::spawn(handle.clone());

            // `npm start` asks where to send its "please quit" first, so it can wait for the
            // watch to be disconnected before tearing the rest of the process tree down.
            if let Some(path) = std::env::var_os("SPATIAL_APP_PID_FILE")
                && let Err(error) = std::fs::write(&path, std::process::id().to_string())
            {
                warn!(%error, "could not write the app's pid file");
            }

            // Ctrl+C / SIGTERM / SIGHUP take the same graceful path as closing the window.
            let signal_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match TerminationSignals::register().await {
                    Ok(mut signals) => {
                        signals.wait().await;
                        exit_gracefully(signal_handle, "termination signal");
                    }
                    Err(error) => warn!(%error, "could not install the termination signal handlers"),
                }
            });

            let watch_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let server = match WatchBridgeServer::bind(
                    WATCH_WEBSOCKET_ADDRESS,
                    WATCH_HEARTBEAT_TIMEOUT,
                )
                .await
                {
                    Ok(server) => server,
                    Err(error) => {
                        error!(%error, address = %WATCH_WEBSOCKET_ADDRESS, "watch WebSocket listener failed to bind");
                        return;
                    }
                };

                let mut events = server.subscribe();
                let server = Arc::new(server);
                watch_handle.manage(Arc::clone(&server));
                watch::apply_pending_theme(&server);
                watch::spawn_link_diagnostics_emitter(watch_handle.clone(), Arc::clone(&server));

                // Start only the transport the user selected; a fresh install
                // (and any settings.json predating the field) selects
                // Bluetooth. A failure is surfaced through the transport's own
                // status, never by quietly starting the other one.
                let transport = watch_handle
                    .state::<settings::SettingsRuntime>()
                    .get()
                    .map(|settings| settings.watch_transport)
                    .unwrap_or_default();
                if let Err(error) = settings::apply_watch_transport(&watch_handle, transport).await {
                    error!(%error, ?transport, "watch transport failed to start");
                }
                info!(?transport, "watch bridge started");

                let runtime = watch_handle.state::<watch::WatchRuntime>();
                // While watch data flows the Mac must not idle-sleep: sleep switches Bluetooth off and drops the watch.
                let awake_handle = watch_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let mut ticker = tokio::time::interval(keep_awake::TICK_INTERVAL);
                    loop {
                        ticker.tick().await;
                        awake_handle.state::<keep_awake::KeepAwake>().tick();
                    }
                });
                let keep_awake = watch_handle.state::<keep_awake::KeepAwake>();
                // The watch repeats its wear state every few seconds; only a change is worth a log line.
                let mut last_worn: Option<bool> = None;
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            match &event {
                                WatchEvent::Connected => {
                                    miss_recorder::note(&watch_handle, "watch", "connected");
                                    if let (Ok(settings), Some(server)) = (
                                        watch_handle.state::<settings::SettingsRuntime>().get(),
                                        watch_handle.try_state::<Arc<WatchBridgeServer>>(),
                                    ) {
                                        settings::apply_watch_settings(&server, &settings);
                                    }
                                }
                                WatchEvent::Button(sample) if sample.button == STEM_PRIMARY_BUTTON_ID => {
                                    miss_recorder::note(
                                        &watch_handle,
                                        "button",
                                        if sample.state == BUTTON_STATE_DOWN { "down" } else { "up" },
                                    );
                                    watch_handle
                                        .state::<automation::AutomationRuntime>()
                                        .set_stem(&watch_handle, sample.state == BUTTON_STATE_DOWN);
                                    watch_handle
                                        .state::<drone::DroneRuntime>()
                                        .set_button(sample.state == BUTTON_STATE_DOWN);
                                }
                                WatchEvent::Disconnected => {
                                    miss_recorder::note(&watch_handle, "watch", "disconnected");
                                    last_worn = None;
                                    keep_awake.release();
                                    watch_handle.state::<drone::DroneRuntime>().watch_lost();
                                    watch_handle
                                        .state::<automation::AutomationRuntime>()
                                        .watch_lost(&watch_handle);
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .watch_lost(&watch_handle);
                                }
                                WatchEvent::Orientation(sample) => {
                                    keep_awake.note_data();
                                    watch_handle
                                        .state::<miss_recorder::MissRecorder>()
                                        .observe_orientation(sample);
                                    watch_handle
                                        .state::<drone::DroneRuntime>()
                                        .observe_orientation(sample);
                                    watch_handle
                                        .state::<automation::AutomationRuntime>()
                                        .observe_orientation(&watch_handle, sample);
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .observe_orientation(&watch_handle, sample);
                                }
                                WatchEvent::Ppg(sample) => {
                                    keep_awake.note_data();
                                    watch_handle
                                        .state::<miss_recorder::MissRecorder>()
                                        .observe_ppg(sample);
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .observe_ppg(&watch_handle, sample);
                                }
                                WatchEvent::InvalidMessage { reason } => {
                                    warn!(reason = %reason, "rejecting malformed or out-of-order watch message");
                                    miss_recorder::note(&watch_handle, "watch", format!("bad message: {reason}"));
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .fail(&watch_handle, "a malformed or out-of-order watch message");
                                    watch_handle.state::<drone::DroneRuntime>().release();
                                    watch_handle.state::<automation::AutomationRuntime>().cancel(&watch_handle);
                                }
                                WatchEvent::OutOfOrderMessage { sequence, previous } => {
                                    // A late or repeated message was ignored; the streams are intact. End any grab, as
                                    // refused input always does, but keep the models' buffered telemetry, so they do
                                    // not go blind for a whole window.
                                    warn!(sequence, previous, "ignoring an out-of-order watch message; ending any interaction");
                                    miss_recorder::note(&watch_handle, "watch", format!("out-of-order message {sequence} after {previous}"));
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .release_all(&watch_handle, "an out-of-order watch message");
                                    watch_handle.state::<drone::DroneRuntime>().release();
                                    watch_handle.state::<automation::AutomationRuntime>().cancel(&watch_handle);
                                }
                                WatchEvent::WearStateUpdated(sample) if sample.worn => {
                                    if last_worn.replace(true) != Some(true) {
                                        info!("watch on the wrist");
                                        miss_recorder::note(&watch_handle, "watch", "worn");
                                    }
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .set_worn(&watch_handle, true);
                                }
                                WatchEvent::WearStateUpdated(sample) if !sample.worn => {
                                    // Off the wrist the watch stops streaming on purpose; a held
                                    // grab must not outlive the data that was driving it, and the
                                    // gesture models must not score a watch lying on a table.
                                    if last_worn.replace(false) != Some(false) {
                                        info!("watch taken off the wrist; releasing any interaction");
                                        miss_recorder::note(&watch_handle, "watch", "off the wrist");
                                    }
                                    watch_handle
                                        .state::<label_runtime::LabelRuntimeHost>()
                                        .set_worn(&watch_handle, false);
                                    watch_handle.state::<automation::AutomationRuntime>().cancel(&watch_handle);
                                }
                                WatchEvent::PpgStatusUpdated(sample)
                                    if sample.state == "unavailable" || sample.state == "error" =>
                                {
                                    warn!(state = %sample.state, "watch PPG sensor became unavailable; forcing release");
                                    watch_handle.state::<automation::AutomationRuntime>().cancel(&watch_handle);
                                }
                                _ => {}
                            }
                            if let Err(error) = runtime.apply(&watch_handle, event) {
                                warn!(%error, "failed to apply watch event");
                            }
                        }
                        Err(error) => {
                            warn!(%error, "watch event receiver lagged or closed; failing closed");
                            watch_handle.state::<drone::DroneRuntime>().release();
                            watch_handle.state::<automation::AutomationRuntime>().cancel(&watch_handle);
                            // `Lagged` is recoverable (events were dropped, the
                            // stream continues); `Closed` is permanent, and
                            // looping on it would spin force-releasing forever.
                            if watch_events_closed(&error) {
                                error!("watch event channel closed; stopping the watch event loop");
                                break;
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Spatial Gesture Control")
        .run(|handle, event| {
            // Cmd+Q and the app menu's Quit ask to exit without going through a window; hold
            // them until the transports are released, then let the exit through.
            if let tauri::RunEvent::ExitRequested { api, .. } = event
                && !TORN_DOWN.load(std::sync::atomic::Ordering::SeqCst)
            {
                api.prevent_exit();
                exit_gracefully(handle.clone(), "quit requested");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast::error::RecvError;

    /// Sends `signal` to this very process. Safe only once a handler for it is registered.
    #[cfg(unix)]
    fn raise(signal: &str) {
        let status = std::process::Command::new("kill")
            .args([format!("-{signal}"), std::process::id().to_string()])
            .status()
            .expect("kill is available");
        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn a_termination_signal_is_caught_rather_than_killing_the_process() {
        // The point of the handler: SIGTERM from the launcher used to end the app on the spot,
        // before the Bluetooth connection to the watch was released.
        for signal in ["TERM", "INT", "HUP"] {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let mut signals = TerminationSignals::register().await.unwrap();
                    raise(signal);
                    tokio::time::timeout(Duration::from_secs(3), signals.wait())
                        .await
                        .unwrap_or_else(|_| panic!("SIG{signal} was not delivered to the handler"));
                });
        }
    }

    /// R-M4-1: only `Closed` may end the watch event loop.
    #[test]
    fn only_a_closed_watch_event_channel_ends_the_loop() {
        assert!(watch_events_closed(&RecvError::Closed));
        assert!(!watch_events_closed(&RecvError::Lagged(3)));
    }
}
