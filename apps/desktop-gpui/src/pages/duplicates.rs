//! Duplicates (`DuplicatesPage.tsx` and `copyCleanup.tsx`): copies of the same recording in a datasets folder (the same
//! sensor samples, whatever their names or labels), with the newest chosen to keep where that can be told. Nothing goes
//! until you confirm, and what goes goes to the Trash. The app's own recordings are never scanned or touched here.

use std::collections::{BTreeSet, HashMap};

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, f64_at, list_at, str_at};
use crate::shell::{Confirm, Shell, ToastKind};
use crate::theme::{NERV, font};
use crate::ui::{self, Modules, Variant, on};

#[derive(Default)]
pub struct State {
    pub picked: Option<String>,
    pub subfolders: Option<bool>,
    pub scanned: Option<(String, bool)>,
    pub groups: Option<Vec<Value>>,
    /// Per group (its `signal`): the path of the copy kept.
    pub keep: HashMap<String, String>,
    pub error: Option<String>,
    pub busy: bool,
}

fn when(ms: f64) -> String {
    if ms <= 0. {
        return "unknown".into();
    }
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%-d %b %Y, %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".into())
}

/// `details` of `copyCleanup.tsx`: when it changed, its hand labels, labels, where it came from and its form.
fn details(copy: &Value) -> String {
    let labels: Vec<&str> = list_at(copy, "labels")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let labels = if labels.is_empty() {
        "no labels".to_string()
    } else {
        labels.join(", ")
    };
    let hand_rows = f64_at(copy, "handLabelledRows").unwrap_or(0.);
    let hand = if hand_rows > 0. {
        format!("{hand_rows} hand-labelled rows")
    } else {
        "no hand labels".into()
    };
    let edited = if bool_at(copy, "relabelledAfterExport") == Some(true) {
        " · relabelled after export"
    } else {
        ""
    };
    let form = if str_at(copy, "kind") == Some("csv") {
        " · one CSV"
    } else if str_at(copy, "csvPath").is_some() {
        " · with its CSV"
    } else {
        ""
    };
    let from = match str_at(copy, "exportedFrom") {
        Some("labelling") => " · exported from Labelling",
        Some("recorder") => " · exported from the Recorder",
        _ => "",
    };
    format!(
        "last changed {} · {hand} · {labels}{from}{edited}{form}",
        when(f64_at(copy, "modifiedMs").unwrap_or(0.))
    )
}

