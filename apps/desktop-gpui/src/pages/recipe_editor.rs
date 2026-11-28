//! The recipe editor (`RecipeEditor.tsx`, with `WristRangeCalibration.tsx` and `HeadRangeCalibration.tsx`): the steps
//! that must all hold, what the recipe controls, then the pointer's settings or the wrist rotation and the virtual
//! device it turns. The Recipes page opens it for a new recipe, a set-up, or a recipe's Edit button.

use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::data::{bool_at, event, f64_at, list_at, str_at};
use crate::input::{InputEvent, TextInput};
use crate::recipe_model::{
    self as model, ACTIONS, AXES, DEVICE_KINDS, HOLDS, HeadRangeMeter, HeldGesture,
    MIN_HEAD_RANGE_DEGREES, MIN_WRIST_RANGE_DEGREES, NumberSpec, POINTER_MODES, POINTER_SOURCES,
    SCREEN_ANCHORS, WristRangeMeter, format_number,
};
use crate::shell::{SelectAction, Shell};
use crate::theme::{NERV, font};
use crate::ui::{self, Variant, on};

/// The editor's numeric fields, in the order the React form checks them.
const DEAD_ZONE: usize = 0;
const A: usize = 1;
const B: usize = 2;
const SPEED: usize = 3;
const LOOKBACK: usize = 4;
const RANGE_ACROSS: usize = 5;
const RANGE_UP: usize = 6;
const NUMBERS: usize = 7;

const WRIST_EVENT: &str = "watch-orientation-batch";

/// What the page knows that a step can use: loaded models' labels, library gestures, held gestures, locations.
pub struct Offers {
    pub model_labels: Vec<String>,
    pub camera_gestures: Vec<(String, String)>,
    pub held: Vec<HeldGesture>,
    pub locations: Vec<Value>,
}

/// One step before the wrist rotation or pointer, and its two text fields (a model label, or grab and release).
pub struct Step {
    pub stage: Value,
    first: Entity<TextInput>,
    second: Entity<TextInput>,
}

pub struct Editor {
    recipe: Value,
    name: Entity<TextInput>,
    name_touched: bool,
    steps: Vec<Step>,
    axis: String,
    invert: bool,
    initial_kind: String,
    kind: String,
    initial_action: String,
    action: String,
    keys: Entity<TextInput>,
    keys_touched: bool,
    apps: Entity<TextInput>,
    /// "" is where the recipe is looked at.
    overlay_at: String,
    press: Entity<TextInput>,
    hold: Entity<TextInput>,
    release: Entity<TextInput>,
    pointer_mode: String,
    pointer_source: String,
    reverse_across: bool,
    reverse_up: bool,
    own_pointer: bool,
    server_error: Option<String>,
    saving: bool,
    numbers: Vec<Entity<TextInput>>,
    /// The saved value of each number: what an untouched field keeps.
    committed: [f64; NUMBERS],
    touched: [bool; NUMBERS],
    submitted: bool,
    /// Measuring the wrist's range, and how many orientation batches had come when it was last read.
    wrist: Option<(WristRangeMeter, u64)>,
    head: Option<(HeadRangeMeter, u64)>,
    pub help_open: bool,
}

fn editor(shell: &mut Shell) -> Option<&mut Editor> {
    shell.states.recipes.editor.as_mut()
}

/// Every field redraws the page as it changes; Enter saves, as in the form.
fn input(
    placeholder: &str,
    value: &str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Entity<TextInput> {
    let input = Shell::new_input(placeholder, value, cx);
    cx.subscribe_in(&input, window, |shell, _, event, window, cx| match event {
        InputEvent::Changed => cx.notify(),
        InputEvent::Submitted => submit(shell, window, cx),
    })
    .detach();
    input
}

/// Runs `leave` on the editor when the field loses the focus (`onBlur`).
fn on_leave(
    input: &Entity<TextInput>,
    window: &mut Window,
    cx: &mut Context<Shell>,
    leave: impl Fn(&mut Editor) + 'static,
) {
    let handle = input.focus_handle(cx);
    cx.on_blur(&handle, window, move |shell, _, cx| {
        if let Some(e) = editor(shell) {
            leave(e);
        }
        cx.notify();
    })
    .detach();
}

fn set_text(input: &Entity<TextInput>, text: &str, cx: &mut App) {
    input.update(cx, |input, cx| input.replace(text, cx));
}

/// A label typed into a step or the pointer: lowercase, without spaces around it.
fn label_of(input: &Entity<TextInput>, cx: &App) -> String {
    input.read(cx).text().trim().to_lowercase()
}

impl Step {
    fn new(stage: Value, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let first = str_at(&stage, "label")
            .or_else(|| str_at(&stage, "startLabel"))
            .unwrap_or("")
            .to_string();
        let second = str_at(&stage, "endLabel").unwrap_or("").to_string();
        Self {
            first: input("label, e.g. snap_fingers", &first, window, cx),
            second: input("", &second, window, cx),
            stage,
        }
    }

    /// The step with what its fields hold now.
    fn current(&self, cx: &App) -> Value {
        let mut stage = self.stage.clone();
        match str_at(&stage, "kind") {
            Some("model") => stage["label"] = json!(label_of(&self.first, cx)),
            Some("modelPair") => {
                stage["startLabel"] = json!(label_of(&self.first, cx));
                stage["endLabel"] = json!(label_of(&self.second, cx));
            }
            _ => {}
        }
        stage
    }

    /// Puts a new step in this row, its labels in the fields.
    fn replace(&mut self, stage: Value, cx: &mut App) {
        match str_at(&stage, "kind") {
            Some("model") => set_text(&self.first, str_at(&stage, "label").unwrap_or(""), cx),
            Some("modelPair") => {
                set_text(&self.first, str_at(&stage, "startLabel").unwrap_or(""), cx);
                set_text(&self.second, str_at(&stage, "endLabel").unwrap_or(""), cx);
            }
            _ => {}
        }
        self.stage = stage;
    }
}

/// A spec for a field that is not shown; it is never parsed (`UNUSED_SPEC`).
fn unused_spec() -> NumberSpec {
    NumberSpec {
        label: "Unused",
        unit: String::new(),
        min: 0.,
        max: 0.,
        step: 1.,
        default: 0.,
        description: "",
    }
}

fn specs(kind: &str, action: &str) -> [NumberSpec; NUMBERS] {
    let (a, b) = model::device_specs(kind, action);
    [
        model::dead_zone_spec(),
        a,
        b.unwrap_or_else(unused_spec),
        model::pointer_speed_spec(),
        model::pointer_lookback_spec(),
        model::head_range_across_spec(),
        model::head_range_up_spec(),
    ]
}

impl Editor {
    pub fn new(recipe: Value, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let drive = model::drive_stage(&recipe);
        let pointer = model::pointer_stage(&recipe);
        let kind = str_at(&recipe, "device.kind")
            .unwrap_or("rotationKnob")
            .to_string();
        let action = str_at(&recipe, "action").unwrap_or("volume").to_string();
        let (a, b) = model::device_numbers(&recipe["device"], &action);
        let committed = [
            f64_at(&drive, "deadZoneDegrees").unwrap_or(model::dead_zone_spec().default),
            a,
            b,
            f64_at(&pointer, "pixelsPerDegree").unwrap_or(model::pointer_speed_spec().default),
            f64_at(&pointer, "lookbackMs").unwrap_or(model::pointer_lookback_spec().default),
            f64_at(&pointer, "headRange.acrossDegrees")
                .unwrap_or(model::head_range_across_spec().default),
            f64_at(&pointer, "headRange.upDegrees").unwrap_or(model::head_range_up_spec().default),
        ];
        let numbers: Vec<Entity<TextInput>> = committed
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let field = input("", &format_number(*value), window, cx);
                on_leave(&field, window, cx, move |e| e.touched[index] = true);
                field
            })
            .collect();
        let name = input(
            "e.g. Pinch to change volume",
            str_at(&recipe, "name").unwrap_or(""),
            window,
            cx,
        );
        on_leave(&name, window, cx, |e| e.name_touched = true);
        let keys = input(
            "cmd+shift+4",
            str_at(&recipe, "keys").unwrap_or(""),
            window,
            cx,
        );
        on_leave(&keys, window, cx, |e| e.keys_touched = true);
        let apps_text = list_at(&recipe, "apps")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let apps = input("Everywhere", &apps_text, window, cx);
        let text = |k: &str| str_at(&pointer, k).unwrap_or("").to_string();
        let press = input("", &text("pressLabel"), window, cx);
        let hold = input("", &text("holdLabel"), window, cx);
        let release = input("", &text("releaseLabel"), window, cx);
        let steps = model::leading_stages(&recipe)
            .into_iter()
            .map(|stage| Step::new(stage, window, cx))
            .collect();
        Self {
            name,
            name_touched: false,
            steps,
            axis: str_at(&drive, "axis").unwrap_or("roll").to_string(),
            invert: bool_at(&drive, "invert").unwrap_or(false),
            initial_kind: kind.clone(),
            kind,
            initial_action: action.clone(),
            action,
            keys,
            keys_touched: false,
            apps,
            overlay_at: str_at(&recipe, "overlayAt").unwrap_or("").to_string(),
            press,
            hold,
            release,
            // A pointer step saved before the choice existed moved the pointer like a mouse.
            pointer_mode: str_at(&pointer, "mode").unwrap_or("mouse").to_string(),
            pointer_source: str_at(&pointer, "source").unwrap_or("watch").to_string(),
            reverse_across: bool_at(&pointer, "reverseAcross").unwrap_or(false),
            reverse_up: bool_at(&pointer, "reverseUp").unwrap_or(false),
            own_pointer: bool_at(&pointer, "ownPointer").unwrap_or(false),
            server_error: None,
            saving: false,
            numbers,
            committed,
            touched: [false; NUMBERS],
            submitted: false,
            wrist: None,
            head: None,
            help_open: false,
            recipe,
        }
    }

    pub fn is_new(&self) -> bool {
        str_at(&self.recipe, "id").unwrap_or("").is_empty()
    }

    fn trigger(&self) -> bool {
        model::is_trigger(&self.action)
    }

    fn pointer(&self) -> bool {
        model::is_pointer(&self.action)
    }

    fn current_steps(&self, cx: &App) -> Vec<Value> {
        self.steps.iter().map(|s| s.current(cx)).collect()
    }

    fn specs(&self) -> [NumberSpec; NUMBERS] {
        specs(&self.kind, &self.action)
    }

    fn shows_second(&self) -> bool {
        model::device_specs(&self.kind, &self.action).1.is_some()
    }

    /// Switching device or what it controls resets its two numbers to the defaults for that pair, because the same
    /// number means something different in points, percent and pixels. The dead zone is the recipe's own.
    fn follow_device(&mut self, cx: &mut App) {
        let (a, b) = if self.kind == self.initial_kind && self.action == self.initial_action {
            model::device_numbers(&self.recipe["device"], &self.action)
        } else {
            model::default_numbers(&self.kind, &self.action)
        };
        for (index, value) in [(A, a), (B, b)] {
            if self.committed[index] != value {
                self.committed[index] = value;
                self.touched[index] = false;
                set_text(&self.numbers[index], &format_number(value), cx);
            }
        }
    }

    /// The message under a number field: its error once left or submitted, else nothing.
    fn number_error(&self, index: usize, spec: &NumberSpec, cx: &App) -> Option<String> {
        let text = self.numbers[index].read(cx).text();
        let dirty = text != format_number(self.committed[index]);
        if !dirty || !(self.submitted || self.touched[index]) {
            return None;
        }
        model::parse_number(text, spec).err()
    }

    /// The device's numbers as typed, or `None` while one is not a number.
    fn draft_numbers(&self, cx: &App) -> Option<(f64, f64)> {
        let read = |index: usize| {
            let text = self.numbers[index].read(cx).text().trim().to_string();
            text.parse::<f64>().ok().filter(|v| v.is_finite())
        };
        let a = read(A)?;
        let b = if self.shows_second() { read(B)? } else { 0. };
        Some((a, b))
    }
}

