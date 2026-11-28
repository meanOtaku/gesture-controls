//! Recipes (`RecipesPage.tsx`): the recipes with their switches, what holds each back (a conflict, a model or camera
//! it waits for, a built-in gesture switched off), and deleting one. The editor, the pointer simulator and the virtual
//! devices are still drawn by the Tauri app.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, event, list_at, str_at};
use crate::recipe_model;
use crate::shell::{Shell, not_ported};
use crate::theme::NERV;
use crate::ui::{self, Badge, Modules, Variant, on};

#[derive(Default)]
pub struct State {
    pub confirming_delete: Option<String>,
}

/// The built-in gestures a recipe uses that are switched off, so it can never fire (`offGesturesUsed`).
fn off_gestures_used(recipe: &Value, settings: &Value) -> Vec<String> {
    let mut off: Vec<String> = Vec::new();
    for stage in list_at(recipe, "stages") {
        if str_at(stage, "kind") != Some("hold") {
            continue;
        }
        let hold = str_at(stage, "hold").unwrap_or("");
        let gesture = match hold {
            "stemButton" => continue,
            h if h.starts_with("shake") => "shake",
            "wiggle" => "wiggle",
            "hammer" => "hammer",
            h if h.starts_with("swipe") => "swipe",
            "tap" | "doubleTap" => "tap",
            h if h.starts_with("roll") => "roll",
            _ => "pitch",
        };
        if bool_at(settings, &format!("heuristicGestures.{gesture}")) == Some(false)
            && !off.iter().any(|g| g == gesture)
        {
            off.push(gesture.to_string());
        }
    }
    off
}

fn waiting_for(automation: &Value, key: &str, recipe: &str, field: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for entry in list_at(automation, key) {
        if str_at(entry, "recipe") == Some(recipe)
            && let Some(v) = str_at(entry, field)
            && !found.iter().any(|f| f == v)
        {
            found.push(v.to_string());
        }
    }
    found
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let automation = shell.snapshot.automation.clone();
    let calibration = shell.snapshot.calibration.clone();
    let settings = shell.snapshot.settings.clone();
    let names = recipe_model::location_namer(&calibration);
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Recipes",
        "Chain gestures together to control your computer.",
        None,
    ));

    let mut body = ui::body().gap(px(12.));
    let recipes = list_at(&automation, "recipes").to_vec();
    let name_of = |id: &str| {
        recipes
            .iter()
            .find(|r| str_at(r, "id") == Some(id))
            .and_then(|r| str_at(r, "name"))
            .unwrap_or(id)
            .to_string()
    };
    for conflict in list_at(&automation, "conflicts") {
        let resource = str_at(conflict, "resource").unwrap_or("the same thing");
        body = body.child(ui::warning(
            format!("These gestures are fighting over {resource}"),
            Some(
                format!(
                    "“{}” and “{}” both control {resource}, so neither will work. Switch one of them off.",
                    name_of(str_at(conflict, "first").unwrap_or("")),
                    name_of(str_at(conflict, "second").unwrap_or(""))
                )
                .into(),
            ),
        ));
    }
    body = body.child(not_ported(
        "Making and editing a recipe (the editor, the pinch volume knob and snap pointer set-ups)",
    ));
    if !automation.is_null() && recipes.is_empty() {
        body = body.child(ui::hint(
            "No recipes yet. Create one to start controlling the volume with gestures.",
        ));
    }
    let blocked: Vec<&str> = list_at(&automation, "blocked")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let confirming = shell.states.recipes.confirming_delete.clone();
    for recipe in &recipes {
        let id = str_at(recipe, "id").unwrap_or("").to_string();
        let name = str_at(recipe, "name").unwrap_or("").to_string();
        let enabled = bool_at(recipe, "enabled").unwrap_or(false);
        let pending = shell.pending.contains(&format!("recipe:{id}"));
        let models = waiting_for(&automation, "unavailable", &id, "label");
        let cameras = waiting_for(&automation, "unavailableCameras", &id, "gesture");
        let off = off_gestures_used(recipe, &settings);
        let mut badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(ui::text(name.clone(), 14., NERV.text))
            .when(blocked.contains(&id.as_str()), |this| {
                this.child(ui::badge("Paused: conflict", Badge::Destructive))
            });
        if !models.is_empty() {
            badges = badges.child(ui::badge(
                format!("Waiting for model: {}", models.join(", ")),
                Badge::Secondary,
            ));
        }
        if !cameras.is_empty() {
            badges = badges.child(ui::badge(
                format!("Waiting for camera: {}", cameras.join(", ")),
                Badge::Secondary,
            ));
        }
        if !off.is_empty() {
            badges = badges.child(ui::badge(
                format!("Never fires: {} gesture off in Settings", off.join(", ")),
                Badge::Secondary,
            ));
        }
        let (toggle_id, delete_id, ask_id) = (id.clone(), id.clone(), id.clone());
        let actions = div().flex().items_center().gap(px(8.)).child(ui::switch(
            SharedString::from(format!("recipe-{id}")),
            enabled,
            !pending,
            on(cx.listener(move |shell, _, _, cx| {
                let id = toggle_id.clone();
                shell.invoke_into(
                    "set_recipe_enabled",
                    json!({ "id": id, "enabled": !enabled }),
                    event::AUTOMATION,
                    format!("recipe:{id}"),
                    cx,
                );
            })),
        ));
        let actions = if confirming.as_deref() == Some(id.as_str()) {
            actions
                .child(ui::button(
                    SharedString::from(format!("delete-{id}")),
                    format!("Delete {name}"),
                    Variant::Destructive,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        shell.states.recipes.confirming_delete = None;
                        let id = delete_id.clone();
                        shell.invoke_into(
                            "delete_recipe",
                            json!({ "id": id }),
                            event::AUTOMATION,
                            format!("recipe:{id}"),
                            cx,
                        );
                    })),
                ))
                .child(ui::button(
                    SharedString::from(format!("keep-{id}")),
                    "Keep",
                    Variant::Outline,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.states.recipes.confirming_delete = None;
                        cx.notify();
                    })),
                ))
        } else {
            actions.child(ui::button(
                SharedString::from(format!("ask-delete-{id}")),
                "Delete",
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, _, cx| {
                    shell.states.recipes.confirming_delete = Some(ask_id.clone());
                    cx.notify();
                })),
            ))
        };
        body = body.child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(16.))
                .py(px(10.))
                .border_t_1()
                .border_color(NERV.frame)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .min_w_0()
                        .child(badges)
                        .child(ui::text(
                            recipe_model::describe_recipe(recipe, &names, &|g| g.to_string()),
                            12.,
                            NERV.muted,
                        )),
                )
                .child(actions),
        );
    }
    page = page.child(
        modules
            .module(
                "Your recipes",
                Some("Switch on the ones you want".into()),
                None,
            )
            .child(body),
    );
    page = page.child(not_ported("The pointer simulator and the virtual devices"));
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipes_using_switched_off_gestures_are_named() {
        let recipe = json!({ "stages": [{ "kind": "hold", "hold": "doubleTap" }, { "kind": "hold", "hold": "stemButton" }, { "kind": "hold", "hold": "tap" }] });
        let settings = json!({ "heuristicGestures": { "tap": false } });
        assert_eq!(off_gestures_used(&recipe, &settings), ["tap"]);
        let automation = json!({ "unavailable": [{ "recipe": "r", "label": "pinch_in" }, { "recipe": "r", "label": "pinch_in" }] });
        assert_eq!(
            waiting_for(&automation, "unavailable", "r", "label"),
            ["pinch_in"]
        );
    }
}
