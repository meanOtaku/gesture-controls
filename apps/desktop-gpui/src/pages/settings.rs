//! Settings (`Settings.tsx`): the watch, gestures and headphones groups with typed values that apply together and
//! switches that apply at once; the folded rates and limits; display; and macOS permissions.

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, ParentElement, SharedString, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, event, f64_at, list_at, polled, str_at};
use crate::input::{InputEvent, TextInput};
use crate::shell::{Confirm, Shell, ToastKind};
use crate::theme::{NERV, font};
use crate::ui::{self, Badge, Modules, Variant, on};

/// One numeric setting: its key, label, unit, range, whether whole, default and what it does (`SETTINGS_FIELDS`).
pub struct Spec {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub min: f64,
    pub max: f64,
    pub integer: bool,
    pub default: f64,
    pub description: &'static str,
}

#[allow(clippy::too_many_arguments)]
const fn spec(
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    min: f64,
    max: f64,
    integer: bool,
    default: f64,
    description: &'static str,
) -> Spec {
    Spec {
        key,
        label,
        unit,
        min,
        max,
        integer,
        default,
        description,
    }
}

pub const FIELDS: &[Spec] = &[
    spec(
        "headphonesRateHz",
        "Headphone sample rate",
        "Hz",
        1.,
        200.,
        true,
        60.,
        "How many headphone samples per second are shown and recorded",
    ),
    spec(
        "recordingRateHz",
        "Recording rate",
        "Hz",
        1.,
        200.,
        true,
        30.,
        "Samples per second saved per channel",
    ),
    spec(
        "graphRefreshRateHz",
        "Graph refresh rate",
        "Hz",
        1.,
        60.,
        true,
        15.,
        "How often the live charts redraw; does not change what is saved",
    ),
    spec(
        "watchOrientationRateHz",
        "Orientation",
        "Hz",
        1.,
        100.,
        true,
        100.,
        "Watch rotation sensor rate; higher is smoother but costs battery",
    ),
    spec(
        "watchAccelerationRateHz",
        "Acceleration",
        "Hz",
        1.,
        100.,
        true,
        100.,
        "Watch acceleration sensor rate",
    ),
    spec(
        "watchGyroscopeRateHz",
        "Gyroscope",
        "Hz",
        1.,
        100.,
        true,
        100.,
        "Watch gyroscope sensor rate",
    ),
    spec(
        "watchPpgFlushRateHz",
        "Raw PPG flush",
        "Hz",
        0.1,
        10.,
        false,
        10.,
        "How often the watch hands over buffered PPG; higher uses more battery",
    ),
    spec(
        "watchHeartRateAcceptanceRateHz",
        "Heart rate",
        "Hz",
        0.1,
        200.,
        false,
        200.,
        "Most heart-rate samples per second the desktop accepts",
    ),
    spec(
        "watchSkinTemperatureAcceptanceRateHz",
        "Skin temperature",
        "Hz",
        0.1,
        200.,
        false,
        200.,
        "Most temperature samples per second the desktop accepts",
    ),
    spec(
        "watchEdaAcceptanceRateHz",
        "EDA",
        "Hz",
        0.1,
        200.,
        false,
        200.,
        "Most skin-conductance samples per second the desktop accepts",
    ),
    spec(
        "shakePeakThreshold",
        "Shake strength",
        "m/s²",
        2.,
        30.,
        false,
        6.,
        "How hard each stroke must be. Lower catches gentler shakes (and more accidents)",
    ),
    spec(
        "shakeStrokes",
        "Shake strokes",
        "",
        3.,
        10.,
        true,
        4.,
        "How many quick strokes back and forth make a shake. Fewer is more sensitive",
    ),
    spec(
        "wigglePeakRate",
        "Wiggle speed",
        "°/s",
        100.,
        800.,
        false,
        250.,
        "How fast the wrist must be turning at the top of each twist. Lower catches gentler wiggles (and more ordinary turning)",
    ),
    spec(
        "hammerPeakThreshold",
        "Hammer strength",
        "m/s²",
        10.,
        60.,
        false,
        25.,
        "How hard the jolt of the blow must be. Lower catches softer blows (and more of putting things down)",
    ),
    spec(
        "swipePeakThreshold",
        "Swipe strength",
        "m/s²",
        3.,
        30.,
        false,
        8.,
        "How hard the push of a swipe must be. Lower catches gentler swipes (and more accidents)",
    ),
    spec(
        "tapPeakThreshold",
        "Tap strength",
        "m/s²",
        4.,
        40.,
        false,
        12.,
        "How hard a knock on the watch must be. Lower catches lighter taps (and more accidental bumps)",
    ),
    spec(
        "rollAngleDegrees",
        "Roll angle",
        "°",
        30.,
        180.,
        true,
        60.,
        "How far the wrist must twist, quickly, to count as a roll. Smaller catches smaller twists (and more accidents)",
    ),
    spec(
        "pitchAngleDegrees",
        "Pitch angle",
        "°",
        20.,
        120.,
        true,
        40.,
        "How far the hand must tilt at the wrist, quickly, to count as a pitch. Smaller catches smaller nods (and more accidents)",
    ),
    spec(
        "wristMaxAngularVelocityDegreesPerSecond",
        "Max angular velocity",
        "°/s",
        1.,
        2000.,
        true,
        360.,
        "A turn faster than this is treated as a glitch and ignored",
    ),
    spec(
        "wristMaxVolumePointsPerSecond",
        "Max volume rate",
        "pts/s",
        1.,
        100.,
        true,
        30.,
        "The fastest the volume is allowed to change",
    ),
];