/// Opens the editor on `recipe` (a new one has the id "").
pub fn open(shell: &mut Shell, recipe: Value, window: &mut Window, cx: &mut Context<Shell>) {
    shell.states.recipes.editor = Some(Editor::new(recipe, window, cx));
    cx.notify();
}

fn first_unused_hold(steps: &[Value]) -> &'static str {
    HOLDS
        .iter()
        .map(|(value, _)| *value)
        .find(|hold| {
            !steps
                .iter()
                .any(|s| str_at(s, "kind") == Some("hold") && str_at(s, "hold") == Some(*hold))
        })
        .unwrap_or("stemButton")
}

/// A fresh step of `kind`, as the step's type menu makes it.
fn fresh_step(kind: &str, offers: &Offers, steps: &[Value]) -> Value {
    match kind {
        "headAt" => {
            json!({ "kind": "headAt", "location": offers.locations.first().and_then(|l| str_at(l, "id")).unwrap_or("") })
        }
        "modelPair" => {
            let gesture = offers
                .held
                .iter()
                .find(|g| g.id == "pinch")
                .or(offers.held.first());
            json!({
                "kind": "modelPair",
                "startLabel": gesture.map_or("pinch_in", |g| g.start.as_str()),
                "endLabel": gesture.map_or("pinch_out", |g| g.end.as_str()),
            })
        }
        "model" => {
            json!({ "kind": "model", "label": offers.model_labels.first().cloned().unwrap_or_default(), "hold": "held" })
        }
        "camera" => {
            json!({ "kind": "camera", "gesture": offers.camera_gestures.first().map(|g| g.0.clone()).unwrap_or_default(), "hold": "held" })
        }
        _ => json!({ "kind": "hold", "hold": first_unused_hold(steps) }),
    }
}

/// What the form holds when it is saved, every field read and checked.
pub struct Form<'a> {
    pub name: &'a str,
    pub steps: Vec<Value>,
    pub action: &'a str,
    pub axis: &'a str,
    pub invert: bool,
    pub kind: &'a str,
    pub keys: &'a str,
    pub apps: Vec<String>,
    pub overlay_at: &'a str,
    /// Press, hold and release.
    pub labels: [&'a str; 3],
    pub pointer_mode: &'a str,
    pub pointer_source: &'a str,
    /// Left and right, up and down.
    pub reverse: (bool, bool),
    pub own_pointer: bool,
    pub values: [f64; NUMBERS],
}

/// The recipe to save: `base` (its id and switch) with what the form holds (the `onSave` argument of `submit`).
pub fn assemble(base: &Value, f: &Form) -> Value {
    let trigger = model::is_trigger(f.action);
    let pointer = model::is_pointer(f.action);
    let mut stages = f.steps.clone();
    if pointer {
        let mut stage = json!({
            "kind": "pointer",
            "pixelsPerDegree": f.values[SPEED],
            "pressLabel": f.labels[0],
            "holdLabel": f.labels[1],
            "releaseLabel": f.labels[2],
            // The backend keeps whole milliseconds.
            "lookbackMs": f.values[LOOKBACK].round().clamp(0., f64::from(u32::MAX)) as u32,
            "mode": f.pointer_mode,
            "source": f.pointer_source,
            "reverseAcross": f.reverse.0,
            "reverseUp": f.reverse.1,
        });
        // The head always goes by its range; the hand has none.
        if f.pointer_source == "head" {
            stage["headRange"] =
                json!({ "acrossDegrees": f.values[RANGE_ACROSS], "upDegrees": f.values[RANGE_UP] });
            stage["ownPointer"] = json!(f.own_pointer);
        }
        stages.push(stage);
    } else if !trigger {
        stages.push(json!({ "kind": "drive", "axis": f.axis, "deadZoneDegrees": f.values[DEAD_ZONE], "invert": f.invert }));
    }
    let mut recipe = base.clone();
    recipe["name"] = json!(f.name.trim());
    recipe["stages"] = json!(stages);
    recipe["action"] = json!(f.action);
    let fields = recipe.as_object_mut().expect("a recipe is an object");
    for key in ["keys", "apps", "overlayAt"] {
        fields.remove(key);
    }
    if f.action == "shortcut" {
        recipe["keys"] = json!(f.keys.trim());
    }
    if !f.apps.is_empty() {
        recipe["apps"] = json!(f.apps);
    }
    if model::shows_overlay(f.action) && !f.overlay_at.is_empty() {
        recipe["overlayAt"] = json!(f.overlay_at);
    }
    recipe["device"] = if trigger || pointer {
        model::build_device(
            "rotationKnob",
            model::default_numbers("rotationKnob", "volume"),
            "volume",
        )
    } else {
        model::build_device(f.kind, (f.values[A], f.values[B]), f.action)
    };
    recipe
}

