//! Connects the desktop to a CircuitDigest LiteWing, the drone that holds its own height and position and reports back.
//!
//! A background thread finds the drone, through a flipzero plugged in by USB, on its own Wi-Fi, or on the home network
//! as `litewing.local`, and opens a session; it never arms or takes off. While the drone is armed every telemetry update is recorded to
//! `drone-flights/litewing-<date>-<time>.csv`, and the Drone page can change the drone's tuning settings live.
//!
//! The page checks in several times a second. If it stops, the link's failsafe lands the drone, so closing or freezing
//! the page cannot leave it flying.

use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use drone_link::litewing::{
    Cutout, Event, FLOW_FOUND, FLOW_IGNORED, FlightPhase, Flipzero, LED_COUNT_SETTING, LiteWing,
    LiteWingConfig, LiteWingEndpoint, LiteWingStatus, Motion, ParamPhase, RANGE_IGNORED, SETTINGS,
    Setpoint, Spot, Step, TelemetryPhase, WriteOutcome,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use tracing::{info, warn};

use crate::litewing_ground::LiteWingGround;
use crate::litewing_options::{FlightOptions, LedOptions, Mood};

/// How often the background thread looks at the link.
const TICK: Duration = Duration::from_millis(50);
/// A drone that could not be found or did not answer is looked for again this long later.
const SEARCH_EVERY: Duration = Duration::from_secs(5);
/// A session that has not heard from the drone for this long, while on the ground, is closed and searched for again.
const GIVE_UP_AFTER: Duration = Duration::from_secs(10);
/// A recording goes on this long after the drone is back on the ground, to catch the end of the landing.
const RECORD_AFTER_LANDING: Duration = Duration::from_secs(2);
/// A USB board that has not answered like a flipzero by then is something else.
const FLIPZERO_ANSWERS_WITHIN: Duration = Duration::from_secs(1);
/// A flipzero that was just plugged in needs a few seconds to start, so one miss is not enough to rule a board out.
const MISSES_ALLOWED: u8 = 3;
/// Shown in place of an address when the link goes through a flipzero.
const OVER_USB: &str = "flipzero (USB)";
/// The name the home-Wi-Fi firmware announces over mDNS.
const HOSTNAME: &str = "litewing.local";
/// The page is given this many of the latest events. Saving the log writes all that are kept.
const EVENTS_SHOWN: usize = 100;
const NOT_CONNECTED: &str = "the LiteWing is not connected";

/// What the drone must show before taking off. The same checks the bench hops used.
/// Below this at rest, the surge of a takeoff pulls the battery so low that the drone's chip resets: it goes quiet
/// for 10–20 seconds and the motors stop. Every takeoff from 3.87 V or less on 17 December did that; from 3.9 V up
/// they flew, dipping to about 3.0 V.
pub(crate) const MIN_BATTERY: f32 = 3.9;
/// On the ground, the lights blink red below this, in volts.
const LOW_BATTERY: f32 = 3.7;
const MAX_TILT: f32 = 8.0;
const MAX_RANGE_ON_GROUND: f32 = 0.15;
/// Flow quality on the ground was 36 or more before every flight that held its spot. On 19 December the sensor was not
/// working and read exactly 0.
const MIN_FLOW_QUALITY: f32 = 10.0;
/// Faster than this while sitting still, in metres a second, means the position estimate is running away. Good starts
/// read 0.1 or less; without the flow sensor it read 2.7.
const MAX_SPEED_ON_GROUND: f32 = 0.3;

/// One line of the ready-to-fly list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingCheck {
    pub name: &'static str,
    /// `None` when it cannot be told yet, because the drone or its telemetry is missing.
    pub ok: Option<bool>,
    /// The reading if it passes, or what is wrong.
    pub detail: String,
}

fn switched_off(status: &LiteWingStatus, switch: &str) -> bool {
    status
        .params
        .iter()
        .any(|(name, value)| *name == switch && *value != 0.0)
}

/// Readings older than this say nothing about the drone now.
const READINGS_OLD_AFTER: Duration = Duration::from_millis(500);

/// Everything the drone must pass before taking off, in order.
fn checks(status: Option<&LiteWingStatus>, thrust: &HoverThrust) -> Vec<LiteWingCheck> {
    const NAMES: [&str; 7] = [
        "Link",
        "Telemetry",
        "Battery",
        "Level",
        "On the ground",
        "Optical flow",
        "Position",
    ];
    let mut results: Vec<Result<String, String>> = Vec::new();
    match status {
        None => results.push(Err(NOT_CONNECTED.into())),
        Some(status) if !status.connected => {
            results.push(Err("the drone is not answering".into()));
        }
        Some(status) if status.telemetry_phase != Some(TelemetryPhase::Streaming) => {
            results.push(Ok("answering".into()));
            results.push(Err("telemetry is not streaming yet".into()));
        }
        Some(status)
            if !status
                .telemetry
                .navigation_fresh(Instant::now(), READINGS_OLD_AFTER) =>
        {
            results.push(Ok("answering".into()));
            results.push(Err(
                if status.telemetry.tof_age_ms.is_some_and(|v| v >= 500.) {
                    "distance readings have stopped. Check the underside sensor".into()
                } else {
                    "the readings have stopped".into()
                },
            ));
        }
        Some(status) => {
            let t = status.telemetry;
            results.push(Ok("answering".into()));
            results.push(Ok("streaming".into()));
            results.push(match t.battery {
                None => Err("no battery reading".into()),
                Some(volts) if volts < MIN_BATTERY => Err(format!(
                    "battery {volts:.2} V is below {MIN_BATTERY} V: charge it, or the takeoff surge restarts the drone"
                )),
                Some(volts) => Ok(format!("{volts:.2} V")),
            });
            results.push(match (t.roll, t.pitch) {
                (Some(roll), Some(pitch)) => {
                    let tilt = match (t.raw_ax, t.raw_ay, t.raw_az) {
                        (Some(x), Some(y), Some(z)) if status.phase == FlightPhase::Disarmed => x
                            .hypot(y)
                            .atan2(z)
                            .to_degrees()
                            .max(roll.abs().max(pitch.abs())),
                        _ => roll.abs().max(pitch.abs()),
                    };
                    if tilt > MAX_TILT {
                        Err(format!("tilted {tilt:.0}°. Reduce the slope to under 8°"))
                    } else {
                        Ok(format!("{tilt:.1}° of tilt"))
                    }
                }
                _ => Err("no attitude reading".into()),
            });
            results.push(match t.range {
                _ if switched_off(status, RANGE_IGNORED) => Err(
                    "the distance sensor is switched off, and nothing else can tell the height"
                        .into(),
                ),
                Some(r) if !r.is_finite() || r <= 0. => {
                    Err("invalid distance-sensor reading".into())
                }
                None => Err("no distance-sensor reading".into()),
                Some(range) if range > MAX_RANGE_ON_GROUND => Err(format!(
                    "the distance sensor reads {range:.2} m: put it on the ground"
                )),
                Some(range) => Ok(format!("{:.0} cm", range * 100.0)),
            });
            let flow_off = switched_off(status, FLOW_IGNORED);
            results.push(match t.flow_quality {
                _ if flow_off && status.config.hover_test => Err("enable optical flow for the hover test".into()),
                _ if flow_off => Ok("switched off: it will drift".into()),
                _ if status.params.contains(&(FLOW_FOUND, 0.0)) => Err(
                    "the optical-flow sensor was not found when the drone started: check its module, then restart the drone".into(),
                ),
                None => Err("no optical-flow reading".into()),
                Some(quality) if quality < MIN_FLOW_QUALITY => Err(format!(
                    "optical-flow quality is {quality:.0}: check its lens, the light and the floor, or restart the drone"
                )),
                Some(quality) => Ok(format!("quality {quality:.0}")),
            });
            results.push(if flow_off {
                Ok("not held: only the height is".into())
            } else if t.x.is_none() || t.y.is_none() || t.yaw.is_none() {
                Err("no position reading, so there is no spot to hold".into())
            } else {
                let speed = t.vx.unwrap_or(0.0).hypot(t.vy.unwrap_or(0.0));
                if let Some(reason) = t.launch_origin_problem(Instant::now()) {
                    Err(reason.into())
                } else if speed < MAX_SPEED_ON_GROUND {
                    Ok("steady".into())
                } else {
                    Err(format!(
                        "it thinks it is moving at {speed:.1} m/s while sitting still, so it cannot hold a spot"
                    ))
                }
            });
        }
    }
    let known = results.len() == NAMES.len();
    let mut results = results.into_iter();
    let mut checks: Vec<LiteWingCheck> = NAMES
        .into_iter()
        .map(|name| LiteWingCheck::new(name, results.next()))
        .collect();
    if let Some(kept) = thrust.kept {
        checks.push(LiteWingCheck::new(
            "Hover thrust",
            known.then(|| match thrust.sent {
                Sent::Done => Ok(format!("{kept:.0}")),
                Sent::Tries(tries) if tries >= HoverThrust::TRIES => {
                    Err(format!("the drone did not take hover thrust {kept:.0}"))
                }
                Sent::Tries(_) => Err(format!("sending hover thrust {kept:.0} to the drone")),
            }),
        ));
    }
    checks
}

