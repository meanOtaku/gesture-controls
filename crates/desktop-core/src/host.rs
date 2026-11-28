//! What the backend needs from the app around it, and nothing more.
//!
//! The backend was written against `tauri::AppHandle`, which it used for five things: shared runtime state
//! (`manage`/`state`/`try_state`), events to the UI (`emit`), the app's folders (`path`), the main thread
//! (`run_on_main_thread`), and the overlay and pointer windows. [`Host`] offers exactly those, with the same method
//! names, so the code that used them reads as it did. The Tauri app builds one from its `AppHandle`; the GPUI app
//! builds one from its own windows and event bus.

use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde::Serialize;

#[derive(Debug, Clone)]
pub struct HostError(String);

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostError {}

/// As `tauri::Error` does, so `?` on a file operation inside a path lookup keeps working.
impl From<std::io::Error> for HostError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

/// Receives every event the backend sends to the UI: its name (the `*_EVENT` constants) and its payload as JSON.
pub type EventSink = dyn Fn(&str, serde_json::Value) -> Result<(), String> + Send + Sync;
/// Runs a closure on the UI's main thread (AppKit wants its windows touched there).
pub type MainThread = dyn Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync;

/// A screen, in physical pixels, as the overlay placement needs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub position: (i32, i32),
    pub size: (u32, u32),
    pub work_area_position: (i32, i32),
    pub work_area_size: (u32, u32),
    pub scale_factor: f64,
}

/// The app's floating windows: the volume overlay ([`crate::overlay::OVERLAY_WINDOW`]) and the app's own pointer
/// ([`crate::own_pointer::POINTER_WINDOW`]). Labels name the windows as `tauri.conf.json` does.
pub trait Windows: Send + Sync {
    /// Makes `label` a floating, unfocusable, click-through window. `above_everything` also puts it above the menu
    /// bar and the Dock (the pointer); otherwise it is only always on top (the overlay).
    fn prepare_floating(&self, label: &str, above_everything: bool) -> Result<(), String>;
    fn show(&self, label: &str) -> Result<(), String>;
    fn hide(&self, label: &str) -> Result<(), String>;
    /// The window's outer size in logical points.
    fn logical_size(&self, label: &str) -> Result<(f64, f64), String>;
    /// The screen the main window is on, else the one `label` is on, else the primary one.
    fn monitor_near_main(&self, label: &str) -> Result<Option<Monitor>, String>;
    fn primary_monitor(&self) -> Result<Option<Monitor>, String>;
    fn set_physical_position(&self, label: &str, x: i32, y: i32) -> Result<(), String>;
    /// Puts `label`'s top left at (`left`, `top`) in logical points of the primary screen (y down) and, when
    /// `first`, shows it without taking focus. Called from any thread; the host moves to the main thread itself.
    fn place(&self, label: &str, left: f64, top: f64, first: bool) -> Result<(), String>;
    /// Hides a window shown with [`Windows::place`].
    fn put_away(&self, label: &str) -> Result<(), String>;
}

/// No windows at all: for tests, and for a host that has not opened them yet.
pub struct NoWindows;

impl Windows for NoWindows {
    fn prepare_floating(&self, label: &str, _: bool) -> Result<(), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn show(&self, label: &str) -> Result<(), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn hide(&self, label: &str) -> Result<(), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn logical_size(&self, label: &str) -> Result<(f64, f64), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn monitor_near_main(&self, _: &str) -> Result<Option<Monitor>, String> {
        Ok(None)
    }
    fn primary_monitor(&self) -> Result<Option<Monitor>, String> {
        Ok(None)
    }
    fn set_physical_position(&self, label: &str, _: i32, _: i32) -> Result<(), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn place(&self, label: &str, _: f64, _: f64, _: bool) -> Result<(), String> {
        Err(format!("the {label} window is not configured"))
    }
    fn put_away(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Everything a [`Host`] is made from.
pub struct HostConfig {
    /// The bundle identifier, e.g. `dev.meanotaku.spatial-gesture-control`.
    pub identifier: String,
    pub app_data_dir: PathBuf,
    pub app_config_dir: PathBuf,
    pub events: Box<EventSink>,
    pub main_thread: Box<MainThread>,
    pub windows: Box<dyn Windows>,
    /// Ends the process (after the backend has shut its links down).
    pub exit: Box<dyn Fn(i32) + Send + Sync>,
}

impl HostConfig {
    /// A host with no UI: events are dropped, the "main thread" is the calling one, and there are no windows.
    pub fn headless(
        identifier: impl Into<String>,
        app_data_dir: PathBuf,
        app_config_dir: PathBuf,
    ) -> Self {
        Self {
            identifier: identifier.into(),
            app_data_dir,
            app_config_dir,
            events: Box::new(|_, _| Ok(())),
            main_thread: Box::new(|run| {
                run();
                Ok(())
            }),
            windows: Box::new(NoWindows),
            exit: Box::new(|code| std::process::exit(code)),
        }
    }
}

struct Inner {
    config: HostConfig,
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

/// The backend's handle on the app: what `tauri::AppHandle` was to it. Cheap to clone.
#[derive(Clone)]
pub struct Host(Arc<Inner>);

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("identifier", &self.0.config.identifier)
            .finish_non_exhaustive()
    }
}

impl Host {
    pub fn new(config: HostConfig) -> Self {
        Self(Arc::new(Inner {
            config,
            states: RwLock::default(),
        }))
    }

