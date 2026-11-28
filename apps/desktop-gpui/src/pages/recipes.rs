//! Recipes (`RecipesPage.tsx`): the editor (a new recipe, the pinch volume knob and snap pointer set-ups, or a recipe's
//! Edit button), the recipes with their switches, what holds each back (a conflict, a model or camera it waits for, a
//! built-in gesture switched off), and deleting one. The pointer simulator and the virtual devices are still drawn by
//! the Tauri app.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, event, list_at, str_at};
use crate::pages::recipe_editor;
use crate::recipe_model;
use crate::shell::{Shell, not_ported};
use crate::theme::NERV;
use crate::ui::{self, Badge, Modules, Variant, on};

#[derive(Default)]
pub struct State {
    pub confirming_delete: Option<String>,
    pub editor: Option<recipe_editor::Editor>,
    /// The Gesture library's gestures and the label catalogue, read once when the page first opens.
    pub definitions: Vec<Value>,
    pub labels: Vec<Value>,
    pub loaded: bool,
}

/// Reads the gestures a step can use: the library's (and each one's start and end), and the catalogue's held ones.
fn load(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.recipes.loaded = true;
    shell.invoke(
        "list_gesture_definitions",
        json!({}),
        cx,
        |shell, result, _| {
            shell.states.recipes.definitions = result
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
        },
    );
    shell.invoke("list_model_labels", json!({}), cx, |shell, result, _| {
        shell.states.recipes.labels = result
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
    });
}

fn offers(shell: &Shell) -> recipe_editor::Offers {
    let st = &shell.states.recipes;
    let mut camera_gestures: Vec<(String, String)> = st
        .definitions
        .iter()
        .map(|d| {
            (
                str_at(d, "id").unwrap_or("").to_string(),
                str_at(d, "name").unwrap_or("").to_string(),
            )
        })
        .collect();
    camera_gestures.extend(recipe_model::edge_gestures(&st.definitions, &st.labels));
    recipe_editor::Offers {
        model_labels: list_at(&shell.snapshot.automation, "loadedLabels")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        camera_gestures,
        held: recipe_model::held_gestures(&st.labels),
        locations: list_at(&shell.snapshot.calibration, "targets").to_vec(),
    }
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

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    if !shell.states.recipes.loaded {
        load(shell, cx);
    }
    let automation = shell.snapshot.automation.clone();
    let calibration = shell.snapshot.calibration.clone();
    let settings = shell.snapshot.settings.clone();
    let names = recipe_model::location_namer(&calibration);
    let mut modules = Modules::default();
    let mut editor_module = None;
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
    let editing = shell.states.recipes.editor.is_some();
    let can_start = !editing && !calibration.is_null();
    let start = |id: &'static str,
                 text: &'static str,
                 make: fn(&[Value]) -> Value,
                 cx: &mut Context<Shell>| {
        ui::button(
            id,
            text,
            Variant::Outline,
            can_start,
            on(cx.listener(move |shell, _, window, cx| {
                let locations = list_at(&shell.snapshot.calibration, "targets").to_vec();
                recipe_editor::open(shell, make(&locations), window, cx);
            })),
        )
    };
    body = body
        .child(div().flex().child(start(
            "recipe-pinch-volume",
            "Set up pinch volume knob",
            recipe_model::pinch_volume_recipe,
            cx,
        )))
        .child(ui::hint(
            "Look at the right corner, pinch to grab, turn your wrist, then release. Choose your Pinch In and Pinch Out labels in the setup; enable only one volume recipe.",
        ))
        .child(div().flex().child(start(
            "recipe-snap-pointer",
            "Set up snap mouse pointer",
            recipe_model::snap_pointer_recipe,
            cx,
        )))
        .child(ui::hint(
            "Snap to switch pointer mode on, point with your hand to move the pointer, pinch in and out quickly to click, or pinch and hold to drag; snap again to switch it off. Uses the snap and pinch models; a Mac needs Accessibility permission.",
        ));
    let new_recipe = start(
        "recipe-new",
        "+ New recipe",
        |locations| recipe_model::blank_recipe(locations, "rotationKnob"),
        cx,
    )
    .into_any_element();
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
        let edit_recipe = recipe.clone();
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(ui::switch(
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
            ))
            .child(ui::button(
                SharedString::from(format!("edit-{id}")),
                "Edit",
                Variant::Ghost,
                !editing,
                on(cx.listener(move |shell, _, window, cx| {
                    recipe_editor::open(shell, edit_recipe.clone(), window, cx);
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
    if let Some(is_new) = shell
        .states
        .recipes
        .editor
        .as_ref()
        .map(recipe_editor::Editor::is_new)
    {
        let offers = offers(shell);
        let help_open = shell
            .states
            .recipes
            .editor
            .as_ref()
            .is_some_and(|e| e.help_open);
        let form = recipe_editor::render(shell, &offers, window, cx);
        editor_module = Some(
            modules
                .module(
                    if is_new { "New recipe" } else { "Edit recipe" },
                    Some("Steps, wrist rotation and device".into()),
                    None,
                )
                .child(
                    ui::body()
                        .child(ui::disclosure(
                            "recipe-about",
                            "About recipes",
                            help_open,
                            on(cx.listener(|shell, _, _, cx| {
                                if let Some(e) = shell.states.recipes.editor.as_mut() {
                                    e.help_open = !e.help_open;
                                }
                                cx.notify();
                            })),
                            || ui::hint(recipe_editor::ABOUT).into_any_element(),
                        ))
                        .child(form),
                ),
        );
    }
    if let Some(module) = editor_module {
        page = page.child(module);
    }
    page = page.child(
        modules
            .module(
                "Your recipes",
                Some("Switch on the ones you want".into()),
                Some(new_recipe),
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