fn folder_of(copy: &Value) -> String {
    let name = str_at(copy, "name").unwrap_or("");
    let parts: Vec<&str> = name.split(['/', '\\']).collect();
    parts[..parts.len().saturating_sub(1)].join("/")
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn move_label(count: usize) -> String {
    if count == 1 {
        "Move 1 copy to the Trash".into()
    } else {
        format!("Move {count} copies to the Trash")
    }
}

/// The copies to move: every copy but the one kept, in the groups where one is chosen.
fn removing(state: &State) -> Vec<String> {
    state
        .groups
        .iter()
        .flatten()
        .filter_map(|g| {
            let kept = state.keep.get(str_at(g, "signal")?)?;
            Some(
                list_at(g, "copies")
                    .iter()
                    .filter_map(|c| str_at(c, "path"))
                    .filter(|p| p != kept)
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .collect()
}

fn undecided(state: &State) -> usize {
    state
        .groups
        .iter()
        .flatten()
        .filter(|g| !str_at(g, "signal").is_some_and(|s| state.keep.contains_key(s)))
        .count()
}

fn scan(shell: &mut Shell, folder: String, subfolders: bool, cx: &mut Context<Shell>) {
    let st = &mut shell.states.duplicates;
    st.scanned = Some((folder.clone(), subfolders));
    st.groups = None;
    st.error = None;
    st.busy = true;
    shell.invoke(
        "scan_export_copies",
        json!({ "folder": folder, "subfolders": subfolders }),
        cx,
        |shell, result, _| {
            let st = &mut shell.states.duplicates;
            st.busy = false;
            match result {
                Ok(found) => {
                    let groups = found.as_array().cloned().unwrap_or_default();
                    st.keep = groups
                        .iter()
                        .filter(|g| bool_at(g, "newestKnown") == Some(true))
                        .filter_map(|g| {
                            Some((
                                str_at(g, "signal")?.to_string(),
                                str_at(g, "copies.0.path")?.to_string(),
                            ))
                        })
                        .collect();
                    st.groups = Some(groups);
                }
                Err(e) => st.error = Some(e),
            }
        },
    );
}

fn trash(shell: &mut Shell, cx: &mut Context<Shell>) {
    let Some((folder, subfolders)) = shell.states.duplicates.scanned.clone() else {
        return;
    };
    let paths = removing(&shell.states.duplicates);
    if paths.is_empty() {
        return;
    }
    shell.states.duplicates.busy = true;
    let asked = paths.clone();
    shell.invoke(
        "trash_export_copies",
        json!({ "folder": folder, "paths": paths, "subfolders": subfolders }),
        cx,
        move |shell, result, cx| {
            shell.states.duplicates.busy = false;
            match result {
                Ok(outcome) => {
                    let moved = list_at(&outcome, "moved")
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|p| asked.iter().any(|a| a == p))
                        .count();
                    match str_at(&outcome, "error") {
                        Some(e) => shell.toast(
                            ToastKind::Error,
                            "Clean up copies",
                            Some(format!("Moved {moved} to the Trash, then stopped: {e}").into()),
                            cx,
                        ),
                        None => {
                            shell.toast(
                                ToastKind::Success,
                                "Clean up copies",
                                Some(
                                    format!(
                                        "Moved {moved} older {} to the Trash.",
                                        if moved == 1 { "copy" } else { "copies" }
                                    )
                                    .into(),
                                ),
                                cx,
                            );
                            scan(shell, folder.clone(), subfolders, cx);
                        }
                    }
                }
                Err(e) => shell.states.duplicates.error = Some(e),
            }
        },
    );
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let export_folder = shell.export_folder();
    let st = &shell.states.duplicates;
    let folder = st.picked.clone().or(export_folder.clone());
    let subfolders = st.subfolders.unwrap_or(true);
    let busy = st.busy;
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Duplicates",
        "Find copies of the same recording in a datasets folder, keep the newest and move the rest to the Trash.",
        None,
    ));

    let groups = st.groups.clone();
    let older: usize = groups
        .iter()
        .flatten()
        .map(|g| list_at(g, "copies").len().saturating_sub(1))
        .sum();
    let picked_differs =
        st.picked.is_some() && export_folder.is_some() && st.picked != export_folder;
    let scan_folder = folder.clone();
    let chooser = ui::panel()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(ui::label("Folder"))
                .child(ui::mono(folder.clone().unwrap_or_else(|| "Not chosen".into()), NERV.cyan))
                .child(ui::button(
                    "dup-choose",
                    if folder.is_some() { "Change…" } else { "Choose…" },
                    Variant::Outline,
                    !busy,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.pick_folder("Find duplicates in", cx, |shell, chosen, _| {
                            if let Some(path) = chosen {
                                shell.states.duplicates.picked = Some(path.to_string_lossy().into_owned());
                            }
                        });
                    })),
                ))
                .when(picked_differs, |this| {
                    this.child(ui::button(
                        "dup-export",
                        "Use the export folder",
                        Variant::Ghost,
                        !busy,
                        on(cx.listener(|shell, _, _, cx| {
                            shell.states.duplicates.picked = None;
                            cx.notify();
                        })),
                    ))
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(ui::checkbox(
                    "dup-subfolders",
                    subfolders,
                    !busy,
                    on(cx.listener(move |shell, _, _, cx| {
                        shell.states.duplicates.subfolders = Some(!subfolders);
                        cx.notify();
                    })),
                ))
                .child(ui::text("Include subfolders (copies in different folders are grouped too)", 14., NERV.text)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(ui::button(
                    "dup-scan",
                    if busy && groups.is_none() { "Scanning…" } else { "Scan" },
                    Variant::Primary,
                    folder.is_some() && !busy,
                    on(cx.listener(move |shell, _, _, cx| {
                        if let Some(folder) = scan_folder.clone() {
                            scan(shell, folder, subfolders, cx);
                        }
                    })),
                ))
                .when_some(groups.as_ref(), |this, g| {
                    this.child(ui::hint(if g.is_empty() {
                        "Nothing to clean up.".to_string()
                    } else {
                        format!(
                            "{} {} copies: {older} older {} to clean up.",
                            g.len(),
                            if g.len() == 1 { "recording has" } else { "recordings have" },
                            if older == 1 { "copy" } else { "copies" }
                        )
                    }))
                }),
        )
        .child(ui::hint(
            "Copies hold the same sensor samples, whatever their names or labels; relabelling changes only the label columns. Exported folders and older single CSVs are read; nothing is changed by a scan.",
        ));
    page = page.child(chooser);

    if st.scanned.is_some() {
        let mut body = ui::body();
        if busy && groups.is_none() {
            body = body.child(ui::hint(
                "Reading every recording in the folder… a large one takes a while.",
            ));
        }
        if let Some(e) = st.error.clone() {
            body = body.child(ui::text(e, 13., NERV.red));
        }
        if groups.as_ref().is_some_and(Vec::is_empty) {
            body = body.child(ui::paragraph("No recording has more than one copy here."));
        }
        for group in groups.iter().flatten() {
            let signal = str_at(group, "signal").unwrap_or("").to_string();
            let copies = list_at(group, "copies");
            let kept = st.keep.get(&signal).cloned();
            let newest = str_at(group, "copies.0.path").unwrap_or("").to_string();
            let newest_known = bool_at(group, "newestKnown") == Some(true);
            let kept_copy = kept.as_ref().and_then(|k| {
                copies
                    .iter()
                    .find(|c| str_at(c, "path") == Some(k.as_str()))
            });
            let kept_rows = kept_copy
                .and_then(|c| f64_at(c, "handLabelledRows"))
                .unwrap_or(0.);
            let more_hand: Vec<String> = match kept_copy {
                Some(_) => copies
                    .iter()
                    .filter(|c| {
                        str_at(c, "path") != kept.as_deref()
                            && f64_at(c, "handLabelledRows").unwrap_or(0.) > kept_rows
                    })
                    .filter_map(|c| str_at(c, "name").map(str::to_string))
                    .collect(),
                None => Vec::new(),
            };
            let folders: BTreeSet<String> = copies.iter().map(folder_of).collect();
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(10.))
                .border_1()
                .border_color(NERV.frame);
            if !newest_known {
                section = section.child(ui::text(
                    "These copies have different labels, and nothing about them (file times, names, which page exported them) says which came later. Choose the one to keep.",
                    12.5,
                    NERV.amber,
                ));
            } else if let Some(reason) = str_at(group, "newestReason") {
                section = section.child(ui::text(
                    format!("{}: {reason}", basename(&newest)),
                    12.,
                    NERV.muted,
                ));
            }
            if folders.len() > 1 {
                section = section.child(ui::text(
                    format!(
                        "The copies are in different folders ({}): one may be there on purpose, such as a relabelled set kept apart.",
                        folders.iter().map(|f| if f.is_empty() { "this folder" } else { f.as_str() }).collect::<Vec<_>>().join(", ")
                    ),
                    12.,
                    NERV.muted,
                ));
            }
            for (index, copy) in copies.iter().enumerate() {
                let path = str_at(copy, "path").unwrap_or("").to_string();
                let is_kept = kept.as_deref() == Some(path.as_str());
                let (sig, chosen_path) = (signal.clone(), path.clone());
                section = section.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .py(px(4.))
                        .child(ui::radio(
                            SharedString::from(format!("keep-{signal}-{index}")),
                            is_kept,
                            !busy,
                            on(cx.listener(move |shell, _, _, cx| {
                                shell
                                    .states
                                    .duplicates
                                    .keep
                                    .insert(sig.clone(), chosen_path.clone());
                                cx.notify();
                            })),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .child(ui::mono(
                                            str_at(copy, "name").unwrap_or("").to_string(),
                                            NERV.text,
                                        ))
                                        .when(kept.is_some(), |this| {
                                            this.child(
                                                div()
                                                    .font_family(font::MONO_BOLD)
                                                    .text_size(px(12.))
                                                    .text_color(if is_kept {
                                                        NERV.green
                                                    } else {
                                                        NERV.muted
                                                    })
                                                    .child(if is_kept {
                                                        "kept"
                                                    } else {
                                                        "to the Trash"
                                                    }),
                                            )
                                        }),
                                )
                                .child(ui::text(details(copy), 12., NERV.muted)),
                        ),
                );
            }
            if kept.is_some() && newest_known && kept.as_deref() != Some(newest.as_str()) {
                section = section.child(ui::text(
                    format!(
                        "You are keeping an older copy: the newest ({}) goes to the Trash.",
                        basename(&newest)
                    ),
                    12.,
                    NERV.red,
                ));
            }
            if !more_hand.is_empty() {
                section = section.child(ui::text(
                    format!(
                        "{} {} more hand-labelled rows than the copy kept ({kept_rows}). Keep that one instead if its labels are the ones you want.",
                        more_hand.join(", "),
                        if more_hand.len() == 1 { "has" } else { "have" }
                    ),
                    12.,
                    NERV.red,
                ));
            }
            body = body.child(section);
        }
        let waiting = undecided(st);
        if waiting > 0 && groups.as_ref().is_some_and(|g| !g.is_empty()) {
            body = body.child(ui::hint(format!(
                "{} you to choose the copy to keep; {} left as {} until you do.",
                if waiting == 1 {
                    "1 recording needs".to_string()
                } else {
                    format!("{waiting} recordings need")
                },
                if waiting == 1 { "it is" } else { "they are" },
                if waiting == 1 { "it is" } else { "they are" }
            )));
        }
        let count = removing(st).len();
        if groups.as_ref().is_some_and(|g| !g.is_empty()) {
            body = body.child(div().flex().justify_end().child(ui::button(
                "dup-trash",
                move_label(count),
                Variant::Destructive,
                !busy && count > 0,
                on(cx.listener(move |shell, _, _, cx| {
                    let waiting = undecided(&shell.states.duplicates);
                    let rest = if waiting > 0 {
                        format!(
                            ", and the {waiting} {} still waiting for your choice {} left alone",
                            if waiting == 1 { "recording" } else { "recordings" },
                            if waiting == 1 { "is" } else { "are" }
                        )
                    } else {
                        String::new()
                    };
                    shell.confirm = Some(Confirm {
                        title: format!("{}?", move_label(count)).into(),
                        body: format!("The copies marked “to the Trash” go to the Trash, where you can get them back. The copy kept of each recording stays where it is{rest}.").into(),
                        cancel: "Keep them".into(),
                        confirm: "Move to the Trash".into(),
                        destructive: true,
                        action: Box::new(trash),
                    });
                    cx.notify();
                })),
            )));
        }
        page = page.child(modules.module("Duplicates found", None, None).child(body));
    }
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_described_and_counted_as_in_the_react_page() {
        let copy = json!({ "name": "a/b.csv", "kind": "csv", "labels": [], "handLabelledRows": 0, "modifiedMs": 0, "exportedFrom": "recorder" });
        assert_eq!(
            details(&copy),
            "last changed unknown · no hand labels · no labels · exported from the Recorder · one CSV"
        );
        assert_eq!(folder_of(&copy), "a");
        let mut state = State {
            groups: Some(vec![
                json!({ "signal": "s1", "copies": [{ "path": "/x/1" }, { "path": "/x/2" }] }),
                json!({ "signal": "s2", "copies": [{ "path": "/y/1" }, { "path": "/y/2" }] }),
            ]),
            ..State::default()
        };
        state.keep.insert("s1".into(), "/x/1".into());
        assert_eq!(removing(&state), ["/x/2"]);
        assert_eq!(undecided(&state), 1);
    }
}