fn submit(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) {
    let Some(e) = shell.states.recipes.editor.as_mut() else {
        return;
    };
    if e.saving {
        return;
    }
    e.name_touched = true;
    let name = e.name.read(cx).text().to_string();
    if model::name_problem(&name).is_some() {
        window.focus(&e.name.focus_handle(cx));
        cx.notify();
        return;
    }
    let trigger = e.trigger();
    let pointer = e.pointer();
    let steps = e.current_steps(cx);
    let locations = list_at(&shell.snapshot.calibration, "targets").to_vec();
    let (press, hold, release) = (
        label_of(&e.press, cx),
        label_of(&e.hold, cx),
        label_of(&e.release, cx),
    );
    if model::chain_problem(&steps, &locations, trigger, pointer).is_some()
        || (pointer && model::pointer_labels_problem(&press, &hold, &release).is_some())
    {
        cx.notify();
        return;
    }
    let apps = model::parse_apps(e.apps.read(cx).text());
    if model::apps_problem(&apps).is_some() {
        window.focus(&e.apps.focus_handle(cx));
        cx.notify();
        return;
    }
    let keys = e.keys.read(cx).text().to_string();
    if e.action == "shortcut" && model::shortcut_problem(&keys).is_some() {
        e.keys_touched = true;
        window.focus(&e.keys.focus_handle(cx));
        cx.notify();
        return;
    }
    // A trigger has no wrist rotation or device, so there is nothing numeric to check.
    let mut values = [0.; NUMBERS];
    if trigger {
        let defaults = [
            model::dead_zone_spec().default,
            model::default_numbers("rotationKnob", "volume").0,
            0.,
            model::pointer_speed_spec().default,
            model::pointer_lookback_spec().default,
            model::head_range_across_spec().default,
            model::head_range_up_spec().default,
        ];
        values = defaults;
    } else {
        e.submitted = true;
        let specs = e.specs();
        for index in 0..NUMBERS {
            let text = e.numbers[index].read(cx).text().to_string();
            if text == format_number(e.committed[index]) {
                // Untouched: keep the exact saved value, not its rounded text.
                values[index] = e.committed[index];
                continue;
            }
            match model::parse_number(&text, &specs[index]) {
                Ok(v) => values[index] = v,
                Err(_) => {
                    window.focus(&e.numbers[index].focus_handle(cx));
                    cx.notify();
                    return;
                }
            }
        }
    }
    let recipe = assemble(
        &e.recipe,
        &Form {
            name: &name,
            steps,
            action: &e.action,
            axis: &e.axis,
            invert: e.invert,
            kind: &e.kind,
            keys: &keys,
            apps,
            overlay_at: &e.overlay_at,
            labels: [&press, &hold, &release],
            pointer_mode: &e.pointer_mode,
            pointer_source: &e.pointer_source,
            reverse: (e.reverse_across, e.reverse_up),
            own_pointer: e.own_pointer,
            values,
        },
    );
    e.saving = true;
    e.server_error = None;
    shell.invoke(
        "save_recipe",
        json!({ "recipe": recipe }),
        cx,
        |shell, result, _| match result {
            Ok(state) => {
                shell.shared.put(event::AUTOMATION, state);
                shell.states.recipes.editor = None;
            }
            Err(error) => {
                if let Some(e) = editor(shell) {
                    e.saving = false;
                    e.server_error = Some(error);
                }
            }
        },
    );
    cx.notify();
}

/// Takes in what the watch and the headphones sent since the last frame, while a range is being measured.
fn take_samples(shell: &mut Shell) {
    let shared = shell.shared.clone();
    let Some(e) = editor(shell) else {
        return;
    };
    let bus = shared.bus.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((meter, seen)) = e.wrist.as_mut() {
        let count = bus.counts.get(WRIST_EVENT).copied().unwrap_or(0);
        if count != *seen {
            *seen = count;
            for sample in bus
                .latest
                .get(WRIST_EVENT)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let q: Vec<f64> = list_at(sample, "quaternion")
                    .iter()
                    .filter_map(Value::as_f64)
                    .collect();
                if let [w, i, j, k] = q[..] {
                    meter.observe([w, i, j, k]);
                }
            }
        }
    }
    if let Some((meter, seen)) = e.head.as_mut() {
        let count = bus.counts.get(event::HEAD_POSE).copied().unwrap_or(0);
        if count != *seen {
            *seen = count;
            if let Some(pose) = bus.latest.get(event::HEAD_POSE) {
                meter.observe(
                    f64_at(pose, "yawDeg").unwrap_or(f64::NAN),
                    f64_at(pose, "pitchDeg").unwrap_or(f64::NAN),
                );
            }
        }
    }
}

fn event_count(shell: &Shell, name: &str) -> u64 {
    let bus = shell.shared.bus.lock().unwrap_or_else(|p| p.into_inner());
    bus.counts.get(name).copied().unwrap_or(0)
}

// --- Drawing ---------------------------------------------------------------------------------------------------------

/// `.recipe-steps`: a framed group with its legend.
fn fieldset(legend: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .w_full()
        .min_w_0()
        .px(px(16.))
        .pt(px(10.))
        .pb(px(16.))
        .border_1()
        .border_color(NERV.frame)
        .child(
            div()
                .font_family(font::LABEL)
                .text_size(px(12.5))
                .text_color(NERV.muted)
                .child(legend.to_uppercase()),
        )
}

/// `.recipe-row`: fields side by side, wrapping below about 13rem each.
fn row() -> Div {
    div().flex().flex_wrap().items_start().gap(px(16.)).w_full()
}

fn cell(content: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w(px(208.))
        .flex()
        .flex_col()
        .child(content)
}

fn error_text(text: impl Into<SharedString>) -> Div {
    ui::text(text, 13., NERV.red)
}

fn message(error: Option<String>, hint: impl Into<SharedString>) -> Div {
    match error {
        Some(e) => error_text(e),
        None => ui::hint(hint),
    }
}

/// A switch with its words beside it (`.recipe-switch`).
fn labelled_switch(
    id: &str,
    on_now: bool,
    words: &str,
    cx: &mut Context<Shell>,
    flip: fn(&mut Editor),
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .min_h(px(36.))
        .child(ui::switch(
            SharedString::from(id.to_string()),
            on_now,
            true,
            on(cx.listener(move |shell, _, _, cx| {
                if let Some(e) = editor(shell) {
                    flip(e);
                }
                cx.notify();
            })),
        ))
        .child(ui::text(words.to_string(), 14., NERV.text))
}

/// A field with suggestions under it while it has the focus (`SuggestInput`).
fn suggest(
    id: &str,
    field: &Entity<TextInput>,
    suggestions: &[String],
    window: &Window,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let typed = field.read(cx).text().trim().to_lowercase();
    let shown: Vec<String> = suggestions
        .iter()
        .filter(|s| s.to_lowercase().contains(&typed) && s.to_lowercase() != typed)
        .cloned()
        .collect();
    let focused = field.focus_handle(cx).is_focused(window);
    let mut root = div()
        .relative()
        .min_w(px(160.))
        .flex_1()
        .child(field.clone());
    if focused && !shown.is_empty() {
        let mut list = div()
            .flex()
            .flex_col()
            .min_w(px(200.))
            .py(px(3.))
            .bg(NERV.bg)
            .border_1()
            .border_color(NERV.orange)
            .font_family(font::MONO)
            .text_size(px(13.));
        for (index, item) in shown.into_iter().enumerate() {
            let target = field.clone();
            let text = item.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("{id}-suggest-{index}")))
                    .min_h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .text_color(NERV.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(NERV.orange).text_color(NERV.bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            set_text(&target, &text, cx);
                            cx.notify();
                        }),
                    )
                    .child(item),
            );
        }
        root = root.child(
            gpui::deferred(
                gpui::anchored()
                    .snap_to_window()
                    .child(div().pt(px(38.)).child(list)),
            )
            .with_priority(1),
        );
    }
    root.into_any_element()
}

/// A labelled field made of a small label over a control (`<label>Grab label<SuggestInput/></label>`).
fn small_labelled(text: &str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .flex_1()
        .min_w(px(160.))
        .child(ui::text(text.to_string(), 13., NERV.text))
        .child(control)
}

/// A dropdown option that changes the editor.
fn choose(
    text: impl Into<SharedString>,
    chosen: bool,
    act: impl Fn(&mut Editor, &mut App) + 'static,
) -> (SharedString, bool, SelectAction) {
    (
        text.into(),
        chosen,
        Box::new(move |shell: &mut Shell, cx: &mut Context<Shell>| {
            if let Some(e) = shell.states.recipes.editor.as_mut() {
                act(e, cx);
            }
        }),
    )
}

