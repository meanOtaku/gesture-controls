//! Gestures (`GesturesPage.tsx`): every built-in gesture and every loaded model, lighting up as it is recognised, and
//! the head locations, so you can see what the app sees before building a recipe. Nothing here acts on the computer.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};
use serde_json::Value;

use crate::data::{bool_at, f64_at, list_at, str_at};
use crate::nav::Page;
use crate::recipe_model;
use crate::shell::Shell;
use crate::theme::{NERV, alpha, font};
use crate::ui::{self, Badge, Modules, Variant, on};

/// How long a recognised gesture stays lit (`FLASH_MS`).
pub const FLASH: Duration = Duration::from_millis(1500);

/// What the watch's gestures and the models did this session (the React app's `lastSwipe`, `useWristExtras`,
/// `useLabelDetections`, ...).
#[derive(Default)]
pub struct Seen {
    /// Per gesture family: the variant last recognised, how many so far, and when.
    pub last: HashMap<&'static str, (String, u32, Instant)>,
    /// Model labels detected now.
    pub detected: HashSet<String>,
    /// Per model label: how many detections, and when the last began.
    pub detections: HashMap<String, (u32, Instant)>,
}

impl Seen {
    /// Takes in one backend event.
    pub fn take(&mut self, name: &str, payload: &Value) {
        let family: Option<(&'static str, String)> = match name {
            "automation-shake" => Some(("shake", payload.as_str().unwrap_or("shake").to_string())),
            "automation-wiggle" => Some(("wiggle", "wiggle".into())),
            "automation-hammer" => Some(("hammer", "hammer".into())),
            "automation-swipe" => payload.as_str().map(|d| ("swipe", d.to_string())),
            "automation-tap" => payload.as_str().map(|d| ("tap", d.to_string())),
            "automation-roll" => payload.as_str().map(|d| ("roll", d.to_string())),
            "automation-pitch" => payload.as_str().map(|d| ("pitch", d.to_string())),
            _ => None,
        };
        if let Some((family, id)) = family {
            let count = self.last.get(family).map_or(0, |l| l.1) + 1;
            self.last.insert(family, (id, count, Instant::now()));
        }
        if name == "label-detections" {
            for event in list_at(payload, "events") {
                let Some(label) = str_at(event, "label") else {
                    continue;
                };
                match str_at(event, "kind") {
                    Some("rising") => {
                        self.detected.insert(label.to_string());
                        let count = self.detections.get(label).map_or(0, |d| d.0) + 1;
                        self.detections
                            .insert(label.to_string(), (count, Instant::now()));
                    }
                    Some("falling") => {
                        self.detected.remove(label);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether anything is still lit, so the page keeps redrawing until it goes out.
    pub fn lit(&self) -> bool {
        let now = Instant::now();
        self.last.values().any(|l| now.duration_since(l.2) < FLASH)
            || self
                .detections
                .values()
                .any(|d| now.duration_since(d.1) < FLASH)
    }
}

struct WristGesture {
    id: &'static str,
    name: &'static str,
    how: &'static str,
    options: &'static [(&'static str, &'static str)],
}

const WRIST_GESTURES: &[WristGesture] = &[
    WristGesture {
        id: "shake",
        name: "Shake",
        how: "Shake your wrist back and forth a few times. Up and down follows gravity, side to side is level with the ground, and along the forearm is in and out.",
        options: &[
            ("shake", "Any direction"),
            ("vertical", "Up and down"),
            ("sideways", "Side to side"),
            ("along", "Along the forearm"),
        ],
    },
    WristGesture {
        id: "wiggle",
        name: "Wiggle",
        how: "Twist your wrist quickly back and forth, like rattling a door knob.",
        options: &[("wiggle", "Wiggle")],
    },
    WristGesture {
        id: "hammer",
        name: "Hammer",
        how: "Bring your fist down on your other palm, or clap, and let the hand rest there a moment.",
        options: &[("hammer", "Hammer")],
    },
    WristGesture {
        id: "swipe",
        name: "Swipe",
        how: "Flick your hand sharply in a direction. Left and right run along your forearm; up and down follow gravity.",
        options: &[
            ("left", "Left"),
            ("right", "Right"),
            ("up", "Up"),
            ("down", "Down"),
        ],
    },
    WristGesture {
        id: "tap",
        name: "Tap",
        how: "Knock a finger on the watch while your arm is still. A single tap is confirmed after about half a second.",
        options: &[("single", "Tap"), ("double", "Double tap")],
    },
    WristGesture {
        id: "roll",
        name: "Roll",
        how: "Twist your wrist quickly about your forearm, like turning a key.",
        options: &[
            ("clockwise", "Clockwise"),
            ("counterClockwise", "Counter-clockwise"),
        ],
    },
    WristGesture {
        id: "pitch",
        name: "Pitch",
        how: "Nod your hand up or down at the wrist, like a wave.",
        options: &[("up", "Up"), ("down", "Down")],
    },
];

/// The built-in gesture a hold step depends on (`heuristicOf`).
fn heuristic_of(hold: &str) -> Option<&'static str> {
    if hold == "stemButton" {
        return None;
    }
    Some(if hold.starts_with("shake") {
        "shake"
    } else if hold == "wiggle" {
        "wiggle"
    } else if hold == "hammer" {
        "hammer"
    } else if hold.starts_with("swipe") {
        "swipe"
    } else if hold == "tap" || hold == "doubleTap" {
        "tap"
    } else if hold.starts_with("roll") {
        "roll"
    } else {
        "pitch"
    })
}

fn enabled_names(recipes: &[Value], uses: impl Fn(&Value) -> bool) -> Vec<String> {
    recipes
        .iter()
        .filter(|r| bool_at(r, "enabled") == Some(true) && list_at(r, "stages").iter().any(&uses))
        .filter_map(|r| str_at(r, "name").map(str::to_string))
        .collect()
}

/// The model labels a step needs (`stageLabels`).
pub fn stage_labels(stage: &Value) -> Vec<String> {
    let keys: &[&str] = match str_at(stage, "kind") {
        Some("model") => &["label"],
        Some("modelPair") => &["startLabel", "endLabel"],
        Some("pointer") => &["pressLabel", "holdLabel", "releaseLabel"],
        _ => &[],
    };
    keys.iter()
        .filter_map(|k| str_at(stage, k).map(str::to_string))
        .collect()
}

fn chip(text: &str, lit: bool) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(5.))
        .border_1()
        .border_color(if lit { NERV.green } else { NERV.frame })
        .when(lit, |this| this.bg(NERV.green).text_color(NERV.bg))
        .when(!lit, |this| this.text_color(NERV.text))
        .font_family(font::MONO)
        .text_size(px(12.5))
        .child(text.to_string())
        .into_any_element()
}

fn card(name: &str, badge: AnyElement, lit: bool) -> gpui::Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(16.))
        .min_w(px(260.))
        .flex_1()
        .bg(if lit { NERV.lit } else { NERV.surface })
        .border_1()
        .border_color(if lit { NERV.green } else { NERV.frame })
        .child(ui::brackets())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(ui::strong(name.to_string()))
                .child(badge),
        )
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let s = &shell.snapshot;
    let seen = &shell.states.seen;
    let now = Instant::now();
    let recipes = list_at(&s.automation, "recipes").to_vec();
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Gestures",
        "Try each gesture: it lights up when recognised. Nothing here controls your computer.",
        None,
    ));
    if !s.watch_connected() {
        page = page.child(ui::alert(
            "The watch is not connected, so the wrist gestures and the STEM button cannot be recognised. Connect it on the Watch tab.",
        ));
    }

    // Watch gestures.
    let stem_down = str_at(&s.watch, "lastButtonState") == Some("down");
    let stem_users = enabled_names(&recipes, |st| {
        str_at(st, "kind") == Some("hold") && str_at(st, "hold") == Some("stemButton")
    });
    let mut cards: Vec<AnyElement> = vec![
        card(
            "STEM button",
            ui::badge(
                if stem_down { "Held" } else { "Released" },
                if stem_down {
                    Badge::Default
                } else {
                    Badge::Secondary
                },
            )
            .into_any_element(),
            stem_down,
        )
        .child(ui::text(
            "Press and hold the button on the watch. It lights while it is held.",
            13.,
            NERV.muted,
        ))
        .when(!stem_users.is_empty(), |this| {
            this.child(ui::text(
                format!("Used by: {}.", stem_users.join(", ")),
                12.,
                NERV.muted,
            ))
        })
        .into_any_element(),
    ];
    for gesture in WRIST_GESTURES {
        let on_now =
            bool_at(&s.settings, &format!("heuristicGestures.{}", gesture.id)) != Some(false);
        let last = seen.last.get(gesture.id);
        let lit = last.is_some_and(|l| now.duration_since(l.2) < FLASH);
        let users = enabled_names(&recipes, |st| {
            str_at(st, "kind") == Some("hold")
                && heuristic_of(str_at(st, "hold").unwrap_or("")) == Some(gesture.id)
        });
        let mut chips = div().flex().flex_wrap().gap(px(8.));
        for (id, label) in gesture.options {
            chips = chips.child(chip(label, lit && last.is_some_and(|l| l.0 == *id)));
        }
        let mut note = match last {
            Some((_, count, _)) => format!(
                "Recognised {count} time{} this session.",
                if *count == 1 { "" } else { "s" }
            ),
            None => "Not recognised yet this session.".into(),
        };
        if !on_now {
            note.push_str(" Switch it on under Settings → Built-in gestures.");
        }
        if !users.is_empty() {
            note.push_str(&format!(" Used by: {}.", users.join(", ")));
        }
        cards.push(
            card(
                gesture.name,
                ui::badge(
                    if on_now { "On" } else { "Off in Settings" },
                    if on_now {
                        Badge::Default
                    } else {
                        Badge::Secondary
                    },
                )
                .into_any_element(),
                lit,
            )
            .child(ui::text(gesture.how, 13., NERV.muted))
            .child(chips)
            .child(ui::text(note, 12., NERV.muted))
            .into_any_element(),
        );
    }
    page = page.child(
        modules
            .module(
                "Watch gestures",
                Some("Built in and rule-based. Tune them under Settings.".into()),
                Some(
                    ui::button(
                        "gestures-settings",
                        "Open Settings",
                        Variant::Outline,
                        true,
                        on(cx.listener(|shell, _, _, cx| shell.select(Page::Settings, cx))),
                    )
                    .into_any_element(),
                ),
            )
            .child(ui::body().child(ui::columns(3, cards))),
    );

    // Head locations.
    let active = str_at(&s.calibration, "activeTarget").map(str::to_string);
    let targets: Vec<&Value> = list_at(&s.calibration, "targets")
        .iter()
        .filter(|t| bool_at(t, "calibrated") == Some(true))
        .collect();
    let locations = if targets.is_empty() {
        ui::hint("No location is calibrated yet. Calibrate one on the Headphones tab.")
    } else {
        let mut chips = div().flex().flex_wrap().gap(px(8.));
        for t in targets {
            chips = chips.child(chip(
                str_at(t, "name").unwrap_or(""),
                active.as_deref() == str_at(t, "id"),
            ));
        }
        chips
    };
    page = page.child(
        modules
            .module("Head locations", Some("The places you can look at to start a recipe. The one you are looking at lights up.".into()), None)
            .child(ui::body().child(locations)),
    );

    // Model gestures.
    let runtime = &s.runtime;
    let loaded: Vec<String> = list_at(runtime, "loadedLabels")
        .iter()
        .filter_map(|l| l.as_str().map(str::to_string))
        .collect();
    let mode = str_at(runtime, "mode").unwrap_or("off");
    let mut body = ui::body();
    if mode == "off" && !loaded.is_empty() {
        body = body.child(ui::alert(
            "The model runtime is Off, so nothing is being scored. Set it to Monitor in Model Lab to try these without anything acting.",
        ));
    }
    for warning in list_at(runtime, "inputWarnings") {
        let share = f64_at(warning, "unfamiliarShare").unwrap_or(0.) * 100.;
        let worst: Vec<String> = list_at(warning, "worst")
            .iter()
            .map(|i| {
                format!(
                    "{} is {:.2}; in training it was {:.2} to {:.2}.",
                    str_at(i, "name").unwrap_or(""),
                    f64_at(i, "value").unwrap_or(0.),
                    f64_at(i, "low").unwrap_or(0.),
                    f64_at(i, "high").unwrap_or(0.)
                )
            })
            .collect();
        body = body.child(ui::warning(
            format!("{} is seeing values it was never trained on", str_at(warning, "modelId").unwrap_or("A model")),
            Some(format!(
                "For about {share:.0}% of the last few seconds, an input of this model has been far outside the range it had in the model's training recordings, so what it scores means little right now: it may fire on everything, or on nothing. {} Usually the watch sits differently or touches the skin less well than in the training recordings. Check the fit, or train on recordings made the way you wear it now.",
                worst.join(" ")
            )
            .into()),
        ));
    }
    if loaded.is_empty() {
        body = body.child(ui::hint("No model is loaded. Import one in Model Lab, then approve and activate it, and it will show up here."));
    } else {
        let mut cards = Vec::new();
        for label in &loaded {
            let score = f64_at(runtime, &format!("lastScores.{label}"));
            let detected = seen.detected.contains(label);
            let (count, at) = seen
                .detections
                .get(label)
                .map_or((0, None), |d| (d.0, Some(d.1)));
            let lit = detected || at.is_some_and(|a| now.duration_since(a) < FLASH);
            let users = enabled_names(&recipes, |st| stage_labels(st).contains(label));
            let mut note = match score {
                None => "No score yet.".to_string(),
                Some(sc) => format!("Score {:.0}%.", sc * 100.),
            };
            note.push_str(&format!(
                " Detected {count} time{} this session.",
                if count == 1 { "" } else { "s" }
            ));
            if !users.is_empty() {
                note.push_str(&format!(" Used by: {}.", users.join(", ")));
            }
            cards.push(
                card(
                    label,
                    ui::badge(
                        if detected { "Detected" } else { "Not detected" },
                        if detected {
                            Badge::Default
                        } else {
                            Badge::Secondary
                        },
                    )
                    .into_any_element(),
                    lit,
                )
                .child(ui::meter(score.unwrap_or(0.) as f32, lit))
                .child(ui::text(note, 12., NERV.muted))
                .into_any_element(),
            );
        }
        body = body.child(ui::columns(3, cards));
    }
    page = page.child(
        modules
            .module(
                "Model gestures",
                Some("Active models you trained or imported, one per label.".into()),
                Some(
                    ui::button(
                        "gestures-model-lab",
                        "Open Model Lab",
                        Variant::Outline,
                        true,
                        on(cx.listener(|shell, _, _, cx| shell.select(Page::ModelLab, cx))),
                    )
                    .into_any_element(),
                ),
            )
            .child(body),
    );
    let _ = (alpha, recipe_model::is_trigger);
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gestures_and_detections_are_counted() {
        let mut seen = Seen::default();
        seen.take("automation-swipe", &json!("left"));
        seen.take("automation-swipe", &json!("right"));
        seen.take(
            "label-detections",
            &json!({ "events": [{ "kind": "rising", "label": "pinch_in" }] }),
        );
        assert_eq!(seen.last["swipe"].0, "right");
        assert_eq!(seen.last["swipe"].1, 2);
        assert!(seen.detected.contains("pinch_in"));
        seen.take(
            "label-detections",
            &json!({ "events": [{ "kind": "falling", "label": "pinch_in" }] }),
        );
        assert!(!seen.detected.contains("pinch_in"));
        assert!(seen.lit());
        assert_eq!(heuristic_of("doubleTap"), Some("tap"));
        assert_eq!(
            stage_labels(&json!({ "kind": "modelPair", "startLabel": "a", "endLabel": "b" })),
            ["a", "b"]
        );
    }
}
