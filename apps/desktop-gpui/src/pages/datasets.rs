//! Recordings (`DatasetsPage.tsx`, `DatasetManager.tsx`, `recordingFilters.ts`): every recording to label, train and
//! test on, in one library. Import folders and older CSVs, seal a day for the final test, clear out copies, search and
//! sort, choose several to seal, group or delete, and name, seal or delete one.

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, f64_at, list_at, str_at};
use crate::input::{InputEvent, TextInput};
use crate::nav::Page;
use crate::recordings::{
    dataset_labels, describe_gaps, describe_quality, recording_name, recording_title, same_data_as,
};
use crate::shell::{Confirm, SelectAction, Shell, ToastKind, not_ported};
use crate::theme::{NERV, font};
use crate::ui::{self, Badge, Modules, Variant, on};

const LABELS_SHOWN: usize = 6;

/// The label columns a group can train from (`LABEL_COLUMN_CHOICES`).
const COLUMN_CHOICES: &[(&str, &[&str], &str)] = &[
    ("recorded", &["label"], "Recorded labels"),
    (
        "hand-then-recorded",
        &["manual_label", "label"],
        "Hand labels, then recorded",
    ),
    ("hand", &["manual_label"], "Hand labels only"),
];

#[derive(Clone, PartialEq)]
pub struct Filter {
    pub day: String,
    pub label: String,
    pub show: &'static str,
    pub sort: &'static str,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            day: String::new(),
            label: String::new(),
            show: "all",
            sort: "number",
        }
    }
}

pub struct State {
    pub datasets: Option<Vec<Value>>,
    pub loading: bool,
    pub error: Option<String>,
    pub importing: bool,
    pub group_settings: Value,
    pub search: Entity<TextInput>,
    pub filter: Filter,
    pub picked: HashSet<String>,
    pub working: bool,
    pub group_name: Entity<TextInput>,
    pub renaming: Option<String>,
    pub rename_input: Entity<TextInput>,
    pub open_groups: HashSet<String>,
}

impl State {
    pub fn new(_window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let search = Shell::new_input("Search names, labels, session details", "", cx);
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let rename_input = Shell::new_input("Name", "", cx);
        cx.subscribe(&rename_input, |shell, _, event, cx| {
            if let InputEvent::Submitted = event {
                save_name(shell, cx);
            }
        })
        .detach();
        Self {
            datasets: None,
            loading: false,
            error: None,
            importing: false,
            group_settings: Value::Null,
            search,
            filter: Filter::default(),
            picked: HashSet::new(),
            working: false,
            group_name: Shell::new_input("Group name", "", cx),
            renaming: None,
            rename_input,
            open_groups: HashSet::new(),
        }
    }
}

/// `recordingDay`: from its name, as the Recorder names exports, else the day it was imported.
pub fn recording_day(d: &Value) -> String {
    let name = str_at(d, "originalFilename").unwrap_or("");
    let bytes = name.as_bytes();
    for i in 0..bytes.len().saturating_sub(12) {
        let s = &name[i..];
        if s.len() >= 13
            && s.as_bytes()[4] == b'-'
            && s.as_bytes()[7] == b'-'
            && s.as_bytes()[10] == b'T'
            && s[..4].chars().all(|c| c.is_ascii_digit())
            && s[11..13].chars().all(|c| c.is_ascii_digit())
        {
            return s[..10].to_string();
        }
    }
    str_at(d, "importedAt")
        .unwrap_or("")
        .chars()
        .take(10)
        .collect()
}

fn hold_count(d: &Value) -> f64 {
    d.get("quality")
        .and_then(|q| q.get("holds"))
        .and_then(Value::as_object)
        .map_or(0., |h| h.values().filter_map(Value::as_f64).sum())
}

fn has_problem(d: &Value, all: &[Value]) -> bool {
    describe_quality(d).is_some_and(|q| q.1)
        || describe_gaps(d).is_some_and(|g| g.1)
        || !same_data_as(d, all).is_empty()
}

