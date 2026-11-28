//! Labels (`LabelsPage.tsx`, `LabelCoverage.tsx`, `labelCascade.ts`, `CascadePanel.tsx`): every label, how much uses
//! it, and adding, editing, archiving, restoring and deleting one. Archiving or deleting a label in use takes what uses
//! it along, after a preview that says exactly what will happen; a delete asks for the label's id to be typed.

use std::collections::{BTreeMap, HashMap};

use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, f64_at, list_at, str_at};
use crate::input::TextInput;
use crate::nav::Page;
use crate::pages::gestures::stage_labels;
use crate::recordings::{dataset_labels, recording_name};
use crate::shell::{Shell, ToastKind};
use crate::theme::{NERV, font};
use crate::ui::{self, Badge, Modules, Variant, on};

const LABEL_COLOR: &str = "#65e6ff";
const MAX_LABEL_CHARS: usize = 48;
const PHASES: &[&str] = &["start", "hold", "end"];

/// Everything that refers to labels, read once per visit and after each change.
#[derive(Default, Clone)]
pub struct Catalogue {
    pub labels: Vec<Value>,
    pub datasets: Vec<Value>,
    pub gestures: Vec<Value>,
    pub bundles: Vec<Value>,
    pub recipes: Vec<Value>,
    pub registry: Value,
}

pub struct State {
    pub catalogue: Option<Catalogue>,
    pub loading: bool,
    pub error: Option<String>,
    pub adding: bool,
    pub new_name: Entity<TextInput>,
    pub new_notes: Entity<TextInput>,
    pub new_role: &'static str,
    pub form_error: Option<String>,
    pub editing: Option<String>,
    pub edit_name: Entity<TextInput>,
    pub edit_notes: Entity<TextInput>,
    pub edit_role: String,
    pub show_archived: bool,
    pub open_usage: Option<String>,
    pub cascade: Option<Plan>,
    pub cascade_typed: Entity<TextInput>,
    pub progress: Option<(usize, usize)>,
    pub cascade_failure: Option<String>,
    pub saving: bool,
}

impl State {
    pub fn new(_window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            catalogue: None,
            loading: false,
            error: None,
            adding: false,
            new_name: Shell::new_input("e.g. Snap fingers", "", cx),
            new_notes: Shell::new_input("How you perform it", "", cx),
            new_role: "positiveGesture",
            form_error: None,
            editing: None,
            edit_name: Shell::new_input("Name", "", cx),
            edit_notes: Shell::new_input("Notes", "", cx),
            edit_role: "positiveGesture".into(),
            show_archived: false,
            open_usage: None,
            cascade: None,
            cascade_typed: Shell::new_input("", "", cx),
            progress: None,
            cascade_failure: None,
            saving: false,
        }
    }
}

/// `labelIdFromName`: a lowercase slug, starting with a letter.
pub fn label_id_from_name(name: &str) -> Option<String> {
    let mut slug = String::new();
    let mut gap = false;
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !slug.is_empty() {
                slug.push('_');
            }
            gap = false;
            slug.push(c);
        } else {
            gap = true;
        }
    }
    let slug: String = slug
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect::<String>()
        .trim_end_matches('_')
        .to_string();
    if slug.is_empty() {
        return None;
    }
    Some(if slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug
    } else {
        format!("l_{slug}").chars().take(MAX_LABEL_CHARS).collect()
    })
}

/// `isGesture`: a gesture of your own (not a standard label, not a phase of another).
pub fn is_gesture(label: &Value) -> bool {
    str_at(label, "role") == Some("positiveGesture")
        && bool_at(label, "standard") != Some(true)
        && str_at(label, "parent").is_none()
}

/// `inTreeOrder`: each gesture followed by its phases (start, hold, end).
pub fn in_tree_order(labels: &[Value]) -> Vec<(Value, usize)> {
    let ids: Vec<&str> = labels.iter().filter_map(|l| str_at(l, "id")).collect();
    let mut out = Vec::new();
    for label in labels {
        if str_at(label, "parent").is_some_and(|p| ids.contains(&p)) {
            continue;
        }
        out.push((label.clone(), 0));
        let id = str_at(label, "id");
        let mut children: Vec<&Value> = labels
            .iter()
            .filter(|l| str_at(l, "parent").is_some() && str_at(l, "parent") == id)
            .collect();
        children.sort_by_key(|l| {
            PHASES
                .iter()
                .position(|p| Some(*p) == str_at(l, "phase"))
                .unwrap_or(9)
        });
        out.extend(children.into_iter().map(|c| (c.clone(), 1)));
    }
    out
}

/// Where a label is used (`usageOf`).
struct Usage {
    recordings: usize,
    training: Vec<String>,
    gestures: Vec<String>,
    models: Vec<String>,
    recipes: Vec<String>,
    projects: f64,
    runs: f64,
    mentioned_in: Vec<String>,
}

impl Usage {
    fn count(&self) -> usize {
        self.recordings
            + self.training.len()
            + self.gestures.len()
            + self.models.len()
            + self.recipes.len()
            + self.projects as usize
            + self.mentioned_in.len()
    }
}

fn gesture_label(gesture: &Value) -> Option<&str> {
    str_at(gesture, "labelId")
}

/// `recipesUsing`: recipes with a model step for the label, or a camera step for one of its gestures.
fn recipes_using<'a>(id: &str, c: &'a Catalogue) -> Vec<&'a Value> {
    let gesture_ids: Vec<&str> = c
        .gestures
        .iter()
        .filter(|g| gesture_label(g) == Some(id))
        .filter_map(|g| str_at(g, "id"))
        .collect();
    c.recipes
        .iter()
        .filter(|r| {
            list_at(r, "stages").iter().any(|s| {
                stage_labels(s).iter().any(|l| l == id)
                    || (str_at(s, "kind") == Some("camera")
                        && str_at(s, "gesture").is_some_and(|g| gesture_ids.contains(&g)))
            })
        })
        .collect()
}

