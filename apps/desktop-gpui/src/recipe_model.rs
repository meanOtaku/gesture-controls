//! What `apps/desktop/src/features/recipes/recipeModel.ts` says about a recipe, for the pages that show recipes: its
//! one-line description, the actions, gestures, axes and devices by name; and the recipe editor's rules: what a recipe
//! may hold, the devices' numbers in the unit of what they control, and the wrist and head range meters.

// Some recipe facts are for pages still to be ported (the recorder's charts, the recipe editor, Model Lab).
#![allow(dead_code)]

use serde_json::{Value, json};

use crate::data::{bool_at, f64_at, list_at, str_at};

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

// ---------------------------------------------------------------------------------------------------------------------
// The recipe editor's rules (`RecipeEditor.tsx`, `recipeModel.ts`, `shared/forms/numberField.ts`).

pub const MAX_RECIPE_NAME_CHARS: usize = 40;
pub const MAX_STAGES: usize = 6;
pub const MAX_LABEL_CHARS: usize = 48;
pub const MAX_KEYS_CHARS: usize = 40;
pub const MAX_APPS: usize = 8;
pub const MAX_APP_NAME_CHARS: usize = 60;

/// What a numeric field allows (`NumberSpec`): the same record drives its hint and its validation.
#[derive(Clone, Debug, PartialEq)]
pub struct NumberSpec {
    pub label: &'static str,
    pub unit: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub default: f64,
    pub description: &'static str,
}

fn number_spec(
    label: &'static str,
    unit: &str,
    (min, max, step, default): (f64, f64, f64, f64),
    description: &'static str,
) -> NumberSpec {
    NumberSpec {
        label,
        unit: unit.to_string(),
        min,
        max,
        step,
        default,
        description,
    }
}

/// A number as the text shown in a field, with float noise trimmed: `0.3333333333333333` becomes `0.3333`
/// (`formatNumber`: `String(Number(value.toFixed(4)))`).
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" || text.is_empty() {
        "0".into()
    } else {
        text.to_string()
    }
}

fn with_unit(spec: &NumberSpec) -> String {
    if spec.unit.is_empty() {
        String::new()
    } else {
        format!(" {}", spec.unit)
    }
}

/// "Allowed: 0–89 °" (`rangeHint`).
pub fn range_hint(spec: &NumberSpec) -> String {
    format!(
        "Allowed: {}–{}{}",
        format_number(spec.min),
        format_number(spec.max),
        with_unit(spec)
    )
}

/// `/^[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?$/i`: what a person typing a number means, unlike `"0x10"` or `""`.
fn looks_like_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < bytes.len() && bytes[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - start
    };
    let whole = digits(&mut i);
    let mut fraction = 0;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        fraction = digits(&mut i);
    }
    if whole == 0 && fraction == 0 {
        return false;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == bytes.len()
}

/// Reads what was typed, never repairing it (`parseNumber`).
pub fn parse_number(text: &str, spec: &NumberSpec) -> Result<f64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Enter a value.".into());
    }
    let value = if looks_like_number(trimmed) {
        trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
    } else {
        None
    };
    let Some(value) = value else {
        return Err("Enter a number, for example 30.".into());
    };
    if value < spec.min {
        return Err(format!(
            "Too low: the minimum is {}{}.",
            format_number(spec.min),
            with_unit(spec)
        ));
    }
    if value > spec.max {
        return Err(format!(
            "Too high: the maximum is {}{}.",
            format_number(spec.max),
            with_unit(spec)
        ));
    }
    Ok(value)
}

pub fn dead_zone_spec() -> NumberSpec {
    number_spec(
        "Dead zone",
        "°",
        (0., 89., 0.5, 3.),
        "Turning less than this from where you started does nothing",
    )
}

pub fn pointer_speed_spec() -> NumberSpec {
    number_spec(
        "Speed",
        "px/°",
        (1., 200., 1., 25.),
        "How far the pointer moves for each degree you move your hand at a steady pace. Slow movement moves it less, for precision; fast movement more",
    )
}

pub fn head_range_across_spec() -> NumberSpec {
    number_spec(
        "Head range across",
        "°",
        (5., 180., 1., 40.),
        "How far you turn your head, left to right, to take the pointer from one side of the screen to the other",
    )
}

pub fn head_range_up_spec() -> NumberSpec {
    number_spec(
        "Head range up and down",
        "°",
        (5., 180., 1., 25.),
        "How far you look up and down to take the pointer from the top of the screen to the bottom",
    )
}

pub fn pointer_lookback_spec() -> NumberSpec {
    number_spec(
        "Click look-back",
        "ms",
        (0., 1500., 50., 400.),
        "When a pinch is detected, the pointer goes back to where it was this long before, so the click lands where you were pointing and not where the pinch nudged it. About the model's delay; 0 switches it off",
    )
}

/// A spec in volume points, put in the action's unit (`scaled`).
fn scaled(mut spec: NumberSpec, action: &str) -> NumberSpec {
    let info = action_info(action);
    let factor = info.scale / 100.;
    spec.unit = spec.unit.replace("pts", info.unit);
    spec.min *= factor;
    spec.max *= factor;
    spec.step *= factor;
    spec.default *= factor;
    spec
}

/// A device's one or two numbers, in the unit of what the recipe controls (`deviceSpecs`).
pub fn device_specs(kind: &str, action: &str) -> (NumberSpec, Option<NumberSpec>) {
    match kind {
        "horizontalFader" | "verticalFader" => (
            number_spec(
                "Travel",
                "°",
                (1., 180., 1., 45.),
                "How far to turn each way to reach the end of the slider",
            ),
            Some(scaled(
                number_spec(
                    "Range",
                    "pts",
                    (1., 100., 1., 50.),
                    "How much it changes from the middle to either end",
                ),
                action,
            )),
        ),
        "stepKnob" => (
            number_spec(
                "Degrees per step",
                "°",
                (1., 180., 1., 15.),
                "How far to turn for one step",
            ),
            Some(scaled(
                number_spec(
                    "Per step",
                    "pts",
                    (1., 100., 1., 5.),
                    "How much each step changes",
                ),
                action,
            )),
        ),
        _ => (
            scaled(
                number_spec(
                    "Sensitivity",
                    "pts/°",
                    (0.01, 5., 0.01, 1. / 3.),
                    "How much it changes per degree you turn",
                ),
                action,
            ),
            None,
        ),
    }
}