/// `filterRecordings`.
pub fn filter_recordings(all: &[Value], f: &Filter, text: &str) -> Vec<Value> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let mut kept: Vec<Value> = all
        .iter()
        .filter(|d| {
            if !f.day.is_empty() && recording_day(d) != f.day {
                return false;
            }
            if !f.label.is_empty() && !dataset_labels(d).contains(&f.label) {
                return false;
            }
            let ok = match f.show {
                "problems" => has_problem(d, all),
                "duplicates" => !same_data_as(d, all).is_empty(),
                "sealed" => bool_at(d, "sealed") == Some(true),
                "unsealed" => bool_at(d, "sealed") != Some(true),
                "unreviewed" => d["review"].is_null(),
                "needs_work" => str_at(d, "review.status") == Some("needs_work"),
                _ => true,
            };
            if !ok {
                return false;
            }
            let context: Vec<&str> = d
                .get("context")
                .and_then(Value::as_object)
                .map(|c| c.values().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let hay = format!(
                "{} {} {} {} {}",
                recording_title(d),
                str_at(d, "originalFilename").unwrap_or(""),
                str_at(d, "label").unwrap_or(""),
                str_at(d, "group").unwrap_or(""),
                context.join(" · ")
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .cloned()
        .collect();
    let seq = |d: &Value| f64_at(d, "sequence").unwrap_or(0.);
    match f.sort {
        "name" => kept.sort_by_key(|d| {
            str_at(d, "name")
                .or(str_at(d, "originalFilename"))
                .unwrap_or("")
                .to_string()
        }),
        "day" => kept.sort_by(|a, b| {
            recording_day(a)
                .cmp(&recording_day(b))
                .then(seq(a).total_cmp(&seq(b)))
        }),
        "contact" => kept.sort_by(|a, b| {
            f64_at(b, "quality.poorContactShare")
                .unwrap_or(0.)
                .total_cmp(&f64_at(a, "quality.poorContactShare").unwrap_or(0.))
        }),
        "holds" => kept.sort_by(|a, b| hold_count(b).total_cmp(&hold_count(a))),
        _ => kept.sort_by(|a, b| seq(a).total_cmp(&seq(b))),
    }
    kept
}

/// `extraCopies`: in each set holding the same data, every one but the sealed one, else the oldest.
pub fn extra_copies(all: &[Value]) -> Vec<Value> {
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    for d in all {
        if let Some(sha) = str_at(d, "contentSha").filter(|s| !s.is_empty()) {
            groups.entry(sha.to_string()).or_default().push(d.clone());
        }
    }
    let mut out = Vec::new();
    for (_, mut group) in groups.into_iter().filter(|(_, g)| g.len() > 1) {
        group.sort_by(|a, b| {
            f64_at(a, "sequence")
                .unwrap_or(0.)
                .total_cmp(&f64_at(b, "sequence").unwrap_or(0.))
                .then(str_at(a, "importedAt").cmp(&str_at(b, "importedAt")))
        });
        let keep = group
            .iter()
            .position(|d| bool_at(d, "sealed") == Some(true))
            .unwrap_or(0);
        out.extend(
            group
                .into_iter()
                .enumerate()
                .filter(|(i, _)| *i != keep)
                .map(|(_, d)| d),
        );
    }
    out
}

fn choice_for(settings: &Value, group: &str) -> (String, String) {
    let columns: Vec<String> = list_at(settings, &format!("groups.{group}.labelColumns"))
        .iter()
        .filter_map(|c| c.as_str().map(str::to_string))
        .collect();
    if columns.is_empty() {
        return (COLUMN_CHOICES[0].0.into(), COLUMN_CHOICES[0].2.into());
    }
    COLUMN_CHOICES
        .iter()
        .find(|(_, cols, _)| cols.iter().map(|c| c.to_string()).collect::<Vec<_>>() == columns)
        .map(|(id, _, text)| (id.to_string(), text.to_string()))
        .unwrap_or_else(|| (columns.join(","), columns.join(", then ")))
}

pub fn load(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.datasets.loading = true;
    shell.invoke("list_model_datasets", json!({}), cx, |shell, result, _| {
        let st = &mut shell.states.datasets;
        st.loading = false;
        match result {
            Ok(list) => st.datasets = Some(list.as_array().cloned().unwrap_or_default()),
            Err(e) => st.error = Some(e),
        }
    });
    shell.invoke("get_group_settings", json!({}), cx, |shell, result, _| {
        if let Ok(v) = result {
            shell.states.datasets.group_settings = v;
        }
    });
}

fn act(
    shell: &mut Shell,
    command: &'static str,
    args: Value,
    done: Option<String>,
    cx: &mut Context<Shell>,
) {
    shell.states.datasets.working = true;
    shell.invoke(command, args, cx, move |shell, result, cx| {
        shell.states.datasets.working = false;
        match result {
            Ok(_) => {
                if let Some(d) = done.clone() {
                    shell.toast(ToastKind::Success, d, None, cx);
                }
                load(shell, cx);
            }
            Err(e) => shell.states.datasets.error = Some(e),
        }
    });
}

fn delete_all(shell: &mut Shell, ids: Vec<String>, cx: &mut Context<Shell>) {
    shell.states.datasets.picked.clear();
    shell.states.datasets.working = true;
    let host = shell.host.clone();
    let n = ids.len();
    let running = cx.background_executor().spawn(async move {
        for id in &ids {
            crate::invoke::invoke(&host, "delete_model_dataset", &json!({ "id": id }))?;
        }
        Ok::<(), String>(())
    });
    cx.spawn(async move |this, cx| {
        let result = running.await;
        this.update(cx, |shell, cx| {
            shell.states.datasets.working = false;
            match result {
                Ok(()) => shell.toast(
                    ToastKind::Success,
                    if n == 1 {
                        "Recording deleted".to_string()
                    } else {
                        format!("{n} recordings deleted")
                    },
                    None,
                    cx,
                ),
                Err(e) => shell.states.datasets.error = Some(e),
            }
            load(shell, cx);
        })
        .ok();
    })
    .detach();
}

fn confirm_delete(
    shell: &mut Shell,
    ids: Vec<String>,
    title: String,
    body: String,
    cx: &mut Context<Shell>,
) {
    shell.confirm = Some(Confirm {
        title: title.into(),
        body: body.into(),
        cancel: "Keep".into(),
        confirm: "Delete".into(),
        destructive: true,
        action: Box::new(move |shell, cx| delete_all(shell, ids.clone(), cx)),
    });
    cx.notify();
}

fn save_name(shell: &mut Shell, cx: &mut Context<Shell>) {
    let Some(id) = shell.states.datasets.renaming.take() else {
        return;
    };
    let text = shell
        .states
        .datasets
        .rename_input
        .read(cx)
        .text()
        .trim()
        .to_string();
    let name = if text.is_empty() {
        Value::Null
    } else {
        json!(text)
    };
    act(
        shell,
        "set_dataset_name",
        json!({ "id": id, "name": name }),
        Some(if text.is_empty() {
            "Name taken away".into()
        } else {
            format!("Renamed to {text}")
        }),
        cx,
    );
}

fn import_folder(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.pick_folder(
        "Choose a recording folder (it holds ppg.csv and imu.csv)",
        cx,
        |shell, chosen, cx| {
            let Some(path) = chosen else { return };
            shell.states.datasets.importing = true;
            shell.invoke(
                "import_model_dataset_folder",
                json!({ "path": path.to_string_lossy() }),
                cx,
                |shell, result, cx| {
                    shell.states.datasets.importing = false;
                    match result {
                        Ok(made) => {
                            let gaps = describe_gaps(&made)
                                .filter(|g| g.1)
                                .map(|g| format!(" The watch stream stalled in it ({}).", g.0))
                                .unwrap_or_default();
                            shell.toast(
                                ToastKind::Success,
                                "Import recording folder",
                                Some(format!("Imported {}.{gaps}", recording_name(&made)).into()),
                                cx,
                            );
                            load(shell, cx);
                        }
                        Err(e) => {
                            shell.states.datasets.error = Some(e.clone());
                            shell.toast(
                                ToastKind::Error,
                                "Import recording folder",
                                Some(e.into()),
                                cx,
                            );
                        }
                    }
                },
            );
        },
    );
}

fn import_csv(_shell: &mut Shell, cx: &mut Context<Shell>) {
    let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Import a recording (CSV)".into()),
    });
    cx.spawn(async move |this, cx| {
        let Some(path) = chosen
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|mut p| p.pop())
        else {
            return;
        };
        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let content = std::fs::read_to_string(&path);
        this.update(cx, |shell, cx| match content {
            Ok(csv) => {
                shell.states.datasets.importing = true;
                shell.invoke(
                    "import_model_dataset",
                    json!({ "filename": filename, "csvContent": csv }),
                    cx,
                    move |shell, result, cx| {
                        shell.states.datasets.importing = false;
                        match result {
                            Ok(_) => {
                                shell.toast(
                                    ToastKind::Success,
                                    "Import recording",
                                    Some(format!("Imported {filename}.").into()),
                                    cx,
                                );
                                load(shell, cx);
                            }
                            Err(e) => shell.states.datasets.error = Some(e),
                        }
                    },
                );
            }
            Err(e) => shell.states.datasets.error = Some(e.to_string()),
        })
        .ok();
    })
    .detach();
}