/// A number field (`NumberField` with no "Edited" marker): its label, the box with its unit and a reset to the default,
/// then the error or what it does and allows.
fn number_field(e: &Editor, index: usize, spec: &NumberSpec, cx: &mut Context<Shell>) -> Div {
    let error = e.number_error(index, spec, cx);
    let text = e.numbers[index].read(cx).text().to_string();
    let default_text = format!(
        "{}{}",
        format_number(spec.default),
        if spec.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", spec.unit)
        }
    );
    let differs = text != format_number(spec.default);
    let reset_to = format_number(spec.default);
    let field = e.numbers[index].clone();
    let hint = if spec.description.is_empty() {
        model::range_hint(spec)
    } else {
        format!("{}. {}", spec.description, model::range_hint(spec))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(ui::label(spec.label))
        // The unit and the reset sit inside the box, at its right (`.field-unit`, `.field-reset`).
        .child(
            div()
                .relative()
                .w_full()
                .child(e.numbers[index].clone())
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(!spec.unit.is_empty(), |this| {
                            this.child(ui::mono(spec.unit.clone(), NERV.muted))
                        })
                        .when(differs, |this| {
                            this.child(
                                div()
                                    .id(SharedString::from(format!("recipe-reset-{index}")))
                                    .px(px(4.))
                                    .text_color(NERV.muted)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(NERV.orange))
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        set_text(&field, &reset_to, cx);
                                        if let Some(e) = editor(shell) {
                                            e.touched[index] = true;
                                        }
                                        cx.notify();
                                    }))
                                    .child("↺"),
                            )
                        }),
                ),
        )
        .child(match error {
            Some(e) => error_text(e),
            None => ui::hint(format!("{hint} · default {default_text}")),
        })
}

fn degrees(value: f64) -> String {
    format!("{}°", value.round() as i64)
}

/// `WristRangeCalibration`: measure how far the wrist turns comfortably and make that the whole scale.
fn wrist_calibration(e: &Editor, draft: Option<(f64, f64)>, cx: &mut Context<Shell>) -> Div {
    let scale = model::action_info(&e.action).scale;
    let base = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(ui::label("Wrist range"));
    let Some((meter, _)) = e.wrist.as_ref() else {
        let saved = draft
            .and_then(|n| model::span_for_numbers(&e.kind, n, scale))
            .filter(|s| s.is_finite())
            .map(|s| {
                format!(
                    "Now turning about {} takes it from one end to the other. ",
                    degrees(s)
                )
            })
            .unwrap_or_default();
        return base
            .child(div().flex().child(ui::button(
                "recipe-wrist-calibrate",
                "Calibrate wrist range",
                Variant::Outline,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    let seen = event_count(shell, WRIST_EVENT);
                    if let Some(e) = editor(shell) {
                        e.wrist = Some((WristRangeMeter::new(&e.axis), seen));
                    }
                    cx.notify();
                })),
            )))
            .child(ui::hint(format!(
                "{saved}Calibrate to turn your wrist through a range that is comfortable for you and make that range the whole scale. Saving the recipe keeps it."
            )));
    };
    let range = meter.range;
    let span = range.span();
    let enough = span >= MIN_WRIST_RANGE_DEGREES;
    let kind = e.kind.clone();
    let second = e.shows_second();
    base.child(ui::hint(format!(
        "Turn your wrist ({}) as far as is comfortable one way, then the other way. Now {}; from {} to {}, a range of {}.",
        e.axis,
        degrees(range.now),
        degrees(range.min),
        degrees(range.max),
        degrees(span)
    )))
    .child(
        div()
            .flex()
            .gap(px(8.))
            .child(ui::button(
                "recipe-wrist-use",
                "Use this range",
                Variant::Primary,
                enough && draft.is_some(),
                on(cx.listener(move |shell, _, _, cx| {
                    if let Some(e) = editor(shell) {
                        if let Some(numbers) = e.draft_numbers(cx) {
                            let (a, b) = model::calibrated_numbers(&kind, span, scale, numbers);
                            set_text(&e.numbers[A], &format_number(a), cx);
                            if second {
                                set_text(&e.numbers[B], &format_number(b), cx);
                            }
                        }
                        e.wrist = None;
                    }
                    cx.notify();
                })),
            ))
            .child(ui::button(
                "recipe-wrist-cancel",
                "Cancel",
                Variant::Ghost,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    if let Some(e) = editor(shell) {
                        e.wrist = None;
                    }
                    cx.notify();
                })),
            )),
    )
    .when(!enough, |this| {
        this.child(ui::hint(format!(
            "Turn at least {MIN_WRIST_RANGE_DEGREES}° to set a range. Nothing moving? Check that the watch is streaming."
        )))
    })
}

/// `HeadRangeCalibration`: measure how far the head turns to look across the screen and make that the pointer's range.
fn head_calibration(e: &Editor, cx: &mut Context<Shell>) -> Div {
    let base = div().flex().flex_col().gap(px(6.));
    let Some((meter, _)) = e.head.as_ref() else {
        return base
            .child(div().flex().child(ui::button(
                "recipe-head-calibrate",
                "Calibrate head range",
                Variant::Outline,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    let seen = event_count(shell, event::HEAD_POSE);
                    if let Some(e) = editor(shell) {
                        e.head = Some((HeadRangeMeter::default(), seen));
                    }
                    cx.notify();
                })),
            )))
            .child(ui::hint(
                "Calibrate to look at the left and right edges of the screen, then the top and bottom, and make those turns the whole screen. Saving the recipe keeps it.",
            ));
    };
    let (across, up) = meter.range();
    let enough = across >= MIN_HEAD_RANGE_DEGREES && up >= MIN_HEAD_RANGE_DEGREES;
    base.child(ui::hint(format!(
        "Look at the left edge of the screen and the right, then the top and the bottom. Across: {} (now {}); up and down: {} (now {}).",
        degrees(across),
        degrees(meter.yaw.now),
        degrees(up),
        degrees(meter.pitch.now)
    )))
    .child(
        div()
            .flex()
            .gap(px(8.))
            .child(ui::button(
                "recipe-head-use",
                "Use this range",
                Variant::Primary,
                enough,
                on(cx.listener(move |shell, _, _, cx| {
                    if let Some(e) = editor(shell) {
                        set_text(&e.numbers[RANGE_ACROSS], &format_number(across.round()), cx);
                        set_text(&e.numbers[RANGE_UP], &format_number(up.round()), cx);
                        e.head = None;
                    }
                    cx.notify();
                })),
            ))
            .child(ui::button(
                "recipe-head-cancel",
                "Cancel",
                Variant::Ghost,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    if let Some(e) = editor(shell) {
                        e.head = None;
                    }
                    cx.notify();
                })),
            )),
    )
    .when(!enough, |this| {
        this.child(ui::hint(format!(
            "Turn at least {MIN_HEAD_RANGE_DEGREES}° each way to set a range. Nothing moving? Check that the headphones are connected and switched on under Settings."
        )))
    })
}

