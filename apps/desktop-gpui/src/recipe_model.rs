//! What `apps/desktop/src/features/recipes/recipeModel.ts` says about a recipe, for the pages that show recipes: its
//! one-line description, the actions, gestures, axes and devices by name.

// Some recipe facts are for pages still to be ported (the recorder's charts, the recipe editor, Model Lab).
#![allow(dead_code)]

use serde_json::Value;

use crate::data::{f64_at, list_at, str_at};

pub struct Action {
    pub value: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub scale: f64,
    pub trigger: bool,
    pub summary: &'static str,
}

pub const ACTIONS: &[Action] = &[
    Action {
        value: "volume",
        label: "Volume",
        unit: "pts",
        scale: 100.,
        trigger: false,
        summary: "The system output volume. Shows the knob on screen while you use it.",
    },
    Action {
        value: "brightness",
        label: "Brightness",
        unit: "%",
        scale: 100.,
        trigger: false,
        summary: "Display brightness. On a Mac's built-in display it moves in one-percent steps; on a display macOS cannot set directly it presses the brightness keys (sixteenth steps), which needs Accessibility permission.",
    },
    Action {
        value: "scroll",
        label: "Scroll",
        unit: "px",
        scale: 1000.,
        trigger: false,
        summary: "Scrolls the window under the pointer. Turn one way to scroll down, the other to scroll up. A Mac needs Accessibility permission.",
    },
    Action {
        value: "playPause",
        label: "Play / pause",
        unit: "",
        scale: 1.,
        trigger: true,
        summary: "Presses the play/pause media key once each time your steps all hold. There is no wrist rotation: it is a button, not a dial.",
    },
    Action {
        value: "nextTrack",
        label: "Next track",
        unit: "",
        scale: 1.,
        trigger: true,
        summary: "Presses the next-track media key once each time your steps all hold.",
    },
    Action {
        value: "previousTrack",
        label: "Previous track",
        unit: "",
        scale: 1.,
        trigger: true,
        summary: "Presses the previous-track media key once each time your steps all hold.",
    },
    Action {
        value: "mute",
        label: "Mute",
        unit: "",
        scale: 1.,
        trigger: true,
        summary: "Toggles the system mute each time your steps all hold.",
    },
    Action {
        value: "shortcut",
        label: "Keyboard shortcut",
        unit: "",
        scale: 1.,
        trigger: true,
        summary: "Presses a keyboard shortcut once each time your steps all hold, so a gesture can do anything a key can. A Mac needs Accessibility permission.",
    },
    Action {
        value: "pointer",
        label: "Mouse pointer",
        unit: "px",
        scale: 1.,
        trigger: false,
        summary: "Your hand moves the mouse pointer while your steps hold: point your forearm left and right, raise and lower your hand. A quick pinch clicks; a pinch held presses the button for dragging, and the release lets go. A Mac needs Accessibility permission.",
    },
];

pub fn action_info(action: &str) -> &'static Action {
    ACTIONS
        .iter()
        .find(|a| a.value == action)
        .unwrap_or(&ACTIONS[0])
}

pub fn is_trigger(action: &str) -> bool {
    action_info(action).trigger
}

pub fn is_pointer(action: &str) -> bool {
    action == "pointer"
}

pub const HOLDS: &[(&str, &str)] = &[
    ("stemButton", "Hold STEM button"),
    ("shake", "Shake wrist (any direction)"),
    ("shakeVertical", "Shake up and down"),
    ("shakeSideways", "Shake side to side"),
    ("shakeAlong", "Shake along the forearm"),
    ("wiggle", "Wiggle wrist (twist back and forth)"),
    ("hammer", "Hammer on palm"),
    ("swipeLeft", "Swipe left"),
    ("swipeRight", "Swipe right"),
    ("swipeUp", "Swipe up"),
    ("swipeDown", "Swipe down"),
    ("tap", "Tap watch"),
    ("doubleTap", "Double-tap watch"),
    ("rollClockwise", "Roll wrist clockwise"),
    ("rollCounterClockwise", "Roll wrist counter-clockwise"),
    ("pitchUp", "Pitch hand up"),
    ("pitchDown", "Pitch hand down"),
];

pub const AXES: &[(&str, &str)] = &[("roll", "Roll"), ("pitch", "Pitch"), ("yaw", "Yaw")];

pub const DEVICE_KINDS: &[(&str, &str, &str)] = &[
    (
        "rotationKnob",
        "Rotation knob",
        "Endless: every degree you turn changes the value.",
    ),
    (
        "horizontalFader",
        "Horizontal fader",
        "A slider with end stops; suits a yaw (left-right) movement.",
    ),
    (
        "verticalFader",
        "Vertical fader",
        "A slider with end stops; suits a pitch (up-down) movement.",
    ),
    (
        "stepKnob",
        "Step knob",
        "Moves in whole steps, like a detented dial.",
    ),
];