pub fn default_numbers(kind: &str, action: &str) -> (f64, f64) {
    let (a, b) = device_specs(kind, action);
    (a.default, b.map_or(0., |b| b.default))
}

/// The device as the backend stores it, from the numbers shown in the form (`buildDevice`).
pub fn build_device(kind: &str, (a, b): (f64, f64), action: &str) -> Value {
    let scale = action_info(action).scale;
    match kind {
        "horizontalFader" | "verticalFader" => {
            json!({ "kind": kind, "travelDegrees": a, "fractionPerTravel": b / scale })
        }
        "stepKnob" => json!({ "kind": kind, "degreesPerStep": a, "fractionPerStep": b / scale }),
        _ => json!({ "kind": "rotationKnob", "fractionPerDegree": a / scale }),
    }
}

/// The steps before the wrist rotation or pointer step (`leadingStages`).
pub fn leading_stages(recipe: &Value) -> Vec<Value> {
    list_at(recipe, "stages")
        .iter()
        .filter(|s| !matches!(str_at(s, "kind"), Some("drive" | "pointer")))
        .cloned()
        .collect()
}

/// The recipe's wrist rotation, or a fresh roll (`driveStage`).
pub fn drive_stage(recipe: &Value) -> Value {
    list_at(recipe, "stages")
        .iter()
        .find(|s| str_at(s, "kind") == Some("drive"))
        .cloned()
        .unwrap_or_else(|| {
            json!({ "kind": "drive", "axis": "roll", "deadZoneDegrees": dead_zone_spec().default, "invert": false })
        })
}

/// The recipe's pointer step, or a fresh one with the pinch labels (`pointerStage`).
pub fn pointer_stage(recipe: &Value) -> Value {
    list_at(recipe, "stages")
        .iter()
        .find(|s| str_at(s, "kind") == Some("pointer"))
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "kind": "pointer",
                "pixelsPerDegree": pointer_speed_spec().default,
                "pressLabel": "pinch_in",
                "holdLabel": "pinch_hold",
                "releaseLabel": "pinch_out",
                // Whole milliseconds, as the backend keeps them.
                "lookbackMs": pointer_lookback_spec().default as u32,
                "mode": "trackpad",
            })
        })
}

/// A blank recipe: look at the first location you added, then roll. Off until switched on (`blankRecipe`).
pub fn blank_recipe(locations: &[Value], kind: &str) -> Value {
    let first = locations
        .iter()
        .find(|l| bool_at(l, "builtin") != Some(true))
        .or_else(|| locations.first());
    let mut stages: Vec<Value> = Vec::new();
    if let Some(id) = first.and_then(|l| str_at(l, "id")) {
        stages.push(json!({ "kind": "headAt", "location": id }));
    }
    stages.push(
        json!({ "kind": "drive", "axis": "roll", "deadZoneDegrees": dead_zone_spec().default, "invert": false }),
    );
    json!({
        "id": "",
        "name": "",
        "enabled": false,
        "action": "volume",
        "stages": stages,
        "device": build_device(kind, default_numbers(kind, "volume"), "volume"),
    })
}

/// Pointer mode, ready to edit: a snap switches it on, the hand moves the pointer, pinches click (`snapPointerRecipe`).
pub fn snap_pointer_recipe(locations: &[Value]) -> Value {
    let mut recipe = blank_recipe(locations, "rotationKnob");
    recipe["name"] = json!("Snap for the mouse pointer");
    recipe["action"] = json!("pointer");
    recipe["stages"] = json!([
        { "kind": "model", "label": "snap_fingers", "hold": "oneShot" },
        pointer_stage(&json!({ "stages": [] })),
    ]);
    recipe
}

/// The original interaction, ready to edit: look at the top right, pinch to grab, roll (`pinchVolumeRecipe`).
pub fn pinch_volume_recipe(locations: &[Value]) -> Value {
    let target = locations
        .iter()
        .find(|l| str_at(l, "id") == Some("topRight"))
        .or_else(|| {
            locations
                .iter()
                .find(|l| bool_at(l, "builtin") != Some(true))
        })
        .and_then(|l| str_at(l, "id"))
        .unwrap_or("topRight");
    let mut recipe = blank_recipe(locations, "rotationKnob");
    recipe["name"] = json!("Pinch volume knob");
    recipe["stages"] = json!([
        { "kind": "headAt", "location": target },
        { "kind": "modelPair", "startLabel": "pinch_in", "endLabel": "pinch_out" },
        { "kind": "drive", "axis": "roll", "deadZoneDegrees": 1, "invert": false },
    ]);
    recipe
}