    /// Keeps `value` for [`Host::state`]. Like Tauri's, a second value of the same type is refused (`false`).
    pub fn manage<T: Send + Sync + 'static>(&self, value: T) -> bool {
        let mut states = self
            .0
            .states
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if states.contains_key(&TypeId::of::<T>()) {
            return false;
        }
        states.insert(TypeId::of::<T>(), Arc::new(value));
        true
    }

    /// The value of type `T` given to [`Host::manage`].
    ///
    /// # Panics
    /// When none was, as Tauri's `state` does: that is a start-up bug, not a runtime condition.
    pub fn state<T: Send + Sync + 'static>(&self) -> State<'_, T> {
        self.try_state().unwrap_or_else(|| {
            panic!(
                "state not managed: {}; call Host::manage first",
                type_name::<T>()
            )
        })
    }

    pub fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>> {
        let states = self
            .0
            .states
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let value = Arc::clone(states.get(&TypeId::of::<T>())?);
        let value = value.downcast::<T>().ok()?;
        Some(State(value, PhantomData))
    }

    /// Sends `event` to the UI.
    pub fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), HostError> {
        let value =
            serde_json::to_value(payload).map_err(|error| HostError::new(error.to_string()))?;
        (self.0.config.events)(event, value).map_err(HostError::new)
    }

    pub fn path(&self) -> Paths<'_> {
        Paths(&self.0.config)
    }

    pub fn run_on_main_thread<F: FnOnce() + Send + 'static>(
        &self,
        run: F,
    ) -> Result<(), HostError> {
        (self.0.config.main_thread)(Box::new(run)).map_err(HostError::new)
    }

    pub fn identifier(&self) -> &str {
        &self.0.config.identifier
    }

    pub fn windows(&self) -> &dyn Windows {
        &*self.0.config.windows
    }

    pub fn exit(&self, code: i32) {
        (self.0.config.exit)(code)
    }
}

/// The app's folders, as `tauri::path::PathResolver` gave them.
pub struct Paths<'a>(&'a HostConfig);

impl Paths<'_> {
    pub fn app_data_dir(&self) -> Result<PathBuf, HostError> {
        Ok(self.0.app_data_dir.clone())
    }

    pub fn app_config_dir(&self) -> Result<PathBuf, HostError> {
        Ok(self.0.app_config_dir.clone())
    }
}

/// A managed value, as `tauri::State` was: derefs to `T`, and can be a command argument.
pub struct State<'a, T: Send + Sync + 'static>(Arc<T>, PhantomData<&'a ()>);

impl<T: Send + Sync + 'static> State<'_, T> {
    pub fn inner(&self) -> &T {
        &self.0
    }
}

impl<T: Send + Sync + 'static> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Send + Sync + 'static> Clone for State<'_, T> {
    fn clone(&self) -> Self {
        State(Arc::clone(&self.0), PhantomData)
    }
}

impl<T: Send + Sync + fmt::Debug + 'static> fmt::Debug for State<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Bytes handed to the UI as they are (a packed recording, a drone video frame), not as JSON.
#[cfg(feature = "tauri")]
pub type BinaryResponse = tauri::ipc::Response;

#[cfg(not(feature = "tauri"))]
pub struct BinaryResponse(pub Vec<u8>);

#[cfg(not(feature = "tauri"))]
impl BinaryResponse {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }
}

#[cfg(feature = "tauri")]
mod tauri_commands {
    use super::{Host, State};
    use tauri::Manager;
    use tauri::ipc::{CommandArg, CommandItem, InvokeError};

    /// A command's `app: Host` argument: the [`Host`] the Tauri app manages.
    impl<'de, R: tauri::Runtime> CommandArg<'de, R> for Host {
        fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
            command
                .message
                .webview_ref()
                .try_state::<Host>()
                .map(|host| host.inner().clone())
                .ok_or_else(|| {
                    InvokeError::from(format!("no Host is managed for command `{}`", command.name))
                })
        }
    }

    /// A command's `runtime: State<'_, T>` argument: `T` from the managed [`Host`].
    impl<'r, 'de: 'r, T: Send + Sync + 'static, R: tauri::Runtime> CommandArg<'de, R> for State<'r, T> {
        fn from_command(command: CommandItem<'de, R>) -> Result<Self, InvokeError> {
            let (name, key) = (command.name, command.key);
            let host = Host::from_command(command)?;
            let state = host.try_state::<T>().ok_or_else(|| {
                InvokeError::from(format!("state not managed for `{key}` on command `{name}`"))
            })?;
            Ok(State(state.0, std::marker::PhantomData))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        Host::new(HostConfig::headless(
            "test",
            PathBuf::from("/data"),
            PathBuf::from("/config"),
        ))
    }

    #[test]
    fn managed_state_is_found_by_type_and_kept_once() {
        let host = host();
        assert!(host.try_state::<u32>().is_none());
        assert!(host.manage(7_u32));
        assert!(!host.manage(8_u32));
        assert_eq!(*host.state::<u32>(), 7);
        assert_eq!(host.path().app_data_dir().unwrap(), PathBuf::from("/data"));
    }

    #[test]
    fn events_reach_the_sink_as_json() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let mut config = HostConfig::headless("test", PathBuf::new(), PathBuf::new());
        config.events = Box::new(move |name, value| {
            sink.lock().unwrap().push((name.to_string(), value));
            Ok(())
        });
        let host = Host::new(config);
        host.emit("thing", &serde_json::json!({ "a": 1 })).unwrap();
        assert_eq!(
            seen.lock().unwrap()[0],
            ("thing".to_string(), serde_json::json!({ "a": 1 }))
        );
    }
}