fn row(shell: &Shell, d: &Value, all: &[Value], cx: &mut Context<Shell>) -> AnyElement {
    let st = &shell.states.datasets;
    let id = str_at(d, "id").unwrap_or("").to_string();
    let picked = st.picked.contains(&id);
    let renaming = st.renaming.as_deref() == Some(id.as_str());
    let sealed = bool_at(d, "sealed") == Some(true);
    let labels = dataset_labels(d);
    let shown: Vec<String> = labels
        .iter()
        .take(LABELS_SHOWN)
        .map(|l| l.replace('_', " "))
        .collect();
    let more = labels.len().saturating_sub(LABELS_SHOWN);
    let twins: Vec<String> = same_data_as(d, all)
        .into_iter()
        .map(recording_name)
        .collect();
    let mut info = div().flex().flex_col().gap(px(3.)).flex_1().min_w_0();
    let mut head = div().flex().flex_wrap().items_center().gap(px(6.));
    if let Some(seq) = f64_at(d, "sequence").filter(|s| *s > 0.) {
        head = head.child(
            div()
                .font_family(font::MONO_BOLD)
                .text_size(px(13.))
                .text_color(NERV.green)
                .child(format!("#{seq}")),
        );
    }
    if renaming {
        let save_id = id.clone();
        let _ = save_id;
        head = head
            .child(div().w(px(260.)).child(st.rename_input.clone()))
            .child(ui::button(
                "rename-save",
                "Save",
                Variant::Primary,
                true,
                on(cx.listener(|shell, _, _, cx| save_name(shell, cx))),
            ))
            .child(ui::button(
                "rename-cancel",
                "Cancel",
                Variant::Ghost,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.datasets.renaming = None;
                    cx.notify();
                })),
            ));
    } else {
        head = head.child(ui::text(recording_title(d), 14., NERV.text));
    }
    head = head
        .child(if bool_at(d, "camera") == Some(true) {
            ui::badge("Camera", Badge::Secondary)
        } else {
            ui::badge("No camera", Badge::Outline)
        })
        .when(sealed, |this| {
            this.child(ui::badge("Sealed for the final test", Badge::Outline))
        })
        .when(str_at(d, "review.status") == Some("reviewed"), |this| {
            this.child(ui::badge("Labels reviewed", Badge::Secondary))
        })
        .when(str_at(d, "review.status") == Some("needs_work"), |this| {
            this.child(ui::badge("Labels need work", Badge::Destructive))
        });
    info = info.child(head).child(ui::text(
        format!(
            "{}{}",
            if str_at(d, "name").is_some() { format!("{} · ", crate::recordings::recording_title(&json!({ "originalFilename": d["originalFilename"], "recordedAt": d["recordedAt"], "importedAt": d["importedAt"], "quality": d["quality"] }))) } else { String::new() },
            str_at(d, "originalFilename").unwrap_or("")
        ),
        12.,
        NERV.muted,
    ));
    if let Some(from) = labels_from_text(d) {
        info = info.child(ui::text(
            from,
            12.,
            if str_at(d, "labelsFrom") == Some("motion") {
                NERV.amber
            } else {
                NERV.muted
            },
        ));
    }
    info = info.child(ui::text(
        format!(
            "{}{}{}",
            if shown.is_empty() {
                "No labels yet".to_string()
            } else {
                shown.join(", ")
            },
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            },
            str_at(d, "group")
                .map(|g| format!(" · group {g}"))
                .unwrap_or_default()
        ),
        12.,
        NERV.cyan,
    ));
    if let Some((text, warn)) = describe_quality(d) {
        info = info.child(ui::text(
            text,
            12.,
            if warn { NERV.red } else { NERV.muted },
        ));
    }
    if !twins.is_empty() {
        info = info.child(ui::text(
            format!(
                "Same data as {}: delete one, or it counts twice in training and in every test.",
                twins.join(", ")
            ),
            12.,
            NERV.red,
        ));
    }
    if str_at(d, "review.status") == Some("needs_work")
        && let Some(note) = str_at(d, "review.note").filter(|n| !n.is_empty())
    {
        info = info.child(ui::text(format!("To do: {note}"), 12., NERV.red));
    }
    if let Some(ctx) = d
        .get("context")
        .and_then(Value::as_object)
        .filter(|c| !c.is_empty())
    {
        info = info.child(ui::text(
            format!(
                "Recorded: {}",
                ctx.values()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" · ")
            ),
            12.,
            NERV.muted,
        ));
    }
    if let Some(src) = str_at(d, "derivedFrom") {
        let source = all
            .iter()
            .find(|o| str_at(o, "id") == Some(src))
            .map(recording_name)
            .unwrap_or_else(|| "a recording since deleted".into());
        info = info.child(ui::text(
            format!("New version of {source}, labelled by hand"),
            12.,
            NERV.muted,
        ));
    }
    if let Some((text, warn)) = describe_gaps(d) {
        info = info.child(ui::text(
            format!("{}{text}", if warn { "Watch stream stalled: " } else { "" }),
            12.,
            if warn { NERV.red } else { NERV.muted },
        ));
    }
    let (pick_id, rename_id, seal_id, delete_id) = (id.clone(), id.clone(), id.clone(), id.clone());
    let current_name = str_at(d, "name").unwrap_or("").to_string();
    let name = recording_name(d);
    let rows = f64_at(d, "rowCount").unwrap_or(0.);
    let mut actions = div().flex().flex_wrap().gap(px(6.));
    if !renaming {
        actions = actions.child(ui::button(
            SharedString::from(format!("rename-{id}")),
            "Rename",
            Variant::Outline,
            true,
            on(cx.listener(move |shell, _, window, cx| {
                shell.states.datasets.renaming = Some(rename_id.clone());
                let input = shell.states.datasets.rename_input.clone();
                let text = current_name.clone();
                input.update(cx, |i, cx| {
                    i.clear(cx);
                    i.set_text(&text, window, cx);
                });
                cx.notify();
            })),
        ));
    }
    actions = actions
        .child(ui::button(
            SharedString::from(format!("label-{id}")),
            "Label",
            Variant::Outline,
            true,
            on(cx.listener(|shell, _, _, cx| shell.select(Page::Labelling, cx))),
        ))
        .child(ui::button(
            SharedString::from(format!("seal-{id}")),
            if sealed { "Unseal" } else { "Seal" },
            Variant::Outline,
            true,
            on(cx.listener(move |shell, _, _, cx| {
                act(shell, "set_datasets_sealed", json!({ "ids": [seal_id.clone()], "sealed": !sealed }), Some(if sealed { "Unsealed".into() } else { "Sealed for the final test".into() }), cx)
            })),
        ))
        .child(ui::button(
            SharedString::from(format!("delete-{id}")),
            "Delete",
            Variant::Outline,
            !st.working,
            on(cx.listener(move |shell, _, _, cx| {
                confirm_delete(
                    shell,
                    vec![delete_id.clone()],
                    "Delete this recording?".into(),
                    format!("This permanently deletes {name} ({rows} rows) from the desktop app. This cannot be undone."),
                    cx,
                )
            })),
        ));
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .py(px(10.))
        .border_t_1()
        .border_color(NERV.frame)
        .child(ui::checkbox(
            SharedString::from(format!("pick-{id}")),
            picked,
            true,
            on(cx.listener(move |shell, _, _, cx| {
                let st = &mut shell.states.datasets;
                if !st.picked.remove(&pick_id) {
                    st.picked.insert(pick_id.clone());
                }
                cx.notify();
            })),
        ))
        .child(info)
        .child(actions)
        .into_any_element()
}