/// The same shape a model label has everywhere: a lowercase slug (`isValidLabel`).
pub fn is_valid_label(label: &str) -> bool {
    let mut chars = label.chars();
    label.chars().count() <= MAX_LABEL_CHARS
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// A step that is over in a moment: it presses a button, or switches a dial on and off (`isMomentaryStage`).
pub fn is_momentary_stage(stage: &Value) -> bool {
    match str_at(stage, "kind") {
        Some("hold") => str_at(stage, "hold") != Some("stemButton"),
        Some("model" | "camera") => str_at(stage, "hold") == Some("oneShot"),
        _ => false,
    }
}

/// Why this chain of steps cannot be saved, or `None`. The backend checks the same things (`chainProblem`).
pub fn chain_problem(
    leading: &[Value],
    locations: &[Value],
    trigger: bool,
    pointer: bool,
) -> Option<String> {
    let kind = |s: &Value| str_at(s, "kind").unwrap_or("").to_string();
    let pairs: Vec<&Value> = leading.iter().filter(|s| kind(s) == "modelPair").collect();
    if pointer && leading.is_empty() {
        return Some("Add a step that switches pointer mode on, such as a snap: without one your hand would move the pointer whenever the watch is connected.".into());
    }
    if pointer && !pairs.is_empty() {
        return Some("The pointer clicks with its own pinch labels, so it cannot have a grab/release pair. Remove it.".into());
    }
    if pairs.len() > 1 || (trigger && !pairs.is_empty()) {
        return Some("Use one grab/release pair with a continuous control.".into());
    }
    if pairs.iter().any(|p| {
        let (start, end) = (
            str_at(p, "startLabel").unwrap_or(""),
            str_at(p, "endLabel").unwrap_or(""),
        );
        !is_valid_label(start) || !is_valid_label(end) || start == end
    }) {
        return Some("Choose two different valid model labels for grab and release.".into());
    }
    if trigger && leading.is_empty() {
        return Some("Add at least one step: something has to start it.".into());
    }
    if leading
        .iter()
        .any(|s| kind(s) == "model" && !is_valid_label(str_at(s, "label").unwrap_or("")))
    {
        return Some("A model step needs a label: lowercase letters, digits and underscores, starting with a letter.".into());
    }
    if leading
        .iter()
        .any(|s| kind(s) == "camera" && str_at(s, "gesture").unwrap_or("").trim().is_empty())
    {
        return Some("A camera step needs a gesture from the Gesture library.".into());
    }
    if !pairs.is_empty() && leading.iter().any(is_momentary_stage) {
        return Some("A grab/release pair already says when the dial is on, so it cannot be combined with a shake, swipe, tap, roll, pitch, wiggle, hammer or one-shot step. Remove one of them.".into());
    }
    let limit = if trigger { MAX_STAGES } else { MAX_STAGES - 1 };
    if leading.len() > limit {
        return Some(format!(
            "A recipe can have at most {limit} steps{}.",
            if trigger {
                ""
            } else {
                " before the wrist rotation"
            }
        ));
    }
    for (index, stage) in leading.iter().enumerate() {
        if leading[..index].contains(stage) {
            return Some("The same step is used twice. Remove one of them.".into());
        }
        if kind(stage) == "headAt" {
            let location = str_at(stage, "location").unwrap_or("");
            if !locations.iter().any(|l| str_at(l, "id") == Some(location)) {
                return Some(
                    "A step looks at a location that no longer exists. Pick another.".into(),
                );
            }
        }
    }
    None
}

/// Why a pointer step's labels cannot be saved, or `None` (`pointerLabelsProblem`).
pub fn pointer_labels_problem(press: &str, hold: &str, release: &str) -> Option<String> {
    if ![press, hold, release].iter().all(|l| is_valid_label(l)) {
        return Some("Each click label needs lowercase letters, digits and underscores, starting with a letter.".into());
    }
    if press == release {
        return Some("The press and release labels must be different.".into());
    }
    None
}

const SHORTCUT_MODIFIERS: &[(&str, &str)] = &[
    ("cmd", "cmd"),
    ("command", "cmd"),
    ("meta", "cmd"),
    ("super", "cmd"),
    ("win", "cmd"),
    ("ctrl", "ctrl"),
    ("control", "ctrl"),
    ("alt", "alt"),
    ("option", "alt"),
    ("opt", "alt"),
    ("shift", "shift"),
];
const SHORTCUT_NAMED: &[&str] = &[
    "space",
    "enter",
    "tab",
    "escape",
    "backspace",
    "delete",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
];
const TYPING_KEYS: &[&str] = &["space", "enter", "tab", "backspace", "delete"];

fn is_single_key(part: &str) -> bool {
    part.len() == 1
        && part
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn is_function_key(part: &str) -> bool {
    part.strip_prefix('f')
        .and_then(|n| {
            (!n.starts_with('0') && n.chars().all(|c| c.is_ascii_digit()))
                .then(|| n.parse::<u32>().ok())
                .flatten()
        })
        .is_some_and(|n| (1..=12).contains(&n))
}

/// Why these keys cannot be a recipe's shortcut, or `None`. The backend checks the same (`shortcutProblem`).
pub fn shortcut_problem(keys: &str) -> Option<String> {
    if keys.trim().is_empty() {
        return Some("Type the shortcut, such as cmd+shift+4.".into());
    }
    if keys.chars().count() > MAX_KEYS_CHARS {
        return Some(format!(
            "Too long: the maximum is {MAX_KEYS_CHARS} characters."
        ));
    }
    let mut modifiers: Vec<&str> = Vec::new();
    let mut key: Option<String> = None;
    for part in keys.split('+').map(|p| p.trim().to_lowercase()) {
        if let Some((_, modifier)) = SHORTCUT_MODIFIERS.iter().find(|(n, _)| *n == part) {
            if modifiers.contains(modifier) {
                return Some(format!("“{part}” is there twice."));
            }
            modifiers.push(modifier);
            continue;
        }
        if key.is_some() {
            return Some("A shortcut has one key after its modifiers, as in cmd+shift+k.".into());
        }
        let named = match part.as_str() {
            "return" => "enter",
            "esc" => "escape",
            other => other,
        };
        if part.is_empty() {
            return Some("A shortcut needs a key, as in cmd+shift+k.".into());
        }
        if !is_single_key(&part) && !is_function_key(&part) && !SHORTCUT_NAMED.contains(&named) {
            return Some(format!(
                "“{part}” is not a key this app can press: use a letter, a digit, f1 to f12, or one of {}.",
                SHORTCUT_NAMED.join(", ")
            ));
        }
        key = Some(named.to_string());
    }
    let Some(key) = key else {
        return Some("A shortcut needs a key, as in cmd+shift+k.".into());
    };
    let types = is_single_key(&key) || TYPING_KEYS.contains(&key.as_str());
    if types && !["cmd", "ctrl", "alt"].iter().any(|m| modifiers.contains(m)) {
        return Some(
            "Add cmd, ctrl or alt: that key alone would type into whatever has the keyboard."
                .into(),
        );
    }
    None
}

/// The app names typed: separated by commas, blanks dropped (`parseApps`).
pub fn parse_apps(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .collect()
}

/// Why these apps cannot be saved, or `None` (`appsProblem`).
pub fn apps_problem(apps: &[String]) -> Option<String> {
    if apps.len() > MAX_APPS {
        return Some(format!("Name at most {MAX_APPS} apps."));
    }
    if apps.iter().any(|a| a.chars().count() > MAX_APP_NAME_CHARS) {
        return Some(format!(
            "An app's name can be at most {MAX_APP_NAME_CHARS} characters."
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    for app in apps {
        let key = app.to_lowercase();
        if seen.contains(&key) {
            return Some(format!("“{app}” is there twice."));
        }
        seen.push(key);
    }
    None
}

/// Why this name cannot be saved, or `None` (`nameProblem`).
pub fn name_problem(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some("Give the recipe a name.".into());
    }
    if trimmed.chars().count() > MAX_RECIPE_NAME_CHARS {
        return Some(format!(
            "Too long: the maximum is {MAX_RECIPE_NAME_CHARS} characters."
        ));
    }
    None
}

/// What can move the pointer: value, label, what it means (`POINTER_SOURCES`).
pub const POINTER_SOURCES: &[(&str, &str, &str)] = &[
    (
        "watch",
        "Hand",
        "Point your forearm left and right to move the pointer across, and raise or lower your hand to move it up and down; rolling the wrist does not move it. Which way is up depends on Settings → Watch orientation (which wrist, and which side the crown is on).",
    ),
    (
        "head",
        "Head",
        "Turn your head left and right to move the pointer across, and look up and down to move it up and down. It needs the headphones connected; the watch still switches pointer mode on and off and clicks with a pinch. Set how far you turn your head to cross the screen below, or calibrate it; if the pointer goes the wrong way, reverse that direction.",
    ),
];

/// The ways the hand can move the pointer (`POINTER_MODES`).
pub const POINTER_MODES: &[(&str, &str, &str)] = &[
    (
        "trackpad",
        "Trackpad",
        "Moves the pointer only with your palm facing down. Turn the palm to the side to lift, move your arm back or rest it, and turn it down again to carry on.",
    ),
    (
        "mouse",
        "Mouse",
        "Your hand always moves the pointer while pointer mode is on.",
    ),
];

/// The nine places a recipe's overlay can be shown, in reading order (`SCREEN_ANCHORS`).
pub const SCREEN_ANCHORS: &[(&str, &str)] = &[
    ("topLeft", "Top left"),
    ("top", "Top"),
    ("topRight", "Top right"),
    ("left", "Left"),
    ("center", "Center"),
    ("right", "Right"),
    ("bottomLeft", "Bottom left"),
    ("bottom", "Bottom"),
    ("bottomRight", "Bottom right"),
];

/// Whether this action shows a knob or slider on screen while it runs (`showsOverlay`).
pub fn shows_overlay(action: &str) -> bool {
    matches!(action, "volume" | "brightness")
}

/// The screen position a location's id names (`topLeft`, `bottom_right`, `leftEdge`, `center`), or `None` when it names
/// none, or both top and bottom (or left and right) (`anchorForLocation`).
pub fn anchor_for_location(id: &str) -> Option<&'static str> {
    // Split camelCase, then on anything that is not a letter.
    let mut spaced = String::new();
    let mut previous_lower = false;
    for c in id.chars() {
        if previous_lower && c.is_ascii_uppercase() {
            spaced.push(' ');
        }
        previous_lower = c.is_ascii_lowercase();
        spaced.push(c);
    }
    let spaced = spaced.to_lowercase();
    let words: Vec<&str> = spaced
        .split(|c: char| !c.is_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    let middle = has("center") || has("centre") || has("middle");
    if (has("top") && has("bottom")) || (has("left") && has("right")) {
        return None;
    }
    let row = if has("top") {
        Some(0)
    } else if has("bottom") {
        Some(2)
    } else {
        None
    };
    let column = if has("left") {
        Some(0)
    } else if has("right") {
        Some(2)
    } else {
        None
    };
    if row.is_none() && column.is_none() && !middle {
        return None;
    }
    Some(SCREEN_ANCHORS[row.unwrap_or(1) * 3 + column.unwrap_or(1)].0)
}

/// Where a recipe shows its overlay when it names no place: where it is looked at, else the top right.
pub fn looked_at_anchor(stages: &[Value]) -> &'static str {
    stages
        .iter()
        .filter(|s| str_at(s, "kind") == Some("headAt"))
        .find_map(|s| anchor_for_location(str_at(s, "location").unwrap_or("")))
        .unwrap_or("topRight")
}

pub fn anchor_label(anchor: &str) -> String {
    SCREEN_ANCHORS
        .iter()
        .find(|(v, _)| *v == anchor)
        .map_or_else(|| anchor.to_string(), |(_, l)| l.to_string())
}

/// The library gesture an edge id (`pinch__start`) names and which edge, or `None` for a gesture's own id.
pub fn parse_edge_id(id: &str) -> Option<(&str, &'static str)> {
    for (edge, suffix) in [("start", "__start"), ("end", "__end")] {
        if id.len() > suffix.len()
            && let Some(gesture) = id.strip_suffix(suffix)
        {
            return Some((gesture, edge));
        }
    }
    None
}

/// The start and end of each library gesture the camera runs, as gestures of their own (`edgeGestures`): id and name.
pub fn edge_gestures(definitions: &[Value], labels: &[Value]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for definition in definitions {
        if list_at(definition, "conditions").is_empty() {
            continue;
        }
        let id = str_at(definition, "id").unwrap_or("");
        let name = str_at(definition, "name").unwrap_or("");
        let label = str_at(definition, "labelId");
        let phase = |edge: &str| {
            label.and_then(|label| {
                labels
                    .iter()
                    .filter(|l| {
                        str_at(l, "parent") == Some(label)
                            && crate::data::at(l, "archivedAt").is_null()
                            && str_at(l, "phase") == Some(edge)
                    })
                    .filter_map(|l| str_at(l, "id"))
                    .next_back()
            })
        };
        for (edge, word, bare) in [("start", "in", "starts"), ("end", "out", "ends")] {
            let suffix = if edge == "start" { "__start" } else { "__end" };
            out.push((
                format!("{id}{suffix}"),
                match phase(edge) {
                    Some(label_id) => format!("{name} {word} ({label_id})"),
                    None => format!("{name} {bare}"),
                },
            ));
        }
    }
    out
}

/// A held gesture of the label catalogue, for a grab / release step: its id, name and start and end labels.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldGesture {
    pub id: String,
    pub name: String,
    pub start: String,
    pub end: String,
}

/// The catalogue's gestures that have a start and an end phase (`gestureGroups(...).filter(isHeld)`).
pub fn held_gestures(labels: &[Value]) -> Vec<HeldGesture> {
    let live = |l: &Value| crate::data::at(l, "archivedAt").is_null();
    labels
        .iter()
        .filter(|l| {
            live(l)
                && str_at(l, "role") == Some("positiveGesture")
                && bool_at(l, "standard") != Some(true)
                && str_at(l, "parent").is_none()
        })
        .filter_map(|gesture| {
            let id = str_at(gesture, "id")?;
            let phase = |p: &str| {
                labels
                    .iter()
                    .filter(|l| {
                        live(l) && str_at(l, "parent") == Some(id) && str_at(l, "phase") == Some(p)
                    })
                    .filter_map(|l| str_at(l, "id"))
                    .next_back()
                    .map(str::to_string)
            };
            Some(HeldGesture {
                id: id.to_string(),
                name: str_at(gesture, "displayName").unwrap_or(id).to_string(),
                start: phase("start")?,
                end: phase("end")?,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Measuring the wrist's and the head's comfortable range (`wristRange.ts`, `headRange.ts`).

/// A range narrower than this is a slip, not a range.
pub const MIN_WRIST_RANGE_DEGREES: f64 = 10.;
pub const MIN_HEAD_RANGE_DEGREES: f64 = 5.;
pub const MAX_HEAD_RANGE_DEGREES: f64 = 180.;

fn wrap(degrees: f64) -> f64 {
    (((degrees + 540.) % 360.) + 360.) % 360. - 180.
}

/// Rotation about `axis` of the watch from `start` to `current`, in degrees in (-180, 180] (`twistDegrees`), the same
/// reading as the recipe runner's.
pub fn twist_degrees(start: [f64; 4], current: [f64; 4], axis: &str) -> f64 {
    let [sw, si, sj, sk] = start;
    let [cw, ci, cj, ck] = current;
    let w = sw * cw + si * ci + sj * cj + sk * ck;
    let i = sw * ci - si * cw - sj * ck + sk * cj;
    let j = sw * cj + si * ck - sj * cw - sk * ci;
    let k = sw * ck - si * cj + sj * ci - sk * cw;
    let component = match axis {
        "roll" => i,
        "pitch" => j,
        _ => k,
    };
    wrap(2. * component.atan2(w).to_degrees())
}

/// Where the turn is now and the furthest it went each way, in degrees from where measuring began.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sweep {
    pub now: f64,
    pub min: f64,
    pub max: f64,
}

impl Sweep {
    fn moved_to(self, now: f64) -> Self {
        Self {
            now,
            min: self.min.min(now),
            max: self.max.max(now),
        }
    }

    /// From one end to the other (`spanOf`).
    pub fn span(&self) -> f64 {
        self.max - self.min
    }
}

/// Follows the wrist about one axis from the first sample (`WristRangeMeter`).
pub struct WristRangeMeter {
    axis: String,
    start: Option<[f64; 4]>,
    last_twist: f64,
    pub range: Sweep,
}

impl WristRangeMeter {
    pub fn new(axis: &str) -> Self {
        Self {
            axis: axis.to_string(),
            start: None,
            last_twist: 0.,
            range: Sweep::default(),
        }
    }

    pub fn observe(&mut self, q: [f64; 4]) -> Sweep {
        if !q.iter().all(|v| v.is_finite()) || q.iter().map(|v| v * v).sum::<f64>().sqrt() < 1e-9 {
            return self.range;
        }
        let Some(start) = self.start else {
            self.start = Some(q);
            return self.range;
        };
        let twist = twist_degrees(start, q, &self.axis);
        let now = self.range.now + wrap(twist - self.last_twist);
        self.last_twist = twist;
        self.range = self.range.moved_to(now);
        self.range
    }
}

/// The device's numbers for which turning across `span` degrees covers the whole range (`calibratedNumbers`).
pub fn calibrated_numbers(kind: &str, span: f64, scale: f64, current: (f64, f64)) -> (f64, f64) {
    let round = |v: f64, places: i32| {
        let f = 10f64.powi(places);
        (v * f).round() / f
    };
    match kind {
        "horizontalFader" | "verticalFader" => (round(span.min(180.), 1), scale),
        "stepKnob" => {
            let steps = (scale / current.1).round().max(1.);
            (round((span / steps).clamp(1., 180.), 1), current.1)
        }
        _ => (round(scale / span, 4), current.1),
    }
}

/// How far a turn takes the value from one end to the other, read back from the numbers (`spanForNumbers`).
pub fn span_for_numbers(kind: &str, (a, b): (f64, f64), scale: f64) -> Option<f64> {
    match kind {
        "horizontalFader" | "verticalFader" | "stepKnob" => (b > 0.).then(|| a * scale / b),
        _ => (a > 0.).then(|| scale / a),
    }
}

/// Follows the head's yaw and pitch from the first sample, carrying the yaw across the ±180° seam (`HeadRangeMeter`).
#[derive(Default)]
pub struct HeadRangeMeter {
    first: Option<(f64, f64)>,
    last_yaw: f64,
    yaw_total: f64,
    pub yaw: Sweep,
    pub pitch: Sweep,
}

impl HeadRangeMeter {
    pub fn observe(&mut self, yaw: f64, pitch: f64) {
        if !yaw.is_finite() || !pitch.is_finite() {
            return;
        }
        let Some((_, first_pitch)) = self.first else {
            self.first = Some((yaw, pitch));
            self.last_yaw = yaw;
            return;
        };
        self.yaw_total += wrap(yaw - self.last_yaw);
        self.last_yaw = yaw;
        self.yaw = self.yaw.moved_to(self.yaw_total);
        self.pitch = self.pitch.moved_to(pitch - first_pitch);
    }

    /// The range measured across and up and down, each at most what a recipe takes (`headRangeOf`).
    pub fn range(&self) -> (f64, f64) {
        (
            self.yaw.span().min(MAX_HEAD_RANGE_DEGREES),
            self.pitch.span().min(MAX_HEAD_RANGE_DEGREES),
        )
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

    fn locations() -> Vec<Value> {
        vec![
            json!({ "id": "center", "name": "Screen center", "calibrated": true, "builtin": true }),
            json!({ "id": "topRight", "name": "Top right", "calibrated": true, "builtin": false }),
            json!({ "id": "leftEdge", "name": "Left edge", "calibrated": false, "builtin": false }),
        ]
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn devices_convert_between_stored_fractions_and_volume_points() {
        assert_eq!(
            build_device("rotationKnob", (0.5, 0.), "volume"),
            json!({ "kind": "rotationKnob", "fractionPerDegree": 0.005 })
        );
        assert_eq!(
            build_device("horizontalFader", (40., 50.), "volume"),
            json!({ "kind": "horizontalFader", "travelDegrees": 40.0, "fractionPerTravel": 0.5 })
        );
        assert_eq!(
            build_device("stepKnob", (15., 5.), "volume"),
            json!({ "kind": "stepKnob", "degreesPerStep": 15.0, "fractionPerStep": 0.05 })
        );
        for kind in [
            "rotationKnob",
            "horizontalFader",
            "verticalFader",
            "stepKnob",
        ] {
            let numbers = default_numbers(kind, "volume");
            let back = device_numbers(&build_device(kind, numbers, "volume"), "volume");
            assert!(close(back.0, numbers.0), "{kind}");
            if kind != "rotationKnob" {
                assert!(close(back.1, numbers.1), "{kind}");
            }
        }
    }

    #[test]
    fn device_numbers_are_shown_in_the_unit_of_what_is_controlled() {
        assert_eq!(device_specs("rotationKnob", "volume").0.unit, "pts/°");
        assert_eq!(device_specs("rotationKnob", "brightness").0.unit, "%/°");
        let scroll = device_specs("rotationKnob", "scroll").0;
        assert_eq!(scroll.unit, "px/°");
        assert!(close(scroll.default, 10. / 3.));
        let step = device_specs("stepKnob", "scroll").1.unwrap();
        assert_eq!(
            (step.unit.as_str(), step.default, step.max),
            ("px", 50., 1000.)
        );
        assert_eq!(
            build_device(
                "stepKnob",
                default_numbers("stepKnob", "brightness"),
                "brightness"
            ),
            build_device("stepKnob", default_numbers("stepKnob", "volume"), "volume")
        );
        assert_eq!(
            build_device("rotationKnob", (5., 0.), "scroll"),
            json!({ "kind": "rotationKnob", "fractionPerDegree": 0.005 })
        );
        assert!(close(
            device_numbers(
                &json!({ "kind": "rotationKnob", "fractionPerDegree": 0.005 }),
                "scroll"
            )
            .0,
            5.
        ));
        assert_eq!(action_info("brightness").label, "Brightness");
    }

    #[test]
    fn a_new_recipe_starts_off_looking_at_the_first_location_added() {
        let recipe = blank_recipe(&locations(), "rotationKnob");
        assert_eq!(recipe["id"], "");
        assert_eq!(recipe["enabled"], false);
        assert_eq!(recipe["action"], "volume");
        assert_eq!(
            leading_stages(&recipe),
            [json!({ "kind": "headAt", "location": "topRight" })]
        );
        let drive = drive_stage(&recipe);
        assert_eq!(
            (
                drive["axis"].as_str(),
                drive["deadZoneDegrees"].as_f64(),
                drive["invert"].as_bool()
            ),
            (Some("roll"), Some(3.), Some(false))
        );
        let calibration = json!({ "targets": locations() });
        let names = location_namer(&calibration);
        let pinch = pinch_volume_recipe(&locations());
        assert_eq!(
            describe_recipe(&pinch, &names, &|g| g.to_string()),
            "Look at Top right → pinch_in to grab, pinch_out to release → Roll wrist → rotation knob → Volume"
        );
    }

    #[test]
    fn a_chain_refuses_a_repeated_step_an_unknown_location_and_too_many_steps() {
        let l = locations();
        let model = json!({ "kind": "model", "label": "pinch", "hold": "held" });
        assert_eq!(
            chain_problem(std::slice::from_ref(&model), &l, false, false),
            None
        );
        assert!(
            chain_problem(&[model.clone(), model.clone()], &l, false, false)
                .unwrap()
                .contains("twice")
        );
        assert!(
            chain_problem(
                &[json!({ "kind": "headAt", "location": "gone" })],
                &l,
                false,
                false
            )
            .unwrap()
            .contains("no longer exists")
        );
        let mut many = vec![
            json!({ "kind": "headAt", "location": "topRight" }),
            json!({ "kind": "headAt", "location": "leftEdge" }),
            model,
            json!({ "kind": "hold", "hold": "stemButton" }),
            json!({ "kind": "headAt", "location": "center" }),
        ];
        assert_eq!(chain_problem(&many, &l, false, false), None);
        many.push(json!({ "kind": "headAt", "location": "other" }));
        assert!(
            chain_problem(&many, &l, false, false)
                .unwrap()
                .contains("at most 5")
        );
    }

    #[test]
    fn media_actions_are_buttons_that_need_a_step() {
        let l = locations();
        assert!(is_trigger("playPause") && is_trigger("mute") && !is_trigger("scroll"));
        assert!(
            chain_problem(&[], &l, true, false)
                .unwrap()
                .contains("at least one step")
        );
        assert_eq!(chain_problem(&[], &l, false, false), None);
        let shake = json!({ "kind": "hold", "hold": "shake" });
        assert_eq!(
            chain_problem(std::slice::from_ref(&shake), &l, true, false),
            None
        );
        assert_eq!(
            chain_problem(std::slice::from_ref(&shake), &l, false, false),
            None
        );
        let pair =
            json!({ "kind": "modelPair", "startLabel": "pinch_in", "endLabel": "pinch_out" });
        assert!(
            chain_problem(&[shake, pair.clone()], &l, false, false)
                .unwrap()
                .contains("already says when the dial is on")
        );
        assert!(
            chain_problem(std::slice::from_ref(&pair), &l, true, false)
                .unwrap()
                .contains("one grab/release pair")
        );
        let same = json!({ "kind": "modelPair", "startLabel": "pinch", "endLabel": "pinch" });
        assert!(
            chain_problem(&[same], &l, false, false)
                .unwrap()
                .contains("two different")
        );
    }

    #[test]
    fn model_and_camera_steps_need_a_label_or_a_gesture() {
        for good in ["snap", "snap_fingers", "a1"] {
            assert!(is_valid_label(good), "{good}");
        }
        for bad in ["", "Snap", "1a", "a-b", "a b", &"a".repeat(49)] {
            assert!(!is_valid_label(bad), "{bad}");
        }
        assert!(is_momentary_stage(
            &json!({ "kind": "model", "label": "snap", "hold": "oneShot" })
        ));
        assert!(!is_momentary_stage(
            &json!({ "kind": "model", "label": "snap", "hold": "held" })
        ));
        assert!(is_momentary_stage(
            &json!({ "kind": "hold", "hold": "shake" })
        ));
        assert!(!is_momentary_stage(
            &json!({ "kind": "hold", "hold": "stemButton" })
        ));
        assert_eq!(
            chain_problem(
                &[json!({ "kind": "model", "label": "snap", "hold": "oneShot" })],
                &[],
                false,
                false
            ),
            None
        );
        assert!(
            chain_problem(
                &[json!({ "kind": "model", "label": "Bad Label", "hold": "held" })],
                &[],
                true,
                false
            )
            .unwrap()
            .contains("needs a label")
        );
        assert!(
            chain_problem(
                &[json!({ "kind": "camera", "gesture": " ", "hold": "held" })],
                &[],
                true,
                false
            )
            .unwrap()
            .contains("needs a gesture from the Gesture library")
        );
        assert_eq!(
            chain_problem(
                &[json!({ "kind": "camera", "gesture": "g", "hold": "oneShot" })],
                &[],
                true,
                false
            ),
            None
        );
        assert_eq!(parse_edge_id("pinch__start"), Some(("pinch", "start")));
        assert_eq!(parse_edge_id("pinch__end"), Some(("pinch", "end")));
        assert_eq!(parse_edge_id("__end"), None);
        assert_eq!(parse_edge_id("pinch"), None);
    }

    #[test]
    fn pointer_recipes_start_from_a_snap_and_need_valid_different_click_labels() {
        let recipe = snap_pointer_recipe(&[
            json!({ "id": "center", "name": "Screen center", "builtin": true }),
        ]);
        assert_eq!(recipe["action"], "pointer");
        assert_eq!(
            recipe["stages"],
            json!([
                { "kind": "model", "label": "snap_fingers", "hold": "oneShot" },
                { "kind": "pointer", "pixelsPerDegree": 25.0, "pressLabel": "pinch_in", "holdLabel": "pinch_hold", "releaseLabel": "pinch_out", "lookbackMs": 400, "mode": "trackpad" },
            ])
        );
        assert_eq!(
            describe_recipe(&recipe, &|id| id.to_string(), &|g| g.to_string()),
            "Model “snap_fingers” (once) → Hand moves the pointer (pinch_in then pinch_out clicks, pinch_hold drags) → Mouse pointer"
        );
        assert!(
            chain_problem(&[], &[], false, true)
                .unwrap()
                .contains("switches pointer mode on")
        );
        assert!(chain_problem(&[json!({ "kind": "modelPair", "startLabel": "pinch_in", "endLabel": "pinch_out" })], &[], false, true).unwrap().contains("grab/release"));
        assert_eq!(
            pointer_labels_problem("pinch_in", "pinch_hold", "pinch_out"),
            None
        );
        assert!(
            pointer_labels_problem("pinch", "pinch_hold", "pinch")
                .unwrap()
                .contains("different")
        );
        assert!(
            pointer_labels_problem("Pinch In", "pinch_hold", "pinch_out")
                .unwrap()
                .contains("lowercase")
        );
    }

    #[test]
    fn names_shortcuts_and_apps_are_checked_as_the_backend_does() {
        assert_eq!(
            name_problem("  ").as_deref(),
            Some("Give the recipe a name.")
        );
        assert!(name_problem(&"x".repeat(41)).unwrap().contains("Too long"));
        assert_eq!(name_problem("Pinch volume"), None);
        for good in [
            "cmd+shift+4",
            "Shift + Command + K",
            "option+ctrl+Left",
            "f5",
            "esc",
            "ctrl+return",
            "win+d",
        ] {
            assert_eq!(shortcut_problem(good), None, "{good}");
        }
        let says = |keys: &str, words: &str| {
            assert!(shortcut_problem(keys).unwrap().contains(words), "{keys}")
        };
        says("", "Type the shortcut");
        says("k", "Add cmd, ctrl or alt");
        says("shift+k", "Add cmd, ctrl or alt");
        says("cmd+", "needs a key");
        says("cmd+shift", "needs a key");
        says("cmd+k+j", "one key");
        says("cmd+cmd+k", "twice");
        says("cmd+f13", "not a key");
        assert_eq!(parse_apps(" Safari, , Spotify ,"), ["Safari", "Spotify"]);
        assert!(parse_apps("").is_empty());
        assert_eq!(apps_problem(&["Safari".into(), "Spotify".into()]), None);
        assert!(
            apps_problem(&["Safari".into(), "safari".into()])
                .unwrap()
                .contains("twice")
        );
        let nine: Vec<String> = (0..9).map(|i| format!("App {i}")).collect();
        assert!(apps_problem(&nine).unwrap().contains("at most 8"));
    }

    #[test]
    fn numbers_are_shown_trimmed_and_read_without_repair() {
        assert_eq!(format_number(1. / 3.), "0.3333");
        assert_eq!(format_number(25.), "25");
        assert_eq!(format_number(-0.00001), "0");
        assert_eq!(format_number(f64::NAN), "");
        let spec = dead_zone_spec();
        assert_eq!(parse_number(" 2.5 ", &spec), Ok(2.5));
        assert_eq!(parse_number("", &spec), Err("Enter a value.".into()));
        assert_eq!(
            parse_number("0x10", &spec),
            Err("Enter a number, for example 30.".into())
        );
        assert_eq!(parse_number("1e1", &spec), Ok(10.));
        assert_eq!(parse_number(".5", &spec), Ok(0.5));
        assert_eq!(
            parse_number("90", &spec),
            Err("Too high: the maximum is 89 °.".into())
        );
        assert_eq!(
            parse_number("-1", &spec),
            Err("Too low: the minimum is 0 °.".into())
        );
        assert_eq!(range_hint(&spec), "Allowed: 0–89 °");
    }

    #[test]
    fn the_overlay_goes_where_the_first_location_names() {
        assert_eq!(anchor_for_location("topLeft"), Some("topLeft"));
        assert_eq!(anchor_for_location("bottom_right"), Some("bottomRight"));
        assert_eq!(anchor_for_location("leftEdge"), Some("left"));
        assert_eq!(anchor_for_location("center"), Some("center"));
        assert_eq!(anchor_for_location("rightSide2"), Some("right"));
        assert_eq!(anchor_for_location("screenCentre"), Some("center"));
        assert_eq!(anchor_for_location("topBottom"), None);
        assert_eq!(anchor_for_location("desk"), None);
        assert_eq!(
            looked_at_anchor(&[
                json!({ "kind": "headAt", "location": "desk" }),
                json!({ "kind": "headAt", "location": "bottomLeft" })
            ]),
            "bottomLeft"
        );
        assert_eq!(looked_at_anchor(&[]), "topRight");
        assert_eq!(anchor_label("bottomLeft"), "Bottom left");
        assert!(shows_overlay("volume") && shows_overlay("brightness") && !shows_overlay("scroll"));
    }

    #[test]
    fn library_and_catalogue_gestures_are_offered_for_steps() {
        let labels = vec![
            json!({ "id": "pinch", "displayName": "Pinch", "role": "positiveGesture", "archivedAt": null }),
            json!({ "id": "pinch_in", "parent": "pinch", "phase": "start", "archivedAt": null }),
            json!({ "id": "pinch_out", "parent": "pinch", "phase": "end", "archivedAt": null }),
            json!({ "id": "snap", "displayName": "Snap", "role": "positiveGesture", "archivedAt": null }),
        ];
        assert_eq!(
            held_gestures(&labels),
            [HeldGesture {
                id: "pinch".into(),
                name: "Pinch".into(),
                start: "pinch_in".into(),
                end: "pinch_out".into()
            }]
        );
        let definitions = vec![
            json!({ "id": "g1", "name": "PINCH", "labelId": "pinch", "conditions": [{}] }),
            json!({ "id": "g2", "name": "WAVE", "labelId": null, "conditions": [{}] }),
            json!({ "id": "g3", "name": "EMPTY", "conditions": [] }),
        ];
        assert_eq!(
            edge_gestures(&definitions, &labels),
            [
                ("g1__start".to_string(), "PINCH in (pinch_in)".to_string()),
                ("g1__end".into(), "PINCH out (pinch_out)".into()),
                ("g2__start".into(), "WAVE starts".into()),
                ("g2__end".into(), "WAVE ends".into()),
            ]
        );
    }

    #[test]
    fn the_wrist_range_follows_the_turn_and_sets_the_device() {
        // A quarter turn about the roll axis and back past the start.
        let about_roll = |deg: f64| {
            let half = deg.to_radians() / 2.;
            [half.cos(), half.sin(), 0., 0.]
        };
        let mut meter = WristRangeMeter::new("roll");
        for deg in [0., 30., 60., 90., 45., 0., -30.] {
            meter.observe(about_roll(deg));
        }
        assert!((meter.range.max - 90.).abs() < 1e-6 && (meter.range.min + 30.).abs() < 1e-6);
        assert!((meter.range.span() - 120.).abs() < 1e-6);
        // Past 180° the meter keeps counting the short way round.
        let mut far = WristRangeMeter::new("yaw");
        for deg in [0., 90., 170., 250.] {
            let half = f64::to_radians(deg) / 2.;
            far.observe([half.cos(), 0., 0., half.sin()]);
        }
        assert!((far.range.now - 250.).abs() < 1e-6);
        // As in the React test: from the first sample the wrist went 50 one way and 180 the other, through the seam.
        assert!((twist_degrees(about_roll(0.), about_roll(30.), "roll") - 30.).abs() < 1e-9);
        assert!(twist_degrees(about_roll(0.), about_roll(30.), "yaw").abs() < 1e-9);
        let mut seam = WristRangeMeter::new("roll");
        for at in [10., 0., -40., -20., 60., 120., 170., -170., 20.] {
            seam.observe(about_roll(at + 10.));
        }
        assert!((seam.range.min + 50.).abs() < 1e-6 && (seam.range.max - 180.).abs() < 1e-6);
        assert!((calibrated_numbers("rotationKnob", 80., 100., (0.33, 0.)).0 - 1.25).abs() < 1e-9);
        assert_eq!(
            calibrated_numbers("verticalFader", 60., 100., (45., 50.)),
            (60., 100.)
        );
        for kind in [
            "rotationKnob",
            "verticalFader",
            "horizontalFader",
            "stepKnob",
        ] {
            let numbers = calibrated_numbers(kind, 90., 100., (15., 5.));
            assert!(
                (span_for_numbers(kind, numbers, 100.).unwrap() - 90.).abs() < 0.5,
                "{kind}"
            );
        }
        assert_eq!(
            calibrated_numbers("rotationKnob", 120., 100., (0.3333, 0.)),
            (0.8333, 0.)
        );
        assert_eq!(
            calibrated_numbers("horizontalFader", 200., 100., (45., 50.)),
            (180., 100.)
        );
        assert_eq!(
            calibrated_numbers("stepKnob", 100., 100., (15., 5.)),
            (5., 5.)
        );
        assert_eq!(
            span_for_numbers("rotationKnob", (0.5, 0.), 100.),
            Some(200.)
        );
        assert_eq!(span_for_numbers("stepKnob", (15., 5.), 100.), Some(300.));
        assert_eq!(span_for_numbers("verticalFader", (45., 0.), 100.), None);
    }

    #[test]
    fn the_head_range_carries_the_yaw_across_the_seam() {
        let mut meter = HeadRangeMeter::default();
        meter.observe(170., 0.);
        meter.observe(-170., 10.);
        meter.observe(150., -5.);
        assert!((meter.yaw.max - 20.).abs() < 1e-9 && (meter.yaw.min + 20.).abs() < 1e-9);
        assert_eq!(meter.range(), (40., 15.));
    }
}
