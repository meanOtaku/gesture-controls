//! Overview (`Dashboard.tsx` with `view="main"`): the devices at a glance, the setup checklist, the trained models,
//! making a model, and the gesture recipes with what they did just now.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{self, bool_at, list_at, str_at};
use crate::nav::Page;
use crate::recipe_model;
use crate::shell::Shell;
use crate::theme::NERV;
use crate::ui::{self, Badge, Modules, Variant, on};

#[derive(Default)]
pub struct State {
    pub steps_open: bool,
    /// The model workflow's counts: recorder recordings, datasets, models, final tests. Loaded once per visit.
    pub workflow: Option<Workflow>,
    pub loading: bool,
}

#[derive(Clone)]
pub struct Workflow {
    pub recorder: usize,
    pub datasets: Vec<Value>,
    pub models: usize,
    pub tests: usize,
}

struct Step {
    key: &'static str,
    title: &'static str,
    status: String,
    complete: bool,
    page: Page,
    action: &'static str,
}

const ENOUGH_RECORDINGS: usize = 4;

fn review_status(dataset: &Value) -> Option<&str> {
    str_at(dataset, "review.status")
}

/// `hasProblem` of `recordingFilters.ts`: a quality or gap warning, or a copy of another recording.
fn has_problem(dataset: &Value, all: &[Value]) -> bool {
    crate::recordings::describe_quality(dataset).is_some_and(|(_, warn)| warn)
        || crate::recordings::describe_gaps(dataset).is_some_and(|(_, warn)| warn)
        || !crate::recordings::same_data_as(dataset, all).is_empty()
}

fn workflow_steps(w: &Workflow) -> Vec<Step> {
    let n = w.datasets.len();
    let reviewed = w
        .datasets
        .iter()
        .filter(|d| review_status(d) == Some("reviewed"))
        .count();
    let needs_work = w
        .datasets
        .iter()
        .filter(|d| review_status(d) == Some("needs_work"))
        .count();
    let problems = w
        .datasets
        .iter()
        .filter(|d| has_problem(d, &w.datasets))
        .count();
    let sealed = w
        .datasets
        .iter()
        .filter(|d| bool_at(d, "sealed") == Some(true))
        .count();
    let plural = |count: usize, one: &str, many: &str| {
        if count == 1 {
            one.to_string()
        } else {
            many.to_string()
        }
    };
    vec![
        Step {
            key: "record",
            title: "Record",
            status: format!(
                "{} from the Recorder, {n} in Recordings{}.",
                w.recorder,
                if n < ENOUGH_RECORDINGS {
                    format!(": record at least {ENOUGH_RECORDINGS}, in different conditions")
                } else {
                    String::new()
                }
            ),
            complete: n >= ENOUGH_RECORDINGS,
            page: Page::Recorder,
            action: "Record →",
        },
        Step {
            key: "label",
            title: "Label",
            status: if n == 0 {
                "Nothing to label yet.".into()
            } else {
                format!(
                    "{reviewed} of {n} reviewed{}.",
                    if needs_work > 0 {
                        format!(", {needs_work} need work")
                    } else {
                        String::new()
                    }
                )
            },
            complete: n > 0 && reviewed == n,
            page: Page::Labelling,
            action: "Label →",
        },
        Step {
            key: "clean",
            title: "Clean",
            status: if problems == 0 {
                "Nothing to fix.".into()
            } else {
                format!(
                    "{problems} recording{} something to fix: copies, poor contact, stalls or short holds.",
                    plural(problems, " has", "s have")
                )
            },
            complete: n > 0 && problems == 0,
            page: Page::Datasets,
            action: "See recordings →",
        },
        Step {
            key: "train",
            title: "Train",
            status: if w.models == 0 {
                "No model yet.".into()
            } else {
                format!("{} model{}.", w.models, plural(w.models, "", "s"))
            },
            complete: w.models > 0,
            page: Page::ModelLab,
            action: "Train →",
        },
        Step {
            key: "test",
            title: "Final test",
            status: if sealed == 0 {
                "No day sealed for it yet.".into()
            } else {
                format!(
                    "{sealed} sealed recording{}, {} test{} so far.",
                    plural(sealed, "", "s"),
                    w.tests,
                    plural(w.tests, "", "s")
                )
            },
            complete: w.tests > 0,
            page: Page::ModelLab,
            action: "Final test →",
        },
    ]
}

