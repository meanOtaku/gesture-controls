//! Stands in for the watch and the headphones, to try a pointer recipe without either: where the head looks comes
//! from a pad in the app, and the model detections (a snap, a pinch in, a hold, a pinch out) from its buttons.
//!
//! While it runs, the real watch and headphones are ignored ([`AutomationRuntime::is_simulating`]) and the recipes get,
//! 50 times a second, what the devices would send: a still watch, the head facing the spot on the pad, and every model
//! label a recipe uses as loaded, with the buttons' detections. Center is the middle of the pad; the one captured on the
//! Headphones page comes back when it stops.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::host::{Host, State};
use automation::{HeadAim, HeadRange};
use serde::Serialize;

use crate::automation::AutomationRuntime;

const TICK: Duration = Duration::from_millis(20);
/// The watch's orientation while simulated: still, level.
const STILL: [f64; 4] = [1.0, 0.0, 0.0, 0.0];

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SimulationStatus {
    pub on: bool,
    /// Where the head looks, as fractions of the main screen from its top left.
    pub x: f64,
    pub y: f64,
    /// Labels held down now.
    pub held: Vec<String>,
}

struct Shared {
    x: f64,
    y: f64,
    held: BTreeSet<String>,
    /// Labels that start on the next tick, once each.
    risen: Vec<String>,
}

pub struct PointerSimulator {
    running: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
    /// Center as captured on the Headphones page, put back when the simulator stops.
    saved_center: Mutex<Option<HeadAim>>,
}

impl Default for PointerSimulator {
    fn default() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(Shared {
                x: 0.5,
                y: 0.5,
                held: BTreeSet::new(),
                risen: Vec::new(),
            })),
            saved_center: Mutex::new(None),
        }
    }
}

/// The head aim that puts a head pointer at `x`, `y` (fractions of the screen) with Center straight ahead: the
/// pointer's own sum, run backwards.
pub fn aim_for(
    x: f64,
    y: f64,
    range: HeadRange,
    reverse_across: bool,
    reverse_up: bool,
) -> (f64, f64) {
    let across = if reverse_across { -1.0 } else { 1.0 };
    let up = if reverse_up { -1.0 } else { 1.0 };
    (
        -(x.clamp(0.0, 1.0) - 0.5) * range.across_degrees * across,
        (0.5 - y.clamp(0.0, 1.0)) * range.up_degrees * up,
    )
}

impl PointerSimulator {
    pub(crate) fn status(&self) -> SimulationStatus {
        let shared = self.shared.lock().ok();
        SimulationStatus {
            on: self.running.load(Ordering::Relaxed),
            x: shared.as_ref().map_or(0.5, |s| s.x),
            y: shared.as_ref().map_or(0.5, |s| s.y),
            held: shared
                .as_ref()
                .map(|s| s.held.iter().cloned().collect())
                .unwrap_or_default(),
        }
    }

