//! What the pages read: the backend's latest event payloads and polled command answers, as the same JSON the React
//! app received, and small helpers for reading it.

// Some event names and readings are for pages still to be ported (the recorder's charts, the recipe editor, Model Lab).
#![allow(dead_code)]

use serde_json::Value;

use crate::backend::Shared;
use crate::theme::Tone;

pub static NULL: Value = Value::Null;

/// `value.a.b.c`, or null.
pub fn at<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.')
        .filter(|part| !part.is_empty())
        .try_fold(value, |v, part| match v {
            Value::Object(map) => map.get(part),
            Value::Array(list) => part.parse::<usize>().ok().and_then(|i| list.get(i)),
            _ => None,
        })
        .unwrap_or(&NULL)
}

pub fn str_at<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    at(value, path).as_str()
}

pub fn f64_at(value: &Value, path: &str) -> Option<f64> {
    at(value, path).as_f64()
}

pub fn bool_at(value: &Value, path: &str) -> Option<bool> {
    at(value, path).as_bool()
}

pub fn list_at<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    at(value, path).as_array().map_or(&[], Vec::as_slice)
}

/// `value.toFixed(digits)`, or a dash.
pub fn fixed(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.digits$}"))
}

/// The event names of `apps/desktop/src/shared/protocol/events.ts`.
pub mod event {
    pub const WATCH_STATUS: &str = "watch-status";
    pub const HEAD_POSE: &str = "head-pose-updated";
    pub const HEAD_CONNECTION: &str = "head-tracker-connection";
    pub const HEAD_DIAGNOSTIC: &str = "head-tracker-diagnostic";
    pub const AUTOMATION: &str = "automation-state";
    pub const CALIBRATION: &str = "head-calibration-state";
    pub const SETTINGS: &str = "settings-updated";
    pub const OVERLAY: &str = "overlay-state";
    pub const LINK_DIAGNOSTICS: &str = "watch-link-diagnostics";
    pub const READINESS: &str = "label-readiness";
    pub const RECIPE_ACTIVITY: &str = "recipe-activity";
    pub const ACTION_ERROR: &str = "automation-action-error";
    pub const MISS_SAVED: &str = "miss-saved";
    pub const MISS_FAILED: &str = "miss-failed";
    pub const DRONE: &str = "drone-state";
}

/// The key a polled command's answer is kept under on the bus.
pub fn polled(command: &str) -> String {
    format!("cmd:{command}")
}

/// Everything the chrome and the pages read in one frame.
pub struct Snapshot {
    pub watch: Value,
    pub head_pose: Value,
    pub head_connected: bool,
    pub head_diagnostic: Value,
    pub settings: Value,
    pub automation: Value,
    pub calibration: Value,
    pub drone: Value,
    pub readiness: Value,
    pub runtime: Value,
    pub models: Value,
    pub link: Value,
    pub power: Value,
}

impl Snapshot {
    pub fn read(shared: &Shared) -> Self {
        let bus = shared.bus.lock().unwrap_or_else(|p| p.into_inner());
        let get = |name: &str| bus.latest.get(name).cloned().unwrap_or(Value::Null);
        let polled_or = |event: &str, command: &str| {
            bus.latest
                .get(event)
                .or_else(|| bus.latest.get(&polled(command)))
                .cloned()
                .unwrap_or(Value::Null)
        };
        Self {
            watch: get(event::WATCH_STATUS),
            head_pose: get(event::HEAD_POSE),
            head_connected: get(event::HEAD_CONNECTION).as_bool().unwrap_or(false),
            head_diagnostic: get(event::HEAD_DIAGNOSTIC),
            settings: get(event::SETTINGS),
            automation: get(event::AUTOMATION),
            calibration: get(event::CALIBRATION),
            drone: get(&polled("get_drone_state")),
            readiness: polled_or(event::READINESS, "get_label_readiness"),
            runtime: get(&polled("get_label_runtime_status")),
            models: get(&polled("list_label_models")),
            link: polled_or(event::LINK_DIAGNOSTICS, "get_watch_link_diagnostics"),
            power: get(&polled("get_watch_power")),
        }
    }

    pub fn watch_connected(&self) -> bool {
        bool_at(&self.watch, "connected").unwrap_or(false)
    }

    pub fn watch_worn(&self) -> Option<bool> {
        bool_at(&self.watch, "worn")
    }

    /// The watch as a device: its tone and words in the bars.
    pub fn watch_device(&self) -> (Tone, &'static str) {
        if !self.watch_connected() {
            (Tone::Offline, "OFFLINE")
        } else if self.watch_worn() == Some(false) {
            (Tone::Caution, "OFF WRIST")
        } else {
            (Tone::Active, "ONLINE")
        }
    }

