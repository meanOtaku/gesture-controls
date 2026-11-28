//! The pages, each a port of its React page. A page renders from the shell's [`crate::data::Snapshot`] and its own
//! state here, and calls commands through [`Shell::invoke`].

pub mod datasets;
pub mod drone;
pub mod duplicates;
pub mod gesture_library;
pub mod gestures;
pub mod headphones;
pub mod labels;
pub mod overview;
pub mod recipe_editor;
pub mod recipes;
pub mod settings;
pub mod watch;

use std::collections::HashMap;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Window};
use serde_json::Value;

use crate::chrome;
use crate::data::{event, str_at};
use crate::nav::Page;
use crate::shell::{Shell, not_ported};
use crate::ui;

/// How each recipe has been used this session (`useRecipeActivity`).
#[derive(Default)]
pub struct Activity {
    /// Per recipe: in use now, how many times it started or fired, and when last.
    pub by_recipe: HashMap<String, (bool, u32, Option<String>)>,
    /// The latest moments, newest first: recipe id, `started` / `ended` / `fired`, the time.
    pub recent: Vec<(String, String, String)>,
}

pub const MAX_RECENT: usize = 30;

pub struct PageStates {
    pub overview: overview::State,
    pub watch: watch::State,
    pub headphones: headphones::State,
    pub settings: settings::State,
    pub activity: Activity,
    pub seen: gestures::Seen,
    pub recipes: recipes::State,
    pub drone: drone::State,
    pub duplicates: duplicates::State,
    pub labels: labels::State,
    pub datasets: datasets::State,
    pub gesture_library: gesture_library::State,
    /// The last event of the bus's log already taken in.
    pub seq: u64,
}

impl PageStates {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            overview: overview::State::default(),
            watch: watch::State::new(window, cx),
            headphones: headphones::State::new(window, cx),
            settings: settings::State::new(window, cx),
            activity: Activity::default(),
            seen: gestures::Seen::default(),
            recipes: recipes::State::default(),
            drone: drone::State::default(),
            duplicates: duplicates::State::default(),
            labels: labels::State::new(window, cx),
            datasets: datasets::State::new(window, cx),
            gesture_library: gesture_library::State::default(),
            seq: 0,
        }
    }
}

/// Takes in the events logged since the last frame: what the recipes did.
fn take_events(shell: &mut Shell) {
    let events = shell.shared.since(shell.states.seq);
    for (seq, name, payload) in events {
        shell.states.seq = seq;
        if name == event::RECIPE_ACTIVITY {
            apply_activity(&mut shell.states.activity, &payload, chrome::clock_text());
        }
        shell.states.seen.take(&name, &payload);
    }
}

pub fn apply_activity(activity: &mut Activity, payload: &Value, at: String) {
    let Some(recipe) = str_at(payload, "recipe") else {
        return;
    };
    let moment = str_at(payload, "moment").unwrap_or("fired").to_string();
    let counts = moment != "ended";
    let entry = activity
        .by_recipe
        .entry(recipe.to_string())
        .or_insert((false, 0, None));
    entry.0 = moment == "started";
    if counts {
        entry.1 += 1;
        entry.2 = Some(at.clone());
    }
    activity.recent.insert(0, (recipe.to_string(), moment, at));
    activity.recent.truncate(MAX_RECENT);
}

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    take_events(shell);
    match shell.page {
        Page::Main => overview::render(shell, window, cx),
        Page::Watch => watch::render(shell, window, cx),
        Page::Gestures => gestures::render(shell, window, cx),
        Page::Recipes => recipes::render(shell, window, cx),
        Page::Drone => drone::render(shell, window, cx),
        Page::Duplicates => duplicates::render(shell, window, cx),
        Page::Labels => labels::render(shell, window, cx),
        Page::Datasets => datasets::render(shell, window, cx),
        Page::GestureLibrary => gesture_library::render(shell, window, cx),
        Page::Headphone => headphones::render(shell, window, cx),
        Page::Settings => settings::render(shell, window, cx),
        page => placeholder(page),
    }
}

fn placeholder(page: Page) -> AnyElement {
    ui::page()
        .child(ui::hero(
            page.label(),
            "This page is next in the port.",
            None,
        ))
        .child(not_ported(page.label()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn activity_counts_starts_and_fires_but_not_ends() {
        let mut activity = Activity::default();
        apply_activity(
            &mut activity,
            &json!({ "recipe": "r", "moment": "started" }),
            "10:00:00".into(),
        );
        apply_activity(
            &mut activity,
            &json!({ "recipe": "r", "moment": "ended" }),
            "10:00:01".into(),
        );
        let (in_use, uses, last) = activity.by_recipe["r"].clone();
        assert!(!in_use);
        assert_eq!(uses, 1);
        assert_eq!(last.as_deref(), Some("10:00:00"));
        assert_eq!(activity.recent.len(), 2);
    }
}
