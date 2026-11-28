//! The React app's `invoke(name, args)`, for the ported pages: the same command names, the same camelCase arguments and
//! the same JSON answers, so a page reads what it read before. It calls the backend functions directly (no IPC) and must
//! run off the main thread: some commands wait on files, the watch or the trainer.

use std::sync::Arc;

use desktop_core::{
    Host, automation, calibration, drone, export_copies, gesture_library, gesture_samples,
    group_settings, head_pose, label_registry, label_runtime, label_training, model_lab, overlay,
    permissions, pointer_simulator, recording_bundle, sealed_test, settings, watch, watch_power,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use watch_bridge::WatchBridgeServer;

fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    serde_json::from_value(args.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|error| format!("argument {name}: {error}"))
}

fn ok<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn done<T: Serialize>(result: Result<T, String>) -> Result<Value, String> {
    result.and_then(ok)
}

fn block<F: std::future::Future>(future: F) -> F::Output {
    desktop_core::runtime::block_on(future)
}

/// Runs the command `name` with `args` (an object of camelCase names, as `invoke` sends them).
pub fn invoke(host: &Host, name: &str, args: &Value) -> Result<Value, String> {
    let h = host.clone();
    match name {
        // Watch.
        "get_watch_status" => done(watch::get_watch_status(h.state())),
        "get_watch_link_diagnostics" => ok(watch::get_watch_link_diagnostics(h)),
        "get_watch_transport_status" => done(watch::get_watch_transport_status(h)),
        "set_watch_transport" => done(block(watch::set_watch_transport(
            h,
            arg(args, "transport")?,
        ))),
        "rescan_watch_ble" => done(block(watch::rescan_watch_ble(h))),
        "set_watch_theme" => done(watch::set_watch_theme(h, arg(args, "theme")?)),
        "set_sensor_enabled" => done(watch::set_sensor_enabled(
            host.state::<Arc<WatchBridgeServer>>(),
            arg(args, "sensor")?,
            arg(args, "enabled")?,
        )),
        "buzz_watch" => done(watch::buzz_watch(
            host.state::<Arc<WatchBridgeServer>>(),
            arg(args, "durationMs")?,
            arg(args, "source")?,
        )),
        "start_measurement" => done(watch::start_measurement(
            host.state::<Arc<WatchBridgeServer>>(),
            arg(args, "tracker")?,
        )),
        "stop_measurement" => done(watch::stop_measurement(
            host.state::<Arc<WatchBridgeServer>>(),
            arg(args, "tracker")?,
        )),
        "get_watch_power" => ok(watch_power::get_watch_power(h.state())),
        "start_watch_measurement" => done(watch_power::start_watch_measurement(
            arg(args, "label")?,
            h.state(),
        )),
        "stop_watch_measurement" => {
            done(watch_power::stop_watch_measurement(h.clone(), host.state()))
        }
        "list_watch_measurements" => ok(watch_power::list_watch_measurements(h)),
        "delete_watch_measurement" => {
            done(watch_power::delete_watch_measurement(arg(args, "id")?, h))
        }

        // Settings.
        "get_settings" => done(settings::get_settings(h.state())),
        "update_settings" => done(settings::update_settings(
            arg(args, "settings")?,
            host.state(),
            h.clone(),
        )),
        "reset_settings" => done(settings::reset_settings(host.state(), h.clone())),

        // Head tracking and calibration.
        "get_head_tracker_provider" => ok(head_pose::get_head_tracker_provider()),
        "get_calibration_state" => done(calibration::get_calibration_state(h.state())),
        "capture_calibration_target" => done(calibration::capture_calibration_target(
            arg(args, "target")?,
            host.state(),
            h.clone(),
        )),
        "add_calibration_location" => done(calibration::add_calibration_location(
            arg(args, "name")?,
            host.state(),
            h.clone(),
        )),
        "remove_calibration_location" => done(calibration::remove_calibration_location(
            arg(args, "target")?,
            host.state(),
            h.clone(),
        )),
        "update_calibration_config" => done(calibration::update_calibration_config(
            arg(args, "activationThresholdDegrees")?,
            arg(args, "dwellMs")?,
            host.state(),
            h.clone(),
        )),

        // Recipes.
        "get_automation_state" => done(automation::get_automation_state(h.state())),
        "set_recipe_enabled" => done(automation::set_recipe_enabled(
            arg(args, "id")?,
            arg(args, "enabled")?,
            host.state(),
            h.clone(),
        )),
        "save_recipe" => done(automation::save_recipe(
            arg(args, "recipe")?,
            host.state(),
            host.state(),
            h.clone(),
        )),
        "delete_recipe" => done(automation::delete_recipe(
            arg(args, "id")?,
            host.state(),
            h.clone(),
        )),

        // Overlay, pointer simulation, drone, permissions.
        "get_overlay_state" => done(overlay::get_overlay_state(h.state())),
        "hide_overlay" => done(overlay::hide_overlay(h.clone(), host.state(), host.state())),
        "get_pointer_simulation" => ok(pointer_simulator::get_pointer_simulation(h.state())),
        "set_pointer_simulation" => ok(pointer_simulator::set_pointer_simulation(
            arg(args, "on")?,
            h.clone(),
            host.state(),
        )),
        "get_drone_state" => ok(drone::get_drone_state(h.state())),
        "drone_connect" => done(drone::drone_connect(h.state())),
        "drone_heartbeat" => {
            drone::drone_heartbeat(arg(args, "input")?, h.state());
            Ok(Value::Null)
        }
        "drone_set_hold" => done(drone::drone_set_hold(arg(args, "enabled")?, h.state())),
        "drone_set_headless" => done(drone::drone_set_headless(arg(args, "enabled")?, h.state())),
        "drone_set_return" => done(drone::drone_set_return(arg(args, "enabled")?, h.state())),
        "drone_reset_drift" => ok(drone::drone_reset_drift(h.state())),
        "drone_arm" => done(drone::drone_arm(h)),
        "drone_take_off" => done(drone::drone_take_off(h.state())),
        "drone_calibrate_gyro" => done(drone::drone_calibrate_gyro(h.state())),
        "drone_land" => ok(drone::drone_land(h.state())),
        "drone_stop" => ok(drone::drone_stop(h.state())),
        "adjust_system_volume" => done(overlay::adjust_system_volume(
            arg(args, "delta")?,
            h.clone(),
            host.state(),
            host.state(),
        )),
        "drone_disconnect" => done(block(drone::drone_disconnect(h))),
        "get_permissions" => ok(permissions::get_permissions()),
        "request_permission" => done(permissions::request_permission(arg(args, "kind")?, h)),
        "open_permission_settings" => {
            done(permissions::open_permission_settings(arg(args, "kind")?))
        }
        "reset_accessibility" => done(permissions::reset_accessibility(h)),

        // Models and data.
        "list_label_models" => ok(block(label_runtime::list_label_models(h))),
        "get_label_readiness" => ok(label_runtime::get_label_readiness(h.state())),
        "get_label_runtime_status" => ok(label_runtime::get_label_runtime_status(h.state())),
        "set_label_runtime_mode" => done(label_runtime::set_label_runtime_mode(
            h.clone(),
            host.state(),
            arg(args, "mode")?,
        )),
        "get_hand_steadiness" => ok(label_runtime::get_hand_steadiness(h.state())),
        "get_label_training_status" => ok(label_training::get_label_training_status(h.state())),
        "list_model_datasets" => done(block(model_lab::list_model_datasets(h))),
        "list_sealed_tests" => done(sealed_test::list_sealed_tests(h)),
        "list_recording_bundles" => done(recording_bundle::list_recording_bundles(h)),

        // Labels and gestures.
        "list_model_labels" => done(label_registry::list_model_labels(h.clone(), host.state())),
        "create_model_label" => done(label_registry::create_model_label(
            arg(args, "input")?,
            h.clone(),
            host.state(),
        )),
        "update_model_label" => done(label_registry::update_model_label(
            arg(args, "input")?,
            h.clone(),
            host.state(),
        )),
        "add_gesture_phases" => done(label_registry::add_gesture_phases(
            arg(args, "gesture")?,
            h.clone(),
            host.state(),
        )),
        "set_model_label_archived" => done(label_registry::set_model_label_archived(
            arg(args, "id")?,
            arg(args, "archived")?,
            h.clone(),
            host.state(),
        )),
        "save_label_archive_log" => done(label_registry::save_label_archive_log(
            arg(args, "id")?,
            arg(args, "log")?,
            h.clone(),
            host.state(),
        )),
        "delete_model_label" => done(label_registry::delete_model_label(
            arg(args, "id")?,
            h.clone(),
            host.state(),
            host.state(),
        )),
        "get_label_registry_usage" => ok(label_runtime::get_label_registry_usage(h.state())),
        "list_gesture_definitions" => done(gesture_library::list_gesture_definitions(
            h.clone(),
            host.state(),
        )),
        "save_gesture_definition" => done(gesture_library::save_gesture_definition(
            arg(args, "definition")?,
            h.clone(),
            host.state(),
        )),
        "delete_gesture_definition" => done(gesture_library::delete_gesture_definition(
            arg(args, "id")?,
            h.clone(),
            host.state(),
            host.state(),
        )),
        "list_gesture_samples" => done(gesture_samples::list_gesture_samples(
            h.clone(),
            host.state(),
        )),
        "save_gesture_samples" => done(gesture_samples::save_gesture_samples(
            arg(args, "id")?,
            arg(args, "samples")?,
            h.clone(),
            host.state(),
        )),

        // Models.
        "activate_label_model" => done(label_runtime::activate_label_model(
            h.clone(),
            host.state(),
            arg(args, "id")?,
        )),
        "deactivate_label_model" => done(label_runtime::deactivate_label_model(
            h.clone(),
            host.state(),
            arg(args, "label")?,
        )),
        "set_label_model_state" => done(label_runtime::set_label_model_state(
            h.clone(),
            host.state(),
            arg(args, "id")?,
            arg(args, "state")?,
        )),
        "delete_label_model" => done(label_runtime::delete_label_model(
            h.clone(),
            host.state(),
            arg(args, "id")?,
        )),
        "rename_label_model" => done(label_runtime::rename_label_model(
            h.clone(),
            host.state(),
            arg(args, "id")?,
            arg(args, "name")?,
        )),
        "delete_label_history" => done(label_runtime::delete_label_history(
            h.clone(),
            host.state(),
            arg(args, "label")?,
        )),

        // Recordings.
        "import_model_dataset" => done(model_lab::import_model_dataset(
            arg(args, "filename")?,
            arg(args, "csvContent")?,
            h.clone(),
            host.state(),
        )),
        "import_model_dataset_folder" => done(model_lab::import_model_dataset_folder(
            arg(args, "path")?,
            h.clone(),
            host.state(),
        )),
        "delete_model_dataset" => done(model_lab::delete_model_dataset(
            arg(args, "id")?,
            h.clone(),
            host.state(),
        )),
        "set_datasets_sealed" => done(model_lab::set_datasets_sealed(
            arg(args, "ids")?,
            arg(args, "sealed")?,
            h.clone(),
            host.state(),
        )),
        "set_datasets_group" => done(model_lab::set_datasets_group(
            arg(args, "ids")?,
            arg(args, "group")?,
            h.clone(),
            host.state(),
        )),
        "set_dataset_name" => done(model_lab::set_dataset_name(
            arg(args, "id")?,
            arg(args, "name")?,
            h.clone(),
            host.state(),
        )),
        "set_dataset_review" => done(model_lab::set_dataset_review(
            arg(args, "id")?,
            arg(args, "status")?,
            arg(args, "note")?,
            h.clone(),
            host.state(),
        )),
        "get_group_settings" => done(group_settings::get_group_settings(h)),
        "set_group_label_columns" => done(group_settings::set_group_label_columns(
            arg(args, "group")?,
            arg(args, "columns")?,
            h.clone(),
            host.state(),
        )),
        "remove_label_from_recording" => done(recording_bundle::remove_label_from_recording(
            arg(args, "recordingId")?,
            arg(args, "labelId")?,
            h,
        )),

        "scan_export_copies" => done(block(export_copies::scan_export_copies(
            arg(args, "folder")?,
            arg(args, "subfolders")?,
            h,
        ))),
        "trash_export_copies" => done(block(export_copies::trash_export_copies(
            arg(args, "folder")?,
            arg(args, "paths")?,
            arg(args, "subfolders")?,
            h,
        ))),

        other => Err(format!(
            "the command {other} is not ported to the GPUI app yet"
        )),
    }
}

/// `invoke` with no arguments.
pub fn call(host: &Host, name: &str) -> Result<Value, String> {
    invoke(host, name, &json!({}))
}
