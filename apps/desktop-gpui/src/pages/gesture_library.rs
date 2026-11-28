//! Gesture library (`GestureLibraryPage.tsx`, `definition.ts`): gestures defined from hand landmarks, each a short
//! readable rule over a few hand measurements. Listed with their rule, label and calibration, and deleted here. Making,
//! editing and recognising them live need the camera, which is the last step of the port.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{f64_at, list_at, str_at};
use crate::shell::{Confirm, Shell, ToastKind, not_ported};
use crate::theme::NERV;
use crate::ui::{self, Badge, Modules, Variant, on};

#[derive(Default)]
pub struct State {
    pub definitions: Option<Vec<Value>>,
    pub labels: Vec<Value>,
    pub loading: bool,
    pub error: Option<String>,
}

const MEASURES: &[(&str, &str, &str)] = &[
    ("pinch.index", "Thumb to index tip", "hand sizes"),
    ("pinch.middle", "Thumb to middle tip", "hand sizes"),
    ("pinch.ring", "Thumb to ring tip", "hand sizes"),
    ("pinch.pinky", "Thumb to little tip", "hand sizes"),
    ("extension.thumb", "Thumb straightness", "0 to 1"),
    ("extension.index", "Index straightness", "0 to 1"),
    ("extension.middle", "Middle straightness", "0 to 1"),
    ("extension.ring", "Ring straightness", "0 to 1"),
    ("extension.pinky", "Little straightness", "0 to 1"),
    ("extension.fingers", "Four fingers straightness", "0 to 1"),
    ("thumb.up", "Thumb pointing up", "-1 to 1"),
    ("thumb.out", "Thumb away from the palm", "hand sizes"),
    ("index.up", "Index finger pointing up", "-1 to 1"),
    ("hand.up", "Hand pointing up", "-1 to 1"),
];

const PRETRAINED: &[(&str, &str)] = &[
    ("Closed_Fist", "Closed fist"),
    ("Open_Palm", "Open palm"),
    ("Pointing_Up", "Pointing up"),
    ("Thumb_Down", "Thumb down"),
    ("Thumb_Up", "Thumb up"),
    ("Victory", "Victory (peace)"),
    ("ILoveYou", "I love you"),
];

