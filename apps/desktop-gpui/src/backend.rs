//! The GPUI side of [`desktop_core::Host`]: where the backend's events land, how its window requests reach GPUI, and
//! the app's folders.
//!
//! The backend runs on its own threads and runtime. It never touches GPUI: its events go into [`Bus`], its window
//! requests into a queue, and the shell reads both once a frame on the main thread.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use desktop_core::host::{Host, HostConfig, Monitor, Windows};
use desktop_core::overlay::OVERLAY_WINDOW;
use desktop_core::own_pointer::POINTER_WINDOW;

use crate::platform;

/// The Tauri app's identifier, so both apps read and write the same settings, recordings and models.
pub const IDENTIFIER: &str = "dev.meanotaku.spatial-gesture-control";
/// The floating windows' sizes, as `tauri.conf.json` gives them.
pub const OVERLAY_SIZE: f64 = 320.0;
pub const POINTER_SIZE: f64 = 40.0;

/// The latest payload of every event the backend sent, by name.
#[derive(Default)]
pub struct Bus {
    /// Bumped on every event; the shell redraws when it moved.
    pub version: u64,
    pub latest: HashMap<String, serde_json::Value>,
    pub counts: HashMap<String, u64>,
    /// The last events in order, each with its sequence number, for pages that show what happened (logs, activity).
    /// The streams sent many times a second are left out: only their latest payload is kept.
    pub log: VecDeque<(u64, String, serde_json::Value)>,
}

/// How many events [`Bus::log`] keeps.
const LOG_LENGTH: usize = 512;

/// Streams too frequent for the log.
fn is_stream(name: &str) -> bool {
    name.ends_with("-batch")
        || name == "head-pose-updated"
        || name == "overlay-state"
        || name == "watch-status"
}

impl Bus {
    pub fn record(&mut self, name: &str, payload: serde_json::Value) {
        self.version += 1;
        *self.counts.entry(name.to_string()).or_default() += 1;
        if !is_stream(name) {
            self.log
                .push_back((self.version, name.to_string(), payload.clone()));
            while self.log.len() > LOG_LENGTH {
                self.log.pop_front();
            }
        }
        self.latest.insert(name.to_string(), payload);
    }
}

/// What the backend asks of the floating windows, in logical points of the primary screen (y down).
#[derive(Debug, Clone, PartialEq)]
pub enum WindowRequest {
    Show(String),
    Hide(String),
    MoveTo { label: String, left: f64, top: f64 },
    Place { label: String, left: f64, top: f64 },
    PutAway(String),
}

/// The primary screen, in logical points, and its scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub origin: (f64, f64),
    pub size: (f64, f64),
    pub scale: f64,
}

#[derive(Default)]
pub struct Shared {
    pub bus: Mutex<Bus>,
    pub requests: Mutex<Vec<WindowRequest>>,
    /// Set by the shell once the main window knows its screen.
    pub screen: Mutex<Option<Screen>>,
    /// The backend has shut its links down and asks the app to end.
    pub exit_requested: AtomicBool,
}

impl Shared {
    pub fn take_requests(&self) -> Vec<WindowRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub fn latest(&self, event: &str) -> Option<serde_json::Value> {
        self.bus
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .latest
            .get(event)
            .cloned()
    }

    /// Puts a command's answer where its event's payload goes, unless an event came first, so a page has a value
    /// before the backend first says anything.
    pub fn seed(&self, event: &str, value: serde_json::Value) {
        let mut bus = self.bus.lock().unwrap_or_else(|p| p.into_inner());
        if !bus.latest.contains_key(event) {
            bus.version += 1;
            bus.latest.insert(event.to_string(), value);
        }
    }

    /// Sets an event's payload as if the backend had sent it (after a command that returns the new state).
    pub fn put(&self, event: &str, value: serde_json::Value) {
        let mut bus = self.bus.lock().unwrap_or_else(|p| p.into_inner());
        bus.version += 1;
        bus.latest.insert(event.to_string(), value);
    }

    /// The logged events after `seq`.
    pub fn since(&self, seq: u64) -> Vec<(u64, String, serde_json::Value)> {
        let bus = self.bus.lock().unwrap_or_else(|p| p.into_inner());
        bus.log
            .iter()
            .filter(|(s, _, _)| *s > seq)
            .cloned()
            .collect()
    }

    fn request(&self, request: WindowRequest) {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(request);
    }