impl LiteWingCheck {
    fn new(name: &'static str, result: Option<Result<String, String>>) -> Self {
        let ok = result.as_ref().map(Result::is_ok);
        let detail = result.map_or_else(String::new, |result| result.unwrap_or_else(|why| why));
        Self { name, ok, detail }
    }
}

/// Why the drone may not take off, or `None` if it may. A dry run only needs to hear from the drone.
fn preflight(checks: &[LiteWingCheck], dry_run: bool) -> Option<String> {
    checks
        .iter()
        .take(if dry_run { 2 } else { checks.len() })
        .find(|check| check.ok != Some(true))
        .map(|check| check.detail.clone())
}

const THRUST_SETTING: &str = "posCtlPid.thrustBase";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// Not confirmed by the drone yet, after this many goes.
    Tries(u8),
    Done,
}

/// The hover thrust chosen on the page. The drone forgets it at every restart, so it is sent again each time the
/// drone's settings have been read anew. Once it has been taken, changing it under Tuning is left alone.
#[derive(Debug)]
struct HoverThrust {
    kept: Option<f64>,
    sent: Sent,
}

impl Default for HoverThrust {
    fn default() -> Self {
        Self {
            kept: None,
            sent: Sent::Tries(0),
        }
    }
}

impl HoverThrust {
    const TRIES: u8 = 3;

    fn keep(&mut self, value: Option<f64>) {
        self.kept = value;
        self.sent = Sent::Tries(0);
    }

    /// The value to send now, if one is due. Never sends in flight.
    fn due(&mut self, status: &LiteWingStatus) -> Option<f64> {
        let kept = self.kept?;
        if status.params_phase != Some(ParamPhase::Done) {
            self.sent = Sent::Tries(0);
            return None;
        }
        let Sent::Tries(tries) = self.sent else {
            return None;
        };
        let current = status
            .params
            .iter()
            .find(|(name, _)| *name == THRUST_SETTING)
            .map(|(_, value)| *value);
        if current.is_some_and(|value| (value - kept).abs() < 0.5) {
            self.sent = Sent::Done;
            return None;
        }
        if status.param_writes_pending > 0
            || status.phase != FlightPhase::Disarmed
            || tries >= Self::TRIES
        {
            return None;
        }
        self.sent = Sent::Tries(tries + 1);
        Some(kept)
    }
}

/// What the lights should say.
fn mood(status: &LiteWingStatus, may_fly: bool) -> Mood {
    let off_spot = status
        .spot
        .and_then(|spot| spot.distance(&status.telemetry))
        .unwrap_or(0.0);
    match status.phase {
        _ if status.dry_run => Mood::DryRun,
        FlightPhase::Landing => Mood::Landing,
        FlightPhase::TakingOff | FlightPhase::Flying if off_spot > status.fence / 2.0 => {
            Mood::Drifting
        }
        FlightPhase::TakingOff | FlightPhase::Flying => Mood::Flying,
        _ if status.telemetry.battery.is_some_and(|v| v < LOW_BATTERY) => Mood::BatteryLow,
        _ if status
            .cutout
            .is_some_and(|cutout| cutout != Cutout::Commanded) =>
        {
            Mood::Cut
        }
        _ if may_fly => Mood::Ready,
        _ => Mood::NotReady,
    }
}

/// What is remembered between runs of the app, in `litewing.json` in its data folder.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    hover_thrust: Option<f64>,
    fence: Option<f32>,
    flight: FlightOptions,
    leds: LedOptions,
}

fn valid_thrust(value: f64) -> Result<f64, String> {
    let (low, high) = SETTINGS
        .iter()
        .find(|setting| setting.name == THRUST_SETTING)
        .and_then(|setting| setting.range)
        .unwrap_or((0.0, 0.0));
    if value.is_finite() && (low..=high).contains(&value) {
        Ok(value.round())
    } else {
        Err(format!("hover thrust must be {low:.0}–{high:.0}"))
    }
}