/// The hints under the steps for what the steps use.
fn step_hints(
    steps: &[Value],
    trigger: bool,
    pointer: bool,
    model_labels: &[String],
) -> Vec<String> {
    let holds: Vec<&str> = steps
        .iter()
        .filter(|s| str_at(s, "kind") == Some("hold"))
        .filter_map(|s| str_at(s, "hold"))
        .collect();
    let any = |test: &dyn Fn(&str) -> bool| holds.iter().any(|h| test(h));
    let mut hints = Vec::new();
    if any(&|h| h.starts_with("swipe")) {
        hints.push("Swipes are read from the watch's acceleration and orientation. Left and right run along your forearm, so set which side the watch's crown is on under Settings → Watch orientation; up and down follow gravity.".to_string());
    }
    if any(&|h| h.starts_with("pitch")) {
        hints.push("A pitch is one quick nod of the hand at the wrist, up or down, like a stop sign or a wave. It is not the slow tilt that turns a dial. Which way is up depends on Settings → Watch orientation.".into());
    }
    if any(&|h| h.starts_with("roll")) {
        hints.push("A roll is one quick twist of the wrist about your forearm, like turning a key. It is not the slow roll that turns a dial: that is the wrist rotation step of a volume, brightness or scroll recipe.".into());
    }
    if any(&|h| h == "tap" || h == "doubleTap") {
        hints.push("A tap is a knock of a finger on the watch, felt as one sharp jolt while your arm is still. A single tap fires about 0.4 seconds after the knock, once it is clear no second one is coming. Tune it in Settings.".into());
    }
    if any(&|h| h.starts_with("shake")) {
        hints.push("A shake needs the watch's acceleration sensor switched on. It counts as happening for about half a second after it is recognised. Up and down is judged against gravity, so it is the same shake however your hand is turned; side to side is level with the ground; along the forearm is in and out, like a pump. A shake between those directions only counts as “any direction”.".into());
    }
    if any(&|h| h == "wiggle") {
        hints.push("A wiggle is a quick twist of the wrist back and forth, like rattling a door knob: four twists in about a second. One twist is a roll, not a wiggle.".into());
    }
    if any(&|h| h == "hammer") {
        hints.push("A hammer is your fist brought down on your other palm (a clap works too): the moving arm stopping dead, then resting. It fires about a quarter of a second after the blow.".into());
    }
    let momentary = steps.iter().any(model::is_momentary_stage);
    if pointer && momentary {
        hints.push("In a pointer recipe a momentary step is a switch: do it once (a snap, say) to turn pointer mode on, and again to turn it off. Pointer mode also turns itself off after 30 seconds with the pointer still, or when another step lets go, and the mouse button is never left down when it does. Pinches in the first 0.4 seconds after it comes on are ignored, because a snap can look like one.".into());
    }
    if !trigger && !pointer && momentary {
        hints.push("In a dial recipe a momentary step is a switch: do it once to turn the dial on, turn your wrist, then do it again to turn the dial off. The dial also turns itself off after six seconds without moving, or when another step lets go. A tap or double tap disturbs the wrist least.".into());
    }
    if steps
        .iter()
        .any(|s| matches!(str_at(s, "kind"), Some("model" | "modelPair")))
    {
        let loaded = if model_labels.is_empty() {
            " None is loaded yet, so a recipe using one will not run until you load one."
                .to_string()
        } else {
            format!(" Loaded now: {}.", model_labels.join(", "))
        };
        hints.push(format!("A model label is detected by a model you trained and activated.{loaded} “While detected” works like a pinch and can keep a dial turning; “Once, when detected” is a moment, like a shake: it presses a button, or switches a dial on and off. Detections only act when the model runtime is in Live mode."));
    }
    if steps.iter().any(|s| str_at(s, "kind") == Some("camera")) {
        hints.push("A camera gesture is one from your Gesture library, seen through this computer's camera. It only works while this app is open with its camera on (turn it on in the Gesture library or Recorder), and it stops the moment the camera or the app stops reporting. It acts about as soon as its “hold before it counts” time passes. “While seen” works like a pinch and can keep a dial turning; “Once, when seen” only starts a button action.".into());
    }
    hints
}

/// One row of the steps list: its type, what it holds, and its remove button.
fn step_row(
    shell: &Shell,
    index: usize,
    stage: &Value,
    offers: &Offers,
    window: &Window,
    cx: &mut Context<Shell>,
) -> Div {
    let e = shell
        .states
        .recipes
        .editor
        .as_ref()
        .expect("the editor is open");
    let (trigger, pointer) = (e.trigger(), e.pointer());
    let step = &e.steps[index];
    let kind = str_at(stage, "kind").unwrap_or("hold").to_string();
    let id = format!("recipe-step-{index}");
    let steps_now = e.current_steps(cx);
    let mut kinds: Vec<(&str, &str)> = vec![
        ("headAt", "Look at"),
        ("hold", "Gesture"),
        ("model", "Model label"),
    ];
    if !trigger && !pointer {
        kinds.push(("modelPair", "Grab / release"));
    }
    kinds.push(("camera", "Camera gesture"));
    let kind_label = match kind.as_str() {
        "modelPair" => "Grab / release",
        other => kinds
            .iter()
            .find(|(v, _)| *v == other)
            .map_or(other, |(_, l)| *l),
    };
    let kind_options = kinds
        .iter()
        .map(|(value, label)| {
            let fresh = fresh_step(value, offers, &steps_now);
            choose(*label, *value == kind, move |e, cx| {
                if let Some(step) = e.steps.get_mut(index) {
                    step.replace(fresh.clone(), cx);
                }
            })
        })
        .collect();
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(shell.dropdown(
            format!("{id}-kind"),
            kind_label.to_string(),
            kind_options,
            true,
            cx,
        ));
    let mut below: Option<Div> = None;
    let set_stage = |stage: Value| {
        move |e: &mut Editor, _: &mut App| {
            if let Some(step) = e.steps.get_mut(index) {
                step.stage = stage.clone();
            }
        }
    };
    match kind.as_str() {
        "headAt" => {
            let location = str_at(stage, "location").unwrap_or("").to_string();
            let current = offers
                .locations
                .iter()
                .find(|l| str_at(l, "id") == Some(location.as_str()))
                .and_then(|l| str_at(l, "name"))
                .unwrap_or("(removed location)")
                .to_string();
            let options = offers
                .locations
                .iter()
                .map(|l| {
                    let lid = str_at(l, "id").unwrap_or("").to_string();
                    choose(
                        str_at(l, "name").unwrap_or("").to_string(),
                        lid == location,
                        set_stage(json!({ "kind": "headAt", "location": lid })),
                    )
                })
                .collect();
            row = row.child(shell.dropdown(format!("{id}-location"), current, options, true, cx));
        }
        "camera" => {
            let gesture = str_at(stage, "gesture").unwrap_or("").to_string();
            let hold = str_at(stage, "hold").unwrap_or("held").to_string();
            let current = offers
                .camera_gestures
                .iter()
                .find(|(gid, _)| *gid == gesture)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| {
                    if gesture.is_empty() {
                        "Choose a gesture…".into()
                    } else {
                        "(removed gesture)".into()
                    }
                });
            let options = offers
                .camera_gestures
                .iter()
                .map(|(gid, name)| {
                    // A gesture's start or end is over in a moment, so it can only count once.
                    let next_hold = if model::parse_edge_id(gid).is_some() {
                        "oneShot".to_string()
                    } else {
                        hold.clone()
                    };
                    choose(
                        name.clone(),
                        *gid == gesture,
                        set_stage(json!({ "kind": "camera", "gesture": gid, "hold": next_hold })),
                    )
                })
                .collect();
            row = row.child(shell.dropdown(format!("{id}-camera"), current, options, true, cx));
            let edge = model::parse_edge_id(&gesture).is_some();
            let mut timings = Vec::new();
            if !edge {
                timings.push(("held", "While seen"));
            }
            if trigger || hold == "oneShot" || edge {
                timings.push(("oneShot", "Once, when seen"));
            }
            let current = if hold == "oneShot" {
                "Once, when seen"
            } else {
                "While seen"
            };
            let options = timings
                .into_iter()
                .map(|(value, label)| {
                    choose(
                        label,
                        value == hold,
                        set_stage(json!({ "kind": "camera", "gesture": gesture, "hold": value })),
                    )
                })
                .collect();
            row = row.child(shell.dropdown(
                format!("{id}-camera-timing"),
                current,
                options,
                true,
                cx,
            ));
        }
        "modelPair" => {
            let (start, end) = (label_of(&step.first, cx), label_of(&step.second, cx));
            let mut pair = div().flex().flex_col().gap(px(8.)).w_full();
            if !offers.held.is_empty() {
                let current = offers
                    .held
                    .iter()
                    .find(|g| g.start == start && g.end == end)
                    .map_or_else(|| "Other labels (below)".to_string(), |g| g.name.clone());
                let options = offers
                    .held
                    .iter()
                    .map(|g| {
                        let (s, en) = (g.start.clone(), g.end.clone());
                        choose(
                            g.name.clone(),
                            g.start == start && g.end == end,
                            move |e, cx| {
                                if let Some(step) = e.steps.get(index) {
                                    set_text(&step.first, &s, cx);
                                    set_text(&step.second, &en, cx);
                                }
                            },
                        )
                    })
                    .collect();
                row = row.child(shell.dropdown(format!("{id}-held"), current, options, true, cx));
            }
            pair = pair
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .w_full()
                        .gap(px(12.))
                        .child(small_labelled("Grab label", suggest(&format!("{id}-grab"), &step.first, &offers.model_labels, window, cx)))
                        .child(small_labelled("Release label", suggest(&format!("{id}-release"), &step.second, &offers.model_labels, window, cx))),
                )
                .child(ui::hint("The gesture's start grabs (pinch in, for pinch); turn left to decrease, right to increase; its end releases. Choose any held gesture (one with start and end phases, made on the Labels page), or type the two labels. Use Reverse direction if your watch orientation reverses the movement."));
            below = Some(pair);
        }
        "model" => {
            let hold = str_at(stage, "hold").unwrap_or("held").to_string();
            row = row.child(div().w(px(200.)).flex().child(suggest(
                &format!("{id}-label"),
                &step.first,
                &offers.model_labels,
                window,
                cx,
            )));
            let mut timings = vec![("held", "While detected")];
            if trigger || pointer || hold == "oneShot" {
                timings.push(("oneShot", "Once, when detected"));
            }
            let current = if hold == "oneShot" {
                "Once, when detected"
            } else {
                "While detected"
            };
            let options = timings
                .into_iter()
                .map(|(value, label)| {
                    choose(label, value == hold, move |e, _| {
                        if let Some(step) = e.steps.get_mut(index) {
                            step.stage["hold"] = json!(value);
                        }
                    })
                })
                .collect();
            row =
                row.child(shell.dropdown(format!("{id}-model-timing"), current, options, true, cx));
        }
        _ => {
            let hold = str_at(stage, "hold").unwrap_or("stemButton").to_string();
            let options = HOLDS
                .iter()
                .map(|(value, label)| {
                    choose(
                        *label,
                        *value == hold,
                        set_stage(json!({ "kind": "hold", "hold": value })),
                    )
                })
                .collect();
            row = row.child(shell.dropdown(
                format!("{id}-hold"),
                model::hold_label(&hold),
                options,
                true,
                cx,
            ));
        }
    }
    // A grab / release pair's labels go under the row, so its remove button stays on the step's line.
    // A small ghost icon button (`size="icon-sm"`), so a step's controls fit on one line.
    row = row.child(
        div()
            .id(SharedString::from(format!("{id}-remove")))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(32.))
            .text_color(NERV.text)
            .cursor_pointer()
            .hover(|s| s.bg(NERV.wash).text_color(NERV.green))
            .child("✕")
            .on_click(cx.listener(move |shell, _, _, cx| {
                if let Some(e) = editor(shell)
                    && index < e.steps.len()
                {
                    e.steps.remove(index);
                }
                cx.notify();
            })),
    );
    match below {
        Some(below) => div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(8.))
            .child(row)
            .child(below),
        None => row,
    }
}