fn field(key: &str) -> usize {
    FIELDS.iter().position(|f| f.key == key).unwrap_or(0)
}

const SENSITIVITY: &[&str] = &[
    "shakePeakThreshold",
    "shakeStrokes",
    "wigglePeakRate",
    "hammerPeakThreshold",
    "swipePeakThreshold",
    "tapPeakThreshold",
    "rollAngleDegrees",
    "pitchAngleDegrees",
];

const BUILT_IN_GESTURES: &[(&str, &str, &str)] = &[
    (
        "shake",
        "Shake",
        "A quick back-and-forth of the wrist: any direction, up and down, side to side, or along the forearm",
    ),
    (
        "wiggle",
        "Wiggle",
        "A quick twist of the wrist back and forth, like rattling a door knob",
    ),
    (
        "hammer",
        "Hammer",
        "The fist brought down on the other palm, or a clap",
    ),
    (
        "swipe",
        "Swipe",
        "One quick push of the hand: left, right, up or down",
    ),
    ("tap", "Tap", "A knock on the watch, single or double"),
    (
        "roll",
        "Roll",
        "A quick twist of the wrist about the forearm",
    ),
    (
        "pitch",
        "Pitch",
        "A quick nod of the hand up or down at the wrist",
    ),
];

const READINESS_MOTION: &[(&str, &str, &str)] = &[
    (
        "anyFastTurn",
        "Any fast turn",
        "Warns after any fast turn of the wrist, a finger snap included.",
    ),
    (
        "ignoreShortJolts",
        "Ignore snaps and taps",
        "Warns only when the wrist turns fast for longer than 0.4 s. A snap or a tap is shorter, and a pinch right after one is caught as well as with no snap.",
    ),
    (
        "off",
        "Never",
        "Never warns about motion; the light only shows whether the watch's signal can be read.",
    ),
];

const GROUPS: &[(&str, &str, &str)] = &[
    (
        "watch",
        "Watch",
        "How the watch connects, how it is worn, and which sensors stream.",
    ),
    (
        "gestures",
        "Gestures",
        "Which built-in wrist gestures are recognised, and how strong each has to be.",
    ),
    (
        "headphones",
        "Headphones",
        "Head tracking from the headphones.",
    ),
    (
        "appearance",
        "Display",
        "How the app looks. Applies at once.",
    ),
    (
        "permissions",
        "Permissions",
        "What macOS lets the app do: clicks and keys, the watch, the headphones and the camera.",
    ),
];

const PERMISSIONS: &[(&str, &str, &str)] = &[
    (
        "accessibility",
        "Accessibility",
        "Clicks, key presses and scrolling: the mouse pointer, the app's own pointer, and recipes that press keys.",
    ),
    ("bluetooth", "Bluetooth", "Connecting to the watch."),
    (
        "motion",
        "Motion",
        "Where the headphones face: head locations and the head pointer.",
    ),
    (
        "camera",
        "Camera",
        "Finding your hand for camera gestures and labelling recordings.",
    ),
];

