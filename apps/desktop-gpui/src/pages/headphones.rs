//! Headphones (`Dashboard.tsx` with `view="headphone"`): connection help, the Sony tracker's telemetry, and head
//! calibration (`CalibrationPanel.tsx`).

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, ParentElement, SharedString, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, event, f64_at, list_at, str_at};
use crate::input::{InputEvent, TextInput};
use crate::shell::{Shell, ToastKind};
use crate::theme::NERV;
use crate::ui::{self, Badge, Modules, Variant, on};

pub const MAX_LOCATION_NAME_CHARS: usize = 32;
pub const MAX_LOCATIONS: usize = 12;

pub struct State {
    pub new_name: Entity<TextInput>,
    pub name_touched: bool,
    pub threshold: Entity<TextInput>,
    pub dwell: Entity<TextInput>,
    pub field_error: Option<(String, String)>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let new_name = Shell::new_input("New location, e.g. Left edge", "", cx);
        let threshold = Shell::new_input("12", "", cx);
        let dwell = Shell::new_input("400", "", cx);
        cx.subscribe(&new_name, |shell, _, event, cx| {
            if let InputEvent::Submitted = event {
                add_location(shell, cx);
            }
        })
        .detach();
        for input in [&threshold, &dwell] {
            cx.subscribe(input, |shell, _, event, cx| {
                if let InputEvent::Submitted = event {
                    commit_config(shell, cx);
                }
            })
            .detach();
            let handle = input.focus_handle(cx);
            cx.on_blur(&handle, window, |shell, _, cx| commit_config(shell, cx))
                .detach();
        }
        let name_handle = new_name.focus_handle(cx);
        cx.on_blur(&name_handle, window, |shell, window, cx| {
            let empty = shell.states.headphones.new_name.read(cx).text().is_empty();
            shell.states.headphones.name_touched = !empty;
            let _ = window;
        })
        .detach();
        Self {
            new_name,
            name_touched: false,
            threshold,
            dwell,
            field_error: None,
        }
    }
}

/// Why a new location's name cannot be used, or `None`.
fn location_name_problem(name: &str, calibration: &Value) -> Option<String> {
    let trimmed = name.trim();
    let targets = list_at(calibration, "targets");
    if trimmed.is_empty() {
        return Some("Give the location a name.".into());
    }
    if trimmed.chars().count() > MAX_LOCATION_NAME_CHARS {
        return Some(format!(
            "Too long: the maximum is {MAX_LOCATION_NAME_CHARS} characters."
        ));
    }
    if targets
        .iter()
        .any(|t| str_at(t, "name").is_some_and(|n| n.to_lowercase() == trimmed.to_lowercase()))
    {
        return Some("A location with that name already exists.".into());
    }
    if targets.len() >= MAX_LOCATIONS {
        return Some(format!(
            "The most locations allowed ({MAX_LOCATIONS}) has been reached."
        ));
    }
    None
}

fn add_location(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.headphones.name_touched = true;
    let name = shell.states.headphones.new_name.read(cx).text().to_string();
    if location_name_problem(&name, &shell.snapshot.calibration).is_some() {
        cx.notify();
        return;
    }
    shell.invoke_into(
        "add_calibration_location",
        json!({ "name": name.trim() }),
        event::CALIBRATION,
        "location:add".into(),
        cx,
    );
    shell
        .states
        .headphones
        .new_name
        .update(cx, |input, cx| input.clear(cx));
    shell.states.headphones.name_touched = false;
}

/// A number field's value, or why it is not one (`useNumberDrafts`).
fn parse(text: &str, min: f64, max: f64, integer: bool, unit: &str) -> Result<f64, String> {
    let value: f64 = text
        .trim()
        .parse()
        .map_err(|_| "Enter a number.".to_string())?;
    if integer && value.fract() != 0. {
        return Err("Enter a whole number.".into());
    }
    if value < min || value > max {
        return Err(format!("Between {min} and {max} {unit}."));
    }
    Ok(value)
}

/// Applies the threshold and dwell, when both are valid and one changed.
fn commit_config(shell: &mut Shell, cx: &mut Context<Shell>) {
    let calibration = &shell.snapshot.calibration;
    let now = (
        f64_at(calibration, "activationThresholdDegrees"),
        f64_at(calibration, "dwellMs"),
    );
    let threshold_text = shell
        .states
        .headphones
        .threshold
        .read(cx)
        .text()
        .to_string();
    let dwell_text = shell.states.headphones.dwell.read(cx).text().to_string();
    let threshold = parse(&threshold_text, 1., 180., false, "°");
    let dwell = parse(&dwell_text, 50., 5000., true, "ms");
    shell.states.headphones.field_error = match (&threshold, &dwell) {
        (Err(e), _) => Some(("threshold".into(), e.clone())),
        (_, Err(e)) => Some(("dwell".into(), e.clone())),
        _ => None,
    };
    if let (Ok(t), Ok(d)) = (threshold, dwell)
        && (Some(t) != now.0 || Some(d) != now.1)
    {
        shell.invoke_into(
            "update_calibration_config",
            json!({ "activationThresholdDegrees": t, "dwellMs": d as u64 }),
            event::CALIBRATION,
            "calibration:update".into(),
            cx,
        );
    }
    cx.notify();
}