    pub(crate) fn start(&self, app: &Host) {
        if self.running.swap(true, Ordering::Relaxed) {
            return;
        }
        let automation = app.state::<AutomationRuntime>();
        if let Ok(mut shared) = self.shared.lock() {
            shared.held.clear();
            shared.risen.clear();
        }
        automation.set_simulating(app, true);
        let mut saved = None;
        automation.simulate(app, |engine| {
            saved = engine.head_center();
            engine.set_head_center(Some(HeadAim {
                yaw_deg: 0.0,
                pitch_deg: 0.0,
                timestamp_ns: 0,
            }));
            Default::default()
        });
        if let Ok(mut slot) = self.saved_center.lock() {
            *slot = saved;
        }
        let (running, shared, app) = (self.running.clone(), self.shared.clone(), app.clone());
        std::thread::Builder::new()
            .name("pointer-simulator".into())
            .spawn(move || {
                let started = Instant::now();
                while running.load(Ordering::Relaxed) {
                    let now_ns = 1_000_000_000 + started.elapsed().as_nanos() as u64;
                    let (x, y, held, risen) = match shared.lock() {
                        Ok(mut shared) => (
                            shared.x,
                            shared.y,
                            shared.held.clone(),
                            std::mem::take(&mut shared.risen),
                        ),
                        Err(_) => break,
                    };
                    let automation = app.state::<AutomationRuntime>();
                    automation.simulate(&app, |engine| {
                        engine.observe_orientation(STILL, now_ns, None)
                    });
                    automation.simulate(&app, |engine| {
                        let (yaw_deg, pitch_deg) = engine
                            .head_pointer_setup()
                            .map(|(range, across, up)| aim_for(x, y, range, across, up))
                            .unwrap_or((0.0, 0.0));
                        engine.set_head_aim(Some(HeadAim {
                            yaw_deg,
                            pitch_deg,
                            timestamp_ns: now_ns,
                        }))
                    });
                    automation.simulate(&app, |engine| {
                        let loaded = engine.model_labels_used();
                        engine.set_models(loaded, held, &risen, &[], now_ns)
                    });
                    std::thread::sleep(TICK);
                }
            })
            .map(|_| ())
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "the pointer simulator could not start");
                self.running.store(false, Ordering::Relaxed);
            });
    }

    pub(crate) fn stop(&self, app: &Host) {
        if !self.running.swap(false, Ordering::Relaxed) {
            return;
        }
        let automation = app.state::<AutomationRuntime>();
        let saved = self
            .saved_center
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        automation.simulate(app, |engine| {
            engine.set_head_center(saved);
            Default::default()
        });
        automation.set_simulating(app, false);
    }
}

impl PointerSimulator {
    /// Where the simulated head looks, as fractions of the main screen.
    pub(crate) fn look(&self, x: f64, y: f64) -> Result<(), String> {
        if !(x.is_finite() && y.is_finite()) {
            return Err("the spot to look at must be a number".into());
        }
        let mut shared = self
            .shared
            .lock()
            .map_err(|_| "the simulator is unusable")?;
        shared.x = x.clamp(0.0, 1.0);
        shared.y = y.clamp(0.0, 1.0);
        Ok(())
    }

    /// `risen` start once, on the next update; `held` (when given) replaces what is held down.
    pub(crate) fn detect(
        &self,
        risen: Vec<String>,
        held: Option<Vec<String>>,
    ) -> Result<(), String> {
        let mut shared = self
            .shared
            .lock()
            .map_err(|_| "the simulator is unusable")?;
        shared.risen.extend(risen);
        if let Some(held) = held {
            shared.held = held.into_iter().collect();
        }
        Ok(())
    }
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_pointer_simulation(simulator: State<'_, PointerSimulator>) -> SimulationStatus {
    simulator.status()
}

/// Starts or stops standing in for the watch and headphones.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_pointer_simulation(
    on: bool,
    app: Host,
    simulator: State<'_, PointerSimulator>,
) -> SimulationStatus {
    if on {
        simulator.start(&app);
    } else {
        simulator.stop(&app);
    }
    simulator.status()
}

/// Where the simulated head looks, as fractions of the main screen.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn simulate_look(x: f64, y: f64, simulator: State<'_, PointerSimulator>) -> Result<(), String> {
    simulator.look(x, y)
}

/// Model detections: `risen` start once, on the next update; `held` replaces what is held down.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn simulate_labels(
    risen: Vec<String>,
    held: Vec<String>,
    simulator: State<'_, PointerSimulator>,
) -> Result<SimulationStatus, String> {
    simulator.detect(risen, Some(held))?;
    Ok(simulator.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_at_a_spot_is_the_head_aim_that_puts_the_pointer_there() {
        let range = HeadRange {
            across_degrees: 40.0,
            up_degrees: 20.0,
        };
        assert_eq!(aim_for(0.5, 0.5, range, false, false), (0.0, 0.0));
        // Right of the middle: the head turns right, which lowers its yaw. Above: it looks up.
        assert_eq!(aim_for(0.75, 0.25, range, false, false), (-10.0, 5.0));
        // A reversed direction is turned the other way, so the pointer still lands on the spot.
        assert_eq!(aim_for(0.75, 0.25, range, true, true), (10.0, -5.0));
    }
}