fn load_workflow(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.overview.loading = true;
    let host = shell.host.clone();
    let loading = cx.background_executor().spawn(async move {
        let count = |name: &str| {
            crate::invoke::call(&host, name)
                .ok()
                .and_then(|v| v.as_array().map(Vec::len))
                .unwrap_or(0)
        };
        let datasets = crate::invoke::call(&host, "list_model_datasets")
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        Workflow {
            recorder: count("list_recording_bundles"),
            datasets,
            models: count("list_label_models"),
            tests: count("list_sealed_tests"),
        }
    });
    cx.spawn(async move |this, cx| {
        let workflow = loading.await;
        this.update(cx, |shell, cx| {
            shell.states.overview.workflow = Some(workflow);
            shell.states.overview.loading = false;
            cx.notify();
        })
        .ok();
    })
    .detach();
}

fn device_card(label: &str, value: &str, small: &str) -> AnyElement {
    ui::panel()
        .flex_1()
        .gap(px(8.))
        .child(ui::label(label.to_string()))
        .child(ui::readout(value.to_string(), 42.))
        .child(ui::text(small.to_string(), 12.5, NERV.muted))
        .into_any_element()
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    if shell.states.overview.workflow.is_none() && !shell.states.overview.loading {
        load_workflow(shell, cx);
    }
    let s = &shell.snapshot;
    let connected = s.head_connected;
    let watch_connected = s.watch_connected();
    let calibrated = bool_at(&s.calibration, "requiresRecalibration") == Some(false);
    let gesture_ready = connected && calibrated && watch_connected;
    let device_name = str_at(&s.head_pose, "device").map(str::to_string);
    let mut modules = Modules::default();

    // The devices at a glance.
    let cards = div()
        .flex()
        .gap(px(16.))
        .child(device_card(
            "Headphones",
            if connected { "Connected" } else { "Waiting" },
            device_name.as_deref().unwrap_or("Sony bridge not detected"),
        ))
        .child(device_card(
            "Galaxy Watch",
            if watch_connected {
                "Connected"
            } else {
                "Waiting"
            },
            if watch_connected {
                "Streaming to this desktop"
            } else {
                "Searching for desktop"
            },
        ))
        .child(device_card(
            "Volume gesture",
            if gesture_ready {
                "Ready"
            } else if watch_connected {
                "Watch only"
            } else {
                "Set up"
            },
            if !watch_connected {
                "Connect the Watch to begin"
            } else if !connected {
                "Wrist gestures work now; headphones add head locations"
            } else if !calibrated {
                "Capture your two head positions"
            } else {
                "Look top-right to open the knob"
            },
        ));

    // The setup checklist.
    let steps: [(&str, bool, &str, &str, Page, &str); 3] = [
        (
            "Connect your Galaxy Watch",
            watch_connected,
            "Open the Watch app and enable streaming. It connects over Bluetooth by default; Wi-Fi is under Settings → Watch.",
            "watch",
            Page::Watch,
            "Check Watch →",
        ),
        (
            "Connect your headphones (optional)",
            connected,
            "Only for recipes that start by looking somewhere. Connect your headset in Bluetooth settings.",
            "headphones",
            Page::Headphone,
            "Check headphones →",
        ),
        (
            "Set your head positions (optional)",
            connected && calibrated,
            "Capture the screen center, then the top-right corner. Hold still for each capture.",
            "calibration",
            Page::Headphone,
            "Open calibration →",
        ),
    ];
    let done = steps.iter().filter(|s| s.1).count();
    let step_list = {
        let mut list = div().flex().flex_col();
        for (index, (title, complete, description, key, page, action)) in steps.iter().enumerate() {
            let page = *page;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .py(px(20.))
                    .border_t_1()
                    .border_color(data_line())
                    .child(
                        div()
                            .flex_none()
                            .size(px(34.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_1()
                            .border_color(if *complete { NERV.green } else { NERV.frame })
                            .text_color(if *complete { NERV.green } else { NERV.text })
                            .font_family(crate::theme::font::MONO_BOLD)
                            .child(if *complete {
                                "✓".to_string()
                            } else {
                                (index + 1).to_string()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .flex_1()
                            .child(ui::strong(title.to_string()))
                            .child(ui::text(description.to_string(), 14., NERV.text)),
                    )
                    .child(ui::button(
                        SharedString::from(format!("setup-{key}")),
                        action.to_string(),
                        Variant::Outline,
                        true,
                        on(cx.listener(move |shell, _, _, cx| shell.select(page, cx))),
                    )),
            );
        }
        list
    };
    let guide = if connected {
        "Look top-right to show the knob. Hold the Watch button, rotate your wrist, then release. Press Escape to hide the knob. On macOS, the arrow or +/- keys also change the volume while the knob is visible."
    } else {
        "With the watch alone: make a recipe from a shake, a tap or a hammer on your palm under Recipes, and try each gesture under Gestures. A double tap can switch a volume dial on and off."
    };
    let guide_box = div()
        .p(px(16.))
        .bg(crate::theme::alpha(NERV.cyan, 0.04))
        .child(ui::text(guide, 14., NERV.text));
    let checklist = if watch_connected {
        let steps_open = shell.states.overview.steps_open;
        ui::panel()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(ui::strong(if gesture_ready {
                        "You’re ready to take control."
                    } else {
                        "The watch is ready."
                    }))
                    .child(ui::text(
                        if connected {
                            if calibrated {
                                "Headphones and head positions too."
                            } else {
                                "Headphones connected; head positions not captured yet."
                            }
                        } else {
                            "Headphones are optional, for recipes that start by looking somewhere."
                        },
                        14.,
                        NERV.text,
                    )),
            )
            .child(guide_box)
            .child(ui::disclosure(
                "setup-steps",
                format!("Setup steps ({done} / 3 done)"),
                steps_open,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.overview.steps_open = !shell.states.overview.steps_open;
                    cx.notify();
                })),
                move || step_list.into_any_element(),
            ))
            .into_any_element()
    } else {
        modules
            .module(
                "Get your devices ready",
                Some("Your next steps".into()),
                Some(
                    ui::badge(format!("{done} / 3 complete"), Badge::Secondary).into_any_element(),
                ),
            )
            .child(ui::body().child(step_list).child(guide_box))
            .into_any_element()
    };

    // Trained models.
    let models = list_at(&shell.snapshot.models, "");
    let active: Vec<String> = models
        .iter()
        .filter(|m| str_at(m, "state") == Some("active"))
        .map(|m| format!("{} ({})", str_at(m, "label").unwrap_or("?"), model_name(m)))
        .collect();
    let models_card = modules
        .module(
            "Trained models",
            Some(if active.is_empty() {
                "No model is active.".into()
            } else {
                format!("Active: {}.", active.join(", ")).into()
            }),
            Some(
                ui::button(
                    "overview-model-lab",
                    "Model Lab →",
                    Variant::Outline,
                    true,
                    on(cx.listener(|shell, _, _, cx| shell.select(Page::ModelLab, cx))),
                )
                .into_any_element(),
            ),
        )
        .child(
            ui::body().child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(16.))
                    .child(div().min_w(px(256.)).flex_1().child(shell.runtime_switch(
                        "page-runtime",
                        false,
                        cx,
                    )))
                    .when_some(shell.readiness_light(), |this, light| this.child(light)),
            ),
        );

    // Making a model.
    let workflow_card = shell.states.overview.workflow.clone().map(|w| {
        let steps = workflow_steps(&w);
        let complete = steps.iter().filter(|s| s.complete).count();
        let first_unreviewed = w
            .datasets
            .iter()
            .find(|d| data::at(d, "review").is_null())
            .is_some();
        let next = steps.into_iter().find(|s| !s.complete);
        let body = match next {
            Some(step) => {
                let page = step.page;
                let label = if step.key == "label" && first_unreviewed {
                    "Label the next →"
                } else {
                    step.action
                };
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(ui::strong(format!("Next: {}.", step.title)))
                            .child(ui::text(step.status, 14., NERV.text)),
                    )
                    .child(ui::button(
                        "workflow-next",
                        label,
                        Variant::Primary,
                        true,
                        on(cx.listener(move |shell, _, _, cx| shell.select(page, cx))),
                    ))
            }
            None => div().child(ui::text("Every step is done.", 14., NERV.text)),
        };
        modules
            .module(
                "Making a model",
                Some(
                    "Record, label, clean, train, then test on a day the model has never seen."
                        .into(),
                ),
                Some(ui::badge(format!("{complete} / 5"), Badge::Secondary).into_any_element()),
            )
            .child(ui::body().child(body))
    });

    // Gesture recipes.
    let recipes_card =
        (!shell.snapshot.automation.is_null()).then(|| recipes_card(shell, &mut modules, cx));

    ui::page()
        .child(ui::hero(
            "Control center",
            "Your devices and gestures at a glance.",
            Some(ui::connection(
                connected,
                if connected {
                    "Bridge connected"
                } else {
                    "Waiting for Sony bridge"
                },
            )),
        ))
        .child(cards)
        .child(checklist)
        .child(models_card)
        .when_some(workflow_card, |this, card| this.child(card))
        .when_some(recipes_card, |this, card| this.child(card))
        .into_any_element()
}