    fn screen(&self) -> Option<Screen> {
        *self.screen.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The folders Tauri gives this identifier, so the data is the same whichever app wrote it.
fn app_dirs() -> Result<(PathBuf, PathBuf), String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let (data, config) = if cfg!(target_os = "macos") {
        let base = home
            .ok_or("HOME is not set")?
            .join("Library/Application Support");
        (base.clone(), base)
    } else if cfg!(windows) {
        let roaming = PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA is not set")?);
        (roaming.clone(), roaming)
    } else {
        let home = home.ok_or("HOME is not set")?;
        let data = std::env::var_os("XDG_DATA_HOME")
            .map_or_else(|| home.join(".local/share"), PathBuf::from);
        let config =
            std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
        (data, config)
    };
    Ok((data.join(IDENTIFIER), config.join(IDENTIFIER)))
}

pub fn host(shared: &Arc<Shared>) -> Result<Host, String> {
    let (app_data_dir, app_config_dir) = app_dirs()?;
    let events = Arc::clone(shared);
    let exit = Arc::clone(shared);
    Ok(Host::new(HostConfig {
        identifier: IDENTIFIER.into(),
        app_data_dir,
        app_config_dir,
        events: Box::new(move |name, payload| {
            events
                .bus
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .record(name, payload);
            Ok(())
        }),
        main_thread: Box::new(|run| {
            platform::run_on_main(run);
            Ok(())
        }),
        windows: Box::new(GpuiWindows(Arc::clone(shared))),
        exit: Box::new(move |_| exit.exit_requested.store(true, Ordering::SeqCst)),
    }))
}

struct GpuiWindows(Arc<Shared>);

fn known(label: &str) -> Result<f64, String> {
    match label {
        OVERLAY_WINDOW => Ok(OVERLAY_SIZE),
        POINTER_WINDOW => Ok(POINTER_SIZE),
        _ => Err(format!("the {label} window is not configured")),
    }
}

impl Windows for GpuiWindows {
    /// Both are opened floating, unfocused and click-through (`floating.rs`), so there is nothing to change.
    fn prepare_floating(&self, label: &str, _: bool) -> Result<(), String> {
        known(label).map(|_| ())
    }

    fn show(&self, label: &str) -> Result<(), String> {
        known(label)?;
        self.0.request(WindowRequest::Show(label.into()));
        Ok(())
    }

    fn hide(&self, label: &str) -> Result<(), String> {
        known(label)?;
        self.0.request(WindowRequest::Hide(label.into()));
        Ok(())
    }

    fn logical_size(&self, label: &str) -> Result<(f64, f64), String> {
        known(label).map(|size| (size, size))
    }

    /// GPUI 0.2.2 gives no work area, so the whole screen stands in for it.
    fn monitor_near_main(&self, _: &str) -> Result<Option<Monitor>, String> {
        self.primary_monitor()
    }

    fn primary_monitor(&self) -> Result<Option<Monitor>, String> {
        Ok(self.0.screen().map(|screen| {
            let physical = |v: f64| (v * screen.scale).round();
            let position = (
                physical(screen.origin.0) as i32,
                physical(screen.origin.1) as i32,
            );
            let size = (
                physical(screen.size.0) as u32,
                physical(screen.size.1) as u32,
            );
            Monitor {
                position,
                size,
                work_area_position: position,
                work_area_size: size,
                scale_factor: screen.scale,
            }
        }))
    }

    fn set_physical_position(&self, label: &str, x: i32, y: i32) -> Result<(), String> {
        known(label)?;
        let scale = self.0.screen().map_or(1.0, |screen| screen.scale);
        self.0.request(WindowRequest::MoveTo {
            label: label.into(),
            left: x as f64 / scale,
            top: y as f64 / scale,
        });
        Ok(())
    }

    fn place(&self, label: &str, left: f64, top: f64, _first: bool) -> Result<(), String> {
        known(label)?;
        self.0.request(WindowRequest::Place {
            label: label.into(),
            left,
            top,
        });
        Ok(())
    }

    fn put_away(&self, label: &str) -> Result<(), String> {
        known(label)?;
        self.0.request(WindowRequest::PutAway(label.into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_land_on_the_bus_and_window_requests_in_the_queue() {
        let shared = Arc::new(Shared::default());
        *shared.screen.lock().unwrap() = Some(Screen {
            origin: (0.0, 0.0),
            size: (1280.0, 800.0),
            scale: 2.0,
        });
        let host = host(&shared).unwrap();
        host.emit("watch-status", serde_json::json!({ "connected": true }))
            .unwrap();
        assert_eq!(shared.latest("watch-status").unwrap()["connected"], true);

        host.windows()
            .set_physical_position(OVERLAY_WINDOW, 200, 100)
            .unwrap();
        host.windows().show(OVERLAY_WINDOW).unwrap();
        assert_eq!(
            shared.take_requests(),
            vec![
                WindowRequest::MoveTo {
                    label: OVERLAY_WINDOW.into(),
                    left: 100.0,
                    top: 50.0
                },
                WindowRequest::Show(OVERLAY_WINDOW.into()),
            ]
        );
        let monitor = host.windows().primary_monitor().unwrap().unwrap();
        assert_eq!(monitor.size, (2560, 1600));
        assert!(host.windows().show("main").is_err());
    }
}