pub fn render(
    shell: &mut Shell,
    offers: &Offers,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> AnyElement {
    take_samples(shell);
    let Some(e) = shell.states.recipes.editor.as_ref() else {
        return div().into_any_element();
    };
    let trigger = e.trigger();
    let pointer = e.pointer();
    let steps = e.current_steps(cx);
    let name = e.name.read(cx).text().to_string();
    let name_error = if e.name_touched {
        model::name_problem(&name)
    } else {
        None
    };
    let problem = model::chain_problem(&steps, &offers.locations, trigger, pointer);
    let (press, hold, release) = (
        label_of(&e.press, cx),
        label_of(&e.hold, cx),
        label_of(&e.release, cx),
    );
    let pointer_error = if pointer {
        model::pointer_labels_problem(&press, &hold, &release)
    } else {
        None
    };
    let keys_error = if e.action == "shortcut" {
        model::shortcut_problem(e.keys.read(cx).text())
    } else {
        None
    };
    let apps_error = model::apps_problem(&model::parse_apps(e.apps.read(cx).text()));
    let full = steps.len() + usize::from(!trigger) >= model::MAX_STAGES;
    let specs = e.specs();

    let mut form = div().flex().flex_col().gap(px(18.)).w(px(704.));

    // Name.
    form = form.child(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::label("Name *"))
            .child(e.name.clone())
            .child(message(
                name_error,
                "Shown on the Control center and in conflict messages.",
            )),
    );

    // The steps.
    let mut group = fieldset(if trigger {
        "Fire when all of these hold"
    } else {
        "When all of these hold"
    });
    let mut list = div().flex().flex_col().gap(px(8.));
    for (index, stage) in steps.iter().enumerate() {
        list = list.child(step_row(shell, index, stage, offers, window, cx));
    }
    group = group.child(list);
    if steps.is_empty() && !trigger && !pointer {
        group = group.child(ui::hint("No steps: the wrist rotation below starts the moment the watch has an orientation. Add a step to gate it."));
    }
    let add = |id: &'static str,
               text: &'static str,
               enabled: bool,
               make: fn(&Offers, &[Value]) -> Value,
               cx: &mut Context<Shell>| {
        let stage = make(offers, &steps);
        ui::button(
            id,
            text,
            Variant::Outline,
            enabled,
            on(cx.listener(move |shell, _, window, cx| {
                let step = Step::new(stage.clone(), window, cx);
                if let Some(e) = editor(shell) {
                    e.steps.push(step);
                }
                cx.notify();
            })),
        )
    };
    let has_location = !offers.locations.is_empty();
    let has_camera = !offers.camera_gestures.is_empty();
    group = group.child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(add(
                "recipe-add-look",
                "+ Look at a location",
                !full && has_location,
                |o, s| fresh_step("headAt", o, s),
                cx,
            ))
            .child(add(
                "recipe-add-gesture",
                "+ Add a gesture",
                !full,
                |o, s| fresh_step("hold", o, s),
                cx,
            ))
            .child(add(
                "recipe-add-model",
                "+ Add a model label",
                !full,
                |o, s| fresh_step("model", o, s),
                cx,
            ))
            .child(add(
                "recipe-add-camera",
                "+ Add a camera gesture",
                !full && has_camera,
                |o, s| fresh_step("camera", o, s),
                cx,
            )),
    );
    if !has_camera {
        group = group.child(ui::hint(
            "Make a gesture in the Gesture library first to add a camera gesture.",
        ));
    }
    for hint in step_hints(&steps, trigger, pointer, &offers.model_labels) {
        group = group.child(ui::hint(hint));
    }
    if let Some(problem) = problem {
        group = group.child(error_text(problem));
    }
    form = form.child(group);

    // What it controls.
    let action_options = ACTIONS
        .iter()
        .map(|a| {
            let value = a.value;
            choose(a.label, a.value == e.action, move |e, cx| {
                e.action = value.to_string();
                e.follow_device(cx);
            })
        })
        .collect();
    let mut control = fieldset("To control")
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(ui::label("Controls"))
                .child(div().flex().child(shell.dropdown("recipe-action", model::action_info(&e.action).label, action_options, true, cx)))
                .child(ui::hint(model::action_info(&e.action).summary)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(ui::label("Only in these apps"))
                .child(e.apps.clone())
                .child(message(apps_error, "Leave empty to work everywhere. Or name apps as the system shows them, separated by commas (Safari, Spotify): the recipe then only works while one of them is in front, so the same gesture can do something else in another app. Recipes for different apps do not conflict. Works on a Mac, and on Linux with xdotool; not on Windows yet.")),
        );
    if e.action == "shortcut" {
        control = control.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(ui::label("Shortcut"))
                .child(e.keys.clone())
                .child(message(
                    keys_error.filter(|_| e.keys_touched),
                    "Modifiers (cmd, ctrl, alt, shift) joined with + and then one key: a letter, a digit, f1 to f12, or space, enter, tab, escape, backspace, delete, an arrow (left, right, up, down), home, end, pageup or pagedown. On Windows and Linux, cmd is the Windows or Super key.",
                )),
        );
    }
    form = form.child(control);

    // Then point.
    if pointer {
        let head = e.pointer_source == "head";
        let segments = |id: &str,
                        options: &[(&'static str, &'static str, &'static str)],
                        current: &str,
                        set: fn(&mut Editor, &str),
                        cx: &mut Context<Shell>| {
            ui::segmented(
                id.to_string(),
                options
                    .iter()
                    .map(|(value, label, _)| {
                        let value = *value;
                        (
                            SharedString::from(*label),
                            value == current,
                            true,
                            on(cx.listener(move |shell, _, _, cx| {
                                if let Some(e) = editor(shell) {
                                    set(e, value);
                                }
                                cx.notify();
                            })),
                        )
                    })
                    .collect(),
            )
        };
        let detail = |options: &[(&str, &str, &'static str)], current: &str| {
            options
                .iter()
                .find(|(v, _, _)| *v == current)
                .map_or("", |(_, _, d)| *d)
        };
        let mut point = fieldset("Then point").child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(ui::label("Moved by"))
                .child(segments(
                    "recipe-pointer-source",
                    POINTER_SOURCES,
                    &e.pointer_source,
                    |e, v| e.pointer_source = v.into(),
                    cx,
                ))
                .child(ui::hint(detail(POINTER_SOURCES, &e.pointer_source))),
        );
        if !head {
            point = point.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(ui::label("Moves like"))
                    .child(segments(
                        "recipe-pointer-mode",
                        POINTER_MODES,
                        &e.pointer_mode,
                        |e, v| e.pointer_mode = v.into(),
                        cx,
                    ))
                    .child(ui::hint(detail(POINTER_MODES, &e.pointer_mode))),
            );
        }
        point = point.child(
            row()
                .child(cell(labelled_switch(
                    "recipe-reverse-across",
                    e.reverse_across,
                    "Reverse left and right",
                    cx,
                    |e| e.reverse_across = !e.reverse_across,
                )))
                .child(cell(labelled_switch(
                    "recipe-reverse-up",
                    e.reverse_up,
                    "Reverse up and down",
                    cx,
                    |e| e.reverse_up = !e.reverse_up,
                ))),
        );
        if head {
            point = point
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(labelled_switch("recipe-own-pointer", e.own_pointer, "Draw its own pointer", cx, |e| e.own_pointer = !e.own_pointer))
                        .child(ui::hint(if e.own_pointer {
                            "A dot shows where you are looking, measured from the Center you capture on the Headphones page (capture it again if the dot is off). It is its own input, like a finger on a touchscreen: pinch in touches down at the dot, turning your head while pinched drags, and pinch out lifts. The mouse pointer never moves. It covers the main screen, above every window."
                        } else {
                            "Moves the mouse pointer itself as your head turns."
                        })),
                )
                .child(
                    row()
                        .child(cell(number_field(e, RANGE_ACROSS, &specs[RANGE_ACROSS], cx)))
                        .child(cell(number_field(e, RANGE_UP, &specs[RANGE_UP], cx))),
                )
                .child(head_calibration(e, cx));
        }
        let mut speeds = row();
        if !head {
            speeds = speeds.child(cell(number_field(e, SPEED, &specs[SPEED], cx)));
        }
        speeds = speeds.child(cell(number_field(e, LOOKBACK, &specs[LOOKBACK], cx)));
        point = point
            .child(speeds)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(small_labelled("Press label", suggest("recipe-press", &e.press, &offers.model_labels, window, cx)))
                    .child(small_labelled("Hold label", suggest("recipe-hold", &e.hold, &offers.model_labels, window, cx)))
                    .child(small_labelled("Release label", suggest("recipe-release", &e.release, &offers.model_labels, window, cx))),
            )
            .child(ui::hint("A press start followed soon by a release is a click. If the hold is detected first, the button goes down and the hand drags until the release; the button also comes up if the hold is gone for 1.5 seconds, in case the release is missed. A press with nothing after it for 2 seconds is forgotten."));
        if let Some(error) = pointer_error {
            point = point.child(error_text(error));
        }
        form = form.child(point);
    }

    // Then turn your wrist, which moves this virtual device.
    if !trigger && !pointer {
        let axes = AXES
            .iter()
            .map(|(value, label)| {
                let value = *value;
                (
                    SharedString::from(*label),
                    value == e.axis,
                    true,
                    on(cx.listener(move |shell, _, _, cx| {
                        if let Some(e) = editor(shell) {
                            e.axis = value.to_string();
                        }
                        cx.notify();
                    })),
                )
            })
            .collect();
        form = form.child(
            fieldset("Then turn your wrist")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(ui::label("Axis"))
                        .child(ui::segmented("recipe-axis", axes))
                        .child(ui::hint("Roll turns the forearm like a screwdriver; pitch tilts the hand up and down; yaw swings it left and right.")),
                )
                .child(
                    row()
                        .child(cell(number_field(e, DEAD_ZONE, &specs[DEAD_ZONE], cx)))
                        .child(cell(div().pt(px(22.)).child(labelled_switch("recipe-invert", e.invert, "Reverse direction", cx, |e| e.invert = !e.invert)))),
                ),
        );

        let device_options = DEVICE_KINDS
            .iter()
            .map(|(kind, label, _)| {
                let kind = *kind;
                choose(*label, kind == e.kind, move |e, cx| {
                    e.kind = kind.to_string();
                    e.follow_device(cx);
                })
            })
            .collect();
        let (device_label, device_summary) = DEVICE_KINDS
            .iter()
            .find(|(k, _, _)| *k == e.kind)
            .map_or(("", ""), |(_, l, s)| (*l, *s));
        let mut numbers = row().child(cell(number_field(e, A, &specs[A], cx)));
        if e.shows_second() {
            numbers = numbers.child(cell(number_field(e, B, &specs[B], cx)));
        }
        let draft = e.draft_numbers(cx);
        let mut device = fieldset("Which moves this virtual device")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(ui::label("Device"))
                    .child(div().flex().child(shell.dropdown(
                        "recipe-device",
                        device_label,
                        device_options,
                        true,
                        cx,
                    )))
                    .child(ui::hint(device_summary)),
            )
            .child(numbers)
            .child(wrist_calibration(e, draft, cx));
        if model::shows_overlay(&e.action) {
            let looked = model::anchor_label(model::looked_at_anchor(&steps));
            let where_you_look = format!("Where you look ({looked})");
            let mut options = vec![choose(
                where_you_look.clone(),
                e.overlay_at.is_empty(),
                |e, _| e.overlay_at.clear(),
            )];
            for (value, label) in SCREEN_ANCHORS {
                let value = *value;
                options.push(choose(*label, e.overlay_at == value, move |e, _| {
                    e.overlay_at = value.to_string()
                }));
            }
            let current = if e.overlay_at.is_empty() {
                where_you_look
            } else {
                model::anchor_label(&e.overlay_at)
            };
            device = device.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(ui::label("Show it on screen at"))
                    .child(div().flex().child(shell.dropdown("recipe-overlay-at", current, options, true, cx)))
                    .child(ui::hint("Where the knob or slider appears while this recipe runs. \"Where you look\" follows the location in its first step, read from its name (top left, bottom edge, center…), and is the top right when it names no place.")),
            );
        }
        form = form.child(device);
    }

    if let Some(error) = e.server_error.clone() {
        form = form.child(error_text(error));
    }
    let saving = e.saving;
    let is_new = e.is_new();
    form = form.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(ui::button(
                "recipe-save",
                if saving { "Saving…" } else { "Save recipe" },
                Variant::Primary,
                !saving,
                on(cx.listener(|shell, _, window, cx| submit(shell, window, cx))),
            ))
            .child(ui::button(
                "recipe-cancel",
                "Cancel",
                Variant::Outline,
                !saving,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.recipes.editor = None;
                    cx.notify();
                })),
            ))
            .when(is_new, |this| {
                this.child(ui::hint("New recipes start switched off."))
            }),
    );
    form.into_any_element()
}

