//! The main window, laid out as the NERV theme lays out the React app: the top bar, then the sidebar, the page and the
//! telemetry panel between the bars, then the bottom bar; over them the command palette, the shortcuts sheet, dialogs
//! and notifications.
//!
//! It also runs what the React app's hooks ran: the backend's events are read once a frame, a few commands are asked
//! again now and then (`POLLS`), and the pages call commands through [`Shell::invoke`], off the main thread.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use desktop_core::Host;
use desktop_core::overlay::OVERLAY_WINDOW;
use desktop_core::own_pointer::POINTER_WINDOW;
use gpui::{
    AnyElement, Context, Div, FocusHandle, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    WindowHandle, div, point, prelude::*, px,
};
use serde_json::{Value, json};

use crate::backend::{OVERLAY_SIZE, Screen, Shared, WindowRequest};
use crate::chrome::{self, TELEMETRY_W};
use crate::data::{self, Snapshot, event, polled};
use crate::floating::{OverlayView, PointerView};
use crate::input::TextInput;
use crate::invoke;
use crate::nav::{self, Page};
use crate::pages::{self, PageStates};
use crate::paint;
use crate::platform;
use crate::theme::{NERV, alpha, font};
use crate::ui::{self, Variant, on};

const FRAME: Duration = Duration::from_millis(16);

/// Commands the React app asked again on a timer, and how often. Their answers go on the bus under `cmd:<name>`.
const POLLS: &[(&str, u64)] = &[
    ("get_label_readiness", 1_000),
    ("get_label_runtime_status", 1_000),
    ("get_drone_state", 1_000),
    ("list_label_models", 5_000),
    ("get_watch_link_diagnostics", 2_000),
    ("get_watch_power", 2_000),
    ("get_pointer_simulation", 2_000),
    ("get_watch_transport_status", 1_000),
    ("get_permissions", 3_000),
];

/// Commands whose answer is the state an event carries, asked once at the start so a page has it at once.
const SEEDS: &[(&str, &str)] = &[
    (event::WATCH_STATUS, "get_watch_status"),
    (event::SETTINGS, "get_settings"),
    (event::AUTOMATION, "get_automation_state"),
    (event::CALIBRATION, "get_calibration_state"),
    (event::OVERLAY, "get_overlay_state"),
];

/// What the palette can do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Go(Page),
    /// `mark_miss` with this kind.
    Miss(&'static str),
    Shortcuts,
}

struct Entry {
    group: &'static str,
    value: String,
    label: String,
    keys: Option<String>,
    command: Command,
}

fn entries(query: &str) -> Vec<Entry> {
    let mut all: Vec<Entry> = nav::order()
        .into_iter()
        .map(|page| Entry {
            group: "Go to",
            value: format!("go {}", page.label()).to_lowercase(),
            label: page.label().into(),
            keys: nav::shortcut_for(page),
            command: Command::Go(page),
        })
        .collect();
    for (value, kind) in [
        ("Mark a miss: it didn't fire", "missed"),
        ("Mark a miss: it fired by itself", "falseActivation"),
    ] {
        all.push(Entry {
            group: "Do",
            value: value.to_lowercase(),
            label: value.into(),
            keys: None,
            command: Command::Miss(kind),
        });
    }
    all.push(Entry {
        group: "Do",
        value: "show keyboard shortcuts".into(),
        label: "Show keyboard shortcuts".into(),
        keys: Some("?".into()),
        command: Command::Shortcuts,
    });
    let query = query.trim().to_lowercase();
    all.retain(|entry| {
        query
            .split_whitespace()
            .all(|word| entry.value.contains(word))
    });
    all
}

#[derive(Default)]
struct Palette {
    query: String,
    selected: usize,
}

/// What choosing a dropdown option does.
pub type SelectAction = Box<dyn Fn(&mut Shell, &mut Context<Shell>)>;

/// What a confirmed dialog does.
pub type ConfirmAction = Box<dyn Fn(&mut Shell, &mut Context<Shell>)>;