/// `trim`: a number with at most two decimals and no trailing zeros.
fn trim(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// `describeCondition`.
pub fn describe_condition(c: &Value) -> String {
    let measure = str_at(c, "measure").unwrap_or("");
    let (label, unit) = MEASURES
        .iter()
        .find(|m| m.0 == measure)
        .map_or((measure, ""), |m| (m.1, m.2));
    let word = if str_at(c, "direction") == Some("below") {
        "below"
    } else {
        "above"
    };
    let unit = if unit == "hand sizes" {
        " hand sizes"
    } else {
        ""
    };
    format!(
        "{} {word} {}{unit}",
        label.to_lowercase(),
        trim(f64_at(c, "enter").unwrap_or(0.))
    )
}

/// `describeRule`.
pub fn describe_rule(d: &Value) -> String {
    let conditions = list_at(d, "conditions");
    let pretrained = str_at(d, "pretrained");
    if conditions.is_empty() && pretrained.is_none() {
        return "No rule yet".into();
    }
    let hand = match str_at(d, "hand") {
        Some("either") | None => String::new(),
        Some(h) => format!(" ({h} hand only)"),
    };
    let mut parts: Vec<String> = conditions.iter().map(describe_condition).collect();
    if let Some(p) = pretrained {
        let label = PRETRAINED.iter().find(|x| x.0 == p).map_or(p, |x| x.1);
        parts.insert(0, format!("the pretrained model says “{label}”"));
    }
    parts.join(" and ") + &hand
}

fn load(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.gesture_library.loading = true;
    shell.invoke(
        "list_gesture_definitions",
        json!({}),
        cx,
        |shell, result, _| {
            let st = &mut shell.states.gesture_library;
            st.loading = false;
            match result {
                Ok(list) => st.definitions = Some(list.as_array().cloned().unwrap_or_default()),
                Err(e) => st.error = Some(e),
            }
        },
    );
    shell.invoke("list_model_labels", json!({}), cx, |shell, result, _| {
        if let Ok(list) = result {
            shell.states.gesture_library.labels = list.as_array().cloned().unwrap_or_default();
        }
    });
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    if shell.states.gesture_library.definitions.is_none() && !shell.states.gesture_library.loading {
        load(shell, cx);
    }
    let st = &shell.states.gesture_library;
    let mut modules = Modules::default();
    let mut body = ui::body();
    if let Some(e) = st.error.clone() {
        body = body.child(ui::warning("Gesture library", Some(e.into())));
    }
    body = body.child(not_ported(
        "The camera: recognising gestures live, making and editing a gesture, the second camera and the library check",
    ));
    let definitions = st.definitions.clone().unwrap_or_default();
    if st.definitions.is_some() && definitions.is_empty() {
        body = body.child(ui::hint("No gestures yet. Make one with “New gesture” in the Tauri app until the camera is ported."));
    }
    let label_name = |id: Option<&str>| match id {
        Some(id) => st
            .labels
            .iter()
            .find(|l| str_at(l, "id") == Some(id))
            .and_then(|l| str_at(l, "displayName"))
            .unwrap_or(id)
            .to_string(),
        None => "no label".into(),
    };
    for d in &definitions {
        let id = str_at(d, "id").unwrap_or("").to_string();
        let name = str_at(d, "name").unwrap_or("").to_string();
        let accuracy = f64_at(d, "calibration.balancedAccuracy");
        let note = format!(
            "Label: {}.{}",
            label_name(str_at(d, "labelId")),
            if accuracy.is_none() {
                " Not calibrated; thresholds were set by hand."
            } else {
                ""
            }
        );
        let (delete_id, delete_name) = (id.clone(), name.clone());
        body = body.child(
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(16.))
                .bg(NERV.surface)
                .border_1()
                .border_color(NERV.frame)
                .child(ui::brackets())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(ui::strong(name.clone()))
                        .when_some(accuracy, |this, a| {
                            this.child(ui::badge(
                                format!("{:.0}% on calibration", a * 100.),
                                Badge::Outline,
                            ))
                        }),
                )
                .child(ui::text(describe_rule(d), 13., NERV.muted))
                .child(ui::text(note, 12., NERV.muted))
                .child(div().child(ui::button(
                    SharedString::from(format!("delete-gesture-{id}")),
                    "Delete",
                    Variant::Outline,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        let (id, name) = (delete_id.clone(), delete_name.clone());
                        shell.confirm = Some(Confirm {
                            title: format!("Delete “{name}”?").into(),
                            body: "Recipes that use it stop recognising it.".into(),
                            cancel: "Keep it".into(),
                            confirm: "Delete".into(),
                            destructive: true,
                            action: Box::new(move |shell, cx| {
                                let name = name.clone();
                                shell.invoke(
                                    "delete_gesture_definition",
                                    json!({ "id": id.clone() }),
                                    cx,
                                    move |shell, result, cx| match result {
                                        Ok(list) => {
                                            shell.states.gesture_library.definitions =
                                                Some(list.as_array().cloned().unwrap_or_default());
                                            shell.toast(
                                                ToastKind::Success,
                                                "Delete gesture",
                                                Some(format!("Deleted {name}.").into()),
                                                cx,
                                            );
                                        }
                                        Err(e) => shell.toast(
                                            ToastKind::Error,
                                            "Delete gesture",
                                            Some(e.into()),
                                            cx,
                                        ),
                                    },
                                );
                            }),
                        });
                        cx.notify();
                    })),
                ))),
        );
    }
    ui::page()
        .child(ui::hero(
            "Gesture library",
            "Hand shapes the camera recognises. No watch needed.",
            None,
        ))
        .child(
            modules
                .module(
                    "Gesture library",
                    Some(
                        "Gestures the camera recognises from your hand's shape. No watch needed."
                            .into(),
                    ),
                    None,
                )
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_read_as_in_the_react_page() {
        let d = json!({
            "hand": "right",
            "pretrained": "Thumb_Up",
            "conditions": [{ "measure": "pinch.index", "direction": "below", "enter": 0.25 }, { "measure": "thumb.up", "direction": "above", "enter": 0.5 }]
        });
        assert_eq!(
            describe_rule(&d),
            "the pretrained model says “Thumb up” and thumb to index tip below 0.25 hand sizes and thumb pointing up above 0.5 (right hand only)"
        );
        assert_eq!(describe_rule(&json!({ "conditions": [] })), "No rule yet");
    }
}