/// The help beside the editor's title (`SectionHeader`'s "About recipes").
pub const ABOUT: &str = "Every step must hold at the same moment. Looking at a location shows the knob; the hold steps then grab it, and turning your wrist moves the virtual device, which changes the volume. A grab/release pair holds between its two events; looking away or pressing Escape ends it too.";

#[cfg(test)]
mod tests {
    use super::*;

    fn locations() -> Vec<Value> {
        vec![
            json!({ "id": "center", "name": "Screen center", "calibrated": true, "builtin": true }),
        ]
    }

    /// The form as it opens on `recipe`, with nothing changed: what `submit` reads from it.
    fn untouched<'a>(recipe: &'a Value, labels: &'a [String; 3]) -> Form<'a> {
        let drive = model::drive_stage(recipe);
        let pointer = model::pointer_stage(recipe);
        let action = str_at(recipe, "action").unwrap_or("volume");
        let (a, b) = model::device_numbers(&recipe["device"], action);
        Form {
            name: str_at(recipe, "name").unwrap_or(""),
            steps: model::leading_stages(recipe),
            action,
            axis: "roll",
            invert: false,
            kind: str_at(recipe, "device.kind").unwrap_or("rotationKnob"),
            keys: "",
            apps: Vec::new(),
            overlay_at: str_at(recipe, "overlayAt").unwrap_or(""),
            labels: [&labels[0], &labels[1], &labels[2]],
            pointer_mode: if str_at(&pointer, "mode").is_some() {
                "trackpad"
            } else {
                "mouse"
            },
            pointer_source: if str_at(&pointer, "source") == Some("head") {
                "head"
            } else {
                "watch"
            },
            reverse: (false, false),
            own_pointer: false,
            values: [
                f64_at(&drive, "deadZoneDegrees").unwrap_or(3.),
                a,
                b,
                f64_at(&pointer, "pixelsPerDegree").unwrap_or(25.),
                f64_at(&pointer, "lookbackMs").unwrap_or(400.),
                40.,
                25.,
            ],
        }
    }