fn usage_of(id: &str, c: &Catalogue, models: &[Value]) -> Usage {
    let history = &c.registry[id];
    let mentioned_in: Vec<String> = c
        .registry
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(other, u)| {
                    other.as_str() != id
                        && list_at(u, "mappedIn")
                            .iter()
                            .any(|x| x.as_str() == Some(id))
                })
                .map(|(other, _)| other.clone())
                .collect()
        })
        .unwrap_or_default();
    let _ = &mentioned_in;
    Usage {
        recordings: c
            .bundles
            .iter()
            .filter(|b| {
                list_at(b, "labelIds")
                    .iter()
                    .any(|l| l.as_str() == Some(id))
            })
            .count(),
        training: c
            .datasets
            .iter()
            .filter(|d| dataset_labels(d).iter().any(|l| l == id))
            .map(recording_name)
            .collect(),
        gestures: c
            .gestures
            .iter()
            .filter(|g| gesture_label(g) == Some(id))
            .filter_map(|g| str_at(g, "name").map(str::to_string))
            .collect(),
        models: models
            .iter()
            .filter(|m| str_at(m, "label") == Some(id))
            .map(|m| {
                format!(
                    "{} ({})",
                    str_at(m, "id")
                        .unwrap_or("")
                        .chars()
                        .take(8)
                        .collect::<String>(),
                    str_at(m, "state").unwrap_or("")
                )
            })
            .collect(),
        recipes: recipes_using(id, c)
            .iter()
            .filter_map(|r| str_at(r, "name").map(str::to_string))
            .collect(),
        projects: f64_at(history, "projects").unwrap_or(0.),
        runs: f64_at(history, "runs").unwrap_or(0.),
        mentioned_in: list_at(history, "mappedIn")
            .iter()
            .filter_map(|m| m.as_str().map(str::to_string))
            .collect(),
    }
}

/// One step of archiving, deleting or restoring a label (`CascadeStep`): the command and its arguments, and what it
/// is, for the message when it fails.
#[derive(Clone, Debug)]
pub struct Step {
    pub command: &'static str,
    pub args: Value,
    pub what: String,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: &'static str,
    pub label: String,
    pub steps: Vec<Step>,
    pub lines: Vec<String>,
    pub blockers: Vec<String>,
    pub blocked_by: Vec<String>,
}