fn cutout_text(cutout: Cutout) -> String {
    match cutout {
        Cutout::Commanded => "stopped".into(),
        Cutout::NoLiftoff => "did not lift off in time".into(),
        Cutout::Tilted(degrees) => format!("tilted {degrees:.0}°"),
        Cutout::BadRange(metres) => format!("impossible distance reading {metres:.2} m"),
        Cutout::BadHeight(metres) => format!("impossible height estimate {metres:.2} m"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingTelemetry {
    pub battery: Option<f32>,
    pub height: Option<f32>,
    pub range: Option<f32>,
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub climb: Option<f32>,
    pub roll: Option<f32>,
    pub pitch: Option<f32>,
    pub yaw: Option<f32>,
    pub flow_quality: Option<f32>,
    pub motors: [Option<f32>; 4],
    pub thrust: Option<f32>,
    pub vx: Option<f32>,
    pub vy: Option<f32>,
    pub ax: Option<f32>,
    pub ay: Option<f32>,
    pub az: Option<f32>,
    pub gyro_z: Option<f32>,
    pub flow_dx: Option<f32>,
    pub flow_dy: Option<f32>,
    pub shutter: Option<f32>,
    pub brightest: Option<f32>,
    pub darkest: Option<f32>,
    /// How often the firmware restarted the flow sensor. Only our firmware reports it.
    pub flow_restarts: Option<f32>,
    pub ground_phase: Option<f32>,
    pub launch_phase: Option<f32>,
    pub velocity_error: Option<f32>,
    pub xy_conflict: Option<f32>,
    pub xy_limited: Option<f32>,
    pub drift_roll: Option<f32>,
    /// How much the flow counts jump about. Only our firmware reports it.
    pub flow_noise: Option<f32>,
    pub flow_rejects: Option<f32>,
    pub flow_softened: Option<f32>,
    pub tof_rejects: Option<f32>,
    pub tof_age_ms: Option<f32>,
    pub pid_limited: Option<f32>,
    pub flow_corr_x: Option<f32>,
    pub flow_corr_y: Option<f32>,
    pub tof_corr_x: Option<f32>,
    pub tof_corr_y: Option<f32>,
    pub pid_ivz: Option<f32>,
    pub target_vz: Option<f32>,
}

/// What the drone was last asked to do, or in a dry run would have been. Parts that were not asked for are `None`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingAsked {
    /// Forward and left, in metres a second.
    pub forward: Option<f32>,
    pub left: Option<f32>,
    /// Forward and left, in degrees.
    pub lean_forward: Option<f32>,
    pub lean_left: Option<f32>,
    /// In degrees a second.
    pub turn: Option<f32>,
}

impl From<Setpoint> for LiteWingAsked {
    fn from(setpoint: Setpoint) -> Self {
        match setpoint {
            Setpoint::Hover(hover) => Self {
                forward: Some(hover.vx),
                left: Some(hover.vy),
                turn: Some(hover.yaw_rate),
                ..Self::default()
            },
            Setpoint::Level(lean) => Self {
                lean_forward: Some(lean.forward),
                lean_left: Some(lean.left),
                turn: Some(lean.yaw_rate),
                ..Self::default()
            },
            Setpoint::Position(_) | Setpoint::None | Setpoint::Stop => Self::default(),
        }
    }
}

/// The position this computer works out from the raw flow.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingReckoned {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingRoute {
    pub done: usize,
    pub sides: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingEvent {
    pub number: u64,
    /// Since the link was opened.
    pub seconds: f32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingSetting {
    pub name: &'static str,
    pub about: &'static str,
    pub value: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingSpot {
    pub x: f32,
    pub y: f32,
    pub yaw: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingLastWrite {
    pub name: &'static str,
    pub value: f64,
    /// `applied`, `refused` or `noAnswer`.
    pub outcome: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingState {
    /// Looking for the drone, because no session is open.
    pub searching: bool,
    /// The person chose Disconnect; searching waits for Connect.
    pub declined: bool,
    pub host: Option<String>,
    pub connected: bool,
    /// `disarmed`, `ready`, `takingOff`, `flying` or `landing`.
    pub phase: &'static str,
    pub airborne: bool,
    pub failsafe_tripped: bool,
    pub cutout: Option<String>,
    pub target_height: f32,
    /// The spot being held, by the drone's own position estimate, in metres.
    pub spot: Option<LiteWingSpot>,
    /// Where the current or last flight took off from.
    pub home: Option<LiteWingSpot>,
    /// Where steps have asked the held spot to glide to, until it is there.
    pub goal: Option<LiteWingSpot>,
    /// How far from where it took off steps may go, in metres.
    pub room: f32,
    /// It got this far from where it took off, in metres, so it landed.
    pub strayed: Option<f32>,
    /// How far the drone is from that spot now, in metres.
    pub off_spot: Option<f32>,
    /// It drifted this far from its spot, in metres, so it stopped holding it and landed.
    pub drifted: Option<f32>,
    /// How far from its spot it may get before it lands, in metres.
    pub fence: f32,
    pub telemetry: LiteWingTelemetry,
    pub telemetry_streaming: bool,
    pub settings: Vec<LiteWingSetting>,
    pub settings_read: bool,
    pub writes_pending: usize,
    pub last_write: Option<LiteWingLastWrite>,
    pub round_trip_ms: Option<u64>,
    pub packets_received: u64,
    pub bad_checksums: u64,
    /// The flight recording being written, or the last one.
    pub recording: Option<String>,
    pub recording_now: bool,
    /// Why takeoff would be refused right now, if it would.
    pub preflight: Option<String>,
    /// The same, as a list of everything checked.
    pub checks: Vec<LiteWingCheck>,
    /// The hover thrust sent to the drone after each of its restarts, if one was chosen.
    pub hover_thrust: Option<f64>,
    pub console: Vec<String>,
    pub options: FlightOptions,
    pub leds: LedOptions,
    /// The LEDs this firmware says it drives. `None` when it does not say: CircuitDigest's drives them all the same.
    pub led_count: Option<f64>,
    /// The motors are kept stopped, whatever is flown.
    pub dry_run: bool,
    /// It landed because the set flight time was up.
    pub time_up: bool,
    /// It landed because the floor was too dark for the optical flow.
    pub landed_in_dark: bool,
    /// The floor is too dark for the optical flow right now, held by hand or flying.
    pub too_dark: bool,
    pub route: Option<LiteWingRoute>,
    /// The last route was given up because a side took too long.
    pub route_abandoned: bool,
    pub asked: LiteWingAsked,
    pub laptop_fallback: bool,
    pub reckoned: Option<LiteWingReckoned>,
    /// What calibrating on the ground found, once a session is open.
    pub ground: Option<LiteWingGround>,
    /// What happened lately, oldest first.
    pub events: Vec<LiteWingEvent>,
}

impl From<Spot> for LiteWingSpot {
    fn from(spot: Spot) -> Self {
        Self {
            x: spot.x,
            y: spot.y,
            yaw: spot.yaw,
        }
    }
}

fn phase_name(phase: FlightPhase) -> &'static str {
    match phase {
        FlightPhase::Disarmed => "disarmed",
        FlightPhase::Ready => "ready",
        FlightPhase::TakingOff => "takingOff",
        FlightPhase::Flying => "flying",
        FlightPhase::Landing => "landing",
    }
}

#[derive(Default)]
struct Inner {
    link: Option<LiteWing>,
    /// Where the drone is: an address, or [`OVER_USB`].
    host: Option<String>,
    /// USB boards that did not answer like a flipzero, and how many times running. After [`MISSES_ALLOWED`] they are
    /// left alone until unplugged, so other projects' boards are not opened every few seconds.
    not_flipzero: HashMap<String, u8>,
    declined: bool,
    next_search: Option<Instant>,
    /// When the open session last heard from the drone, or was opened.
    heard_at: Option<Instant>,
    flights_folder: Option<PathBuf>,
    recording: Option<String>,
    /// When the drone was last seen armed during the current recording.
    armed_at: Option<Instant>,
    /// The fence chosen on the page, kept for the next session. `None` is the link's default.
    fence: Option<f32>,
    thrust: HoverThrust,
    options: FlightOptions,
    leds: LedOptions,
    /// A recording was asked for by hand, so it goes on without flying.
    record_now: bool,
    saved_file: Option<PathBuf>,
}

impl Inner {
    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.saved_file else {
            return Ok(());
        };
        let saved = serde_json::to_vec_pretty(&Saved {
            hover_thrust: self.thrust.kept,
            fence: self.fence,
            flight: self.options,
            leds: self.leds,
        })
        .map_err(|error| error.to_string())?;
        std::fs::write(path, saved)
            .map_err(|error| format!("could not save the LiteWing's settings: {error}"))
    }
}

#[derive(Default)]
pub struct LiteWingRuntime {
    inner: Mutex<Inner>,
}

impl LiteWingRuntime {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn state(&self) -> LiteWingState {
        let inner = self.lock();
        let status = inner.link.as_ref().map(LiteWing::status);
        let values = status
            .as_ref()
            .map(|status| status.params.clone())
            .unwrap_or_default();
        let settings = SETTINGS
            .iter()
            .map(|setting| LiteWingSetting {
                name: setting.name,
                about: setting.about,
                value: values
                    .iter()
                    .find(|(name, _)| *name == setting.name)
                    .map(|(_, value)| *value),
                min: setting.range.map(|(low, _)| low),
                max: setting.range.map(|(_, high)| high),
            })
            .collect();
        let checks = checks(status.as_ref(), &inner.thrust);
        let t = status
            .as_ref()
            .map(|status| status.telemetry)
            .unwrap_or_default();
        LiteWingState {
            searching: inner.link.is_none() && !inner.declined,
            declined: inner.declined,
            host: inner.host.clone(),
            connected: status.as_ref().is_some_and(|status| status.connected),
            phase: status
                .as_ref()
                .map_or("disarmed", |status| phase_name(status.phase)),
            airborne: status.as_ref().is_some_and(|status| {
                matches!(
                    status.phase,
                    FlightPhase::TakingOff | FlightPhase::Flying | FlightPhase::Landing
                )
            }),
            failsafe_tripped: status
                .as_ref()
                .is_some_and(|status| status.failsafe_tripped),
            cutout: status
                .as_ref()
                .and_then(|status| status.cutout)
                .map(cutout_text),
            target_height: status.as_ref().map_or(0.0, |status| status.target_height),
            spot: status
                .as_ref()
                .and_then(|status| status.spot)
                .map(LiteWingSpot::from),
            home: status
                .as_ref()
                .and_then(|status| status.home)
                .map(LiteWingSpot::from),
            goal: status
                .as_ref()
                .and_then(|status| status.goal)
                .map(|goal| LiteWingSpot::from(goal.spot)),
            room: status.as_ref().map_or_else(
                || drone_link::litewing::FlightConfig::default().room_limit,
                |status| status.room,
            ),
            strayed: status.as_ref().and_then(|status| status.strayed),
            off_spot: status
                .as_ref()
                .and_then(|status| status.spot?.distance(&status.telemetry)),
            drifted: status.as_ref().and_then(|status| status.drifted),
            fence: status.as_ref().map_or_else(
                || {
                    inner
                        .fence
                        .unwrap_or(drone_link::litewing::FlightConfig::default().max_drift)
                },
                |status| status.fence,
            ),
            telemetry: LiteWingTelemetry {
                battery: t.battery,
                height: t.z,
                range: t.range,
                x: t.x,
                y: t.y,
                climb: t.vz,
                roll: t.roll,
                pitch: t.pitch,
                yaw: t.yaw,
                flow_quality: t.flow_quality,
                motors: t.motors,
                thrust: t.thrust_command,
                vx: t.vx,
                vy: t.vy,
                ax: t.ax,
                ay: t.ay,
                az: t.az,
                gyro_z: t.gyro_z,
                flow_dx: t.flow_dx,
                flow_dy: t.flow_dy,
                shutter: t.shutter,
                brightest: t.flow_brightest,
                darkest: t.flow_darkest,
                flow_restarts: t.flow_restarts,
                ground_phase: t.ground_phase,
                launch_phase: t.launch_phase,
                velocity_error: t.velocity_error,
                xy_conflict: t.xy_conflict,
                xy_limited: t.xy_limited,
                drift_roll: t.drift_roll,
                flow_noise: t.flow_noise,
                flow_rejects: t.flow_rejects,
                flow_softened: t.flow_softened,
                tof_rejects: t.tof_rejects,
                tof_age_ms: t.tof_age_ms,
                pid_limited: t.pid_limited,
                flow_corr_x: t.flow_corr_x,
                flow_corr_y: t.flow_corr_y,
                tof_corr_x: t.tof_corr_x,
                tof_corr_y: t.tof_corr_y,
                pid_ivz: t.pid_ivz,
                target_vz: t.target_vz,
            },
            telemetry_streaming: status.as_ref().is_some_and(|status| {
                status.telemetry_phase == Some(TelemetryPhase::Streaming)
                    && status
                        .telemetry
                        .navigation_fresh(Instant::now(), READINGS_OLD_AFTER)
            }),
            led_count: values
                .iter()
                .find(|(name, _)| *name == LED_COUNT_SETTING)
                .map(|(_, value)| *value),
            settings,
            settings_read: status
                .as_ref()
                .is_some_and(|status| status.params_phase == Some(ParamPhase::Done)),
            writes_pending: status
                .as_ref()
                .map_or(0, |status| status.param_writes_pending),
            last_write: status
                .as_ref()
                .and_then(|status| status.last_param_write)
                .map(|write| LiteWingLastWrite {
                    name: write.name,
                    value: write.value,
                    outcome: match write.outcome {
                        WriteOutcome::Applied => "applied",
                        WriteOutcome::Refused => "refused",
                        WriteOutcome::NoAnswer => "noAnswer",
                    },
                }),
            round_trip_ms: status
                .as_ref()
                .and_then(|status| status.round_trip)
                .map(|rtt| rtt.as_millis() as u64),
            packets_received: status.as_ref().map_or(0, |status| status.packets_received),
            bad_checksums: status.as_ref().map_or(0, |status| status.bad_checksums),
            recording: inner.recording.clone(),
            recording_now: status.as_ref().is_some_and(|status| status.recording),
            preflight: preflight(
                &checks,
                status.as_ref().is_some_and(|status| status.dry_run),
            ),
            checks,
            hover_thrust: inner.thrust.kept,
            options: inner.options,
            leds: inner.leds,
            dry_run: status.as_ref().is_some_and(|status| status.dry_run),
            time_up: status.as_ref().is_some_and(|status| status.time_up),
            landed_in_dark: status.as_ref().is_some_and(|status| status.too_dark),
            too_dark: status.as_ref().is_some_and(|status| {
                status
                    .telemetry
                    .navigation_fresh(Instant::now(), READINGS_OLD_AFTER)
                    && status.telemetry.too_dark()
            }),
            route: status
                .as_ref()
                .and_then(|status| status.route)
                .map(|route| LiteWingRoute {
                    done: route.done,
                    sides: route.sides,
                }),
            route_abandoned: status.as_ref().is_some_and(|status| status.route_abandoned),
            asked: status
                .as_ref()
                .map(|status| LiteWingAsked::from(status.wanted))
                .unwrap_or_default(),
            laptop_fallback: status.as_ref().is_some_and(|s| s.laptop_fallback),
            reckoned: status
                .as_ref()
                .and_then(|status| status.reckoned)
                .map(|reckoned| LiteWingReckoned {
                    x: reckoned.x,
                    y: reckoned.y,
                    vx: reckoned.vx,
                    vy: reckoned.vy,
                }),
            ground: status
                .as_ref()
                .map(|status| LiteWingGround::from(status.ground)),
            events: status
                .as_ref()
                .map(|status| {
                    let skip = status.events.len().saturating_sub(EVENTS_SHOWN);
                    status.events[skip..]
                        .iter()
                        .map(|event| LiteWingEvent {
                            number: event.number,
                            seconds: event.at.as_secs_f32(),
                            text: event.text.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            console: status
                .map(|status| {
                    let skip = status.console.len().saturating_sub(20);
                    status.console.into_iter().skip(skip).collect()
                })
                .unwrap_or_default(),
        }
    }

    fn link<T>(&self, act: impl FnOnce(&LiteWing) -> T) -> Result<T, String> {
        let inner = self.lock();
        let link = inner.link.as_ref().ok_or(NOT_CONNECTED)?;
        Ok(act(link))
    }

    /// Opens a session now, if none is open, and lets searching go on by itself again.
    pub fn connect(&self) {
        let mut inner = self.lock();
        inner.declined = false;
        inner.next_search = None;
        inner.not_flipzero.clear();
    }

    /// Closes the session, landing first if flying, and stops searching until Connect.
    pub fn disconnect(&self) {
        let link = {
            let mut inner = self.lock();
            inner.declined = true;
            inner.link.take()
        };
        close_in_background(link);
    }

    pub fn heartbeat(&self) {
        let _ = self.link(LiteWing::check_in);
    }

    /// Arms and takes off at once, if the drone passes the pre-flight checks. The Ready phase in between keeps the
    /// motors off and the controllers reset.
    pub fn take_off(&self) -> Result<(), String> {
        let inner = self.lock();
        let link = inner.link.as_ref().ok_or(NOT_CONNECTED)?;
        let status = link.status();
        if !status.phase.eq(&FlightPhase::Disarmed) && !status.phase.eq(&FlightPhase::Ready) {
            return Err("already flying".into());
        }
        if let Some(reason) = preflight(&checks(Some(&status), &inner.thrust), status.dry_run) {
            return Err(format!("not taking off: {reason}"));
        }
        link.check_in();
        link.arm().map_err(|error| error.to_string())?;
        link.take_off().map_err(|error| {
            let _ = link.disarm();
            error.to_string()
        })
    }

    pub fn land(&self) -> Result<(), String> {
        self.link(LiteWing::land)?
            .map_err(|error| error.to_string())
    }

    /// Moves the held spot a little, as the drone faces. Refused unless it is flying and holding a spot.
    pub fn step(&self, step: Step) -> Result<(), String> {
        self.link(|link| link.step(step))?
            .map_err(|error| error.to_string())
    }

    /// Drops any steps still to be made.
    pub fn stay(&self) -> Result<(), String> {
        self.link(LiteWing::stay)
    }

    pub fn stop(&self) -> Result<(), String> {
        self.link(LiteWing::stop)
    }

    /// Sets how far from its spot the drone may get before it lands. Kept for later sessions while the app runs.
    pub fn set_fence(&self, metres: f32) -> Result<(), String> {
        let (low, high) = drone_link::litewing::Flight::FENCE_RANGE;
        if !metres.is_finite() || !(low..=high).contains(&metres) {
            return Err(format!("the fence must be {low}–{high} m"));
        }
        let mut inner = self.lock();
        inner.fence = Some(metres);
        if let Some(link) = &inner.link {
            link.set_fence(if inner.options.hover_test {
                metres.min(0.30)
            } else {
                metres
            });
        }
        inner.save()
    }

    /// Changes how it flies, from the next takeoff on. Refused in the air. Remembered.
    pub fn set_options(&self, options: FlightOptions) -> Result<(), String> {
        let mut inner = self.lock();
        if let Some(link) = &inner.link {
            link.configure(options.config(inner.fence))
                .map_err(|error| error.to_string())?;
        }
        inner.options = options;
        inner.save()
    }

    /// Remembered. The background thread passes it on to the drone.
    pub fn set_leds(&self, leds: LedOptions) -> Result<(), String> {
        let mut inner = self.lock();
        inner.leds = leds;
        inner.save()
    }

    /// Steers by shares of the chosen speeds, from -1 to 1, until the next one or a fifth of a second passes.
    pub fn command(&self, share: Motion) -> Result<(), String> {
        let inner = self.lock();
        let link = inner.link.as_ref().ok_or(NOT_CONNECTED)?;
        let limits = link.status().config;
        link.command(Motion {
            forward: share.forward * limits.speed_limit,
            left: share.left * limits.speed_limit,
            climb: share.climb * limits.climb_limit,
            yaw_rate: share.yaw_rate * limits.yaw_rate_limit,
        })
        .map_err(|error| error.to_string())
    }

    pub fn fly_route(&self, steps: &[Step]) -> Result<(), String> {
        if steps.is_empty() || steps.len() > 20 {
            return Err("a route needs 1 to 20 sides".into());
        }
        self.link(|link| link.fly_route(steps))?
            .map_err(|error| error.to_string())
    }

    pub fn set_dry_run(&self, on: bool) -> Result<(), String> {
        self.link(|link| link.set_dry_run(on))?
            .map_err(|error| error.to_string())
    }

    pub fn match_tracks(&self) -> Result<(), String> {
        self.link(LiteWing::match_reckoning)?
            .map_err(|error| error.to_string())
    }

    /// Measures the sensors at rest and makes this spot home.
    pub fn calibrate(&self, turned_round: bool) -> Result<(), String> {
        self.link(|link| link.calibrate(turned_round))?
            .map_err(|error| error.to_string())
    }

    pub fn put_settings_back(&self) -> Result<(), String> {
        self.link(LiteWing::put_settings_back)?
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Starts or ends a recording by hand, such as to test the sensors without flying.
    pub fn record_by_hand(&self, on: bool) -> Result<(), String> {
        let mut inner = self.lock();
        if on && inner.link.is_none() {
            return Err(NOT_CONNECTED.into());
        }
        inner.record_now = on;
        Ok(())
    }

    /// Writes what happened in this session next to the flight recordings, and returns where.
    pub fn save_log(&self) -> Result<String, String> {
        let inner = self.lock();
        let link = inner.link.as_ref().ok_or(NOT_CONNECTED)?;
        let folder = inner
            .flights_folder
            .as_ref()
            .ok_or("there is no folder to save it in")?;
        let name = chrono::Local::now()
            .format("litewing-log-%Y%m%d-%H%M%S.txt")
            .to_string();
        let path = folder.join(name);
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(&path, log_text(&link.status().events)))
            .map_err(|error| format!("could not save the log: {error}"))?;
        Ok(path.display().to_string())
    }

    /// Chooses the hover thrust to send after every restart of the drone, or stops sending one. Remembered.
    pub fn keep_hover_thrust(&self, value: Option<f64>) -> Result<(), String> {
        let value = value.map(valid_thrust).transpose()?;
        let mut inner = self.lock();
        inner.thrust.keep(value);
        inner.save()
    }

    pub fn set_setting(&self, name: &str, value: f64) -> Result<(), String> {
        self.link(|link| link.set_param(name, value))?
            .map_err(|error| error.to_string())
    }

    /// Takes the session away to be closed, for shutting the app down. Dropping it lands the drone first.
    pub fn shut_down(&self) -> Option<LiteWing> {
        let mut inner = self.lock();
        inner.declined = true;
        inner.link.take()
    }

    /// One look at the link: searching, giving up on a silent drone, and starting or ending the flight recording.
    fn tick(&self, now: Instant) {
        let search = {
            let mut inner = self.lock();
            match &inner.link {
                None => {
                    let due = !inner.declined && inner.next_search.is_none_or(|at| now >= at);
                    if due {
                        inner.next_search = Some(now + SEARCH_EVERY);
                    }
                    due
                }
                Some(link) => {
                    let status = link.status();
                    if status.connected {
                        inner.heard_at = Some(now);
                    }
                    let silent = inner
                        .heard_at
                        .is_none_or(|heard| now.saturating_duration_since(heard) > GIVE_UP_AFTER);
                    if status.closed || (silent && status.phase == FlightPhase::Disarmed) {
                        info!("LiteWing silent; closing the session and searching again");
                        let link = inner.link.take();
                        inner.next_search = Some(now + SEARCH_EVERY);
                        drop(inner);
                        close_in_background(link);
                        return;
                    }
                    if let Some(value) = inner.thrust.due(&status)
                        && let Some(link) = &inner.link
                        && let Err(error) = link.set_param(THRUST_SETTING, value)
                    {
                        warn!(%error, "could not send the kept hover thrust");
                    }
                    if let Some(link) = &inner.link {
                        let may_fly =
                            preflight(&checks(Some(&status), &inner.thrust), false).is_none();
                        link.set_leds(Some(inner.leds.leds(mood(&status, may_fly))));
                    }
                    self.record(&mut inner, &status, now);
                    false
                }
            }
        };
        if search {
            self.search(now);
        }
    }

    fn record(&self, inner: &mut Inner, status: &LiteWingStatus, now: Instant) {
        let armed = status.phase != FlightPhase::Disarmed;
        if armed {
            inner.armed_at = Some(now);
        }
        let Some(link) = &inner.link else { return };
        let wanted = inner.record_now
            || (armed && (inner.options.record_flights || inner.options.hover_test));
        if wanted && !status.recording {
            let Some(folder) = &inner.flights_folder else {
                return;
            };
            let name = chrono::Local::now()
                .format("litewing-%Y%m%d-%H%M%S.csv")
                .to_string();
            let path = folder.join(name);
            match link.record_flight(&path) {
                Ok(()) => inner.recording = Some(path.display().to_string()),
                Err(error) => warn!(%error, "could not start the LiteWing flight recording"),
            }
        } else if !wanted
            && status.recording
            && inner
                .armed_at
                .is_none_or(|at| now.saturating_duration_since(at) > RECORD_AFTER_LANDING)
        {
            link.stop_recording();
        }
    }

    /// Looks for the drone, off the lock, as resolving its name can take seconds. Opens a session if found.
    fn search(&self, now: Instant) {
        let config = {
            let inner = self.lock();
            LiteWingConfig {
                flight: inner.options.config(inner.fence),
                ..LiteWingConfig::default()
            }
        };
        let (host, opened) = if let Some(flipzero) = self.find_flipzero() {
            (OVER_USB.to_string(), LiteWing::open_usb(flipzero, config))
        } else if let Some(host) = find_drone() {
            let endpoint = LiteWingEndpoint {
                host,
                ..LiteWingEndpoint::default()
            };
            (host.to_string(), LiteWing::open(endpoint, config))
        } else {
            return;
        };
        match opened {
            Ok(link) => {
                let mut inner = self.lock();
                if inner.link.is_some() || inner.declined {
                    drop(inner);
                    close_in_background(Some(link));
                    return;
                }
                info!(%host, "LiteWing session opened");
                // They may have been changed on the page while this was connecting.
                let _ = link.configure(inner.options.config(inner.fence));
                inner.record_now = false;
                inner.link = Some(link);
                inner.host = Some(host);
                inner.heard_at = Some(now);
            }
            Err(error) => warn!(%error, "could not open a LiteWing session"),
        }
    }

    /// A flipzero plugged into this computer with the drone on its hub. Without the drone there, Wi-Fi is tried.
    fn find_flipzero(&self) -> Option<Flipzero> {
        let ports = Flipzero::ports();
        let candidates: Vec<String> = {
            let mut inner = self.lock();
            inner.not_flipzero.retain(|port, _| ports.contains(port));
            ports
                .into_iter()
                .filter(|port| {
                    inner
                        .not_flipzero
                        .get(port)
                        .is_none_or(|misses| *misses < MISSES_ALLOWED)
                })
                .collect()
        };
        for name in candidates {
            // A port another program is using, such as an update, fails to open and is tried again later.
            let Ok(mut flipzero) = Flipzero::open(&name) else {
                continue;
            };
            match flipzero.probe(FLIPZERO_ANSWERS_WITHIN) {
                Ok(Some(status)) if status.drone => return Some(flipzero),
                Ok(Some(_)) => {
                    self.lock().not_flipzero.remove(&name);
                }
                Err(_) => {}
                Ok(None) => {
                    let mut inner = self.lock();
                    let misses = inner.not_flipzero.entry(name.clone()).or_default();
                    *misses += 1;
                    if *misses == MISSES_ALLOWED {
                        info!(port = %name, "a USB board does not answer like a flipzero; leaving it alone");
                    }
                }
            }
        }
        None
    }

    fn use_data_folder(&self, folder: &Path) {
        let path = folder.join("litewing.json");
        let saved: Saved = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut inner = self.lock();
        inner.thrust.keep(
            saved
                .hover_thrust
                .and_then(|value| valid_thrust(value).ok()),
        );
        inner.fence = saved.fence;
        inner.options = saved.flight;
        inner.leds = saved.leds;
        inner.saved_file = Some(path);
        inner.flights_folder = Some(folder.join("drone-flights"));
    }
}

/// The drone's address: its own access point if this computer is on it, otherwise its mDNS name on the home network.
fn find_drone() -> Option<IpAddr> {
    let own = LiteWingEndpoint::default();
    if own.is_reachable() {
        return Some(own.host);
    }
    (HOSTNAME, own.port)
        .to_socket_addrs()
        .ok()?
        .map(|address| address.ip())
        .filter(IpAddr::is_ipv4)
        .find(|host| LiteWingEndpoint { host: *host, ..own }.is_reachable())
}

fn log_text(events: &[Event]) -> String {
    events
        .iter()
        .map(|event| format!("{:9.2} s  {}\n", event.at.as_secs_f32(), event.text))
        .collect()
}

/// Closing lands a flying drone first, which can take seconds, so it never runs on the caller's thread.
fn close_in_background(link: Option<LiteWing>) {
    let Some(link) = link else { return };
    if let Err(error) = std::thread::Builder::new()
        .name("litewing-close".into())
        .spawn(move || link.close())
    {
        warn!(%error, "could not close the LiteWing session in the background");
    }
}

/// Looks after the LiteWing for as long as the app runs.
pub fn spawn(app: tauri::AppHandle) {
    use tauri::Manager;
    match app.path().app_data_dir() {
        Ok(folder) => app.state::<LiteWingRuntime>().use_data_folder(&folder),
        Err(error) => warn!(%error, "no folder for LiteWing flight recordings"),
    }
    let run = move || {
        loop {
            app.state::<LiteWingRuntime>().tick(Instant::now());
            std::thread::sleep(TICK);
        }
    };
    if let Err(error) = std::thread::Builder::new()
        .name("litewing".into())
        .spawn(run)
    {
        warn!(%error, "could not start looking for the LiteWing");
    }
}

#[tauri::command]
pub fn get_litewing_state(runtime: State<'_, LiteWingRuntime>) -> LiteWingState {
    runtime.state()
}

#[tauri::command]
pub fn litewing_connect(runtime: State<'_, LiteWingRuntime>) -> LiteWingState {
    runtime.connect();
    runtime.state()
}

#[tauri::command]
pub fn litewing_disconnect(runtime: State<'_, LiteWingRuntime>) -> LiteWingState {
    runtime.disconnect();
    runtime.state()
}

/// The Drone page saying it is still open. Without it, the link's failsafe lands the drone.
#[tauri::command]
pub fn litewing_heartbeat(runtime: State<'_, LiteWingRuntime>) {
    runtime.heartbeat();
}

#[tauri::command]
pub fn litewing_take_off(runtime: State<'_, LiteWingRuntime>) -> Result<LiteWingState, String> {
    runtime.take_off()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_land(runtime: State<'_, LiteWingRuntime>) -> Result<LiteWingState, String> {
    runtime.land()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_stop(runtime: State<'_, LiteWingRuntime>) -> Result<LiteWingState, String> {
    runtime.stop()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_set_options(
    options: FlightOptions,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.set_options(options)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_set_leds(
    leds: LedOptions,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.set_leds(leds)?;
    Ok(runtime.state())
}

/// Sent about ten times a second while steering, so it returns nothing.
#[tauri::command]
pub fn litewing_command(
    share: LiteWingStep,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<(), String> {
    runtime.command(Motion {
        forward: share.forward,
        left: share.left,
        climb: share.up,
        yaw_rate: share.turn,
    })
}

#[tauri::command]
pub fn litewing_route(
    steps: Vec<LiteWingStep>,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    let steps: Vec<Step> = steps.into_iter().map(Step::from).collect();
    runtime.fly_route(&steps)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_set_dry_run(
    on: bool,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.set_dry_run(on)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_match_tracks(runtime: State<'_, LiteWingRuntime>) -> Result<LiteWingState, String> {
    runtime.match_tracks()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_calibrate(
    turned_round: bool,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.calibrate(turned_round)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_record(
    on: bool,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.record_by_hand(on)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_put_settings_back(
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.put_settings_back()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_save_log(runtime: State<'_, LiteWingRuntime>) -> Result<String, String> {
    runtime.save_log()
}

/// A step in metres and degrees, or for steering, shares of the chosen speeds from -1 to 1.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LiteWingStep {
    forward: f32,
    left: f32,
    up: f32,
    turn: f32,
}

impl From<LiteWingStep> for Step {
    fn from(step: LiteWingStep) -> Self {
        Self {
            forward: step.forward,
            left: step.left,
            up: step.up,
            turn: step.turn,
        }
    }
}

#[tauri::command]
pub fn litewing_step(
    step: LiteWingStep,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.step(step.into())?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_stay(runtime: State<'_, LiteWingRuntime>) -> Result<LiteWingState, String> {
    runtime.stay()?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_set_fence(
    metres: f32,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.set_fence(metres)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_set_setting(
    name: String,
    value: f64,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.set_setting(&name, value)?;
    Ok(runtime.state())
}

#[tauri::command]
pub fn litewing_keep_hover_thrust(
    value: Option<f64>,
    runtime: State<'_, LiteWingRuntime>,
) -> Result<LiteWingState, String> {
    runtime.keep_hover_thrust(value)?;
    Ok(runtime.state())
}

#[cfg(test)]
mod tests {
    use drone_link::litewing::{GroundStage, GroundStatus, Telemetry};

    use super::*;

    fn ready() -> LiteWingStatus {
        LiteWingStatus {
            connected: true,
            phase: FlightPhase::Disarmed,
            failsafe_tripped: false,
            cutout: None,
            target_height: 0.0,
            spot: None,
            goal: None,
            home: None,
            room: 1.0,
            strayed: None,
            drifted: None,
            fence: 0.5,
            time_up: false,
            too_dark: false,
            route: None,
            route_abandoned: false,
            dry_run: false,
            wanted: Setpoint::None,
            config: FlightOptions::default().config(None),
            laptop_fallback: false,
            reckoned: None,
            leds: None,
            ground: GroundStatus {
                stage: GroundStage::Idle,
                first: None,
                separated: None,
                failed: None,
                home_set: None,
            },
            telemetry: Telemetry {
                updated_at: Some(Instant::now()),
                battery: Some(4.05),
                roll: Some(0.5),
                pitch: Some(-1.0),
                range: Some(0.03),
                flow_quality: Some(60.0),
                x: Some(0.1),
                y: Some(-0.2),
                yaw: Some(12.0),
                ..Telemetry::default()
            },
            telemetry_phase: Some(TelemetryPhase::Streaming),
            params: Vec::new(),
            params_phase: None,
            param_writes_pending: 0,
            last_param_write: None,
            round_trip: None,
            packets_sent: 0,
            packets_received: 0,
            bad_checksums: 0,
            strangers: 0,
            send_errors: 0,
            flipzero: None,
            console: Vec::new(),
            events: Vec::new(),
            recording: false,
            closed: false,
        }
    }

    fn why_not(status: &LiteWingStatus) -> Option<String> {
        preflight(&checks(Some(status), &HoverThrust::default()), false)
    }

    fn with_thrust(value: f64) -> LiteWingStatus {
        LiteWingStatus {
            params_phase: Some(ParamPhase::Done),
            params: vec![(THRUST_SETTING, value)],
            ..ready()
        }
    }

    #[test]
    fn the_kept_thrust_is_sent_after_each_restart_and_then_left_alone() {
        let mut thrust = HoverThrust::default();
        assert_eq!(thrust.due(&with_thrust(36000.0)), None, "none chosen");
        thrust.keep(Some(33000.0));
        assert_eq!(thrust.due(&ready()), None, "settings not read yet");
        let mut flying = with_thrust(36000.0);
        flying.phase = FlightPhase::Flying;
        assert_eq!(thrust.due(&flying), None, "never in flight");
        assert_eq!(thrust.due(&with_thrust(36000.0)), Some(33000.0));
        let mut pending = with_thrust(36000.0);
        pending.param_writes_pending = 1;
        assert_eq!(thrust.due(&pending), None);
        assert!(
            preflight(&checks(Some(&pending), &thrust), false)
                .unwrap()
                .contains("sending hover thrust 33000")
        );
        assert_eq!(thrust.due(&with_thrust(33000.0)), None);
        assert_eq!(preflight(&checks(Some(&ready()), &thrust), false), None);
        assert_eq!(
            thrust.due(&with_thrust(34000.0)),
            None,
            "changed under Tuning"
        );
        // The drone restarts: its settings are read anew.
        assert_eq!(thrust.due(&ready()), None);
        assert_eq!(thrust.due(&with_thrust(36000.0)), Some(33000.0));
    }

    #[test]
    fn a_drone_that_refuses_the_kept_thrust_may_not_take_off() {
        let mut thrust = HoverThrust::default();
        thrust.keep(Some(33000.0));
        for _ in 0..HoverThrust::TRIES {
            assert!(thrust.due(&with_thrust(36000.0)).is_some());
        }
        assert_eq!(thrust.due(&with_thrust(36000.0)), None);
        assert!(
            preflight(&checks(Some(&ready()), &thrust), false)
                .unwrap()
                .contains("did not take")
        );
    }

    #[test]
    fn the_kept_thrust_is_remembered_between_runs() {
        let folder = std::env::temp_dir().join(format!("litewing-kept-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let runtime = LiteWingRuntime::default();
        runtime.use_data_folder(&folder);
        assert!(runtime.keep_hover_thrust(Some(90000.0)).is_err());
        runtime.keep_hover_thrust(Some(33000.0)).unwrap();
        let next = LiteWingRuntime::default();
        next.use_data_folder(&folder);
        assert_eq!(next.state().hover_thrust, Some(33000.0));
        next.keep_hover_thrust(None).unwrap();
        runtime.use_data_folder(&folder);
        assert_eq!(runtime.state().hover_thrust, None);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn old_readings_stop_a_takeoff() {
        let mut status = ready();
        status.telemetry.updated_at = Instant::now().checked_sub(Duration::from_secs(2));
        let list = checks(Some(&status), &HoverThrust::default());
        assert_eq!(
            preflight(&list, false).as_deref(),
            Some("the readings have stopped")
        );
    }

    #[test]
    fn checks_after_the_first_missing_link_are_unknown() {
        let list = checks(None, &HoverThrust::default());
        assert_eq!(list[0].ok, Some(false));
        assert!(list[1..].iter().all(|check| check.ok.is_none()));
        let list = checks(Some(&ready()), &HoverThrust::default());
        assert!(list.iter().all(|check| check.ok == Some(true)));
    }

    #[test]
    fn refuses_runaway_position_even_with_zero_speed() {
        let mut status = ready();
        status.telemetry.x = Some(-34.83);
        status.telemetry.y = Some(-27.28);
        assert!(why_not(&status).unwrap().contains("recalibrate home"));
        status.telemetry.x = Some(f32::NAN);
        status.telemetry.y = Some(0.);
        assert!(why_not(&status).is_some());
        status.telemetry.x = Some(0.);
        status.telemetry.has_ground_phase = true;
        status.telemetry.block_at[0] = status.telemetry.updated_at;
        status.telemetry.block_at[1] = status.telemetry.updated_at;
        status.telemetry.block_at[6] = status.telemetry.updated_at;
        status.telemetry.ground_phase = Some(1.);
        assert!(why_not(&status).unwrap().contains("ground reference"));
        status.telemetry.ground_phase = Some(2.);
        assert_eq!(why_not(&status), None);
    }

    #[test]
    fn slope_and_ground_diagnostics() {
        let mut s = ready();
        s.telemetry.raw_ax = Some(0.12);
        s.telemetry.raw_ay = Some(0.);
        s.telemetry.raw_az = Some(0.99);
        assert_eq!(why_not(&s), None);
        s.telemetry.raw_ay = Some(0.12);
        assert!(why_not(&s).unwrap().contains("slope"));
        s.telemetry.raw_ay = Some(0.);
        s.telemetry.has_ground_phase = true;
        for i in [0, 1, 6] {
            s.telemetry.block_at[i] = s.telemetry.updated_at;
        }
        s.telemetry.ground_phase = Some(1.);
        s.telemetry.flow_noise = Some(5.5);
        s.telemetry.shutter = Some(8191.);
        assert!(why_not(&s).unwrap().contains("optical flow is noisy"));
        s.telemetry.tof_age_ms = Some(200.);
        assert!(why_not(&s).unwrap().contains("6 cm"));
        s.telemetry.tof_age_ms = Some(600.);
        assert!(why_not(&s).unwrap().contains("distance readings"));
    }

    #[test]
    fn a_ready_drone_passes_preflight() {
        assert_eq!(why_not(&ready()), None);
    }

    #[test]
    fn preflight_names_what_is_wrong() {
        let mut status = ready();
        status.telemetry.battery = Some(3.6);
        assert!(why_not(&status).unwrap().contains("battery 3.60 V"));

        let mut status = ready();
        status.telemetry.roll = Some(-12.0);
        assert!(why_not(&status).unwrap().contains("tilted 12°"));

        let mut status = ready();
        status.telemetry.range = Some(0.4);
        assert!(why_not(&status).unwrap().contains("put it on the ground"));

        let mut status = ready();
        status.telemetry.flow_quality = None;
        assert!(why_not(&status).unwrap().contains("optical-flow"));

        let mut status = ready();
        status.telemetry.x = None;
        assert!(why_not(&status).unwrap().contains("no position reading"));

        // The flight of 19 December: the flow sensor was not working, and the estimate ran away on the ground.
        let mut status = ready();
        status.telemetry.flow_quality = Some(0.0);
        assert!(why_not(&status).unwrap().contains("quality is 0"));
        status.params = vec![(FLOW_FOUND, 0.0)];
        assert!(why_not(&status).unwrap().contains("not found"));

        let mut status = ready();
        status.telemetry.vx = Some(2.37);
        status.telemetry.vy = Some(1.31);
        assert!(why_not(&status).unwrap().contains("moving at 2.7 m/s"));

        let mut status = ready();
        status.connected = false;
        assert!(why_not(&status).unwrap().contains("not answering"));

        let mut status = ready();
        status.telemetry_phase = Some(TelemetryPhase::Starting);
        assert!(why_not(&status).unwrap().contains("not streaming"));
    }

    #[test]
    fn cutouts_read_as_sentences() {
        assert_eq!(cutout_text(Cutout::Tilted(33.5)), "tilted 34°");
        assert_eq!(cutout_text(Cutout::NoLiftoff), "did not lift off in time");
    }

    #[test]
    fn a_runtime_without_a_drone_reports_searching_and_refuses_flight() {
        let runtime = LiteWingRuntime::default();
        let state = runtime.state();
        assert!(state.searching);
        assert!(!state.connected);
        assert_eq!(state.phase, "disarmed");
        assert_eq!(state.settings.len(), SETTINGS.len());
        assert_eq!(state.preflight.as_deref(), Some(NOT_CONNECTED));
        assert_eq!(runtime.take_off(), Err(NOT_CONNECTED.to_string()));
        assert_eq!(
            runtime.step(Step::default()),
            Err(NOT_CONNECTED.to_string())
        );
        assert!(
            runtime
                .set_setting("posCtlPid.thrustBase", 36000.0)
                .is_err()
        );
        assert_eq!(runtime.state().fence, 0.5);
        runtime.set_fence(0.3).unwrap();
        assert_eq!(runtime.state().fence, 0.3, "kept for the next session");
        assert!(runtime.set_fence(5.0).is_err());
        runtime.disconnect();
        assert!(runtime.state().declined);
        assert!(!runtime.state().searching);
        runtime.connect();
        assert!(runtime.state().searching);
    }

    #[test]
    fn switched_off_sensors_change_what_is_checked() {
        let mut status = ready();
        status.telemetry.flow_quality = Some(0.0);
        status.telemetry.x = None;
        status.params = vec![(FLOW_IGNORED, 1.0)];
        assert_eq!(why_not(&status), None, "flown by height alone");
        status.params = vec![(RANGE_IGNORED, 1.0)];
        assert!(
            why_not(&status)
                .unwrap()
                .contains("distance sensor is switched off")
        );
    }

    #[test]
    fn a_dry_run_only_needs_the_drone_to_answer() {
        let mut status = ready();
        status.telemetry.battery = Some(3.5);
        let list = checks(Some(&status), &HoverThrust::default());
        assert!(preflight(&list, false).is_some());
        assert_eq!(preflight(&list, true), None);
    }

    #[test]
    fn the_lights_say_how_it_is_doing() {
        let mut status = ready();
        assert_eq!(mood(&status, true), Mood::Ready);
        assert_eq!(mood(&status, false), Mood::NotReady);
        status.cutout = Some(Cutout::Commanded);
        assert_eq!(mood(&status, true), Mood::Ready, "a person stopped it");
        status.cutout = Some(Cutout::NoLiftoff);
        assert_eq!(mood(&status, true), Mood::Cut);
        status.telemetry.battery = Some(3.6);
        assert_eq!(mood(&status, false), Mood::BatteryLow);
        // The battery dips in flight, so there it does not count.
        status.phase = FlightPhase::Flying;
        assert_eq!(mood(&status, false), Mood::Flying);
        status.spot = Some(Spot {
            x: 0.4,
            y: -0.2,
            yaw: 0.0,
        });
        assert_eq!(mood(&status, false), Mood::Drifting);
    }

    #[test]
    fn flight_options_and_lights_are_remembered_between_runs() {
        let folder = std::env::temp_dir().join(format!("litewing-options-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let runtime = LiteWingRuntime::default();
        runtime.use_data_folder(&folder);
        let options = FlightOptions {
            takeoff_height: 0.4,
            ..FlightOptions::default()
        };
        let leds = LedOptions {
            blink: true,
            ..LedOptions::default()
        };
        runtime.set_options(options).unwrap();
        runtime.set_leds(leds).unwrap();
        runtime.set_fence(0.4).unwrap();
        runtime.keep_hover_thrust(Some(33000.0)).unwrap();
        let next = LiteWingRuntime::default();
        next.use_data_folder(&folder);
        let state = next.state();
        assert_eq!((state.options, state.leds), (options, leds));
        assert_eq!((state.fence, state.hover_thrust), (0.4, Some(33000.0)));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