/// A dialog that asks before doing something (the React app's AlertDialog).
pub struct Confirm {
    pub title: SharedString,
    pub body: SharedString,
    pub cancel: SharedString,
    pub confirm: SharedString,
    pub destructive: bool,
    pub action: ConfirmAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

struct Toast {
    id: u64,
    kind: ToastKind,
    title: SharedString,
    body: Option<SharedString>,
    until: Instant,
}

/// What the event log last saw, to log only the changes.
#[derive(Default, PartialEq, Clone)]
struct Seen {
    head: bool,
    watch: bool,
    worn: Option<bool>,
    ppg: Option<String>,
    drone: String,
}

/// The shell's own preferences, as the React app keeps them in local storage.
#[derive(Clone, Copy)]
struct Prefs {
    lab_open: bool,
    telemetry_collapsed: bool,
    crt: bool,
}

pub struct Shell {
    pub host: Host,
    pub shared: Arc<Shared>,
    pub page: Page,
    pub lab_open: bool,
    pub telemetry_collapsed: bool,
    pub crt: bool,
    pub snapshot: Snapshot,
    pub pending: HashSet<String>,
    pub saving_miss: Option<&'static str>,
    pub event_log: Vec<(String, String)>,
    pub states: PageStates,
    pub confirm: Option<Confirm>,
    seen: Option<Seen>,
    palette: Option<Palette>,
    shortcuts_open: bool,
    toasts: Vec<Toast>,
    next_toast: u64,
    focus: FocusHandle,
    overlay: Option<WindowHandle<OverlayView>>,
    overlay_at: Option<(f64, f64)>,
    pointer: Option<WindowHandle<PointerView>>,
    polled_at: Vec<Option<Instant>>,
    in_flight: HashSet<&'static str>,
    seeded: bool,
    /// The dropdown open now, by id.
    pub open_select: Option<SharedString>,
    _poll: Task<()>,
}

fn shell_settings_path(host: &Host) -> Option<PathBuf> {
    Some(host.path().app_config_dir().ok()?.join("gpui-shell.json"))
}

fn read_prefs(host: &Host) -> Prefs {
    let saved = shell_settings_path(host)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    Prefs {
        lab_open: saved["navLabOpen"].as_bool().unwrap_or(true),
        telemetry_collapsed: saved["nervTelemetryCollapsed"].as_bool().unwrap_or(false),
        crt: saved["appCrt"].as_str() != Some("off"),
    }
}

impl Shell {
    pub fn new(
        host: Host,
        shared: Arc<Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = read_prefs(&host);
        let focus = cx.focus_handle();
        window.focus(&focus);
        let poll = Self::poll(&shared, cx);
        let snapshot = Snapshot::read(&shared);
        let states = PageStates::new(window, cx);
        let shell = Self {
            host,
            shared,
            page: Page::Main,
            lab_open: prefs.lab_open,
            telemetry_collapsed: prefs.telemetry_collapsed,
            crt: prefs.crt,
            snapshot,
            pending: HashSet::new(),
            saving_miss: None,
            event_log: vec![(chrome::clock_text(), "TELEMETRY ONLINE".into())],
            states,
            confirm: None,
            seen: None,
            palette: None,
            shortcuts_open: false,
            toasts: Vec::new(),
            next_toast: 0,
            focus,
            overlay: None,
            overlay_at: None,
            pointer: None,
            polled_at: vec![None; POLLS.len()],
            in_flight: HashSet::new(),
            seeded: false,
            open_select: None,
            _poll: poll,
        };
        let _ = cx;
        shell
    }