pub fn device_label(kind: &str) -> String {
    DEVICE_KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map_or_else(|| kind.to_string(), |(_, label, _)| label.to_lowercase())
}

pub fn hold_label(hold: &str) -> String {
    HOLDS
        .iter()
        .find(|(v, _)| *v == hold)
        .map_or_else(|| hold.to_string(), |(_, l)| l.to_string())
}

fn stage_label(
    stage: &Value,
    location_name: &dyn Fn(&str) -> String,
    gesture_name: &dyn Fn(&str) -> String,
) -> String {
    let s = |k: &str| str_at(stage, k).unwrap_or("").to_string();
    let once = if str_at(stage, "hold") == Some("oneShot") {
        " (once)"
    } else {
        ""
    };
    match str_at(stage, "kind").unwrap_or("") {
        "headAt" => format!("Look at {}", location_name(&s("location"))),
        "hold" => hold_label(&s("hold")),
        "modelPair" => format!("{} to grab, {} to release", s("startLabel"), s("endLabel")),
        "model" => format!("Model “{}”{once}", s("label")),
        "camera" => format!("Camera “{}”{once}", gesture_name(&s("gesture"))),
        "drive" => {
            let axis = s("axis");
            let label = AXES
                .iter()
                .find(|(v, _)| *v == axis)
                .map_or(axis.clone(), |(_, l)| l.to_string());
            format!("{label} wrist")
        }
        "pointer" => {
            let who = if str_at(stage, "source") != Some("head") {
                "Hand moves the pointer"
            } else if stage.get("ownPointer").and_then(Value::as_bool) == Some(true) {
                "Head moves the app's own pointer"
            } else {
                "Head moves the pointer"
            };
            format!(
                "{who} ({} then {} clicks, {} drags)",
                s("pressLabel"),
                s("releaseLabel"),
                s("holdLabel")
            )
        }
        other => other.to_string(),
    }
}

/// "Look at Top right → Pinch and hold → Roll wrist → rotation knob → Volume"
pub fn describe_recipe(
    recipe: &Value,
    location_name: &dyn Fn(&str) -> String,
    gesture_name: &dyn Fn(&str) -> String,
) -> String {
    let action = str_at(recipe, "action").unwrap_or("volume");
    let mut parts: Vec<String> = list_at(recipe, "stages")
        .iter()
        .map(|s| stage_label(s, location_name, gesture_name))
        .collect();
    if !(is_trigger(action) || is_pointer(action)) {
        parts.push(device_label(str_at(recipe, "device.kind").unwrap_or("")));
    }
    parts.push(match (action, str_at(recipe, "keys")) {
        ("shortcut", Some(keys)) if !keys.is_empty() => format!("Press {keys}"),
        _ => action_info(action).label.to_string(),
    });
    let apps: Vec<&str> = list_at(recipe, "apps")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut line = parts.join(" → ");
    if !apps.is_empty() {
        line.push_str(&format!(" (only in {})", apps.join(", ")));
    }
    line
}

/// The two numbers shown for a device, in the action's unit (`deviceNumbers`).
pub fn device_numbers(device: &Value, action: &str) -> (f64, f64) {
    let n = |k: &str| f64_at(device, k).unwrap_or(0.);
    let scale = action_info(action).scale;
    match str_at(device, "kind").unwrap_or("") {
        "rotationKnob" => (n("fractionPerDegree") * scale, 0.),
        "horizontalFader" | "verticalFader" => (n("travelDegrees"), n("fractionPerTravel") * scale),
        _ => (n("degreesPerStep"), n("fractionPerStep") * scale),
    }
}

/// A location's name in the calibration state, or "a removed location".
pub fn location_namer(calibration: &Value) -> impl Fn(&str) -> String + '_ {
    move |id: &str| {
        list_at(calibration, "targets")
            .iter()
            .find(|t| str_at(t, "id") == Some(id))
            .and_then(|t| str_at(t, "name"))
            .unwrap_or("a removed location")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recipes_are_described_as_in_the_react_app() {
        let recipe = json!({
            "action": "volume",
            "stages": [{ "kind": "headAt", "location": "topRight" }, { "kind": "hold", "hold": "stemButton" }, { "kind": "drive", "axis": "roll" }],
            "device": { "kind": "rotationKnob", "fractionPerDegree": 0.01 }
        });
        let calibration = json!({ "targets": [{ "id": "topRight", "name": "Top right" }] });
        let names = location_namer(&calibration);
        assert_eq!(
            describe_recipe(&recipe, &names, &|g| g.to_string()),
            "Look at Top right → Hold STEM button → Roll wrist → rotation knob → Volume"
        );
        let trigger = json!({ "action": "shortcut", "keys": "Cmd+K", "stages": [{ "kind": "hold", "hold": "doubleTap" }], "apps": ["Safari"] });
        assert_eq!(
            describe_recipe(&trigger, &names, &|g| g.to_string()),
            "Double-tap watch → Press Cmd+K (only in Safari)"
        );
    }
}