fn vector(values: &Value) -> String {
    match values.as_array() {
        Some(list) => format!(
            "[{}]",
            list.iter()
                .map(|v| format!("{:.3}", v.as_f64().unwrap_or(0.)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => "Unavailable".into(),
    }
}

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let connected = shell.snapshot.head_connected;
    let pose = shell.snapshot.head_pose.clone();
    let diagnostic = shell.snapshot.head_diagnostic.clone();
    let calibration = shell.snapshot.calibration.clone();
    let mut modules = Modules::default();

    // Keep the number fields showing the saved values while they are not being edited.
    if let (Some(t), Some(d)) = (
        f64_at(&calibration, "activationThresholdDegrees"),
        f64_at(&calibration, "dwellMs"),
    ) {
        let state = &shell.states.headphones;
        state
            .threshold
            .update(cx, |input, cx| input.set_text(&format!("{t}"), window, cx));
        state
            .dwell
            .update(cx, |input, cx| input.set_text(&format!("{d}"), window, cx));
    }

    let mut page = ui::page().child(ui::hero(
        "Headphones",
        "Head tracking and calibration.",
        Some(ui::connection(
            connected,
            if connected {
                "Bridge connected"
            } else {
                "Waiting for Sony bridge"
            },
        )),
    ));

    if !connected {
        let help = if !diagnostic.is_null() {
            ui::panel()
                .child(ui::heading(
                    str_at(&diagnostic, "title").unwrap_or("").to_string(),
                ))
                .child(ui::paragraph(
                    str_at(&diagnostic, "detail").unwrap_or("").to_string(),
                ))
                .when_some(
                    str_at(&diagnostic, "action").map(str::to_string),
                    |this, a| this.child(ui::hint(a)),
                )
        } else {
            let provider_external = false;
            ui::panel()
                .child(ui::heading("Waiting for head-tracking data"))
                .child(ui::paragraph("Pairing alone does not confirm that the headset’s tracking sensor is connected."))
                .child(ui::paragraph("1. Connect the headset in your computer’s Bluetooth settings."))
                .child(ui::paragraph(if provider_external {
                    "2. Allow the Sony tracker executable through your OS device-access prompt (macOS: Privacy & Security → Input Monitoring)."
                } else {
                    "2. Allow Spatial Gesture Control through your OS device-access prompt (macOS: Privacy & Security → Input Monitoring; Windows: Bluetooth & devices)."
                }))
                .child(ui::paragraph("3. Stop and restart the project after changing permissions."))
        };
        page = page.child(help);
    }

    // Telemetry.
    let have = !pose.is_null() && connected;
    let num = |key: &str, digits: usize, unit: &str| {
        if have {
            f64_at(&pose, key).map_or("—".into(), |v| format!("{v:.digits$}{unit}"))
        } else {
            "—".to_string()
        }
    };
    page = page
        .child(
            ui::panel().child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(24.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(ui::label("Active device"))
                            .child(ui::readout(
                                str_at(&pose, "device")
                                    .unwrap_or("No device detected")
                                    .to_string(),
                                30.,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_end()
                            .child(ui::readout(num("packetsPerSecond", 1, ""), 30.))
                            .child(ui::text("packets / sec", 12., NERV.muted)),
                    ),
            ),
        )
        .child(ui::columns(
            3,
            vec![
                ui::metric("Yaw", num("yawDeg", 2, "°")).into_any_element(),
                ui::metric("Pitch", num("pitchDeg", 2, "°")).into_any_element(),
                ui::metric("Roll", num("rollDeg", 2, "°")).into_any_element(),
                ui::metric("Packet rate", num("packetsPerSecond", 1, " Hz")).into_any_element(),
                ui::metric("Receive latency", num("receiveLatencyMs", 1, " ms")).into_any_element(),
                ui::metric("Reset counter", num("resetCounter", 0, "")).into_any_element(),
            ],
        ))
        .child(
            div()
                .flex()
                .gap(px(16.))
                .child(ui::vector_row(
                    "Quaternion",
                    if have {
                        vector(&pose["quaternion"])
                    } else {
                        "Unavailable".into()
                    },
                ))
                .child(ui::vector_row(
                    "Gyroscope",
                    if have {
                        vector(&pose["gyroscope"])
                    } else {
                        "Unavailable".into()
                    },
                )),
        );

    // Calibration.
    let requires = bool_at(&calibration, "requiresRecalibration").unwrap_or(true);
    let active_name = str_at(&calibration, "activeTarget").and_then(|id| {
        list_at(&calibration, "targets")
            .iter()
            .find(|t| str_at(t, "id") == Some(id))
            .and_then(|t| str_at(t, "name"))
    });
    let mut body = ui::body();
    if requires {
        body = body.child(ui::caution(
            "Face the screen center and capture it, then look at a location and capture that too. A tracker reset clears every capture.",
        ));
    }
    let mut locations = div().flex().flex_col().gap(px(8.));
    for location in list_at(&calibration, "targets") {
        let id = str_at(location, "id").unwrap_or("").to_string();
        let name = str_at(location, "name").unwrap_or("").to_string();
        let calibrated = bool_at(location, "calibrated").unwrap_or(false);
        let builtin = bool_at(location, "builtin").unwrap_or(false);
        let capturing = shell.pending.contains(&format!("capture:{id}"));
        let removing = shell.pending.contains(&format!("location:remove:{id}"));
        let (capture_id, remove_id) = (id.clone(), id.clone());
        locations = locations.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(128.))
                        .child(ui::text(name, 14., NERV.text))
                        .child(ui::text(
                            if calibrated { "Saved" } else { "Not saved" },
                            12.,
                            NERV.muted,
                        )),
                )
                .child(ui::button(
                    SharedString::from(format!("capture-{id}")),
                    if capturing {
                        "Capturing…"
                    } else if calibrated {
                        "Recapture"
                    } else {
                        "Capture"
                    },
                    Variant::Outline,
                    connected && !capturing,
                    on(cx.listener(move |shell, _, _, cx| {
                        let id = capture_id.clone();
                        shell.invoke_into(
                            "capture_calibration_target",
                            json!({ "target": id }),
                            event::CALIBRATION,
                            format!("capture:{id}"),
                            cx,
                        );
                    })),
                ))
                .when(!builtin, |this| {
                    this.child(ui::button(
                        SharedString::from(format!("remove-{id}")),
                        "Remove",
                        Variant::Ghost,
                        !removing,
                        on(cx.listener(move |shell, _, _, cx| {
                            let id = remove_id.clone();
                            shell.invoke_into(
                                "remove_calibration_location",
                                json!({ "target": id }),
                                event::CALIBRATION,
                                format!("location:remove:{id}"),
                                cx,
                            );
                        })),
                    ))
                }),
        );
    }
    body = body.child(locations);

    let state = &shell.states.headphones;
    let name_text = state.new_name.read(cx).text().to_string();
    let problem = location_name_problem(&name_text, &calibration).filter(|_| state.name_touched);
    body = body.child(
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(4.))
                    .child(state.new_name.clone())
                    .child(match &problem {
                        Some(p) => ui::text(p.clone(), 13., NERV.red),
                        None => ui::hint("Add a place to look at, then capture it."),
                    }),
            )
            .child(ui::button(
                "add-location",
                "Add location",
                Variant::Outline,
                !shell.pending.contains("location:add"),
                on(cx.listener(|shell, _, _, cx| add_location(shell, cx))),
            )),
    );
    let field_error = state.field_error.clone();
    let error_for = |name: &str| {
        field_error
            .as_ref()
            .filter(|(f, _)| f == name)
            .map(|(_, e)| SharedString::from(e.clone()))
    };
    let number_field = |label: &str,
                        input: Entity<TextInput>,
                        unit: &str,
                        help: &str,
                        error: Option<SharedString>| {
        ui::field(
            format!("{label} ({unit})"),
            input,
            Some(error.clone().unwrap_or_else(|| help.to_string().into())),
        )
        .when(error.is_some(), |this| this.text_color(NERV.red))
        .flex_1()
    };
    body = body
        .child(
            div()
                .flex()
                .gap(px(16.))
                .child(number_field(
                    "Activation threshold",
                    state.threshold.clone(),
                    "°",
                    "How far your head must turn toward a location, in degrees, before the volume gesture can activate.",
                    error_for("threshold"),
                ))
                .child(number_field(
                    "Activation dwell",
                    state.dwell.clone(),
                    "ms",
                    "How long your head must hold past the threshold, in milliseconds, before the volume gesture activates.",
                    error_for("dwell"),
                )),
        )
        .child(ui::hint(if shell.pending.contains("calibration:update") {
            "Applying…"
        } else {
            "Changes apply when you leave a field or press Enter."
        }));

    page = page.child(
        modules
            .module(
                if requires {
                    "Calibration required"
                } else {
                    "Calibration ready"
                },
                Some("Head calibration".into()),
                Some(
                    ui::badge(
                        active_name
                            .map_or("No active target".to_string(), |n| format!("{n} active")),
                        if active_name.is_some() {
                            Badge::Default
                        } else {
                            Badge::Secondary
                        },
                    )
                    .into_any_element(),
                ),
            )
            .child(body),
    );
    let _ = ToastKind::Info;
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_names_and_numbers_are_checked_as_in_the_react_panel() {
        let calibration = json!({ "targets": [{ "id": "center", "name": "Screen center" }] });
        assert!(location_name_problem("  ", &calibration).is_some());
        assert!(
            location_name_problem("screen CENTER", &calibration)
                .unwrap()
                .contains("already exists")
        );
        assert!(location_name_problem("Left edge", &calibration).is_none());
        assert_eq!(parse("400", 50., 5000., true, "ms"), Ok(400.));
        assert!(parse("40.5", 50., 5000., true, "ms").is_err());
        assert!(parse("abc", 1., 180., false, "°").is_err());
    }
}