    /// Once a frame: end the app if the backend asked, carry out its window requests, ask what is due, and redraw if
    /// anything changed.
    fn poll(shared: &Arc<Shared>, cx: &mut Context<Self>) -> Task<()> {
        let shared = Arc::clone(shared);
        cx.spawn(async move |this, cx| {
            let mut drawn = u64::MAX;
            let mut second = Instant::now();
            loop {
                cx.background_executor().timer(FRAME).await;
                if shared
                    .exit_requested
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    let _ = cx.update(|cx| cx.quit());
                    break;
                }
                let requests = shared.take_requests();
                let version = shared.bus.lock().map(|bus| bus.version).unwrap_or(drawn);
                // The clocks tick once a second.
                let tick = second.elapsed() >= Duration::from_secs(1);
                if tick {
                    second = Instant::now();
                }
                let changed = !requests.is_empty() || version != drawn || tick;
                drawn = version;
                let updated = this.update(cx, |shell, cx| {
                    shell.apply(requests, cx);
                    shell.run_polls(cx);
                    let expired = shell.expire_toasts();
                    // A recognised gesture stays lit for a moment, then goes out.
                    let lit = shell.states.seen.lit();
                    if changed || expired || lit {
                        if let Some(overlay) = shell.overlay {
                            overlay.update(cx, |_, _, cx| cx.notify()).ok();
                        }
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
    }

    fn run_polls(&mut self, cx: &mut Context<Self>) {
        // The backend's runtimes exist once `lifecycle::start` has run, after the window opened.
        if self
            .host
            .try_state::<desktop_core::settings::SettingsRuntime>()
            .is_none()
        {
            return;
        }
        if !self.seeded {
            self.seeded = true;
            for (event_name, command) in SEEDS {
                let event_name = *event_name;
                self.invoke(command, json!({}), cx, move |shell, result, _| {
                    if let Ok(value) = result {
                        shell.shared.seed(event_name, value);
                    }
                });
            }
        }
        let now = Instant::now();
        for (index, (command, every)) in POLLS.iter().enumerate() {
            let due = self.polled_at[index]
                .is_none_or(|at| now.duration_since(at) >= Duration::from_millis(*every));
            if !due || self.in_flight.contains(command) {
                continue;
            }
            self.polled_at[index] = Some(now);
            self.in_flight.insert(command);
            let command = *command;
            self.invoke(command, json!({}), cx, move |shell, result, _| {
                shell.in_flight.remove(command);
                if let Ok(value) = result {
                    shell.shared.put(&polled(command), value);
                }
            });
        }
    }

    /// Runs a backend command off the main thread, then `then` with its answer on it.
    pub fn invoke(
        &mut self,
        name: &str,
        args: Value,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Shell, Result<Value, String>, &mut Context<Shell>) + 'static,
    ) {
        let host = self.host.clone();
        let name = name.to_string();
        let running = cx.background_executor().spawn(async move {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                invoke::invoke(&host, &name, &args)
            }))
            .unwrap_or_else(|_| Err(format!("the command {name} failed unexpectedly")))
        });
        cx.spawn(async move |this, cx| {
            let result = running.await;
            this.update(cx, |shell, cx| {
                then(shell, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a command that returns the new state an event carries, and puts that state on the bus; a failure is shown.
    pub fn invoke_into(
        &mut self,
        name: &str,
        args: Value,
        event_name: &'static str,
        pending: String,
        cx: &mut Context<Self>,
    ) {
        self.pending.insert(pending.clone());
        let what = name.to_string();
        self.invoke(name, args, cx, move |shell, result, cx| {
            shell.pending.remove(&pending);
            match result {
                Ok(value) => shell.shared.put(event_name, value),
                Err(error) => shell.toast(
                    ToastKind::Error,
                    format!("{what} failed"),
                    Some(error.into()),
                    cx,
                ),
            }
        });
    }

    pub fn toast(
        &mut self,
        kind: ToastKind,
        title: impl Into<SharedString>,
        body: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.next_toast += 1;
        let seconds = if kind == ToastKind::Error { 10 } else { 6 };
        self.toasts.push(Toast {
            id: self.next_toast,
            kind,
            title: title.into(),
            body,
            until: Instant::now() + Duration::from_secs(seconds),
        });
        cx.notify();
    }

    fn expire_toasts(&mut self) -> bool {
        let before = self.toasts.len();
        let now = Instant::now();
        self.toasts.retain(|toast| toast.until > now);
        before != self.toasts.len()
    }

    fn apply(&mut self, requests: Vec<WindowRequest>, cx: &mut Context<Self>) {
        for request in requests {
            match request {
                WindowRequest::Show(label) if label == OVERLAY_WINDOW => {
                    if self.overlay.is_none() {
                        let (left, top) = self
                            .overlay_at
                            .unwrap_or_else(|| self.centered(OVERLAY_SIZE));
                        let shared = Arc::clone(&self.shared);
                        self.overlay = cx
                            .open_window(OverlayView::options(left, top), |_, cx| {
                                cx.new(|_| OverlayView::new(shared))
                            })
                            .ok();
                    }
                }
                WindowRequest::Hide(label) if label == OVERLAY_WINDOW => {
                    if let Some(overlay) = self.overlay.take() {
                        overlay
                            .update(cx, |_, window, _| window.remove_window())
                            .ok();
                    }
                }
                WindowRequest::MoveTo { label, left, top } if label == OVERLAY_WINDOW => {
                    self.overlay_at = Some((left, top));
                    if let Some(overlay) = self.overlay {
                        overlay
                            .update(cx, |_, window, _| {
                                platform::move_top_left(
                                    window,
                                    point(px(left as f32), px(top as f32)),
                                );
                            })
                            .ok();
                    }
                }
                WindowRequest::Place { label, left, top } if label == POINTER_WINDOW => {
                    match self.pointer {
                        Some(pointer) => {
                            pointer
                                .update(cx, |_, window, _| {
                                    platform::move_top_left(
                                        window,
                                        point(px(left as f32), px(top as f32)),
                                    );
                                })
                                .ok();
                        }
                        None => {
                            self.pointer = cx
                                .open_window(PointerView::options(left, top), |_, cx| {
                                    cx.new(|_| PointerView::new())
                                })
                                .ok();
                        }
                    }
                }
                WindowRequest::PutAway(label) if label == POINTER_WINDOW => {
                    if let Some(pointer) = self.pointer.take() {
                        pointer
                            .update(cx, |_, window, _| window.remove_window())
                            .ok();
                    }
                }
                other => tracing::warn!(
                    ?other,
                    "a window request for a window this app does not have"
                ),
            }
        }
    }

    fn centered(&self, side: f64) -> (f64, f64) {
        let screen = self.shared.screen.lock().ok().and_then(|screen| *screen);
        screen.map_or((0.0, 0.0), |s| {
            (
                s.origin.0 + (s.size.0 - side) / 2.0,
                s.origin.1 + (s.size.1 - side) / 2.0,
            )
        })
    }

    pub fn select(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    fn save_prefs(&self) {
        if let Some(path) = shell_settings_path(&self.host) {
            // Remembering is a convenience; everything still works without it.
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
            let mut saved: Value = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| json!({}));
            saved["navLabOpen"] = json!(self.lab_open);
            saved["nervTelemetryCollapsed"] = json!(self.telemetry_collapsed);
            saved["appCrt"] = json!(if self.crt { "on" } else { "off" });
            let _ = std::fs::write(path, saved.to_string());
        }
    }

    pub fn toggle_lab(&mut self, cx: &mut Context<Self>) {
        self.lab_open = !self.lab_open;
        self.save_prefs();
        cx.notify();
    }

    pub fn toggle_telemetry(&mut self, cx: &mut Context<Self>) {
        self.telemetry_collapsed = !self.telemetry_collapsed;
        self.save_prefs();
        cx.notify();
    }

    pub fn set_crt(&mut self, on: bool, cx: &mut Context<Self>) {
        self.crt = on;
        self.save_prefs();
        cx.notify();
    }

    pub fn choose_runtime_mode(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        let current = self.snapshot.runtime_mode().unwrap_or("off").to_string();
        if mode == "live" && current != "live" {
            self.confirm = Some(Confirm {
                title: "Let models drive recipes?".into(),
                body: "In Live, a detection from an active model can start any recipe that uses its label (volume, brightness, scroll, media keys). Check the models in Monitor first. A restart always comes back in Monitor, never Live.".into(),
                cancel: format!("Stay in {current}").into(),
                confirm: "Switch to Live".into(),
                destructive: true,
                action: Box::new(|shell, cx| shell.set_runtime_mode("live", cx)),
            });
            cx.notify();
        } else {
            self.set_runtime_mode(mode, cx);
        }
    }

    fn set_runtime_mode(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        self.pending.insert("runtime-mode".into());
        self.invoke(
            "set_label_runtime_mode",
            json!({ "mode": mode }),
            cx,
            move |shell, result, cx| {
                shell.pending.remove("runtime-mode");
                if let Err(error) = result {
                    shell.toast(
                        ToastKind::Error,
                        "The runtime mode was not changed",
                        Some(error.into()),
                        cx,
                    );
                }
                // Ask again at once, as the React switch does.
                shell.invoke(
                    "get_label_runtime_status",
                    json!({}),
                    cx,
                    |shell, result, _| {
                        if let Ok(value) = result {
                            shell.shared.put(&polled("get_label_runtime_status"), value);
                        }
                    },
                );
            },
        );
    }

    pub fn mark_miss(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        self.saving_miss = Some(kind);
        let host = self.host.clone();
        let saving = cx.background_executor().spawn(async move {
            desktop_core::miss_recorder::mark_miss(kind.to_string(), None, None, host)
        });
        cx.spawn(async move |this, cx| {
            let result = saving.await;
            this.update(cx, |shell, cx| {
                shell.saving_miss = None;
                match result {
                    Ok(saved) => {
                        let saved = serde_json::to_value(saved).unwrap_or(Value::Null);
                        let name = data::str_at(&saved, "name")
                            .unwrap_or("Miss saved")
                            .to_string();
                        let lines: Vec<&str> = data::list_at(&saved, "summary.lines")
                            .iter()
                            .filter_map(Value::as_str)
                            .take(2)
                            .collect();
                        shell.toast(ToastKind::Success, name, Some(lines.join("\n").into()), cx);
                    }
                    Err(error) => shell.toast(
                        ToastKind::Error,
                        "The miss was not saved",
                        Some(error.into()),
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        self.palette = None;
        match command {
            Command::Go(page) => self.select(page, cx),
            Command::Shortcuts => self.shortcuts_open = true,
            Command::Miss(kind) => self.mark_miss(kind, cx),
        }
        cx.notify();
    }

    fn on_key_up(&mut self, event: &gpui::KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Drone {
            crate::pages::drone::key_up(self, event.keystroke.key.as_str(), cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let command_key =
            (modifiers.platform || modifiers.control) && !modifiers.alt && !modifiers.shift;
        let key = keystroke.key.as_str();
        // A text field has the keys, except the modified ones, which are never text.
        let typing = !self.focus.is_focused(window) && self.palette.is_none();

        if command_key && key == "k" {
            self.palette = if self.palette.is_some() {
                None
            } else {
                Some(Palette::default())
            };
            window.focus(&self.focus);
            cx.notify();
            return;
        }
        if self.open_select.is_some() && key == "escape" {
            self.open_select = None;
            cx.notify();
            return;
        }
        if self.confirm.is_some() && key == "escape" {
            self.confirm = None;
            cx.notify();
            return;
        }
        if let Some(palette) = &mut self.palette {
            let count = entries(&palette.query).len();
            match key {
                "escape" => self.palette = None,
                "enter" => {
                    let chosen = entries(&palette.query)
                        .get(palette.selected)
                        .map(|entry| entry.command);
                    if let Some(command) = chosen {
                        self.run(command, cx);
                    }
                }
                "down" if count > 0 => palette.selected = (palette.selected + 1) % count,
                "up" if count > 0 => palette.selected = (palette.selected + count - 1) % count,
                "backspace" => {
                    palette.query.pop();
                    palette.selected = 0;
                }
                _ if !command_key => {
                    if let Some(text) = keystroke
                        .key_char
                        .as_deref()
                        .filter(|t| !t.chars().any(char::is_control))
                    {
                        palette.query.push_str(text);
                        palette.selected = 0;
                    }
                }
                _ => {}
            }
            cx.notify();
            return;
        }
        if self.shortcuts_open && key == "escape" {
            self.shortcuts_open = false;
            cx.notify();
            return;
        }
        // Esc hides the knob and lands the drone, from anywhere (App.tsx `handleKeyboard`): landing is the one way of
        // stopping the motors proven on the drone.
        if key == "escape" {
            self.invoke("hide_overlay", json!({}), cx, |_, _, _| {});
            self.invoke("drone_land", json!({}), cx, |_, _, _| {});
            return;
        }
        // While the knob shows, the arrows and +/- change the volume, one request at a time.
        let delta = match (key, keystroke.key_char.as_deref()) {
            ("up" | "right", _) | (_, Some("+")) => Some(5.0),
            ("down" | "left", _) | (_, Some("-")) => Some(-5.0),
            _ => None,
        };
        if let Some(delta) = delta
            && !typing
            && !command_key
            && self.overlay.is_some()
        {
            if !self.pending.contains("volume") {
                self.pending.insert("volume".into());
                self.invoke(
                    "adjust_system_volume",
                    json!({ "delta": delta }),
                    cx,
                    |shell, result, cx| {
                        shell.pending.remove("volume");
                        if let Err(error) = result {
                            shell.toast(
                                ToastKind::Error,
                                "Volume control failed",
                                Some(error.into()),
                                cx,
                            );
                        }
                    },
                );
            }
            return;
        }
        if !typing && self.page == Page::Drone && crate::pages::drone::key_down(self, key, cx) {
            return;
        }
        if command_key && let Some(page) = nav::page_for_key(key) {
            self.select(page, cx);
            return;
        }
        if !typing && !command_key && keystroke.key_char.as_deref() == Some("?") {
            self.shortcuts_open = !self.shortcuts_open;
            cx.notify();
        }
    }

    /// Adds the changes since the last frame to the telemetry panel's event log.
    fn log_changes(&mut self) {
        let s = &self.snapshot;
        let now = Seen {
            head: s.head_connected,
            watch: s.watch_connected(),
            worn: s.watch_worn(),
            ppg: data::str_at(&s.watch, "ppgState").map(str::to_string),
            drone: s.drone_device().1.to_string(),
        };
        let Some(was) = self.seen.replace(now.clone()) else {
            return;
        };
        if was == now {
            return;
        }
        let mut added = Vec::new();
        if was.head != now.head {
            added.push(
                if now.head {
                    "HEADPHONES CONNECTED"
                } else {
                    "HEADPHONES LOST"
                }
                .to_string(),
            );
        }
        if was.watch != now.watch {
            added.push(
                if now.watch {
                    "WATCH CONNECTED"
                } else {
                    "WATCH LOST"
                }
                .to_string(),
            );
        }
        if was.worn != now.worn
            && let Some(worn) = now.worn
        {
            added.push(
                if worn {
                    "WATCH ON WRIST"
                } else {
                    "WATCH OFF WRIST"
                }
                .to_string(),
            );
        }
        if was.ppg != now.ppg
            && let Some(ppg) = &now.ppg
        {
            added.push(format!("PPG {}", chrome::ppg_words(ppg)));
        }
        if was.drone != now.drone {
            added.push(format!("DRONE {}", now.drone));
        }
        let at = chrome::clock_text();
        for text in added {
            self.event_log.insert(0, (at.clone(), text));
        }
        self.event_log.truncate(8);
    }

    fn scrim() -> Div {
        let mut shade: Hsla = gpui::black();
        shade.a = 0.6;
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(shade)
            .flex()
            .justify_center()
    }

    fn palette_view(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let found = entries(&palette.query);
        let mut list = div()
            .id("palette-list")
            .max_h(px(380.))
            .overflow_y_scroll()
            .py(px(4.));
        if found.is_empty() {
            list = list.child(div().px(px(16.)).py(px(12.)).child(ui::hint(
                "Nothing matches. Try a page's name or \u{201c}miss\u{201d}.",
            )));
        }
        let mut last_group = "";
        for (index, entry) in found.into_iter().enumerate() {
            if entry.group != last_group {
                last_group = entry.group;
                list = list.child(
                    div()
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(2.))
                        .font_family(font::LABEL)
                        .text_size(px(11.))
                        .text_color(NERV.orange)
                        .child(entry.group.to_uppercase()),
                );
            }
            let selected = index == palette.selected;
            let command = entry.command;
            list = list.child(
                div()
                    .id(SharedString::from(format!("palette-{index}")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .min_h(px(32.))
                    .px(px(12.))
                    .font_family(font::MONO)
                    .text_size(px(13.))
                    .cursor_pointer()
                    .when(selected, |this| this.bg(NERV.orange).text_color(NERV.bg))
                    .when(!selected, |this| {
                        this.text_color(NERV.text).hover(|s| s.bg(NERV.orange_wash))
                    })
                    .on_click(cx.listener(move |shell, _, _, cx| shell.run(command, cx)))
                    .child(entry.label)
                    .when_some(entry.keys, |this, keys| {
                        this.child(div().text_size(px(11.)).child(keys))
                    }),
            );
        }
        let query = if palette.query.is_empty() {
            div()
                .text_color(NERV.muted)
                .child("Go to a page, or do something…")
        } else {
            div()
                .text_color(NERV.green)
                .child(format!("{}▍", palette.query))
        };
        Self::scrim().child(
            div()
                .mt(px(140.))
                .w(px(580.))
                .h_auto()
                .bg(NERV.bg)
                .border_1()
                .border_color(NERV.orange)
                .child(
                    div()
                        .px(px(14.))
                        .py(px(12.))
                        .border_b_1()
                        .border_color(NERV.frame)
                        .font_family(font::MONO)
                        .text_size(px(15.))
                        .child(query),
                )
                .child(list),
        )
    }

    fn shortcuts_view(cx: &mut Context<Self>) -> Div {
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let row = |keys: String, what: &str| {
            div()
                .flex()
                .gap(px(16.))
                .py(px(3.))
                .child(
                    div()
                        .w(px(110.))
                        .font_family(font::MONO_BOLD)
                        .text_size(px(13.))
                        .text_color(NERV.green)
                        .child(keys),
                )
                .child(ui::text(what.to_string(), 14., NERV.text))
        };
        let mut modules = ui::Modules::default();
        let close = ui::button(
            "shortcuts-close",
            "Close",
            Variant::Secondary,
            true,
            on(cx.listener(|shell, _, _, cx| {
                shell.shortcuts_open = false;
                cx.notify();
            })),
        );
        let mut body = ui::body().gap(px(2.));
        body = body.child(row(format!("{modifier}K"), "Go to a page or do something"));
        for page in nav::SHORTCUT_PAGES {
            body = body.child(row(
                nav::shortcut_for(page).unwrap_or_default(),
                page.label(),
            ));
        }
        body = body
            .child(row(format!("{modifier},"), "Settings"))
            .child(row("?".into(), "This list"))
            .child(row("Esc".into(), "Close"));
        Self::scrim().child(
            modules
                .module("Keyboard shortcuts", None, Some(close.into_any_element()))
                .w(px(540.))
                .mt(px(120.))
                .h_auto()
                .bg(NERV.bg)
                .child(body),
        )
    }

    fn confirm_view(confirm: &Confirm, cx: &mut Context<Self>) -> Div {
        let cancel = ui::button(
            "confirm-cancel",
            confirm.cancel.clone(),
            Variant::Outline,
            true,
            on(cx.listener(|shell, _, _, cx| {
                shell.confirm = None;
                cx.notify();
            })),
        );
        let go = ui::button(
            "confirm-go",
            confirm.confirm.clone(),
            if confirm.destructive {
                Variant::Destructive
            } else {
                Variant::Primary
            },
            true,
            on(cx.listener(|shell, _, _, cx| {
                if let Some(confirm) = shell.confirm.take() {
                    (confirm.action)(shell, cx);
                }
                cx.notify();
            })),
        );
        Self::scrim().items_center().child(
            ui::panel()
                .w(px(520.))
                .bg(NERV.bg)
                .border_color(NERV.orange)
                .child(ui::heading(confirm.title.clone()))
                .child(ui::paragraph(confirm.body.clone()))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .pt(px(8.))
                        .child(cancel)
                        .child(go),
                ),
        )
    }

    fn toasts_view(&self, cx: &mut Context<Self>) -> Div {
        let mut stack = div()
            .absolute()
            .right(px(20.))
            .bottom(px(56.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .w(px(360.));
        for toast in &self.toasts {
            let id = toast.id;
            let colour = match toast.kind {
                ToastKind::Info => NERV.orange,
                ToastKind::Success => NERV.green,
                ToastKind::Error => NERV.red,
            };
            stack = stack.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(14.))
                    .pr(px(36.))
                    .bg(NERV.bg)
                    .border_1()
                    .border_color(colour)
                    .border_l(px(4.))
                    .child(
                        div()
                            .font_family(font::LABEL)
                            .text_size(px(13.))
                            .text_color(colour)
                            .child(toast.title.to_uppercase()),
                    )
                    .when_some(toast.body.clone(), |this, body| this.child(ui::hint(body)))
                    .child(
                        div()
                            .id(SharedString::from(format!("toast-close-{id}")))
                            .absolute()
                            .top(px(8.))
                            .right(px(8.))
                            .px(px(6.))
                            .border_1()
                            .border_color(NERV.orange)
                            .text_color(NERV.orange)
                            .font_family(font::MONO_BOLD)
                            .text_size(px(11.))
                            .cursor_pointer()
                            .hover(|s| s.bg(NERV.orange).text_color(NERV.bg))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.toasts.retain(|t| t.id != id);
                                cx.notify();
                            }))
                            .child("✕"),
                    ),
            );
        }
        stack
    }

    /// Asks for a folder with the system's dialog, then `then` with it (`None` when cancelled).
    pub fn pick_folder(
        &mut self,
        prompt: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Shell, Option<PathBuf>, &mut Context<Shell>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.to_string().into()),
        });
        cx.spawn(async move |this, cx| {
            let folder = chosen
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .and_then(|mut paths| paths.pop());
            this.update(cx, |shell, cx| {
                then(shell, folder, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The folder recordings are exported to, remembered as the React app's `exportFolderStore` does.
    pub fn export_folder(&self) -> Option<String> {
        let path = shell_settings_path(&self.host)?;
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        saved["exportFolder"].as_str().map(str::to_string)
    }

    /// For the Recorder's export, once ported.
    #[allow(dead_code)]
    pub fn set_export_folder(&self, folder: &str) {
        if let Some(path) = shell_settings_path(&self.host) {
            let mut saved: Value = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_else(|| json!({}));
            saved["exportFolder"] = json!(folder);
            let _ = std::fs::write(path, saved.to_string());
        }
    }

    /// A dropdown (`NervSelectMenu.tsx`): a square box with an orange arrow; open, a black list in an orange frame, the
    /// chosen one green, the one under the pointer orange.
    pub fn dropdown(
        &self,
        id: impl Into<SharedString>,
        current: impl Into<SharedString>,
        options: Vec<(SharedString, bool, SelectAction)>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: SharedString = id.into();
        let current: SharedString = current.into();
        let open = self.open_select.as_ref() == Some(&id);
        let toggle_id = id.clone();
        let mut trigger = div()
            .id(SharedString::from(format!("{id}-trigger")))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .h(px(36.))
            .min_w(px(160.))
            .px(px(10.))
            .border_1()
            .font_family(font::MONO)
            .text_size(px(13.));
        trigger = if enabled {
            trigger
                .bg(NERV.bg)
                .border_color(if open {
                    NERV.orange.into()
                } else {
                    alpha(NERV.green, 0.6)
                })
                .text_color(NERV.green)
                .cursor_pointer()
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.open_select = if shell.open_select.as_ref() == Some(&toggle_id) {
                        None
                    } else {
                        Some(toggle_id.clone())
                    };
                    cx.notify();
                }))
        } else {
            trigger
                .bg(gpui::rgb(0x0b0b0b))
                .border_dashed()
                .border_color(alpha(NERV.orange, 0.45))
                .text_color(NERV.muted)
        };
        trigger = trigger
            .child(current)
            .child(div().text_color(NERV.orange).child("▾"));
        let mut root = div().relative().flex_none().child(trigger);
        if open {
            let mut list = div()
                .id(SharedString::from(format!("{id}-list")))
                .flex()
                .flex_col()
                .min_w(px(200.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .py(px(3.))
                .bg(NERV.bg)
                .border_1()
                .border_color(NERV.orange)
                .font_family(font::MONO)
                .text_size(px(13.));
            for (index, (text, chosen, action)) in options.into_iter().enumerate() {
                let action = std::rc::Rc::new(action);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("{id}-{index}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(30.))
                        .px(px(10.))
                        .text_color(if chosen { NERV.green } else { NERV.text })
                        .cursor_pointer()
                        .hover(|s| s.bg(NERV.orange).text_color(NERV.bg))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.open_select = None;
                            (action)(shell, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(7.))
                                .border_1()
                                .border_color(gpui::rgb(0x888888))
                                .when(chosen, |this| this.bg(NERV.green)),
                        )
                        .child(text),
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

    /// A text field owned by a page, made once.
    pub fn new_input(
        placeholder: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<TextInput> {
        let placeholder = placeholder.to_string();
        let value = value.to_string();
        cx.new(|cx| TextInput::new(placeholder, value, cx))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The backend places the floating windows on the primary screen; it learns the screen from here.
        if let Some(display) = cx.primary_display() {
            let bounds = display.bounds();
            let screen = Screen {
                origin: (f64::from(bounds.origin.x), f64::from(bounds.origin.y)),
                size: (f64::from(bounds.size.width), f64::from(bounds.size.height)),
                scale: f64::from(window.scale_factor()),
            };
            if let Ok(mut known) = self.shared.screen.lock() {
                *known = Some(screen);
            }
        }
        self.snapshot = Snapshot::read(&self.shared);
        self.log_changes();

        let width = f32::from(window.viewport_size().width);
        let show_telemetry = width > 1100.;
        let page = pages::render(self, window, cx);
        let palette = self
            .palette
            .as_ref()
            .map(|palette| self.palette_view(palette, cx));
        let confirm = self
            .confirm
            .as_ref()
            .map(|confirm| Self::confirm_view(confirm, cx));
        let telemetry = show_telemetry.then(|| self.telemetry(cx));
        let telemetry_w = if !show_telemetry {
            0.
        } else if self.telemetry_collapsed {
            36.
        } else {
            TELEMETRY_W
        };
        let _ = telemetry_w;
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(NERV.bg)
            .text_color(NERV.text)
            .font_family(font::SANS)
            .text_size(px(14.5))
            .child(chrome::header(self.page, &self.snapshot, width))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .child(paint::page_background())
                            .child(
                                div()
                                    .id(SharedString::from(format!("page-{}", self.page.id())))
                                    .relative()
                                    .size_full()
                                    .overflow_y_scroll()
                                    .px(px(32.))
                                    .child(page),
                            ),
                    )
                    .when_some(telemetry, |this, telemetry| this.child(telemetry)),
            )
            .child(chrome::footer(&self.snapshot, width))
            // The viewport's thin frame.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .border_1()
                    .border_color(NERV.frame),
            )
            .when(self.crt, |this| this.child(paint::crt()))
            .child(self.toasts_view(cx))
            .when_some(palette, |this, palette| this.child(palette))
            .when(self.shortcuts_open, |this| {
                this.child(Self::shortcuts_view(cx))
            })
            .when_some(confirm, |this, confirm| this.child(confirm))
    }
}

/// A line of muted text saying a part is still drawn by the Tauri app.
pub fn not_ported(what: &str) -> AnyElement {
    ui::alert(format!(
        "Not ported to the GPUI app yet: {what}. The Tauri app still has it, over the same backend and files."
    ))
    .into_any_element()
}

/// A colour for a fill behind disabled text.
pub fn _disabled_fill() -> Hsla {
    alpha(NERV.orange, 0.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_finds_pages_and_actions_by_any_words() {
        let labels = |q: &str| entries(q).into_iter().map(|e| e.label).collect::<Vec<_>>();
        assert_eq!(labels("model"), ["Model Lab"]);
        assert_eq!(labels("miss fired"), ["Mark a miss: it fired by itself"]);
        assert_eq!(entries("").len(), 14 + 3);
        assert!(labels("zzz").is_empty());
    }
}