fn step(command: &'static str, args: Value, what: impl Into<String>) -> Step {
    Step {
        command,
        args,
        what: what.into(),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("“{n}”"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The moves that take a model to Archived: the lifecycle only allows some directly.
fn archive_path(model: &Value) -> Vec<Step> {
    let id = str_at(model, "id").unwrap_or("").to_string();
    let to = |state: &str| {
        step(
            "set_label_model_state",
            json!({ "id": id, "state": state }),
            format!("moving a model to {state}"),
        )
    };
    match str_at(model, "state").unwrap_or("") {
        "draft" => vec![to("evaluated"), to("archived")],
        "evaluated" | "approved" => vec![to("archived")],
        "active" => vec![
            step(
                "deactivate_label_model",
                json!({ "label": str_at(model, "label") }),
                "deactivating the model",
            ),
            to("archived"),
        ],
        _ => Vec::new(),
    }
}

/// `planCascade`.
pub fn plan(mode: &'static str, id: &str, c: &Catalogue, models: &[Value]) -> Plan {
    let mut steps = Vec::new();
    let mut lines = Vec::new();
    let mut blockers = Vec::new();
    let mut blocked_by = Vec::new();
    let mine: Vec<&Value> = models
        .iter()
        .filter(|m| str_at(m, "label") == Some(id))
        .collect();
    let live: Vec<&Value> = mine
        .iter()
        .copied()
        .filter(|m| str_at(m, "state") != Some("archived"))
        .collect();
    let label = c.labels.iter().find(|l| str_at(l, "id") == Some(id));
    if mode == "restore" {
        let log = label
            .map(|l| &l["archiveLog"])
            .cloned()
            .unwrap_or(Value::Null);
        let in_log =
            |key: &str, v: Option<&str>| list_at(&log, key).iter().any(|x| x.as_str() == v);
        let recipes: Vec<&Value> = c
            .recipes
            .iter()
            .filter(|r| in_log("disabledRecipes", str_at(r, "id")))
            .collect();
        for r in &recipes {
            steps.push(step(
                "set_recipe_enabled",
                json!({ "id": str_at(r, "id"), "enabled": true }),
                format!("switching on “{}”", str_at(r, "name").unwrap_or("")),
            ));
        }
        let back: Vec<&&Value> = mine
            .iter()
            .filter(|m| {
                str_at(m, "state") == Some("archived") && in_log("archivedModels", str_at(m, "id"))
            })
            .collect();
        for m in &back {
            steps.push(step(
                "set_label_model_state",
                json!({ "id": str_at(m, "id"), "state": "draft" }),
                "moving a model to draft",
            ));
        }
        steps.push(step(
            "set_model_label_archived",
            json!({ "id": id, "archived": false }),
            "restoring the label",
        ));
        lines.push("Bring the label back into the pickers.".into());
        if !recipes.is_empty() {
            let names: Vec<String> = recipes
                .iter()
                .filter_map(|r| str_at(r, "name").map(str::to_string))
                .collect();
            lines.push(format!(
                "Switch {} back on: {}.",
                plural(recipes.len(), "recipe", "recipes"),
                quoted(&names)
            ));
        }
        if !back.is_empty() {
            lines.push(format!(
                "Move {} back to Draft. They need approving and activating again before they run.",
                plural(back.len(), "model", "models")
            ));
        }
        return Plan {
            mode,
            label: id.into(),
            steps,
            lines,
            blockers,
            blocked_by,
        };
    }
    if mode == "archive" {
        let recipes: Vec<&Value> = c
            .recipes
            .iter()
            .filter(|r| {
                bool_at(r, "enabled") != Some(false)
                    && list_at(r, "stages")
                        .iter()
                        .any(|s| stage_labels(s).iter().any(|l| l == id))
            })
            .collect();
        for r in &recipes {
            steps.push(step(
                "set_recipe_enabled",
                json!({ "id": str_at(r, "id"), "enabled": false }),
                format!("switching off “{}”", str_at(r, "name").unwrap_or("")),
            ));
        }
        for m in &live {
            steps.extend(archive_path(m));
        }
        let log = json!({
            "disabledRecipes": recipes.iter().filter_map(|r| str_at(r, "id")).collect::<Vec<_>>(),
            "archivedModels": live.iter().filter_map(|m| str_at(m, "id")).collect::<Vec<_>>(),
        });
        steps.push(step(
            "set_model_label_archived",
            json!({ "id": id, "archived": true }),
            "archiving the label",
        ));
        steps.push(step(
            "save_label_archive_log",
            json!({ "id": id, "log": log }),
            "archiving the label",
        ));
        if !recipes.is_empty() {
            let names: Vec<String> = recipes
                .iter()
                .filter_map(|r| str_at(r, "name").map(str::to_string))
                .collect();
            lines.push(format!(
                "Switch off {} that use its model: {}.",
                plural(recipes.len(), "recipe", "recipes"),
                quoted(&names)
            ));
        }
        if !live.is_empty() {
            let active = live
                .iter()
                .filter(|m| str_at(m, "state") == Some("active"))
                .count();
            lines.push(format!(
                "Archive {}{}.",
                plural(live.len(), "model", "models"),
                if active > 0 {
                    format!(
                        " ({} stops first)",
                        plural(active, "active one", "active ones")
                    )
                } else {
                    String::new()
                }
            ));
        }
        lines.push("Archive the label, so it no longer appears when choosing a label.".into());
        let usage = usage_of(id, c, models);
        let kept: Vec<String> = [
            (usage.gestures.len(), "gesture", "gestures"),
            (
                usage.recordings,
                "Recorder recording",
                "Recorder recordings",
            ),
            (
                usage.training.len(),
                "training recording",
                "training recordings",
            ),
        ]
        .iter()
        .filter(|(n, _, _)| *n > 0)
        .map(|(n, one, many)| plural(*n, one, many))
        .collect();
        if !kept.is_empty() {
            lines.push(format!("Kept as they are: {}.", kept.join(", ")));
        }
        return Plan {
            mode,
            label: id.into(),
            steps,
            lines,
            blockers,
            blocked_by,
        };
    }
    // Delete.
    let recipes = recipes_using(id, c);
    for r in &recipes {
        steps.push(step(
            "delete_recipe",
            json!({ "id": str_at(r, "id") }),
            format!("deleting “{}”", str_at(r, "name").unwrap_or("")),
        ));
    }
    let gestures: Vec<&Value> = c
        .gestures
        .iter()
        .filter(|g| gesture_label(g) == Some(id))
        .collect();
    for g in &gestures {
        steps.push(step(
            "delete_gesture_definition",
            json!({ "id": str_at(g, "id") }),
            format!("deleting the gesture “{}”", str_at(g, "name").unwrap_or("")),
        ));
    }
    for m in &mine {
        steps.extend(archive_path(m));
        steps.push(step(
            "delete_label_model",
            json!({ "id": str_at(m, "id") }),
            "deleting a model",
        ));
    }
    let history = &c.registry[id];
    let mapped_in: Vec<String> = list_at(history, "mappedIn")
        .iter()
        .filter_map(|m| m.as_str().map(str::to_string))
        .collect();
    if !mapped_in.is_empty() {
        blocked_by.extend(mapped_in.clone());
        blockers.push(format!(
            "“{id}” is used as another label in the training history of {}. That history is sealed: delete the label {} first.",
            quoted(&mapped_in),
            if mapped_in.len() == 1 { "it belongs to" } else { "they belong to" }
        ));
    }
    let projects = f64_at(history, "projects").unwrap_or(0.) as usize;
    if projects > 0 {
        steps.push(step(
            "delete_label_history",
            json!({ "label": id }),
            "deleting its training history",
        ));
    }
    let datasets: Vec<&Value> = c
        .datasets
        .iter()
        .filter(|d| dataset_labels(d).iter().any(|l| l == id))
        .collect();
    let mut deleted: Vec<String> = Vec::new();
    for d in &datasets {
        let others: Vec<String> = dataset_labels(d).into_iter().filter(|l| l != id).collect();
        if !others.is_empty() {
            blockers.push(format!("The training recording “{}” also holds {}. Delete or replace it in Model Lab first.", recording_name(d), others.join(", ")));
        } else {
            let did = str_at(d, "id").unwrap_or("").to_string();
            steps.push(step(
                "delete_model_dataset",
                json!({ "id": did }),
                format!("deleting “{}” and its saved session", recording_name(d)),
            ));
            deleted.push(did);
        }
    }
    let mut going: Vec<String> = datasets
        .iter()
        .filter(|d| str_at(d, "id").is_some_and(|i| deleted.iter().any(|x| x == i)))
        .filter_map(|d| str_at(d, "sourceRecordingId").map(str::to_string))
        .collect();
    for d in &c.datasets {
        if let Some(src) = str_at(d, "sourceRecordingId")
            && !str_at(d, "id").is_some_and(|i| deleted.iter().any(|x| x == i))
        {
            going.retain(|g| g != src);
        }
    }
    let bundles: Vec<&Value> = c
        .bundles
        .iter()
        .filter(|b| {
            list_at(b, "labelIds")
                .iter()
                .any(|l| l.as_str() == Some(id))
                && !str_at(b, "recordingId").is_some_and(|r| going.iter().any(|g| g == r))
        })
        .collect();
    for b in &bundles {
        steps.push(step(
            "remove_label_from_recording",
            json!({ "recordingId": str_at(b, "recordingId"), "labelId": id }),
            "removing marks from a recording",
        ));
    }
    steps.push(step(
        "delete_model_label",
        json!({ "id": id }),
        "deleting the label",
    ));
    let names = |items: &[&Value]| {
        items
            .iter()
            .filter_map(|v| str_at(v, "name").map(str::to_string))
            .collect::<Vec<_>>()
    };
    if !recipes.is_empty() {
        lines.push(format!(
            "Delete {}: {}.",
            plural(recipes.len(), "recipe", "recipes"),
            quoted(&names(&recipes))
        ));
    }
    if !gestures.is_empty() {
        lines.push(format!(
            "Delete {} from the Gesture library: {}.",
            plural(gestures.len(), "gesture", "gestures"),
            quoted(&names(&gestures))
        ));
    }
    if !mine.is_empty() {
        lines.push(format!(
            "Delete {}, with their files.",
            plural(mine.len(), "model", "models")
        ));
    }
    if projects > 0 {
        lines.push(format!(
            "Delete its training history: {}, {} and {}.",
            plural(projects, "project", "projects"),
            plural(
                f64_at(history, "runs").unwrap_or(0.) as usize,
                "run",
                "runs"
            ),
            plural(
                f64_at(history, "snapshots").unwrap_or(0.) as usize,
                "sealed snapshot",
                "sealed snapshots"
            )
        ));
    }
    if !datasets.is_empty() && blockers.is_empty() {
        let names: Vec<String> = datasets.iter().map(|d| recording_name(d)).collect();
        lines.push(format!(
            "Delete {} from the training data: {}.",
            plural(datasets.len(), "recording", "recordings"),
            quoted(&names)
        ));
    }
    if !bundles.is_empty() {
        lines.push(format!(
            "Remove this label's marks from {}. The recordings and their raw data stay.",
            plural(bundles.len(), "Recorder recording", "Recorder recordings")
        ));
    }
    lines.push("Delete the label itself. This cannot be undone.".into());
    Plan {
        mode,
        label: id.into(),
        steps,
        lines,
        blockers,
        blocked_by,
    }
}

pub fn load(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.labels.loading = true;
    let host = shell.host.clone();
    let loading = cx.background_executor().spawn(async move {
        let list = |name: &str| {
            crate::invoke::call(&host, name).map(|v| v.as_array().cloned().unwrap_or_default())
        };
        let labels = list("list_model_labels")?;
        Ok::<Catalogue, String>(Catalogue {
            labels,
            datasets: list("list_model_datasets").unwrap_or_default(),
            gestures: list("list_gesture_definitions").unwrap_or_default(),
            bundles: list("list_recording_bundles").unwrap_or_default(),
            recipes: crate::invoke::call(&host, "get_automation_state")
                .ok()
                .and_then(|a| a.get("recipes").and_then(Value::as_array).cloned())
                .unwrap_or_default(),
            registry: crate::invoke::call(&host, "get_label_registry_usage").unwrap_or(Value::Null),
        })
    });
    cx.spawn(async move |this, cx| {
        let result = loading.await;
        this.update(cx, |shell, cx| {
            let st = &mut shell.states.labels;
            st.loading = false;
            match result {
                Ok(c) => st.catalogue = Some(c),
                Err(e) => st.error = Some(e),
            }
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// Runs a labels command that answers with the new list of labels.
fn change(
    shell: &mut Shell,
    command: &'static str,
    args: Value,
    done: &'static str,
    cx: &mut Context<Shell>,
) {
    shell.states.labels.saving = true;
    shell.invoke(command, args, cx, move |shell, result, cx| {
        shell.states.labels.saving = false;
        match result {
            Ok(list) => {
                if let Some(c) = shell.states.labels.catalogue.as_mut() {
                    c.labels = list.as_array().cloned().unwrap_or_default();
                }
                shell.toast(ToastKind::Success, done, None, cx);
            }
            Err(e) => shell.states.labels.error = Some(e),
        }
    });
}

fn run_plan(shell: &mut Shell, cx: &mut Context<Shell>) {
    let Some(plan) = shell.states.labels.cascade.clone() else {
        return;
    };
    if !plan.blockers.is_empty() {
        return;
    }
    let total = plan.steps.len();
    shell.states.labels.progress = Some((0, total));
    shell.states.labels.cascade_failure = None;
    let host = shell.host.clone();
    let steps = plan.steps.clone();
    let running = cx.background_executor().spawn(async move {
        for (done, s) in steps.iter().enumerate() {
            if let Err(e) = crate::invoke::invoke(&host, s.command, &s.args) {
                return Err((done, format!("Stopped while {}: {e}", s.what)));
            }
        }
        Ok(steps.len())
    });
    cx.spawn(async move |this, cx| {
        let result = running.await;
        this.update(cx, |shell, cx| {
            let title = match plan.mode {
                "delete" => "Delete label",
                "archive" => "Archive label",
                _ => "Restore label",
            };
            match result {
                Ok(done) => {
                    shell.states.labels.cascade = None;
                    shell.states.labels.progress = None;
                    shell.toast(
                        ToastKind::Success,
                        title,
                        Some(format!("Done: {done} steps.").into()),
                        cx,
                    );
                }
                Err((done, message)) => {
                    shell.states.labels.cascade_failure = Some(format!(
                        "{message} {done} of {total} steps were done before it stopped."
                    ));
                }
            }
            load(shell, cx);
        })
        .ok();
    })
    .detach();
}

fn role_choice(
    id: &str,
    current: &str,
    with_calibration: bool,
    editing: bool,
    cx: &mut Context<Shell>,
) -> gpui::Div {
    let mut options: Vec<(&'static str, &'static str)> = vec![
        ("positiveGesture", "A gesture to detect"),
        ("negativeBackground", "Everyday activity"),
    ];
    if with_calibration {
        options.push(("calibrationOnly", "Calibration only"));
    }
    let choices = options
        .into_iter()
        .map(|(value, text)| {
            (
                SharedString::from(text),
                current == value,
                true,
                on(cx.listener(move |shell, _, _, cx| {
                    if editing {
                        shell.states.labels.edit_role = value.into();
                    } else {
                        shell.states.labels.new_role = value;
                    }
                    cx.notify();
                })),
            )
        })
        .collect();
    ui::segmented(SharedString::from(id.to_string()), choices)
}

fn cascade_panel(shell: &Shell, plan: &Plan, cx: &mut Context<Shell>) -> AnyElement {
    let st = &shell.states.labels;
    let title = format!(
        "{} “{}”",
        match plan.mode {
            "delete" => "Delete",
            "archive" => "Archive",
            _ => "Restore",
        },
        plan.label
    );
    let needs_typing = plan.mode == "delete" && plan.steps.len() > 1;
    let typed = st.cascade_typed.read(cx).text().trim().to_lowercase();
    let running = st.progress.is_some() && st.cascade_failure.is_none();
    let blocked = !plan.blockers.is_empty() || (needs_typing && typed != plan.label.to_lowercase());
    let mut panel = div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .border_1()
        .border_color(if plan.mode == "delete" {
            NERV.red
        } else {
            NERV.orange
        })
        .bg(NERV.bg)
        .child(ui::strong(format!("{title} and what uses it")))
        .child(ui::text("This is what will happen:", 14., NERV.text));
    for line in &plan.lines {
        panel = panel.child(ui::text(format!("• {line}"), 13.5, NERV.text));
    }
    if !plan.blockers.is_empty() {
        let mut text = String::from("It cannot go ahead yet. ");
        text.push_str(&plan.blockers.join(" "));
        panel = panel.child(ui::warning("Blocked", Some(text.into())));
        let mut others = div().flex().flex_wrap().gap(px(8.));
        for other in &plan.blocked_by {
            let other = other.clone();
            let id = SharedString::from(format!("cascade-first-{other}"));
            others = others.child(ui::button(
                id,
                format!("Delete “{other}” first…"),
                Variant::Outline,
                true,
                on(cx.listener(move |shell, _, _, cx| open_plan(shell, "delete", &other, cx))),
            ));
        }
        panel = panel.child(others);
    }
    if needs_typing && plan.blockers.is_empty() {
        panel = panel.child(ui::field(
            format!("Type {} to confirm", plan.label),
            st.cascade_typed.clone(),
            Some("Capital letters do not matter.".into()),
        ));
    }
    if let Some((done, total)) = st.progress.filter(|_| st.cascade_failure.is_none()) {
        panel = panel.child(ui::hint(format!("Working: {done} of {total} steps…")));
    }
    if let Some(f) = st.cascade_failure.clone() {
        panel = panel.child(ui::text(f, 13., NERV.red));
    }
    panel = panel.child(
        div()
            .flex()
            .gap(px(8.))
            .child(ui::button(
                "cascade-run",
                format!(
                    "{} everything above",
                    match plan.mode {
                        "delete" => "Delete",
                        "archive" => "Archive",
                        _ => "Restore",
                    }
                ),
                if plan.mode == "delete" {
                    Variant::Destructive
                } else {
                    Variant::Primary
                },
                !blocked && !running,
                on(cx.listener(|shell, _, _, cx| run_plan(shell, cx))),
            ))
            .child(ui::button(
                "cascade-cancel",
                "Cancel",
                Variant::Outline,
                !running,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.labels.cascade = None;
                    cx.notify();
                })),
            )),
    );
    panel.into_any_element()
}

fn open_plan(shell: &mut Shell, mode: &'static str, id: &str, cx: &mut Context<Shell>) {
    let Some(c) = shell.states.labels.catalogue.clone() else {
        return;
    };
    let models = shell
        .snapshot
        .models
        .as_array()
        .cloned()
        .unwrap_or_default();
    shell.states.labels.cascade = Some(plan(mode, id, &c, &models));
    shell.states.labels.progress = None;
    shell.states.labels.cascade_failure = None;
    shell
        .states
        .labels
        .cascade_typed
        .update(cx, |i, cx| i.clear(cx));
    cx.notify();
}

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    if shell.states.labels.catalogue.is_none() && !shell.states.labels.loading {
        load(shell, cx);
    }
    let models = shell
        .snapshot
        .models
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Labels",
        "The gesture and activity names used by recordings, models and recipes.",
        None,
    ));
    let st = &shell.states.labels;
    if let Some(e) = st.error.clone() {
        page = page.child(ui::warning("Labels", Some(e.into())));
    }
    let Some(c) = st.catalogue.clone() else {
        return page
            .child(ui::hint("Reading the labels…"))
            .into_any_element();
    };

    let mut body = ui::body();
    // The new-label form.
    if st.adding {
        let name = st.new_name.read(cx).text().to_string();
        let id = label_id_from_name(&name);
        let duplicate = id
            .as_ref()
            .is_some_and(|i| c.labels.iter().any(|l| str_at(l, "id") == Some(i.as_str())));
        let problem = if name.trim().is_empty() {
            None
        } else if id.is_none() {
            Some("Use letters or digits in the name.".to_string())
        } else if duplicate {
            Some(format!(
                "A label with the id “{}” already exists.",
                id.clone().unwrap_or_default()
            ))
        } else {
            None
        };
        let hint = problem.clone().unwrap_or_else(|| match &id {
            Some(i) => format!("Its id will be {i}. Record it on the Recorder tab under that id."),
            None => "A short name for the gesture or activity.".into(),
        });
        let can_create = !st.saving && id.is_some() && problem.is_none();
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(14.))
                .border_1()
                .border_color(NERV.frame)
                .child(
                    ui::field("Name *", st.new_name.clone(), Some(hint.into()))
                        .when(problem.is_some(), |this| this.text_color(NERV.red)),
                )
                .child(ui::field(
                    "What is it? *",
                    role_choice("new-role", st.new_role, false, false, cx),
                    None,
                ))
                .child(ui::field("Notes (optional)", st.new_notes.clone(), None))
                .when_some(st.form_error.clone(), |this, e| {
                    this.child(ui::text(e, 13., NERV.red))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(ui::button(
                            "label-create",
                            "Create label",
                            Variant::Primary,
                            can_create,
                            on(cx.listener(|shell, _, _, cx| {
                                let st = &shell.states.labels;
                                let name = st.new_name.read(cx).text().trim().to_string();
                                let Some(id) = label_id_from_name(&name) else {
                                    return;
                                };
                                let input = json!({
                                    "id": id,
                                    "displayName": name,
                                    "description": st.new_notes.read(cx).text().trim(),
                                    "role": st.new_role,
                                    "color": LABEL_COLOR,
                                });
                                shell.states.labels.saving = true;
                                shell.invoke(
                                    "create_model_label",
                                    json!({ "input": input }),
                                    cx,
                                    move |shell, result, cx| {
                                        let st = &mut shell.states.labels;
                                        st.saving = false;
                                        match result {
                                            Ok(list) => {
                                                if let Some(c) = st.catalogue.as_mut() {
                                                    c.labels = list
                                                        .as_array()
                                                        .cloned()
                                                        .unwrap_or_default();
                                                }
                                                st.adding = false;
                                                st.form_error = None;
                                                let (a, b) =
                                                    (st.new_name.clone(), st.new_notes.clone());
                                                a.update(cx, |i, cx| i.clear(cx));
                                                b.update(cx, |i, cx| i.clear(cx));
                                                shell.toast(
                                                    ToastKind::Success,
                                                    "Add label",
                                                    Some(format!("Added {name}.").into()),
                                                    cx,
                                                );
                                            }
                                            Err(e) => st.form_error = Some(e),
                                        }
                                    },
                                );
                            })),
                        ))
                        .child(ui::button(
                            "label-cancel",
                            "Cancel",
                            Variant::Outline,
                            true,
                            on(cx.listener(|shell, _, _, cx| {
                                shell.states.labels.adding = false;
                                shell.states.labels.form_error = None;
                                cx.notify();
                            })),
                        )),
                ),
        );
    }

    // The rows.
    let known: Vec<String> = c
        .labels
        .iter()
        .filter_map(|l| str_at(l, "id").map(str::to_string))
        .collect();
    let mut coverage: HashMap<String, usize> = HashMap::new();
    for d in &c.datasets {
        for l in dataset_labels(d) {
            *coverage.entry(l).or_default() += 1;
        }
    }
    let mut stray: Vec<String> = coverage
        .keys()
        .cloned()
        .chain(
            models
                .iter()
                .filter_map(|m| str_at(m, "label").map(str::to_string)),
        )
        .filter(|l| !known.contains(l))
        .collect();
    stray.sort();
    stray.dedup();
    let live: Vec<Value> = c
        .labels
        .iter()
        .filter(|l| l["archivedAt"].is_null())
        .cloned()
        .collect();
    let archived: Vec<Value> = c
        .labels
        .iter()
        .filter(|l| !l["archivedAt"].is_null())
        .cloned()
        .collect();
    let mut rows: Vec<(Value, usize, bool, bool)> = in_tree_order(&live)
        .into_iter()
        .map(|(l, d)| (l, d, false, false))
        .collect();
    rows.extend(
        stray
            .iter()
            .map(|s| (json!({ "id": s, "displayName": s }), 0, false, true)),
    );
    if st.show_archived {
        rows.extend(archived.iter().map(|l| (l.clone(), 0, true, false)));
    }
    let recorder_counts: BTreeMap<String, usize> = {
        let mut m = BTreeMap::new();
        for b in &c.bundles {
            let mut ids: Vec<&str> = list_at(b, "labelIds")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            ids.sort();
            ids.dedup();
            for i in ids {
                *m.entry(i.to_string()).or_default() += 1;
            }
        }
        m
    };
    if let Some(plan) = st.cascade.clone().filter(|p| {
        !rows
            .iter()
            .any(|r| str_at(&r.0, "id") == Some(p.label.as_str()))
    }) {
        body = body.child(cascade_panel(shell, &plan, cx));
    }
    if rows.is_empty() {
        body = body.child(ui::hint(
            "No labels yet. Add one to get started: a label is a name for a gesture or activity you want the app to learn, like snap_fingers.",
        ));
    }
    let editing = st.editing.clone();
    let open_usage = st.open_usage.clone();
    for (label, depth, is_archived, is_stray) in rows {
        let id = str_at(&label, "id").unwrap_or("").to_string();
        let name = str_at(&label, "displayName").unwrap_or(&id).to_string();
        let standard = bool_at(&label, "standard") == Some(true);
        let managed = !standard && !is_stray;
        let phase = str_at(&label, "phase").map(str::to_string);
        let sessions = coverage.get(&id).copied().unwrap_or(0);
        let label_models = models
            .iter()
            .filter(|m| str_at(m, "label") == Some(id.as_str()))
            .count();
        let gestures = c
            .gestures
            .iter()
            .filter(|g| gesture_label(g) == Some(id.as_str()))
            .count();
        let recorder = recorder_counts.get(&id).copied().unwrap_or(0);
        let usage = usage_of(&id, &c, &models);
        let in_use = sessions > 0 || label_models > 0 || gestures > 0 || usage.count() > 0;
        let has_phases = c
            .labels
            .iter()
            .any(|l| str_at(l, "parent") == Some(id.as_str()));
        let gesture = !is_stray && is_gesture(&label);
        let mut stats = format!(
            "{recorder} in Recorder recordings · {sessions} in the training data · {gestures} gesture{}",
            if gestures == 1 { "" } else { "s" }
        );
        if label_models > 0 {
            stats.push_str(&format!(
                " · {label_models} model{}",
                if label_models == 1 { "" } else { "s" }
            ));
        }
        if let Some(d) = str_at(&label, "description").filter(|d| !d.is_empty()) {
            stats.push_str(&format!(" · {d}"));
        }
        let mut info = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(ui::text(name.clone(), 14., NERV.text))
                    .when(name != id, |this| {
                        this.child(ui::mono(id.clone(), NERV.cyan))
                    })
                    .when(is_archived, |this| {
                        this.child(ui::badge("Archived", Badge::Outline))
                    })
                    .when(standard, |this| {
                        this.child(ui::badge("Standard", Badge::Outline))
                    })
                    .when_some(phase.clone(), |this, p| {
                        this.child(ui::badge(p, Badge::Outline))
                    })
                    .when(gesture && !is_archived && has_phases, |this| {
                        this.child(ui::badge("Held gesture", Badge::Secondary))
                    }),
            )
            .child(ui::text(stats, 12., NERV.muted));
        if usage.count() > 0 {
            let open = open_usage.as_deref() == Some(id.as_str());
            let uid = id.clone();
            let mut lines: Vec<(String, Option<(Page, &'static str)>)> = Vec::new();
            if usage.projects > 0. {
                lines.push((
                    format!(
                        "Training history: {}, {} (kept after a model is deleted)",
                        plural(usage.projects as usize, "project", "projects"),
                        plural(usage.runs as usize, "run", "runs")
                    ),
                    None,
                ));
            }
            if !usage.mentioned_in.is_empty() {
                lines.push((
                    format!(
                        "Mentioned in the training history of: {}",
                        usage.mentioned_in.join(", ")
                    ),
                    None,
                ));
            }
            for (title, items, page_to, open_text) in [
                (
                    "Gesture library",
                    usage.gestures.clone(),
                    Page::GestureLibrary,
                    "Open Gesture library",
                ),
                (
                    "Saved sessions",
                    if usage.recordings > 0 {
                        vec![format!("{} sessions", usage.recordings)]
                    } else {
                        vec![]
                    },
                    Page::Datasets,
                    "Look inside",
                ),
                (
                    "Recordings",
                    usage.training.clone(),
                    Page::Datasets,
                    "Open Recordings",
                ),
                (
                    "Models",
                    usage.models.clone(),
                    Page::ModelLab,
                    "Open Model Lab",
                ),
                (
                    "Recipes",
                    usage.recipes.clone(),
                    Page::Recipes,
                    "Open Recipes",
                ),
            ] {
                if !items.is_empty() {
                    lines.push((
                        format!("{title}: {}", items.join(", ")),
                        Some((page_to, open_text)),
                    ));
                }
            }
            info = info.child(ui::disclosure(
                SharedString::from(format!("usage-{id}")),
                format!("Where {id} is used"),
                open,
                on(cx.listener(move |shell, _, _, cx| {
                    let st = &mut shell.states.labels;
                    st.open_usage = if st.open_usage.as_deref() == Some(uid.as_str()) {
                        None
                    } else {
                        Some(uid.clone())
                    };
                    cx.notify();
                })),
                {
                    let id = id.clone();
                    let mut list = div().flex().flex_col().gap(px(4.));
                    for (index, (line, go)) in lines.into_iter().enumerate() {
                        let mut row = div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(ui::text(line, 12.5, NERV.text));
                        if let Some((page_to, text)) = go {
                            row = row.child(ui::button(
                                SharedString::from(format!("usage-{id}-{index}")),
                                text,
                                Variant::Ghost,
                                true,
                                on(cx.listener(move |shell, _, _, cx| shell.select(page_to, cx))),
                            ));
                        }
                        list = list.child(row);
                    }
                    move || list.into_any_element()
                },
            ));
        }
        if let Some(plan) = shell
            .states
            .labels
            .cascade
            .clone()
            .filter(|p| p.label == id)
        {
            info = info.child(cascade_panel(shell, &plan, cx));
        }
        if editing.as_deref() == Some(id.as_str()) {
            let st = &shell.states.labels;
            let edit_role = st.edit_role.clone();
            info = info.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(14.))
                    .border_1()
                    .border_color(NERV.frame)
                    .child(ui::field("Name *", st.edit_name.clone(), Some(format!("Its id, {id}, stays the same, so recordings, models, recipes and gestures keep pointing at it.").into())))
                    .child(ui::field("What is it? *", role_choice("edit-role", &edit_role, edit_role == "calibrationOnly", true, cx), None))
                    .child(ui::field("Notes (optional)", st.edit_notes.clone(), None))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(ui::button(
                                "label-save",
                                "Save changes",
                                Variant::Primary,
                                !st.saving && !st.edit_name.read(cx).text().trim().is_empty(),
                                on(cx.listener({
                                    let id = id.clone();
                                    move |shell, _, _, cx| {
                                        let st = &shell.states.labels;
                                        let input = json!({
                                            "id": id,
                                            "displayName": st.edit_name.read(cx).text().trim(),
                                            "description": st.edit_notes.read(cx).text().trim(),
                                            "role": st.edit_role,
                                        });
                                        shell.states.labels.editing = None;
                                        change(shell, "update_model_label", json!({ "input": input }), "Label saved", cx);
                                    }
                                })),
                            ))
                            .child(ui::button(
                                "label-edit-cancel",
                                "Cancel",
                                Variant::Outline,
                                true,
                                on(cx.listener(|shell, _, _, cx| {
                                    shell.states.labels.editing = None;
                                    cx.notify();
                                })),
                            )),
                    ),
            );
        }

        let mut actions = div().flex().flex_wrap().items_start().gap(px(4.));
        if gesture && !is_archived && !has_phases {
            let gid = id.clone();
            actions = actions.child(ui::button(
                SharedString::from(format!("phases-{id}")),
                "Add phases",
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, _, cx| {
                    change(
                        shell,
                        "add_gesture_phases",
                        json!({ "gesture": gid }),
                        "Phases added",
                        cx,
                    )
                })),
            ));
        }
        if managed {
            let (eid, full) = (id.clone(), label.clone());
            actions = actions.child(ui::button(
                SharedString::from(format!("edit-{id}")),
                "Edit",
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, window, cx| {
                    let st = &mut shell.states.labels;
                    st.editing = Some(eid.clone());
                    st.edit_role = str_at(&full, "role")
                        .unwrap_or("positiveGesture")
                        .to_string();
                    let (n, d) = (st.edit_name.clone(), st.edit_notes.clone());
                    let name = str_at(&full, "displayName").unwrap_or("").to_string();
                    let notes = str_at(&full, "description").unwrap_or("").to_string();
                    n.update(cx, |i, cx| {
                        i.clear(cx);
                        i.set_text(&name, window, cx);
                    });
                    d.update(cx, |i, cx| {
                        i.clear(cx);
                        i.set_text(&notes, window, cx);
                    });
                    cx.notify();
                })),
            ));
            let logged = {
                let log = &label["archiveLog"];
                !list_at(log, "disabledRecipes").is_empty()
                    || !list_at(log, "archivedModels").is_empty()
            };
            let aid = id.clone();
            actions = actions.child(ui::button(
                SharedString::from(format!("archive-{id}")),
                if is_archived {
                    "Restore".to_string()
                } else if in_use {
                    "Archive…".into()
                } else {
                    "Archive".into()
                },
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, _, cx| {
                    if !is_archived && in_use {
                        open_plan(shell, "archive", &aid, cx);
                    } else if is_archived && logged {
                        open_plan(shell, "restore", &aid, cx);
                    } else {
                        change(
                            shell,
                            "set_model_label_archived",
                            json!({ "id": aid, "archived": !is_archived }),
                            if is_archived {
                                "Label restored"
                            } else {
                                "Label archived"
                            },
                            cx,
                        );
                    }
                })),
            ));
            let did = id.clone();
            actions = actions.child(ui::button(
                SharedString::from(format!("delete-{id}")),
                "Delete…",
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, _, cx| open_plan(shell, "delete", &did, cx))),
            ));
        }
        body = body.child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(12.))
                .py(px(10.))
                .when(depth > 0, |this| this.pl(px(28.)))
                .border_t_1()
                .border_color(NERV.frame)
                .child(info)
                .child(actions),
        );
    }
    if !archived.is_empty() {
        let show = shell.states.labels.show_archived;
        body = body.child(div().child(ui::button(
            "labels-show-archived",
            if show {
                "Hide archived labels".to_string()
            } else {
                format!(
                    "Show {} archived label{}",
                    archived.len(),
                    if archived.len() == 1 { "" } else { "s" }
                )
            },
            Variant::Ghost,
            true,
            on(cx.listener(|shell, _, _, cx| {
                shell.states.labels.show_archived = !shell.states.labels.show_archived;
                cx.notify();
            })),
        )));
    }
    let adding = shell.states.labels.adding;
    page = page.child(
        modules
            .module(
                "Labels",
                Some("Name the gestures and activities the app should know, and see where each is used.".into()),
                Some(
                    ui::button(
                        "label-add",
                        "+ Add a label",
                        Variant::Outline,
                        !adding,
                        on(cx.listener(|shell, _, _, cx| {
                            shell.states.labels.adding = true;
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
                ),
            )
            .child(body),
    );
    let _ = (window, font::MONO);
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_trees_and_plans_follow_the_react_rules() {
        assert_eq!(
            label_id_from_name("  Snap fingers! "),
            Some("snap_fingers".into())
        );
        assert_eq!(label_id_from_name("3 taps"), Some("l_3_taps".into()));
        assert_eq!(label_id_from_name("!!"), None);
        let labels = vec![
            json!({ "id": "pinch", "role": "positiveGesture" }),
            json!({ "id": "pinch_out", "parent": "pinch", "phase": "end" }),
            json!({ "id": "pinch_in", "parent": "pinch", "phase": "start" }),
        ];
        let order: Vec<_> = in_tree_order(&labels)
            .into_iter()
            .map(|(l, d)| (str_at(&l, "id").unwrap().to_string(), d))
            .collect();
        assert_eq!(
            order,
            [
                ("pinch".into(), 0),
                ("pinch_in".into(), 1),
                ("pinch_out".into(), 1)
            ]
        );

        let c = Catalogue {
            labels: labels.clone(),
            recipes: vec![
                json!({ "id": "r", "name": "Knob", "enabled": true, "stages": [{ "kind": "model", "label": "pinch" }] }),
            ],
            datasets: vec![
                json!({ "id": "d1", "label": "pinch", "originalFilename": "a.csv" }),
                json!({ "id": "d2", "labels": ["pinch", "snap"], "originalFilename": "b.csv" }),
            ],
            ..Catalogue::default()
        };
        let models = vec![json!({ "id": "m", "label": "pinch", "state": "active" })];
        let archive = plan("archive", "pinch", &c, &models);
        let commands: Vec<_> = archive.steps.iter().map(|s| s.command).collect();
        assert_eq!(
            commands,
            [
                "set_recipe_enabled",
                "deactivate_label_model",
                "set_label_model_state",
                "set_model_label_archived",
                "save_label_archive_log"
            ]
        );
        let delete = plan("delete", "pinch", &c, &models);
        assert_eq!(delete.blockers.len(), 1, "b.csv also holds snap");
        assert_eq!(delete.steps.last().unwrap().command, "delete_model_label");
    }
}