pub struct State {
    pub inputs: Vec<Entity<TextInput>>,
    pub advanced_open: bool,
    pub errors: Vec<Option<String>>,
    pub transport_error: Option<String>,
    pub permission_error: Option<String>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let inputs: Vec<Entity<TextInput>> = FIELDS
            .iter()
            .map(|f| Shell::new_input(&format_value(f.default), "", cx))
            .collect();
        for input in &inputs {
            cx.subscribe(input, |shell, _, event, cx| match event {
                InputEvent::Submitted => apply(shell, cx),
                InputEvent::Changed => cx.notify(),
            })
            .detach();
            let handle = input.focus_handle(cx);
            cx.on_blur(&handle, window, |shell, _, cx| validate(shell, cx))
                .detach();
        }
        Self {
            errors: vec![None; FIELDS.len()],
            inputs,
            advanced_open: false,
            transport_error: None,
            permission_error: None,
        }
    }
}

fn format_value(v: f64) -> String {
    if v.fract() == 0. {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

fn parse(spec: &Spec, text: &str) -> Result<f64, String> {
    let value: f64 = text
        .trim()
        .parse()
        .map_err(|_| "Enter a number.".to_string())?;
    if spec.integer && value.fract() != 0. {
        return Err("Enter a whole number.".into());
    }
    if value < spec.min || value > spec.max {
        return Err(format!(
            "Between {} and {}{}.",
            format_value(spec.min),
            format_value(spec.max),
            if spec.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", spec.unit)
            }
        ));
    }
    Ok(value)
}

/// Which fields differ from what is applied, and which of those cannot be applied as typed.
fn drafts(shell: &Shell, cx: &Context<Shell>) -> (usize, usize) {
    let settings = &shell.snapshot.settings;
    let mut dirty = 0;
    let mut invalid = 0;
    for (spec, input) in FIELDS.iter().zip(&shell.states.settings.inputs) {
        let text = input.read(cx).text();
        let applied = f64_at(settings, spec.key);
        let changed = match parse(spec, text) {
            Ok(v) => Some(v) != applied,
            Err(_) => true,
        };
        if changed {
            dirty += 1;
            if parse(spec, text).is_err() {
                invalid += 1;
            }
        }
    }
    (dirty, invalid)
}

fn validate(shell: &mut Shell, cx: &mut Context<Shell>) {
    let errors = FIELDS
        .iter()
        .zip(&shell.states.settings.inputs)
        .map(|(spec, input)| parse(spec, input.read(cx).text()).err())
        .collect();
    shell.states.settings.errors = errors;
    cx.notify();
}

/// Applies every edited field together; an invalid one stops all and says why.
fn apply(shell: &mut Shell, cx: &mut Context<Shell>) {
    validate(shell, cx);
    if shell.states.settings.errors.iter().any(Option::is_some) {
        if FIELDS
            .iter()
            .zip(&shell.states.settings.errors)
            .any(|(f, e)| e.is_some() && !SENSITIVITY.contains(&f.key))
        {
            shell.states.settings.advanced_open = true;
        }
        return;
    }
    let mut next = shell.snapshot.settings.clone();
    for (spec, input) in FIELDS.iter().zip(&shell.states.settings.inputs) {
        if let Ok(v) = parse(spec, input.read(cx).text()) {
            next[spec.key] = if spec.integer {
                json!(v as i64)
            } else {
                json!(v)
            };
        }
    }
    update(shell, next, cx);
}

fn update(shell: &mut Shell, settings: Value, cx: &mut Context<Shell>) {
    shell.invoke_into(
        "update_settings",
        json!({ "settings": settings }),
        event::SETTINGS,
        "settings:apply".into(),
        cx,
    );
}

fn toggled(settings: &Value, path: &[&str], default: bool) -> Value {
    let mut next = settings.clone();
    let mut slot = &mut next;
    for part in &path[..path.len() - 1] {
        if !slot[*part].is_object() {
            slot[*part] = json!({});
        }
        slot = &mut slot[*part];
    }
    let last = path[path.len() - 1];
    let now = slot[last].as_bool().unwrap_or(default);
    slot[last] = json!(!now);
    next
}

fn discard(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) {
    let settings = shell.snapshot.settings.clone();
    for (spec, input) in FIELDS.iter().zip(shell.states.settings.inputs.clone()) {
        let text = f64_at(&settings, spec.key)
            .map(format_value)
            .unwrap_or_default();
        input.update(cx, |input, cx| {
            input.clear(cx);
            input.set_text(&text, window, cx);
        });
    }
    shell.states.settings.errors = vec![None; FIELDS.len()];
    cx.notify();
}

fn number_field(shell: &Shell, key: &str) -> AnyElement {
    let index = field(key);
    let spec = &FIELDS[index];
    let error = shell.states.settings.errors[index].clone();
    let label = if spec.unit.is_empty() {
        spec.label.to_string()
    } else {
        format!("{} ({})", spec.label, spec.unit)
    };
    let hint = format!(
        "{}. {} to {}; default {}.",
        spec.description,
        format_value(spec.min),
        format_value(spec.max),
        format_value(spec.default)
    );
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .flex_1()
        .min_w(px(200.))
        .child(ui::label(label))
        .child(shell.states.settings.inputs[index].clone())
        .child(match error {
            Some(e) => ui::text(e, 13., NERV.red),
            None => ui::hint(hint),
        })
        .into_any_element()
}

fn fields_grid(shell: &Shell, keys: &[&str], columns: usize) -> gpui::Div {
    ui::columns(
        columns,
        keys.iter().map(|k| number_field(shell, k)).collect(),
    )
}

fn group_head(id: &str) -> gpui::Div {
    let (_, title, summary) = GROUPS
        .iter()
        .find(|g| g.0 == id)
        .copied()
        .unwrap_or(("", "", ""));
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .pt(px(8.))
        .child(ui::double_rule(NERV.orange))
        .child(
            div()
                .font_family(font::TALL)
                .text_size(px(44.))
                .line_height(px(46.))
                .text_color(NERV.text)
                .child(title.to_uppercase()),
        )
        .child(ui::hint(summary))
}

/// A row with a label, a hint, the state in words and a switch.
fn switch_row(
    id: SharedString,
    label: &str,
    hint: &str,
    on_now: bool,
    words: (&'static str, &'static str),
    handler: ui::Handler,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .p(px(14.))
        .bg(NERV.surface)
        .border_1()
        .border_color(NERV.frame)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .flex_1()
                .min_w_0()
                .child(ui::label(label.to_string()))
                .when(!hint.is_empty(), |this| {
                    this.child(ui::text(hint.to_string(), 12., NERV.muted))
                }),
        )
        .child(ui::text(
            if on_now { words.0 } else { words.1 },
            12.,
            NERV.muted,
        ))
        .child(ui::switch(id, on_now, true, handler))
}

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let settings = shell.snapshot.settings.clone();
    // The fields show the applied values while they are not being edited.
    if !settings.is_null() {
        for (spec, input) in FIELDS.iter().zip(shell.states.settings.inputs.clone()) {
            if let Some(v) = f64_at(&settings, spec.key) {
                let edited = parse(spec, input.read(cx).text()).ok() != Some(v)
                    && !input.read(cx).text().is_empty();
                if !edited || input.read(cx).text().is_empty() {
                    input.update(cx, |input, cx| input.set_text(&format_value(v), window, cx));
                }
            }
        }
    }
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Settings",
        "Typed values apply with Apply changes; switches apply at once.",
        None,
    ));
    if settings.is_null() {
        return page
            .child(ui::hint("Loading the settings…"))
            .into_any_element();
    }

    // Watch.
    let transport = str_at(&settings, "watchTransport")
        .unwrap_or("bluetooth")
        .to_string();
    let ble = shell
        .shared
        .latest(&polled("get_watch_transport_status"))
        .unwrap_or(Value::Null);
    let ble_text = match str_at(&ble, "ble.state") {
        Some("scanning") => {
            "Scanning for a Watch advertising the gesture-controls service…".to_string()
        }
        Some("connecting") => "Connecting and subscribing to Watch telemetry…".into(),
        Some("awaitingWatchTrust") => {
            "Connected. Approve this computer on the Watch to start streaming.".into()
        }
        Some("streaming") => "Streaming over Bluetooth.".into(),
        Some("failed") => str_at(&ble, "ble.detail")
            .unwrap_or("Bluetooth transport failed.")
            .to_string(),
        _ => "Not running.".into(),
    };
    let choose_transport = |value: &'static str, cx: &mut Context<Shell>| {
        on(cx.listener(move |shell, _, _, cx| {
            shell.states.settings.transport_error = None;
            shell.invoke(
                "set_watch_transport",
                json!({ "transport": value }),
                cx,
                move |shell, result, cx| match result {
                    Ok(_) => {
                        let mut next = shell.snapshot.settings.clone();
                        next["watchTransport"] = json!(value);
                        shell.shared.put(event::SETTINGS, next);
                    }
                    Err(e) => {
                        shell.states.settings.transport_error = Some(e);
                        cx.notify();
                    }
                },
            );
        }))
    };
    let mut transport_body = ui::body().child(
        div()
            .flex()
            .gap(px(8.))
            .child(ui::button(
                "transport-ble",
                "Bluetooth",
                if transport == "bluetooth" {
                    Variant::Primary
                } else {
                    Variant::Outline
                },
                true,
                choose_transport("bluetooth", cx),
            ))
            .child(ui::button(
                "transport-wifi",
                "Wi-Fi",
                if transport == "wifi" {
                    Variant::Primary
                } else {
                    Variant::Outline
                },
                true,
                choose_transport("wifi", cx),
            )),
    );
    if transport == "bluetooth" {
        transport_body = transport_body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(ui::text(ble_text, 12.5, NERV.muted))
                .child(ui::button(
                    "rescan",
                    "Scan again",
                    Variant::Outline,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.invoke("rescan_watch_ble", json!({}), cx, |shell, result, _| {
                            if let Err(e) = result {
                                shell.states.settings.transport_error = Some(e);
                            }
                        });
                    })),
                )),
        );
    } else {
        transport_body = transport_body.child(ui::text(
            "Bluetooth scanning, the GATT connection and its notification subscription are released while Wi-Fi is selected.",
            12.5,
            NERV.muted,
        ));
    }
    if let Some(e) = shell.states.settings.transport_error.clone() {
        transport_body = transport_body.child(ui::text(e, 12.5, NERV.red));
    }

    let segment = |current: &str,
                   key: &'static str,
                   options: &[(&'static str, &'static str)],
                   cx: &mut Context<Shell>| {
        let choices = options
            .iter()
            .map(|(value, text)| {
                let value = *value;
                (
                    SharedString::from(*text),
                    current == value,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        let mut next = shell.snapshot.settings.clone();
                        next[key] = json!(value);
                        update(shell, next, cx);
                    })),
                )
            })
            .collect();
        ui::segmented(key, choices)
    };
    let crown = str_at(&settings, "crownSide")
        .unwrap_or("right")
        .to_string();
    let wrist = str_at(&settings, "watchWrist")
        .unwrap_or("left")
        .to_string();
    let orientation = ui::body()
        .child(ui::field(
            "Crown side",
            segment(&crown, "crownSide", &[("right", "Crown on the right"), ("left", "Crown on the left")], cx),
            Some("As you read the watch face. Most people wear it with the crown on the right. If swipes left and right come out backwards, switch this.".into()),
        ))
        .child(ui::field(
            "Watch worn on",
            segment(&wrist, "watchWrist", &[("left", "Left wrist"), ("right", "Right wrist")], cx),
            Some("Only the roll gesture uses this. If clockwise and counter-clockwise come out backwards after the crown side is right, switch this.".into()),
        ));
    let mut sensors = ui::body().gap(px(8.));
    for (id, label) in crate::pages::watch::CONTROLLABLE_SENSORS {
        let enabled = bool_at(&settings, &format!("watchSensorsEnabled.{id}")).unwrap_or(true);
        sensors = sensors.child(switch_row(
            format!("sensor-{id}").into(),
            label,
            "",
            enabled,
            ("Enabled", "Disabled"),
            on(cx.listener(move |shell, _, _, cx| {
                let next = toggled(&shell.snapshot.settings, &["watchSensorsEnabled", id], true);
                update(shell, next, cx);
            })),
        ));
    }
    page = page
        .child(group_head("watch"))
        .child(
            modules
                .module("Transport", Some("Galaxy Watch".into()), None)
                .child(transport_body),
        )
        .child(
            modules
                .module(
                    "Watch orientation",
                    Some("Left, right and clockwise".into()),
                    None,
                )
                .child(orientation),
        )
        .child(
            modules
                .module("Sensor switches", Some("Galaxy Watch".into()), None)
                .child(sensors),
        );

    // Gestures.
    let mut built_in = ui::body().gap(px(8.));
    for (id, label, detail) in BUILT_IN_GESTURES {
        let enabled = bool_at(&settings, &format!("heuristicGestures.{id}")).unwrap_or(true);
        built_in = built_in.child(switch_row(
            format!("gesture-{id}").into(),
            label,
            detail,
            enabled,
            ("On", "Off"),
            on(cx.listener(move |shell, _, _, cx| {
                let next = toggled(&shell.snapshot.settings, &["heuristicGestures", id], true);
                update(shell, next, cx);
            })),
        ));
    }
    let steady = bool_at(&settings, "steadyStartsOnly").unwrap_or(false);
    let buzz = bool_at(&settings, "buzzWhenReady").unwrap_or(false);
    let motion = str_at(&settings, "readinessMotion")
        .unwrap_or("anyFastTurn")
        .to_string();
    let motion_detail = READINESS_MOTION
        .iter()
        .find(|m| m.0 == motion)
        .map_or(READINESS_MOTION[0].2, |m| m.2);
    let motion_options: Vec<(&'static str, &'static str)> =
        READINESS_MOTION.iter().map(|(v, l, _)| (*v, *l)).collect();
    let still = ui::body()
        .gap(px(8.))
        .child(switch_row(
            "steady".into(),
            "Only start gestures from a still hand",
            "Applies to trained models, and to models trained from now on",
            steady,
            ("On", "Off"),
            on(cx.listener(|shell, _, _, cx| {
                let next = toggled(&shell.snapshot.settings, &["steadyStartsOnly"], false);
                update(shell, next, cx);
            })),
        ))
        .child(switch_row(
            "buzz".into(),
            "Buzz when ready after moving",
            "After the wrist moves, a pinch is caught reliably once it has been still for about a second. The sidebar shows when; this buzzes the watch too, for when the screen is out of view.",
            buzz,
            ("On", "Off"),
            on(cx.listener(|shell, _, _, cx| {
                let next = toggled(&shell.snapshot.settings, &["buzzWhenReady"], false);
                update(shell, next, cx);
            })),
        ))
        .child(ui::field(
            "Warn that the wrist is moving",
            segment(&motion, "readinessMotion", &motion_options, cx),
            Some(format!("What the sidebar's readiness light counts as moving. {motion_detail} Detection itself is the same whatever you choose.").into()),
        ));
    page = page
        .child(group_head("gestures"))
        .child(modules.module("Built-in gestures", Some("Rule-based wrist gestures".into()), None).child(built_in))
        .child(modules.module("Still hand", Some("Only start a trained model's gesture when the hand was still just before it".into()), None).child(still))
        .child(
            modules
                .module("Sensitivity", Some("Lower catches gentler gestures, and more accidents. Apply, then try it on the Gestures page.".into()), None)
                .child(ui::body().child(fields_grid(shell, SENSITIVITY, 4))),
        );

    // Headphones.
    let head_on = bool_at(&settings, "headphonesEnabled").unwrap_or(true);
    page = page.child(group_head("headphones")).child(
        modules
            .module("Head pose", Some("Takes effect at once.".into()), None)
            .child(ui::body().child(switch_row(
                "head-pose".into(),
                "Show and record head pose",
                "",
                head_on,
                ("On", "Off"),
                on(cx.listener(|shell, _, _, cx| {
                    let next = toggled(&shell.snapshot.settings, &["headphonesEnabled"], true);
                    update(shell, next, cx);
                })),
            ))),
    );

    // Advanced, folded.
    let open = shell.states.settings.advanced_open;
    page = page.child(ui::disclosure(
        "settings-advanced",
        "Advanced: sensor, recording and graph rates, and wrist rotation limits",
        open,
        on(cx.listener(|shell, _, _, cx| {
            shell.states.settings.advanced_open = !shell.states.settings.advanced_open;
            cx.notify();
        })),
        || div().into_any_element(),
    ));
    if open {
        page = page
            .child(
                modules
                    .module("IMU sampling rates", Some("Galaxy Watch".into()), None)
                    .child(ui::body().child(fields_grid(
                        shell,
                        &[
                            "watchOrientationRateHz",
                            "watchAccelerationRateHz",
                            "watchGyroscopeRateHz",
                        ],
                        3,
                    ))),
            )
            .child(
                modules
                    .module(
                        "Samsung health delivery controls",
                        Some("Galaxy Watch".into()),
                        None,
                    )
                    .child(ui::body().child(fields_grid(
                        shell,
                        &[
                            "watchPpgFlushRateHz",
                            "watchHeartRateAcceptanceRateHz",
                            "watchSkinTemperatureAcceptanceRateHz",
                            "watchEdaAcceptanceRateHz",
                        ],
                        2,
                    ))),
            )
            .child(
                modules
                    .module(
                        "Recording & graphs",
                        Some("The recorder, its live graphs, and the headphones".into()),
                        None,
                    )
                    .child(ui::body().child(fields_grid(
                        shell,
                        &["recordingRateHz", "graphRefreshRateHz", "headphonesRateHz"],
                        3,
                    ))),
            )
            .child(
                modules
                    .module(
                        "Wrist rotation limits",
                        Some("All gesture recipes".into()),
                        None,
                    )
                    .child(ui::body().child(fields_grid(
                        shell,
                        &[
                            "wristMaxAngularVelocityDegreesPerSecond",
                            "wristMaxVolumePointsPerSecond",
                        ],
                        2,
                    ))),
            );
    }

    // Apply bar.
    let (dirty, invalid) = drafts(shell, cx);
    let applying = shell.pending.contains("settings:apply");
    let resetting = shell.pending.contains("settings:reset");
    let busy = applying || resetting;
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let status = if invalid > 0 {
        format!(
            "{} attention before {} can be applied.",
            plural(invalid, "field needs", "fields need"),
            if invalid == 1 { "it" } else { "they" }
        )
    } else if dirty > 0 {
        format!("{} not applied yet.", plural(dirty, "change", "changes"))
    } else {
        "All changes are applied.".into()
    };
    page = page.child(
        ui::panel().border_color(if dirty > 0 { NERV.orange } else { NERV.frame }).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(ui::text(status, 13.5, if invalid > 0 { NERV.red } else { NERV.muted }))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(ui::button("apply", if applying { "Applying…" } else { "Apply changes" }, Variant::Primary, !busy && dirty > 0, on(cx.listener(|shell, _, _, cx| apply(shell, cx)))))
                        .child(ui::button("discard", "Discard changes", Variant::Outline, !busy && dirty > 0, on(cx.listener(|shell, _, window, cx| discard(shell, window, cx)))))
                        .child(ui::button(
                            "reset",
                            if resetting { "Resetting…" } else { "Reset to defaults" },
                            Variant::Ghost,
                            !busy,
                            on(cx.listener(|shell, _, _, cx| {
                                shell.confirm = Some(Confirm {
                                    title: "Reset all settings to defaults?".into(),
                                    body: "This restores every rate and wrist-rotation value to its factory default. Sensor switches and any unsaved edits in the fields above will be discarded.".into(),
                                    cancel: "Keep current settings".into(),
                                    confirm: "Reset to defaults".into(),
                                    destructive: true,
                                    action: Box::new(|shell, cx| {
                                        shell.invoke_into("reset_settings", json!({}), event::SETTINGS, "settings:reset".into(), cx);
                                    }),
                                });
                                cx.notify();
                            })),
                        )),
                ),
        ),
    );

    // Display.
    let crt = shell.crt;
    page = page.child(group_head("appearance")).child(
        modules.module("Appearance", Some("How the app looks".into()), None).child(
            ui::body()
                .child(ui::field(
                    "Theme",
                    ui::segmented(
                        "theme",
                        vec![
                            ("NERV".into(), true, true, on(|_, _, _| {})),
                            ("Neo-brutalism".into(), false, false, on(|_, _, _| {})),
                        ],
                    ),
                    Some("A command terminal after the Evangelion interfaces: black panels in orange frames with corner brackets, hazard stripes, device hexagons, white Mincho title cards, green for normal state, cyan data, monospace numbers, and optional CRT scanlines. Neo-brutalism is not ported to this app yet.".into()),
                ))
                .child(switch_row(
                    "crt".into(),
                    "CRT effects",
                    "Faint scanlines and shading at the screen edges.",
                    crt,
                    ("On", "Off"),
                    on(cx.listener(move |shell, _, _, cx| shell.set_crt(!crt, cx))),
                )),
        ),
    );

    // Permissions.
    let permissions = shell.shared.latest(&polled("get_permissions"));
    let list = permissions
        .as_ref()
        .map(|p| list_at(p, "").to_vec())
        .unwrap_or_default();
    let missing = list
        .iter()
        .filter(|p| matches!(str_at(p, "state"), Some("denied" | "notAsked")))
        .count();
    let mut body = ui::body();
    for p in &list {
        let kind = str_at(p, "kind").unwrap_or("").to_string();
        let state = str_at(p, "state").unwrap_or("unknown").to_string();
        let (_, name, detail) = PERMISSIONS
            .iter()
            .find(|x| x.0 == kind)
            .copied()
            .unwrap_or(("", "", ""));
        let words = match state.as_str() {
            "granted" => "Allowed",
            "denied" => "Not allowed",
            "notAsked" => "Not asked yet",
            "notNeeded" => "Not needed",
            _ => "Unknown",
        };
        let badge = match state.as_str() {
            "granted" => Badge::Secondary,
            "denied" => Badge::Destructive,
            _ => Badge::Outline,
        };
        let (ask_kind, open_kind) = (kind.clone(), kind.clone());
        let actions = (state != "granted" && state != "notNeeded").then(|| {
            div()
                .flex()
                .gap(px(8.))
                .when(state == "notAsked" || kind == "accessibility", |this| {
                    this.child(ui::button(
                        SharedString::from(format!("ask-{kind}")),
                        "Ask",
                        Variant::Primary,
                        true,
                        on(cx.listener(move |shell, _, _, cx| {
                            shell.invoke(
                                "request_permission",
                                json!({ "kind": ask_kind.clone() }),
                                cx,
                                |shell, result, _| match result {
                                    Ok(v) => shell.shared.put(&polled("get_permissions"), v),
                                    Err(e) => shell.states.settings.permission_error = Some(e),
                                },
                            );
                        })),
                    ))
                })
                .when(kind == "accessibility" && state == "denied", |this| {
                    this.child(ui::button(
                        "reset-accessibility",
                        "Reset and ask again",
                        Variant::Outline,
                        true,
                        on(cx.listener(|shell, _, _, cx| {
                            shell.invoke(
                                "reset_accessibility",
                                json!({}),
                                cx,
                                |shell, result, _| match result {
                                    Ok(v) => shell.shared.put(&polled("get_permissions"), v),
                                    Err(e) => shell.states.settings.permission_error = Some(e),
                                },
                            );
                        })),
                    ))
                })
                .child(ui::button(
                    SharedString::from(format!("open-{kind}")),
                    "Open System Settings",
                    Variant::Outline,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        shell.invoke(
                            "open_permission_settings",
                            json!({ "kind": open_kind.clone() }),
                            cx,
                            |shell, result, cx| {
                                if let Err(e) = result {
                                    shell.toast(
                                        ToastKind::Error,
                                        "System Settings did not open",
                                        Some(e.into()),
                                        cx,
                                    );
                                }
                            },
                        );
                    })),
                ))
        });
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .min_w_0()
                        .child(div().flex().items_center().gap(px(8.)).child(ui::text(name, 14., NERV.text)).child(ui::badge(words, badge)))
                        .child(ui::text(detail, 12., NERV.muted))
                        .when(kind == "accessibility" && state == "denied", |this| {
                            this.child(ui::text(
                                "If its switch in System Settings is already on, it was turned on for an earlier copy of the app: each new build is a new copy to macOS. Reset and ask again clears that entry and asks afresh; then turn the new switch on.",
                                12.,
                                NERV.muted,
                            ))
                        }),
                )
                .when_some(actions, |this, a| this.child(a)),
        );
    }
    if let Some(e) = shell.states.settings.permission_error.clone() {
        body = body.child(ui::text(e, 12.5, NERV.red));
    }
    page = page.child(group_head("permissions")).child(
        modules
            .module(
                "Permissions",
                Some(
                    if permissions.is_none() {
                        "What macOS lets the app do".to_string()
                    } else if missing == 0 {
                        "Everything the app uses is allowed".into()
                    } else {
                        format!("{missing} not allowed")
                    }
                    .into(),
                ),
                None,
            )
            .child(body),
    );
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_validate_and_switches_toggle_as_in_the_react_page() {
        let shake = &FIELDS[field("shakeStrokes")];
        assert_eq!(parse(shake, "4"), Ok(4.));
        assert!(parse(shake, "4.5").is_err());
        assert!(parse(shake, "11").unwrap_err().contains("Between 3 and 10"));
        let settings = json!({ "heuristicGestures": { "tap": true } });
        assert_eq!(
            toggled(&settings, &["heuristicGestures", "tap"], true)["heuristicGestures"]["tap"],
            false
        );
        assert_eq!(
            toggled(&settings, &["watchSensorsEnabled", "eda_continuous"], true)["watchSensorsEnabled"]
                ["eda_continuous"],
            false
        );
        assert_eq!(FIELDS.len(), 20);
    }
}
