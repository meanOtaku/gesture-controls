//! The desktop app's backend: every runtime, command and store, shared by the Tauri app and the GPUI port.
//!
//! It reaches the app around it only through [`host::Host`].

pub mod host;
pub mod lifecycle;
pub mod runtime;

pub mod actuators;
pub mod automation;
pub mod calibration;
pub mod dataset_files;
pub mod detector_events;
#[cfg(debug_assertions)]
pub mod dev_control;
pub mod drone;
pub mod export_copies;
pub mod gesture_library;
pub mod gesture_samples;
pub mod group_settings;
pub mod head_pose;
pub mod keep_awake;
pub mod label_registry;
pub mod label_runtime;
pub mod label_training;
pub mod labelling;
pub mod latest_write;
pub mod miss_recorder;
pub mod mistakes;
pub mod model_lab;
pub mod overlay;
pub mod own_pointer;
pub mod permissions;
pub mod pointer_simulator;
pub mod recording_bundle;
pub mod recording_sequence;
pub mod sealed_test;
pub mod settings;
pub mod user_waiting;
pub mod watch;
pub mod watch_power;

pub use host::{Host, HostConfig, State};