    pub fn head_device(&self) -> (Tone, &'static str) {
        if self.head_connected {
            (Tone::Active, "ONLINE")
        } else {
            (Tone::Offline, "OFFLINE")
        }
    }

    /// `droneDevice` of `droneStatus.ts`.
    pub fn drone_device(&self) -> (Tone, &'static str) {
        let d = &self.drone;
        if d.is_null() {
            return (Tone::Offline, "OFFLINE");
        }
        if bool_at(d, "failsafeTripped") == Some(true) {
            return (Tone::Caution, "FAILSAFE");
        }
        match str_at(d, "phase") {
            Some("opening") => (Tone::Unknown, "CONNECTING"),
            Some("failed") => (Tone::Caution, "NO ANSWER"),
            Some("open") => {
                if str_at(d, "holdPhase") == Some("calibrating") {
                    (Tone::Caution, "CALIBRATING")
                } else if bool_at(d, "holding") == Some(true) {
                    (Tone::Caution, "HOLDING")
                } else if bool_at(d, "armed") == Some(true) {
                    (Tone::Caution, "ARMED")
                } else {
                    (Tone::Active, "ONLINE")
                }
            }
            _ => (Tone::Offline, "OFFLINE"),
        }
    }

    /// The runtime mode (`off`, `monitor`, `live`), once known.
    pub fn runtime_mode(&self) -> Option<&str> {
        str_at(&self.runtime, "mode")
    }

    /// The least ready model's state (`overall` of `readiness.ts`) and its wait, or `None` with no model running.
    pub fn readiness(&self) -> Option<(&str, Option<f64>)> {
        let views = self.readiness.as_array()?;
        let severity = |s: &str| match s {
            "ready" => 0,
            "settling" => 1,
            "moving" => 2,
            "warmingUp" => 3,
            "gap" => 4,
            "stale" | "waiting" => 5,
            "offWrist" => 6,
            _ => 0,
        };
        let worst = views
            .iter()
            .filter_map(|v| str_at(v, "state"))
            .max_by_key(|s| severity(s))?;
        let wait = views
            .iter()
            .filter(|v| str_at(v, "state") != Some("ready"))
            .filter_map(|v| f64_at(v, "readyInMs"))
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        Some((worst, if worst == "ready" { None } else { wait }))
    }
}

/// `describe` of `readiness.ts`: the words, and whether it is ok, a wait or off.
pub fn describe_readiness(state: &str) -> (&'static str, Tone, Option<&'static str>) {
    match state {
        "ready" => ("Ready for a gesture", Tone::Active, None),
        "settling" => ("Hold still", Tone::Caution, Some("")),
        "moving" => ("Wrist moving", Tone::Caution, None),
        "warmingUp" => ("Starting up", Tone::Caution, Some("")),
        "gap" => ("Signal dropped", Tone::Offline, Some("back in ")),
        "stale" => ("No signal from the watch", Tone::Offline, None),
        "offWrist" => ("Watch off the wrist", Tone::Offline, None),
        _ => ("Waiting for the watch", Tone::Offline, None),
    }
}

/// The bottom bar's words for a readiness state.
pub fn readiness_words(state: &str) -> (Tone, &'static str) {
    match state {
        "ready" => (Tone::Active, "READY"),
        "settling" => (Tone::Caution, "HOLD STILL"),
        "moving" => (Tone::Caution, "MOVING"),
        "warmingUp" => (Tone::Caution, "STARTING"),
        "gap" => (Tone::Offline, "SIGNAL DROPPED"),
        "offWrist" => (Tone::Offline, "OFF WRIST"),
        _ => (Tone::Offline, "NO SIGNAL"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_read_nested_values_and_missing_ones_are_null() {
        let v = json!({ "a": { "b": [1, { "c": "x" }] } });
        assert_eq!(str_at(&v, "a.b.1.c"), Some("x"));
        assert!(at(&v, "a.z.q").is_null());
        assert_eq!(fixed(Some(1.256), 1), "1.3");
        assert_eq!(fixed(None, 1), "—");
    }

    #[test]
    fn readiness_is_the_least_ready_model() {
        let shared = Shared::default();
        shared.put(
            &polled("get_label_readiness"),
            json!([{ "label": "a", "state": "ready", "readyInMs": null }, { "label": "b", "state": "settling", "readyInMs": 800 }]),
        );
        let snapshot = Snapshot::read(&shared);
        assert_eq!(snapshot.readiness(), Some(("settling", Some(800.0))));
    }
}