    fn pinch_labels() -> [String; 3] {
        ["pinch_in".into(), "pinch_hold".into(), "pinch_out".into()]
    }

    #[test]
    fn a_pointer_recipe_saves_the_pointer_settings_instead_of_a_wrist_rotation() {
        let recipe = model::snap_pointer_recipe(&locations());
        let labels = [
            "pinch_in".to_string(),
            "pinch_held".into(),
            "pinch_out".into(),
        ];
        let mut form = untouched(&recipe, &labels);
        form.values[SPEED] = 40.;
        form.values[LOOKBACK] = 300.;
        form.pointer_mode = "mouse";
        let saved = assemble(&recipe, &form);
        assert_eq!(
            saved["stages"],
            json!([
                { "kind": "model", "label": "snap_fingers", "hold": "oneShot" },
                { "kind": "pointer", "pixelsPerDegree": 40.0, "pressLabel": "pinch_in", "holdLabel": "pinch_held", "releaseLabel": "pinch_out", "lookbackMs": 300, "mode": "mouse", "source": "watch", "reverseAcross": false, "reverseUp": false },
            ])
        );
        assert_eq!(
            saved["device"],
            model::build_device(
                "rotationKnob",
                model::default_numbers("rotationKnob", "volume"),
                "volume"
            )
        );
        // Not shown on screen, so never placed.
        assert!(saved.get("overlayAt").is_none());
    }

    #[test]
    fn a_head_pointer_saves_its_range_and_a_hand_pointer_has_none() {
        let mut recipe = model::snap_pointer_recipe(&locations());
        recipe["stages"][1]["source"] = json!("head");
        recipe["stages"][1]["headRange"] = json!({ "acrossDegrees": 50, "upDegrees": 30 });
        let labels = pinch_labels();
        let mut form = untouched(&recipe, &labels);
        form.values[RANGE_ACROSS] = 36.;
        form.values[RANGE_UP] = 18.;
        form.own_pointer = true;
        form.reverse = (true, false);
        let saved = assemble(&recipe, &form);
        let stage = &saved["stages"][1];
        assert_eq!(
            stage["headRange"],
            json!({ "acrossDegrees": 36.0, "upDegrees": 18.0 })
        );
        assert_eq!(
            (
                stage["source"].as_str(),
                stage["ownPointer"].as_bool(),
                stage["reverseAcross"].as_bool()
            ),
            (Some("head"), Some(true), Some(true))
        );
        assert!(
            model::describe_recipe(&saved, &|id| id.to_string(), &|g| g.to_string())
                .contains("Head moves the app's own pointer")
        );
        form.pointer_source = "watch";
        let hand = assemble(&recipe, &form);
        assert!(hand["stages"][1].get("headRange").is_none());
        assert!(hand["stages"][1].get("ownPointer").is_none());
    }

    #[test]
    fn a_pointer_saved_before_the_choice_existed_moves_like_a_mouse() {
        let mut recipe = model::snap_pointer_recipe(&locations());
        recipe["stages"][1].as_object_mut().unwrap().remove("mode");
        let pointer = model::pointer_stage(&recipe);
        assert_eq!(str_at(&pointer, "mode").unwrap_or("mouse"), "mouse");
    }

    #[test]
    fn the_overlay_follows_the_look_unless_another_place_is_chosen() {
        let locations = vec![json!({ "id": "topLeft", "name": "Top left", "builtin": false })];
        let mut recipe = model::pinch_volume_recipe(&locations);
        recipe["action"] = json!("brightness");
        let labels = pinch_labels();
        let mut form = untouched(&recipe, &labels);
        assert_eq!(model::looked_at_anchor(&form.steps), "topLeft");
        assert!(assemble(&recipe, &form).get("overlayAt").is_none());
        form.overlay_at = "bottomRight";
        assert_eq!(assemble(&recipe, &form)["overlayAt"], "bottomRight");
    }

    #[test]
    fn a_calibrated_wrist_range_is_saved_as_the_device() {
        let locations = vec![json!({ "id": "topRight", "name": "Top right", "builtin": false })];
        let mut recipe = model::pinch_volume_recipe(&locations);
        recipe["device"] = json!({ "kind": "rotationKnob", "fractionPerDegree": 1.0 / 300.0 });
        let labels = pinch_labels();
        let mut form = untouched(&recipe, &labels);
        assert!(
            (model::span_for_numbers("rotationKnob", (form.values[A], 0.), 100.).unwrap() - 300.)
                .abs()
                < 1e-6
        );
        let (a, _) = model::calibrated_numbers("rotationKnob", 90., 100., (form.values[A], 0.));
        form.values[A] = a;
        let saved = assemble(&recipe, &form);
        let fraction = saved["device"]["fractionPerDegree"].as_f64().unwrap();
        assert!((fraction - 1. / 90.).abs() < 1e-4);
        assert_eq!(
            saved["stages"][2],
            json!({ "kind": "drive", "axis": "roll", "deadZoneDegrees": 1.0, "invert": false })
        );
    }

    #[test]
    fn a_shortcut_keeps_its_keys_and_other_actions_drop_them() {
        let mut recipe = model::blank_recipe(&locations(), "rotationKnob");
        recipe["keys"] = json!("cmd+k");
        recipe["apps"] = json!(["Safari"]);
        let labels = pinch_labels();
        let mut form = untouched(&recipe, &labels);
        form.name = "  Hammer  ";
        form.action = "shortcut";
        form.keys = " cmd+shift+4 ";
        form.steps = vec![json!({ "kind": "hold", "hold": "hammer" })];
        let saved = assemble(&recipe, &form);
        assert_eq!(
            (saved["name"].as_str(), saved["keys"].as_str()),
            (Some("Hammer"), Some("cmd+shift+4"))
        );
        // A button has no wrist rotation, and the apps typed are the only ones kept.
        assert_eq!(
            saved["stages"],
            json!([{ "kind": "hold", "hold": "hammer" }])
        );
        assert!(saved.get("apps").is_none());
        form.action = "volume";
        form.apps = vec!["Spotify".into()];
        let volume = assemble(&recipe, &form);
        assert!(volume.get("keys").is_none());
        assert_eq!(volume["apps"], json!(["Spotify"]));
    }

    #[test]
    fn a_new_step_takes_the_first_offer_and_an_unused_gesture() {
        let offers = Offers {
            model_labels: vec!["snap".into()],
            camera_gestures: vec![("g1".into(), "Wave".into())],
            held: vec![
                HeldGesture {
                    id: "fist".into(),
                    name: "Fist".into(),
                    start: "fist_in".into(),
                    end: "fist_out".into(),
                },
                HeldGesture {
                    id: "pinch".into(),
                    name: "Pinch".into(),
                    start: "pinch_in".into(),
                    end: "pinch_out".into(),
                },
            ],
            locations: locations(),
        };
        let steps = vec![json!({ "kind": "hold", "hold": "stemButton" })];
        assert_eq!(
            fresh_step("hold", &offers, &steps),
            json!({ "kind": "hold", "hold": "shake" })
        );
        assert_eq!(
            fresh_step("modelPair", &offers, &steps),
            json!({ "kind": "modelPair", "startLabel": "pinch_in", "endLabel": "pinch_out" })
        );
        assert_eq!(
            fresh_step("model", &offers, &steps),
            json!({ "kind": "model", "label": "snap", "hold": "held" })
        );
        assert_eq!(
            fresh_step("camera", &offers, &steps),
            json!({ "kind": "camera", "gesture": "g1", "hold": "held" })
        );
        assert_eq!(
            fresh_step("headAt", &offers, &steps),
            json!({ "kind": "headAt", "location": "center" })
        );
        let hints = step_hints(
            &[json!({ "kind": "hold", "hold": "tap" })],
            false,
            false,
            &[],
        );
        assert!(hints.iter().any(|h| h.starts_with("A tap is a knock")));
        assert!(hints.iter().any(|h| h.starts_with("In a dial recipe")));
    }
}