fn data_line() -> gpui::Hsla {
    crate::theme::alpha(NERV.text, 0.07)
}

/// `modelName` of `labelModels.ts`: the model's own name, or its version.
pub fn model_name(model: &Value) -> String {
    str_at(model, "name")
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| str_at(model, "version").map(|v| format!("v{v}")))
        .or_else(|| data::f64_at(model, "version").map(|v| format!("v{v}")))
        .unwrap_or_else(|| "model".into())
}

/// The recipes with their switches, the conflicts holding some off, and what they did just now.
pub fn recipes_card(shell: &Shell, modules: &mut Modules, cx: &mut Context<Shell>) -> gpui::Div {
    let automation = &shell.snapshot.automation;
    let calibration = &shell.snapshot.calibration;
    let names = recipe_model::location_namer(calibration);
    let recipes = list_at(automation, "recipes");
    let name_of = |id: &str| {
        recipes
            .iter()
            .find(|r| str_at(r, "id") == Some(id))
            .and_then(|r| str_at(r, "name"))
            .unwrap_or("A removed recipe")
            .to_string()
    };
    let mut body = ui::body().gap(px(12.));
    for conflict in list_at(automation, "conflicts") {
        let resource = str_at(conflict, "resource").unwrap_or("the same thing");
        let first = name_of(str_at(conflict, "first").unwrap_or(""));
        let second = name_of(str_at(conflict, "second").unwrap_or(""));
        body = body.child(ui::warning(
            format!("These gestures are fighting over {resource}"),
            Some(format!("“{first}” and “{second}” both control {resource}, so neither will work. Switch one of them off.").into()),
        ));
    }
    let blocked: Vec<&str> = list_at(automation, "blocked")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut list = div().flex().flex_col().gap(px(12.));
    for recipe in recipes {
        let id = str_at(recipe, "id").unwrap_or("").to_string();
        let name = str_at(recipe, "name").unwrap_or("").to_string();
        let enabled = bool_at(recipe, "enabled").unwrap_or(false);
        let pending = shell.pending.contains(&format!("recipe:{id}"));
        let use_ = shell.states.activity.by_recipe.get(&id).cloned();
        let in_use = use_.as_ref().is_some_and(|u| u.0);
        let toggle_id = id.clone();
        list = list.child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(12.))
                .p(px(4.))
                .when(in_use, |this| {
                    this.bg(NERV.lit).border_1().border_color(NERV.green)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(ui::text(name.clone(), 14., NERV.text))
                                .when(blocked.contains(&id.as_str()), |this| {
                                    this.child(ui::badge("Paused: conflict", Badge::Destructive))
                                })
                                .when(in_use, |this| {
                                    this.child(ui::badge("In use", Badge::Default))
                                }),
                        )
                        .child(ui::text(
                            recipe_model::describe_recipe(recipe, &names, &|g| g.to_string()),
                            12.,
                            NERV.muted,
                        ))
                        .when_some(use_.filter(|u| u.1 > 0), |this, (_, uses, last)| {
                            this.child(ui::text(
                                format!(
                                    "Used {uses} time{} this session, last at {}.",
                                    if uses == 1 { "" } else { "s" },
                                    last.unwrap_or_default()
                                ),
                                12.,
                                NERV.muted,
                            ))
                        }),
                )
                .child(ui::switch(
                    SharedString::from(format!("recipe-switch-{id}")),
                    enabled,
                    !pending,
                    on(cx.listener(move |shell, _, _, cx| {
                        let id = toggle_id.clone();
                        shell.invoke_into(
                            "set_recipe_enabled",
                            json!({ "id": id, "enabled": !enabled }),
                            data::event::AUTOMATION,
                            format!("recipe:{id}"),
                            cx,
                        );
                    })),
                )),
        );
    }
    body = body.child(list);
    let recent = &shell.states.activity.recent;
    let mut just_now = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(ui::strong("Just now"));
    if recent.is_empty() {
        just_now = just_now.child(ui::hint(
            "Nothing yet this session. When a recipe starts, lets go or fires, it shows here, so you can see whether a gesture did what you meant.",
        ));
    } else {
        let mut lines = div().flex().flex_col().gap(px(4.));
        for (recipe, moment, at) in recent {
            let moment = match moment.as_str() {
                "started" => "started",
                "ended" => "let go",
                _ => "fired",
            };
            lines = lines.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(ui::mono(at.clone(), NERV.muted))
                    .child(ui::text(
                        format!("{} {moment}", name_of(recipe)),
                        14.,
                        NERV.text,
                    )),
            );
        }
        just_now = just_now.child(
            div()
                .id("recent-activity")
                .max_h(px(160.))
                .overflow_y_scroll()
                .child(lines),
        );
    }
    just_now = just_now.child(shell.miss_buttons(cx));
    modules
        .module(
            "Gesture recipes",
            Some("What your gestures control, and what they are doing right now".into()),
            None,
        )
        .child(body.child(just_now))
}