fn labels_from_text(d: &Value) -> Option<&'static str> {
    if str_at(d, "derivedFrom").is_some() {
        return None;
    }
    Some(match str_at(d, "labelsFrom")? {
        "camera" => "Labels marked by the camera, where it saw the fingers meet and part",
        "motion" => {
            "Labels estimated from the watch's motion (no camera): good for testing, less exact for training"
        }
        "recorder" => "Labels marked while recording, by a button, key or cue",
        "mixed" => "Labels marked partly by the camera and partly while recording",
        _ => return None,
    })
}

pub fn options<T: Clone + 'static>(
    items: Vec<(String, T, bool)>,
    apply: impl Fn(&mut Shell, T, &mut Context<Shell>) + Clone + 'static,
) -> Vec<(SharedString, bool, SelectAction)> {
    items
        .into_iter()
        .map(|(text, value, chosen)| {
            let apply = apply.clone();
            let action: SelectAction = Box::new(move |shell, cx| apply(shell, value.clone(), cx));
            (SharedString::from(text), chosen, action)
        })
        .collect()
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    if shell.states.datasets.datasets.is_none() && !shell.states.datasets.loading {
        load(shell, cx);
    }
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Recordings",
        "Every recording to label, train and test on: name, group and seal them here.",
        None,
    ));
    let all = shell.states.datasets.datasets.clone().unwrap_or_default();
    let st = &shell.states.datasets;
    let importing = st.importing;
    let working = st.working;
    let mut body = ui::body();
    body = body.child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(ui::button(
                "import-folder",
                if importing {
                    "Importing…"
                } else {
                    "Import a recording folder"
                },
                Variant::Primary,
                !importing,
                on(cx.listener(|shell, _, _, cx| import_folder(shell, cx))),
            ))
            .child(ui::button(
                "import-csv",
                "Import a single CSV (older format)",
                Variant::Outline,
                !importing,
                on(cx.listener(|shell, _, _, cx| import_csv(shell, cx))),
            )),
    );
    let days: Vec<String> = all
        .iter()
        .map(recording_day)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !all.is_empty() {
        let sealed = all
            .iter()
            .filter(|d| bool_at(d, "sealed") == Some(true))
            .count();
        let seal_options = options(
            days.iter()
                .map(|day| {
                    (
                        format!(
                            "{day} ({})",
                            all.iter().filter(|d| &recording_day(d) == day).count()
                        ),
                        day.clone(),
                        false,
                    )
                })
                .collect(),
            |shell: &mut Shell, day: String, cx: &mut Context<Shell>| {
                let ids: Vec<String> = shell
                    .states
                    .datasets
                    .datasets
                    .iter()
                    .flatten()
                    .filter(|d| recording_day(d) == day)
                    .filter_map(|d| str_at(d, "id").map(str::to_string))
                    .collect();
                act(
                    shell,
                    "set_datasets_sealed",
                    json!({ "ids": ids, "sealed": true }),
                    Some("Sealed for the final test".into()),
                    cx,
                );
            },
        );
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(ui::strong("Final test:"))
                .child(ui::text(
                    format!("{sealed} sealed. Seal a whole day you have not trained on; it is then never trained on, and Final test in Model Lab runs a model over it."),
                    14.,
                    NERV.text,
                ))
                .child(shell.dropdown("seal-day", "Seal a day…", seal_options, true, cx)),
        );
    }
    if let Some(e) = st.error.clone() {
        body = body.child(ui::warning(
            "Recordings",
            Some(
                format!(
                    "{e} Nothing was imported or changed on disk. Fix the issue and try again."
                )
                .into(),
            ),
        ));
    }
    let copies = extra_copies(&all);
    if !copies.is_empty() {
        let names: Vec<String> = copies.iter().map(recording_name).collect();
        let ids: Vec<String> = copies
            .iter()
            .filter_map(|d| str_at(d, "id").map(str::to_string))
            .collect();
        let n = copies.len();
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(ui::text(
                    format!("{n} cop{} of other recordings: they count twice in training and in every test.", if n == 1 { "y" } else { "ies" }),
                    14.,
                    NERV.red,
                ))
                .child(ui::button(
                    "keep-one-each",
                    format!("Keep one of each (delete {n})"),
                    Variant::Destructive,
                    !working,
                    on(cx.listener(move |shell, _, _, cx| {
                        confirm_delete(
                            shell,
                            ids.clone(),
                            "Delete the copies?".into(),
                            format!("This permanently deletes {}, keeping one of each (the sealed one, else the oldest). This cannot be undone.", names.join(", ")),
                            cx,
                        )
                    })),
                )),
        );
    }
    body = body.child(not_ported("Finding recordings that hold one session, converting older recordings, and looking inside a session"));

    // The search toolbar.
    let text = st.search.read(cx).text().to_string();
    let f = st.filter.clone();
    let shown = filter_recordings(&all, &f, &text);
    if !all.is_empty() {
        let labels: Vec<String> = all
            .iter()
            .flat_map(dataset_labels)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut day_opts = vec![("Every day".to_string(), String::new(), f.day.is_empty())];
        day_opts.extend(days.iter().map(|d| (d.clone(), d.clone(), &f.day == d)));
        let mut label_opts = vec![("Every label".to_string(), String::new(), f.label.is_empty())];
        label_opts.extend(
            labels
                .iter()
                .map(|l| (l.replace('_', " "), l.clone(), &f.label == l)),
        );
        let shows: Vec<(String, &'static str, bool)> = [
            ("All", "all"),
            ("With something to fix", "problems"),
            ("Copies", "duplicates"),
            ("Sealed", "sealed"),
            ("Not sealed", "unsealed"),
            ("Labels not reviewed", "unreviewed"),
            ("Labels need work", "needs_work"),
        ]
        .into_iter()
        .map(|(t, v)| (t.to_string(), v, f.show == v))
        .collect();
        let sorts: Vec<(String, &'static str, bool)> = [
            ("By number", "number"),
            ("By day", "day"),
            ("By name", "name"),
            ("Worst contact first", "contact"),
            ("Most holds first", "holds"),
        ]
        .into_iter()
        .map(|(t, v)| (t.to_string(), v, f.sort == v))
        .collect();
        let label_of = |list: &[(String, String, bool)]| {
            list.iter()
                .find(|o| o.2)
                .map(|o| o.0.clone())
                .unwrap_or_default()
        };
        let (day_text, label_text) = (label_of(&day_opts), label_of(&label_opts));
        let show_text = shows
            .iter()
            .find(|o| o.2)
            .map(|o| o.0.clone())
            .unwrap_or_default();
        let sort_text = sorts
            .iter()
            .find(|o| o.2)
            .map(|o| o.0.clone())
            .unwrap_or_default();
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(div().min_w(px(240.)).flex_1().child(st.search.clone()))
                .child(shell.dropdown(
                    "filter-day",
                    day_text,
                    options(
                        day_opts,
                        |s: &mut Shell, v: String, _: &mut Context<Shell>| {
                            s.states.datasets.filter.day = v
                        },
                    ),
                    true,
                    cx,
                ))
                .child(shell.dropdown(
                    "filter-label",
                    label_text,
                    options(
                        label_opts,
                        |s: &mut Shell, v: String, _: &mut Context<Shell>| {
                            s.states.datasets.filter.label = v
                        },
                    ),
                    true,
                    cx,
                ))
                .child(shell.dropdown(
                    "filter-show",
                    show_text,
                    options(
                        shows,
                        |s: &mut Shell, v: &'static str, _: &mut Context<Shell>| {
                            s.states.datasets.filter.show = v
                        },
                    ),
                    true,
                    cx,
                ))
                .child(shell.dropdown(
                    "filter-sort",
                    sort_text,
                    options(
                        sorts,
                        |s: &mut Shell, v: &'static str, _: &mut Context<Shell>| {
                            s.states.datasets.filter.sort = v
                        },
                    ),
                    true,
                    cx,
                ))
                .child(ui::hint(format!("{} of {}", shown.len(), all.len()))),
        );
    }

    // With the chosen ones.
    let chosen: Vec<Value> = all
        .iter()
        .filter(|d| str_at(d, "id").is_some_and(|i| st.picked.contains(i)))
        .cloned()
        .collect();
    if !chosen.is_empty() {
        let ids: Vec<String> = chosen
            .iter()
            .filter_map(|d| str_at(d, "id").map(str::to_string))
            .collect();
        let names: Vec<String> = chosen.iter().map(recording_name).collect();
        let any_grouped = chosen.iter().any(|d| str_at(d, "group").is_some());
        let (seal_ids, unseal_ids, group_ids, ungroup_ids, delete_ids) = (
            ids.clone(),
            ids.clone(),
            ids.clone(),
            ids.clone(),
            ids.clone(),
        );
        let n = chosen.len();
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .p(px(10.))
                .border_1()
                .border_color(NERV.orange)
                .child(ui::strong(format!("{n} chosen")))
                .child(ui::button("chosen-seal", "Seal", Variant::Outline, !working, on(cx.listener(move |shell, _, _, cx| act(shell, "set_datasets_sealed", json!({ "ids": seal_ids.clone(), "sealed": true }), Some("Sealed for the final test".into()), cx)))))
                .child(ui::button("chosen-unseal", "Unseal", Variant::Outline, !working, on(cx.listener(move |shell, _, _, cx| act(shell, "set_datasets_sealed", json!({ "ids": unseal_ids.clone(), "sealed": false }), Some("Unsealed".into()), cx)))))
                .child(div().w(px(180.)).child(st.group_name.clone()))
                .child(ui::button(
                    "chosen-group",
                    "Move to group",
                    Variant::Outline,
                    !working && !st.group_name.read(cx).text().trim().is_empty(),
                    on(cx.listener(move |shell, _, _, cx| {
                        let name = shell.states.datasets.group_name.read(cx).text().trim().to_string();
                        shell.states.datasets.picked.clear();
                        let input = shell.states.datasets.group_name.clone();
                        input.update(cx, |i, cx| i.clear(cx));
                        act(shell, "set_datasets_group", json!({ "ids": group_ids.clone(), "group": name }), Some(format!("Moved to {name}")), cx);
                    })),
                ))
                .when(any_grouped, |this| {
                    this.child(ui::button(
                        "chosen-ungroup",
                        "Take out of group",
                        Variant::Outline,
                        !working,
                        on(cx.listener(move |shell, _, _, cx| {
                            shell.states.datasets.picked.clear();
                            act(shell, "set_datasets_group", json!({ "ids": ungroup_ids.clone(), "group": null }), Some("Taken out of the group".into()), cx);
                        })),
                    ))
                })
                .child(ui::button(
                    "chosen-delete",
                    "Delete",
                    Variant::Destructive,
                    !working,
                    on(cx.listener(move |shell, _, _, cx| {
                        confirm_delete(
                            shell,
                            delete_ids.clone(),
                            format!("Delete {n} recording{}?", if n == 1 { "" } else { "s" }),
                            format!("This permanently deletes {} from the desktop app. This cannot be undone.", names.join(", ")),
                            cx,
                        )
                    })),
                ))
                .child(ui::button(
                    "chosen-clear",
                    "Clear",
                    Variant::Ghost,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.states.datasets.picked.clear();
                        cx.notify();
                    })),
                )),
        );
    }

    // The list, by group.
    if st.loading && st.datasets.is_none() {
        body = body.child(ui::hint("Loading recordings…"));
    } else if all.is_empty() {
        body = body.child(ui::hint("No recordings imported yet."));
    } else {
        let all_picked = !shown.is_empty()
            && shown
                .iter()
                .all(|d| str_at(d, "id").is_some_and(|i| st.picked.contains(i)));
        let shown_ids: Vec<String> = shown
            .iter()
            .filter_map(|d| str_at(d, "id").map(str::to_string))
            .collect();
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(ui::checkbox(
                    "pick-all",
                    all_picked,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        let st = &mut shell.states.datasets;
                        if all_picked {
                            st.picked.clear();
                        } else {
                            st.picked.extend(shown_ids.iter().cloned());
                        }
                        cx.notify();
                    })),
                ))
                .child(ui::text("Choose every recording listed", 14., NERV.text)),
        );
        let mut loose = Vec::new();
        let mut named: Vec<(String, Vec<Value>)> = Vec::new();
        for d in &shown {
            match str_at(d, "group") {
                Some(g) => match named.iter_mut().find(|(n, _)| n == g) {
                    Some((_, list)) => list.push(d.clone()),
                    None => named.push((g.to_string(), vec![d.clone()])),
                },
                None => loose.push(d.clone()),
            }
        }
        named.sort_by(|a, b| a.0.cmp(&b.0));
        let grouped = all.iter().any(|d| str_at(d, "group").is_some());
        if !loose.is_empty() {
            if grouped {
                body = body.child(ui::strong(format!(
                    "In no group ({}) · trains from recorded labels",
                    loose.len()
                )));
            }
            for d in &loose {
                body = body.child(row(shell, d, &all, cx));
            }
        }
        let settings = shell.states.datasets.group_settings.clone();
        for (name, list) in named {
            let total = all
                .iter()
                .filter(|d| str_at(d, "group") == Some(name.as_str()))
                .count();
            let open = shell.states.datasets.open_groups.contains(&name);
            let (toggle, choice) = (name.clone(), choice_for(&settings, &name));
            let count = if list.len() == total {
                format!("{total} recording{}", if total == 1 { "" } else { "s" })
            } else {
                format!("{} of {total}", list.len())
            };
            body = body.child(div().flex().flex_col().gap(px(6.)).pt(px(8.)).child(
                ui::disclosure(
                    SharedString::from(format!("group-{name}")),
                    format!("{name} · {count} · trains from {}", choice.1.to_lowercase()),
                    open,
                    on(cx.listener(move |shell, _, _, cx| {
                        let groups = &mut shell.states.datasets.open_groups;
                        if !groups.remove(&toggle) {
                            groups.insert(toggle.clone());
                        }
                        cx.notify();
                    })),
                    || div().into_any_element(),
                ),
            ));
            if open {
                let group = name.clone();
                let trains = options(
                    COLUMN_CHOICES
                        .iter()
                        .map(|(id, cols, text)| {
                            (
                                text.to_string(),
                                (
                                    id.to_string(),
                                    cols.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
                                ),
                                choice.0 == *id,
                            )
                        })
                        .collect(),
                    move |shell: &mut Shell,
                          (id, cols): (String, Vec<String>),
                          cx: &mut Context<Shell>| {
                        let columns = if id == "recorded" { None } else { Some(cols) };
                        act(
                            shell,
                            "set_group_label_columns",
                            json!({ "group": group.clone(), "columns": columns }),
                            Some(format!("{}: used by the next model you train", group)),
                            cx,
                        );
                    },
                );
                let ungroup_ids: Vec<String> = all
                    .iter()
                    .filter(|d| str_at(d, "group") == Some(name.as_str()))
                    .filter_map(|d| str_at(d, "id").map(str::to_string))
                    .collect();
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .pl(px(20.))
                        .child(ui::text("Trains from", 13., NERV.text))
                        .child(shell.dropdown(
                            SharedString::from(format!("trains-{name}")),
                            choice.1.clone(),
                            trains,
                            true,
                            cx,
                        ))
                        .child(ui::button(
                            SharedString::from(format!("ungroup-{name}")),
                            "Ungroup",
                            Variant::Ghost,
                            !working,
                            on(cx.listener(move |shell, _, _, cx| {
                                act(
                                    shell,
                                    "set_datasets_group",
                                    json!({ "ids": ungroup_ids.clone(), "group": null }),
                                    Some("Taken out of the group".into()),
                                    cx,
                                )
                            })),
                        )),
                );
                for d in &list {
                    body = body.child(div().pl(px(20.)).child(row(shell, d, &all, cx)));
                }
            }
        }
        if shown.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(ui::hint("No recording matches."))
                    .child(ui::button(
                        "show-all",
                        "Show them all",
                        Variant::Ghost,
                        true,
                        on(cx.listener(|shell, _, _, cx| {
                            shell.states.datasets.filter = Filter::default();
                            let search = shell.states.datasets.search.clone();
                            search.update(cx, |i, cx| i.clear(cx));
                            cx.notify();
                        })),
                    )),
            );
        }
    }
    page = page.child(
        modules
            .module("All recordings", Some("Every recording to label, train and test on. Recorder sessions join by themselves.".into()), None)
            .child(body),
    );
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sorts_and_copies_follow_the_react_rules() {
        let all = vec![
            json!({ "id": "a", "sequence": 2, "originalFilename": "rec-2026-11-03T06-35-12Z", "label": "pinch", "contentSha": "x", "importedAt": "2026-11-05" }),
            json!({ "id": "b", "sequence": 1, "originalFilename": "other.csv", "label": "snap", "contentSha": "x", "sealed": true, "importedAt": "2026-11-04" }),
            json!({ "id": "c", "sequence": 3, "originalFilename": "c.csv", "label": "snap", "importedAt": "2026-11-04" }),
        ];
        assert_eq!(recording_day(&all[0]), "2026-11-03");
        let ids = |v: Vec<Value>| {
            v.iter()
                .map(|d| str_at(d, "id").unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(filter_recordings(&all, &Filter::default(), "")),
            ["b", "a", "c"]
        );
        assert_eq!(
            ids(filter_recordings(
                &all,
                &Filter {
                    label: "snap".into(),
                    ..Filter::default()
                },
                ""
            )),
            ["b", "c"]
        );
        assert_eq!(
            ids(filter_recordings(
                &all,
                &Filter {
                    show: "duplicates",
                    ..Filter::default()
                },
                ""
            )),
            ["b", "a"]
        );
        assert_eq!(ids(extra_copies(&all)), ["a"], "the sealed copy is kept");
        assert_eq!(
            choice_for(
                &json!({ "groups": { "g": { "labelColumns": ["manual_label"] } } }),
                "g"
            )
            .1,
            "Hand labels only"
        );
    }
}
