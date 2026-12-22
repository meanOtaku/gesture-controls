//! Talks to the LiteWing over UDP, or USB through a flipzero: one setpoint per period from a single thread, link echoes to show the drone is
//! listening, and telemetry read through the log service.
//!
//! The drone answers whoever last sent it a valid packet, and sends nothing until it has heard one, so the echoes also
//! open the conversation. All sending happens on one thread, so a slow caller cannot delay setpoints, and a caller
//! that disappears is caught by [`Flight`]'s failsafe rather than leaving the last command in place. The firmware has
//! a watchdog of its own too: with no setpoint for a while it levels out, and later it stops the motors.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::crtp::{self, Packet, Port};
use super::flight::{
    Cutout, Flight, FlightConfig, FlightError, FlightPhase, Goal, Motion, RouteProgress, Setpoint,
    Spot, Step,
};
use super::ground::{GroundAction, GroundCheck, GroundStatus};
use super::leds::Leds;
use super::log::{Telemetry, TelemetryPhase, TelemetryReader};
use super::param::{
    FLOW_IGNORED, HOME_RESET, ParamPhase, ParamReader, ParamWrite, RANGE_IGNORED, WriteError,
};
use super::reckoning::Reckoned;
use super::recorder::FlightRecorder;
use super::usb::{self, Flipzero, FlipzeroStatus};
use crate::link::{same_network, unbound_socket};

const MAX_DATAGRAM: usize = 256;
const SHORTEST_READ_TIMEOUT: Duration = Duration::from_millis(1);
/// The console lines kept for the status.
const CONSOLE_LINES: usize = 40;
/// The events kept for the status.
const EVENTS: usize = 200;
/// The LEDs are set again this often, in case a packet was lost or the drone restarted.
const LEDS_EVERY: Duration = Duration::from_secs(2);
/// After the link has been gone this long, telemetry is set up again from the start when it returns, as the drone may
/// have restarted.
const RESTART_TELEMETRY_AFTER: Duration = Duration::from_secs(2);
/// Readings stopping this long while the drone still answers means it restarted too quickly to look lost.
const TELEMETRY_QUIET_AFTER: Duration = Duration::from_secs(1);
/// Closing in the air lands first, but gives up and stops the motors after this long.
const CLOSE_LANDING_LIMIT: Duration = Duration::from_secs(10);

/// Where the drone is. The defaults are ESP-Drone's: its access point and its CRTP port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiteWingEndpoint {
    pub host: IpAddr,
    pub port: u16,
}

impl Default for LiteWingEndpoint {
    fn default() -> Self {
        Self {
            host: IpAddr::V4(Ipv4Addr::new(192, 168, 43, 42)),
            port: 2390,
        }
    }
}

impl LiteWingEndpoint {
    /// True when this machine sits on the drone's network. Asks the system for a route, so nothing is sent.
    pub fn is_reachable(&self) -> bool {
        let Ok(socket) = unbound_socket(self.host) else {
            return false;
        };
        socket.connect((self.host, self.port)).is_ok()
            && socket
                .local_addr()
                .is_ok_and(|local| same_network(local.ip(), self.host))
    }

    fn address(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiteWingConfig {
    /// How often a setpoint is sent. Crazyflie firmware wants at least ten a second.
    pub period: Duration,
    /// Adds and checks ESP-Drone's trailing sum byte. Stock ESP-Drone firmware drops packets without it.
    pub checksum: bool,
    /// Nothing heard from the drone for this long counts as the link being lost, which lands a flying drone.
    pub link_lost_after: Duration,
    /// How often a link echo is sent.
    pub echo_every: Duration,
    /// Reads telemetry through the log service.
    pub telemetry: bool,
    pub flight: FlightConfig,
}

impl Default for LiteWingConfig {
    fn default() -> Self {
        Self {
            period: Duration::from_millis(20),
            checksum: true,
            link_lost_after: Duration::from_millis(500),
            echo_every: Duration::from_millis(200),
            telemetry: true,
            flight: FlightConfig::default(),
        }
    }
}

#[derive(Debug, Error)]
pub enum LiteWingError {
    #[error("could not open the link: {0}")]
    Socket(#[from] std::io::Error),
    #[error("the drone is not answering")]
    NotConnected,
    #[error("the link is closed")]
    Closed,
    #[error(transparent)]
    Flight(#[from] FlightError),
    #[error(transparent)]
    Setting(#[from] WriteError),
}

/// Something that happened in this session: a flight phase, a setting written, or a line from the drone's console.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Counts up from 1, so a reader can tell which are new.
    pub number: u64,
    /// Since the link was opened.
    pub at: Duration,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiteWingStatus {
    /// The drone has answered within `link_lost_after`.
    pub connected: bool,
    pub phase: FlightPhase,
    pub failsafe_tripped: bool,
    /// Why the motors were last cut since arming, if something cut them.
    pub cutout: Option<Cutout>,
    /// The height being asked for, in metres.
    pub target_height: f32,
    /// The spot being held in the air, by the drone's own position estimate.
    pub spot: Option<Spot>,
    /// Where steps have asked that spot to glide to, until it is there.
    pub goal: Option<Goal>,
    /// Where the current or last flight took off from.
    pub home: Option<Spot>,
    /// How far from there steps may go, in metres.
    pub room: f32,
    /// It got this far from where it took off, in metres, past the room limit and its margin, so it landed.
    pub strayed: Option<f32>,
    /// It drifted this far from its spot, in metres, so it stopped holding it and landed.
    pub drifted: Option<f32>,
    /// How far from its spot it may get before it lands, in metres.
    pub fence: f32,
    /// The set flight time ran out, so it landed.
    pub time_up: bool,
    /// The floor was too dark for the optical flow, so it landed.
    pub too_dark: bool,
    pub route: Option<RouteProgress>,
    /// The last route was given up because a side took too long.
    pub route_abandoned: bool,
    /// The motors are kept stopped, whatever is flown.
    pub dry_run: bool,
    /// What was last asked of the drone, or would have been without the dry run.
    pub wanted: Setpoint,
    /// How it flies, as limited to what is safe.
    pub config: FlightConfig,
    /// The position this computer works out from the raw flow.
    pub reckoned: Option<Reckoned>,
    pub laptop_fallback: bool,
    /// What the LEDs were last asked to show.
    pub leds: Option<Leds>,
    pub telemetry: Telemetry,
    /// `None` until the drone first answers.
    pub telemetry_phase: Option<TelemetryPhase>,
    /// Tuning settings read from the drone, by name, with any written since. Read once telemetry is streaming.
    pub params: Vec<(&'static str, f64)>,
    /// `None` until telemetry is streaming.
    pub params_phase: Option<ParamPhase>,
    /// Setting changes waiting for the drone to confirm them.
    pub param_writes_pending: usize,
    /// How the last setting change ended.
    pub last_param_write: Option<ParamWrite>,
    /// The last link echo's round trip.
    pub round_trip: Option<Duration>,
    pub packets_sent: u64,
    pub packets_received: u64,
    /// Datagrams refused for a bad checksum. Many of these suggest firmware that does not use one.
    pub bad_checksums: u64,
    /// Datagrams from somewhere other than the drone.
    pub strangers: u64,
    pub send_errors: u64,
    /// What flipzero last said about itself, when the link goes through one.
    pub flipzero: Option<FlipzeroStatus>,
    /// What the sensors read on the ground when it was last calibrated.
    pub ground: GroundStatus,
    /// What the drone printed on its console, newest last.
    pub console: Vec<String>,
    /// What happened, oldest first, with the console lines among them.
    pub events: Vec<Event>,
    /// A flight recording is being written.
    pub recording: bool,
    pub closed: bool,
}

struct State {
    flight: Flight,
    ground: GroundCheck,
    heard_at: Option<Instant>,
    reader: Option<TelemetryReader>,
    params: Option<ParamReader>,
    round_trip: Option<Duration>,
    packets_sent: u64,
    packets_received: u64,
    bad_checksums: u64,
    strangers: u64,
    send_errors: u64,
    flipzero: Option<FlipzeroStatus>,
    console: VecDeque<String>,
    console_partial: String,
    opened: Instant,
    events: VecDeque<Event>,
    event_count: u64,
    leds: Option<Leds>,
    /// LED commands still to go out, one a period, so they never crowd out a setpoint.
    led_packets: VecDeque<Packet>,
    leds_sent_at: Option<Instant>,
    recorder: Option<FlightRecorder>,
    /// The last setting change noted, so each is noted once.
    noted_write: Option<ParamWrite>,
    /// The flight phase last noted.
    noted_phase: Option<FlightPhase>,
    closed: bool,
}

impl State {
    fn connected(&self, now: Instant, config: &LiteWingConfig) -> bool {
        self.heard_at
            .is_some_and(|heard| now.saturating_duration_since(heard) < config.link_lost_after)
    }

    fn add_event(&mut self, text: String) {
        if self.events.len() == EVENTS {
            self.events.pop_front();
        }
        self.event_count += 1;
        self.events.push_back(Event {
            number: self.event_count,
            at: self.opened.elapsed(),
            text,
        });
    }

    fn check_ground(&mut self, telemetry: Telemetry, now: Instant) {
        let was_busy = self.ground.is_busy();
        match self.ground.observe(&telemetry, now) {
            Some(GroundAction::ResetEstimate) => {
                let asked = self
                    .params
                    .as_mut()
                    .is_some_and(|params| params.write(HOME_RESET, 1.0).is_ok());
                if !asked {
                    self.ground.could_not_reset();
                }
            }
            Some(GroundAction::Done(true)) => {
                let _ = self.flight.match_reckoning(now);
            }
            Some(GroundAction::Done(false)) | None => {}
        }
        if was_busy && !self.ground.is_busy() {
            let status = self.ground.status();
            let note = match (status.failed, status.first) {
                (Some(why), _) => format!("calibration failed: {why}"),
                (None, Some(first)) => format!(
                    "calibrated: nose {:.1}°, left side {:.1}° up, home {}",
                    first.tilt.nose_up,
                    first.tilt.left_up,
                    if status.home_set == Some(true) {
                        "set"
                    } else {
                        "not set"
                    }
                ),
                (None, None) => return,
            };
            self.add_event(note);
        }
    }

    /// Whether a sensor was switched off in the drone.
    fn ignores(&self, switch: &str) -> bool {
        self.params.as_ref().is_some_and(|params| {
            params
                .values()
                .iter()
                .any(|(name, value)| *name == switch && *value != 0.0)
        })
    }

    fn next_led_packet(&mut self, now: Instant) -> Option<Packet> {
        let leds = self.leds?;
        let due = self
            .leds_sent_at
            .is_none_or(|sent| now.saturating_duration_since(sent) >= LEDS_EVERY);
        if self.led_packets.is_empty() && due {
            self.led_packets.extend(leds.packets());
            self.leds_sent_at = Some(now);
        }
        self.led_packets.pop_front()
    }

    fn on_console(&mut self, text: &[u8]) {
        for character in String::from_utf8_lossy(text).chars() {
            if character == '\n' {
                let line = std::mem::take(&mut self.console_partial);
                if self.console.len() == CONSOLE_LINES {
                    self.console.pop_front();
                }
                if !line.trim().is_empty() {
                    self.add_event(format!("drone: {line}"));
                }
                self.console.push_back(line);
            } else if character != '\r' && character != '\0' {
                self.console_partial.push(character);
            }
        }
    }
}

struct Shared {
    config: LiteWingConfig,
    state: Mutex<State>,
    closing: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A session with the drone. Dropping it lands the drone, as [`close`](Self::close) does.
pub struct LiteWing {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl LiteWing {
    /// Opens the socket and starts talking. Returns at once: watch [`status`](Self::status) for the drone answering.
    pub fn open(endpoint: LiteWingEndpoint, config: LiteWingConfig) -> Result<Self, LiteWingError> {
        let socket = unbound_socket(endpoint.host)?;
        socket.set_read_timeout(Some(SHORTEST_READ_TIMEOUT))?;
        Self::start(Wire::Udp { socket, endpoint }, config)
    }

    /// As [`open`](Self::open), but through a flipzero plugged into this computer. `checksum` does not matter here:
    /// flipzero sees to it.
    pub fn open_usb(flipzero: Flipzero, config: LiteWingConfig) -> Result<Self, LiteWingError> {
        Self::start(Wire::Usb(flipzero), config)
    }

    fn start(wire: Wire, config: LiteWingConfig) -> Result<Self, LiteWingError> {
        let now = Instant::now();
        let shared = Arc::new(Shared {
            config,
            state: Mutex::new(State {
                flight: Flight::new(config.flight, now),
                ground: GroundCheck::new(now),
                heard_at: None,
                reader: None,
                params: None,
                round_trip: None,
                packets_sent: 0,
                packets_received: 0,
                bad_checksums: 0,
                strangers: 0,
                send_errors: 0,
                flipzero: None,
                console: VecDeque::new(),
                console_partial: String::new(),
                opened: now,
                events: VecDeque::new(),
                event_count: 0,
                leds: None,
                led_packets: VecDeque::new(),
                leds_sent_at: None,
                recorder: None,
                noted_write: None,
                noted_phase: None,
                closed: false,
            }),
            closing: AtomicBool::new(false),
        });
        let worker = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("litewing-link".into())
                .spawn(move || Worker::new(wire, shared).run())?
        };
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> LiteWingStatus {
        let now = Instant::now();
        let state = self.shared.state();
        LiteWingStatus {
            connected: state.connected(now, &self.shared.config),
            phase: state.flight.phase(),
            failsafe_tripped: state.flight.failsafe_tripped(),
            cutout: state.flight.cutout(),
            target_height: state.flight.target_height(),
            spot: state.flight.spot(),
            goal: state.flight.goal(),
            home: state.flight.home(),
            room: state.flight.room_limit(),
            strayed: state.flight.strayed(),
            drifted: state.flight.drifted(),
            fence: state.flight.fence(),
            time_up: state.flight.time_up(),
            too_dark: state.flight.too_dark(),
            route: state.flight.route(),
            route_abandoned: state.flight.route_abandoned(),
            dry_run: state.flight.is_dry_run(),
            wanted: state.flight.wanted(),
            config: *state.flight.config(),
            reckoned: state.flight.reckoned(),
            laptop_fallback: state.flight.laptop_fallback(),
            leds: state.leds,
            telemetry: state
                .reader
                .as_ref()
                .map(|reader| *reader.telemetry())
                .unwrap_or_default(),
            telemetry_phase: state.reader.as_ref().map(TelemetryReader::phase),
            params: state
                .params
                .as_ref()
                .map(|params| params.values().to_vec())
                .unwrap_or_default(),
            params_phase: state.params.as_ref().map(ParamReader::phase),
            param_writes_pending: state.params.as_ref().map_or(0, ParamReader::writes_pending),
            last_param_write: state.params.as_ref().and_then(ParamReader::last_write),
            round_trip: state.round_trip,
            packets_sent: state.packets_sent,
            packets_received: state.packets_received,
            bad_checksums: state.bad_checksums,
            strangers: state.strangers,
            send_errors: state.send_errors,
            flipzero: state.flipzero,
            ground: state.ground.status(),
            console: state.console.iter().cloned().collect(),
            events: state.events.iter().cloned().collect(),
            recording: state.recorder.is_some(),
            closed: state.closed,
        }
    }

    fn open_state(&self) -> Result<MutexGuard<'_, State>, LiteWingError> {
        let state = self.shared.state();
        if state.closed || self.shared.closing.load(Ordering::SeqCst) {
            return Err(LiteWingError::Closed);
        }
        Ok(state)
    }

    /// Allows takeoff, once the drone is answering.
    pub fn arm(&self) -> Result<(), LiteWingError> {
        let now = Instant::now();
        let mut state = self.open_state()?;
        if !state.connected(now, &self.shared.config) {
            return Err(LiteWingError::NotConnected);
        }
        if state.ground.is_busy() {
            return Err(FlightError::Calibrating.into());
        }
        state.flight.arm(now);
        Ok(())
    }

    pub fn disarm(&self) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.disarm()?)
    }

    pub fn take_off(&self) -> Result<(), LiteWingError> {
        let now = Instant::now();
        let mut state = self.open_state()?;
        if !state.connected(now, &self.shared.config) {
            return Err(LiteWingError::NotConnected);
        }
        // A dry run never leaves the ground, so it may try anything.
        if state.ignores(RANGE_IGNORED) && !state.flight.is_dry_run() {
            return Err(FlightError::NoHeight.into());
        }
        if state
            .params
            .as_ref()
            .is_some_and(|p| p.writes_pending() > 0)
        {
            return Err(WriteError::NotReady.into());
        }
        let flow_used = !state.ignores(FLOW_IGNORED);
        if flow_used
            && !state.flight.is_dry_run()
            && let Some(reason) = state
                .reader
                .as_ref()
                .and_then(|r| r.telemetry().launch_origin_problem(now))
        {
            return Err(FlightError::InvalidOrigin(reason).into());
        }
        state.flight.set_flow_used(flow_used);
        Ok(state.flight.take_off(now)?)
    }

    pub fn land(&self) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.land(Instant::now())?)
    }

    /// Cuts the motors at once. Works even while closing.
    pub fn stop(&self) {
        self.shared.state().flight.stop();
    }

    /// Sets how far from its spot the drone may get before it lands, in metres. See [`Flight::set_fence`].
    pub fn set_fence(&self, metres: f32) {
        self.shared.state().flight.set_fence(metres);
    }

    /// Changes how it flies. See [`Flight::configure`].
    pub fn configure(&self, config: FlightConfig) -> Result<(), LiteWingError> {
        Ok(self.shared.state().flight.configure(config)?)
    }

    /// Goes through the motions with the motors stopped. See [`Flight::set_dry_run`].
    pub fn set_dry_run(&self, dry_run: bool) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.set_dry_run(dry_run)?)
    }

    /// Flies steps one after the other. See [`Flight::fly_route`].
    pub fn fly_route(&self, steps: &[Step]) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.fly_route(steps, Instant::now())?)
    }

    /// Starts this computer's position again from the drone's. See [`Flight::match_reckoning`].
    pub fn match_reckoning(&self) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.match_reckoning(Instant::now())?)
    }

    /// Measures what the sensors read at rest for three seconds, then makes this spot home: 0, 0. With `turned_round` it
    /// is compared with the last measurement, to tell a sloping floor from a sensor at an angle. Refused unless the
    /// motors are off.
    pub fn calibrate(&self, turned_round: bool) -> Result<(), LiteWingError> {
        let now = Instant::now();
        let mut state = self.open_state()?;
        if !state.connected(now, &self.shared.config) {
            return Err(LiteWingError::NotConnected);
        }
        if state.flight.is_armed() {
            return Err(FlightError::AlreadyFlying.into());
        }
        // Setting home is a setting, and those can only be written once they have been read.
        if !state
            .params
            .as_ref()
            .is_some_and(|params| params.phase() == ParamPhase::Done)
        {
            return Err(WriteError::NotReady.into());
        }
        state.ground.start(turned_round, now);
        Ok(())
    }

    /// Sets the LEDs, and keeps them so. `None` leaves them as they are.
    pub fn set_leds(&self, leds: Option<Leds>) {
        let mut state = self.shared.state();
        if state.leds != leds {
            state.leds = leds;
            state.led_packets.clear();
            state.leds_sent_at = None;
        }
    }

    /// Sets the speeds and climb to fly at. Counts as checking in.
    pub fn command(&self, motion: Motion) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.command(motion, Instant::now())?)
    }

    /// Moves the held spot a little. See [`Flight::step`].
    pub fn step(&self, step: Step) -> Result<(), LiteWingError> {
        Ok(self.open_state()?.flight.step(step)?)
    }

    /// Drops any steps still to be made. See [`Flight::stay`].
    pub fn stay(&self) {
        self.shared.state().flight.stay();
    }

    /// Changes one of the drone's tuning settings, live. See [`SETTINGS`](super::SETTINGS) for which and within what
    /// range. It goes out after any earlier change; watch `last_param_write` for the drone confirming it.
    pub fn set_param(&self, name: &str, value: f64) -> Result<(), LiteWingError> {
        let mut state = self.open_state()?;
        if state.flight.is_airborne()
            && (name.starts_with("flowCal.")
                || matches!(name, FLOW_IGNORED | RANGE_IGNORED | HOME_RESET))
        {
            return Err(FlightError::AlreadyFlying.into());
        }
        let params = state.params.as_mut().ok_or(WriteError::NotReady)?;
        Ok(params.write(name, value)?)
    }

    /// Puts the drone's settings back to what they were when this session first read them. Returns how many changed.
    /// Refused in the air, as several change at once.
    pub fn put_settings_back(&self) -> Result<usize, LiteWingError> {
        let mut state = self.open_state()?;
        if state.flight.is_airborne() {
            return Err(FlightError::AlreadyFlying.into());
        }
        let params = state.params.as_mut().ok_or(WriteError::NotReady)?;
        Ok(params.put_back()?)
    }

    /// Starts recording every telemetry update to a CSV file at `path`, replacing any recording already going.
    pub fn record_flight(&self, path: &std::path::Path) -> std::io::Result<()> {
        let recorder = FlightRecorder::create(path)?;
        let mut state = self.shared.state();
        let settings: Vec<String> = state
            .params
            .as_ref()
            .map(|params| {
                params
                    .values()
                    .iter()
                    .map(|(name, value)| format!("{name} = {value}"))
                    .collect()
            })
            .unwrap_or_default();
        if !settings.is_empty() {
            recorder.note(&format!("settings: {}", settings.join(", ")));
        }
        if state.flight.config().hover_test {
            recorder.note(&format!(
                "hover stability test, steering locked, {:?}",
                state.flight.config().hold
            ));
        }
        recorder.note(&phase_note(&state.flight, None));
        state.recorder = Some(recorder);
        Ok(())
    }

    /// Ends the recording, if one is going. The file is finished in the background.
    pub fn stop_recording(&self) {
        self.shared.state().recorder = None;
    }

    /// Says the caller is still there, so the failsafe does not land.
    pub fn check_in(&self) {
        self.shared.state().flight.check_in(Instant::now());
    }

    /// Lands if flying, then stops talking.
    pub fn close(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for LiteWing {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// How packets reach the drone.
enum Wire {
    Udp {
        socket: UdpSocket,
        endpoint: LiteWingEndpoint,
    },
    Usb(Flipzero),
}

struct Worker {
    wire: Wire,
    /// The USB cable or board went away. The port cannot come back, so the session ends.
    unplugged: bool,
    shared: Arc<Shared>,
    echo_sequence: u32,
    echo_sent: Option<(u32, Instant)>,
    last_echo: Option<Instant>,
    closing_since: Option<Instant>,
}

impl Worker {
    fn new(wire: Wire, shared: Arc<Shared>) -> Self {
        Self {
            wire,
            unplugged: false,
            shared,
            echo_sequence: 0,
            echo_sent: None,
            last_echo: None,
            closing_since: None,
        }
    }

    fn run(mut self) {
        let period = self.shared.config.period;
        let mut next_send = Instant::now();
        loop {
            self.receive_until(next_send);
            if self.unplugged {
                self.give_up();
                break;
            }
            let now = Instant::now();
            if self.period(now) {
                break;
            }
            next_send += period;
            if next_send < now {
                next_send = now + period;
            }
        }
        self.shared.state().closed = true;
    }

    /// Nothing can be sent any more. The drone's own watchdog levels it and then stops its motors.
    fn give_up(&self) {
        let mut state = self.shared.state();
        if let Some(recorder) = &mut state.recorder {
            recorder
                .note("flipzero was unplugged: the drone stops its own motors within about 2 s");
        }
        state.flight.stop();
        state.heard_at = None;
    }

    /// One period's sending. Returns true when the session is over.
    fn period(&mut self, now: Instant) -> bool {
        let config = self.shared.config;
        let mut outgoing = Vec::new();
        let finished = {
            let mut state = self.shared.state();
            let connected = state.connected(now, &config);
            if self.shared.closing.load(Ordering::SeqCst) {
                let since = *self.closing_since.get_or_insert(now);
                if state.flight.is_airborne() {
                    if now.duration_since(since) > CLOSE_LANDING_LIMIT {
                        state.flight.stop();
                    } else {
                        let _ = state.flight.land(now);
                    }
                } else if state.flight.is_armed() {
                    state.flight.stop();
                }
                // The caller is gone on purpose: keep landing rather than let the failsafe count it as lost.
                state.flight.check_in(now);
            }
            if !connected && state.flight.is_airborne() {
                state.flight.emergency_land();
            }
            // Old readings must not pass for new ones, so they go too. Never in the air, where the flight lands by itself.
            if connected
                && !state.flight.is_airborne()
                && state
                    .reader
                    .as_ref()
                    .is_some_and(|reader| reader.has_gone_quiet(now, TELEMETRY_QUIET_AFTER))
            {
                state.reader = Some(TelemetryReader::new());
                state.params = None;
                state.add_event(
                    "the readings stopped, so the drone probably restarted: asking for them again"
                        .into(),
                );
            }
            let telemetry = state.reader.as_ref().map(|reader| {
                let mut t = *reader.telemetry();
                if let Some(params) = &state.params {
                    let read = |key| {
                        params
                            .values()
                            .iter()
                            .find(|(k, _)| *k == key)
                            .map(|(_, v)| *v as f32)
                    };
                    if let (Some(x), Some(y), Some(g)) = (
                        read("flowCal.scaleX"),
                        read("flowCal.scaleY"),
                        read("flowCal.gyroFactor"),
                    ) {
                        t.flow_calibration = Some([x, y, g]);
                    }
                }
                t
            });
            state.flight.observe(telemetry.unwrap_or_default());
            state.check_ground(telemetry.unwrap_or_default(), now);
            let was_fallback = state.flight.laptop_fallback();
            let setpoint = state.flight.tick(now);
            if !was_fallback && state.flight.laptop_fallback() {
                let note =
                    "Desktop tracking interrupted. Position hold stays onboard until landing.";
                state.add_event(note.into());
                if let Some(recorder) = &state.recorder {
                    recorder.note(note);
                }
            }
            match setpoint {
                Setpoint::None => {}
                Setpoint::Hover(hover) => outgoing.push(crtp::hover_setpoint(hover)),
                Setpoint::Level(lean) => outgoing.push(crtp::lean_setpoint(lean)),
                Setpoint::Position(position) => outgoing.push(crtp::position_setpoint(position)),
                Setpoint::Stop => outgoing.push(crtp::stop_setpoint()),
            }
            if let Some(reader) = &mut state.reader {
                outgoing.extend(reader.poll(now));
                // Settings are read after telemetry is going, so they never hold it up.
                if reader.phase() == TelemetryPhase::Streaming && state.params.is_none() {
                    state.params = Some(ParamReader::new());
                }
            }
            if let Some(params) = &mut state.params {
                outgoing.extend(params.poll(now));
            }
            if connected {
                outgoing.extend(state.next_led_packet(now));
            }
            let phase = state.flight.phase();
            let target = state.flight.target_height();
            let spot = state.flight.spot();
            let round_trip = state.round_trip;
            let last_write = state.params.as_ref().and_then(ParamReader::last_write);
            let new_write = last_write.filter(|write| Some(*write) != state.noted_write);
            let reckoned = state.flight.reckoned();
            let mut notes = Vec::new();
            if state.noted_phase != Some(phase) {
                notes.push(phase_note(&state.flight, state.noted_phase));
                state.noted_phase = Some(phase);
            }
            if let Some(write) = new_write {
                notes.push(format!(
                    "set {} = {} ({:?})",
                    write.name, write.value, write.outcome
                ));
                state.noted_write = new_write;
            }
            let applied = state.flight.applied;
            if let Some(recorder) = &mut state.recorder {
                recorder.controls(applied, setpoint);
                for note in &notes {
                    recorder.note(note);
                }
                recorder.record(
                    phase,
                    target,
                    spot,
                    reckoned,
                    &telemetry.unwrap_or_default(),
                    round_trip,
                );
            }
            for note in notes {
                state.add_event(note);
            }
            self.closing_since.is_some() && setpoint == Setpoint::None && !state.flight.is_armed()
        };
        let echo_due = self
            .last_echo
            .is_none_or(|last| now.duration_since(last) >= config.echo_every);
        if echo_due && !finished {
            self.echo_sequence = self.echo_sequence.wrapping_add(1);
            self.echo_sent = Some((self.echo_sequence, now));
            self.last_echo = Some(now);
            outgoing.push(crtp::echo(self.echo_sequence));
        }
        for packet in &outgoing {
            self.send(packet);
        }
        if let Wire::Usb(flipzero) = &mut self.wire {
            if let Err(error) = flipzero.keep_awake(now) {
                self.unplugged |= !usb::is_quiet(&error);
            }
            self.shared.state().flipzero = flipzero.status();
        }
        finished
    }

    fn send(&mut self, packet: &Packet) {
        let sent = match &mut self.wire {
            Wire::Udp { socket, endpoint } => socket
                .send_to(
                    &packet.encode(self.shared.config.checksum),
                    endpoint.address(),
                )
                .map(|_| ()),
            Wire::Usb(flipzero) => {
                let sent = flipzero.send(packet);
                if let Err(error) = &sent {
                    self.unplugged |= !usb::is_quiet(error);
                }
                sent
            }
        };
        let mut state = self.shared.state();
        match sent {
            Ok(()) => state.packets_sent += 1,
            Err(_) => state.send_errors += 1,
        }
    }

    fn receive_until(&mut self, deadline: Instant) {
        let mut buffer = [0u8; MAX_DATAGRAM];
        loop {
            let now = Instant::now();
            if now >= deadline || self.unplugged {
                return;
            }
            let wait = (deadline - now).max(SHORTEST_READ_TIMEOUT);
            let packets = match &mut self.wire {
                Wire::Udp { socket, endpoint } => {
                    if socket.set_read_timeout(Some(wait)).is_err() {
                        return;
                    }
                    let Ok((length, source)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    if source.ip() != endpoint.host {
                        self.shared.state().strangers += 1;
                        continue;
                    }
                    vec![Packet::decode(
                        &buffer[..length],
                        self.shared.config.checksum,
                    )]
                }
                Wire::Usb(flipzero) => match flipzero.receive(wait) {
                    Ok(packets) => packets,
                    Err(_) => {
                        self.unplugged = true;
                        return;
                    }
                },
            };
            for packet in packets {
                if let Some(reply) = self.on_packet(packet, Instant::now()) {
                    self.send(&reply);
                }
            }
        }
    }

    /// Takes one packet from the drone, and returns the next telemetry request if this answer lets one go out at once.
    fn on_packet(
        &mut self,
        packet: Result<Packet, crtp::DecodeError>,
        now: Instant,
    ) -> Option<Packet> {
        let config = self.shared.config;
        let mut state = self.shared.state();
        let packet = match packet {
            Ok(packet) => packet,
            Err(crtp::DecodeError::Checksum) => {
                state.bad_checksums += 1;
                return None;
            }
            Err(crtp::DecodeError::Empty) => return None,
        };
        let gone_long = state
            .heard_at
            .is_none_or(|heard| now.saturating_duration_since(heard) >= RESTART_TELEMETRY_AFTER);
        if gone_long && config.telemetry {
            state.reader = Some(TelemetryReader::new());
            state.params = None;
        }
        state.heard_at = Some(now);
        state.packets_received += 1;
        if let Some(sequence) = crtp::echo_sequence(&packet)
            && let Some((sent, at)) = self.echo_sent
            && sent == sequence
        {
            state.round_trip = Some(now.duration_since(at));
        }
        match packet.known_port() {
            Some(Port::Console) => state.on_console(&packet.data),
            Some(Port::Param) => {
                if let Some(params) = &mut state.params {
                    params.on_packet(&packet);
                    return params.poll(now);
                }
            }
            Some(Port::Log) => {
                if let Some(reader) = &mut state.reader {
                    reader.on_packet(&packet, now);
                    return reader.poll(now);
                }
            }
            _ => {}
        }
        None
    }
}

/// A line for the recording saying what the flight phase became and why, so a cut in the air can be told apart from
/// the Stop button.
fn phase_note(flight: &Flight, from: Option<FlightPhase>) -> String {
    let phase = flight.phase();
    let mut note = match from {
        Some(from) => format!("phase {from:?} -> {phase:?}"),
        None => format!("phase {phase:?}"),
    };
    if flight.is_dry_run() && flight.is_airborne() {
        note += " (dry run)";
    }
    match phase {
        FlightPhase::TakingOff => {
            if let Some(spot) = flight.spot() {
                note += &format!(
                    ": holding x {:.3}, y {:.3}, yaw {:.1}",
                    spot.x, spot.y, spot.yaw
                );
            } else {
                note += ": no spot to hold";
            }
        }
        FlightPhase::Landing => {
            if let Some(distance) = flight.drifted() {
                note += &format!(
                    ": {distance:.2} m from the spot, past the {:.2} m fence",
                    flight.fence()
                );
            } else if let Some(distance) = flight.strayed() {
                note += &format!(": {distance:.2} m from where it took off, past the room limit");
            } else if flight.too_dark() {
                note += ": too dark for the optical flow, coming down level";
            } else if flight.failsafe_tripped() {
                note += ": failsafe (caller or telemetry went quiet)";
            } else if flight.time_up() {
                note += ": the set flight time is up";
            } else {
                note += ": asked to land";
            }
        }
        FlightPhase::Disarmed if from.is_some_and(|from| from != FlightPhase::Ready) => {
            note += &match flight.cutout() {
                Some(Cutout::Commanded) => {
                    ": stopped (Stop or Esc, or Land before lifting off)".to_string()
                }
                Some(cutout) => format!(": motors cut, {cutout:?}"),
                None => ": landed".to_string(),
            };
            if flight.failsafe_tripped() {
                note += " (failsafe)";
            }
        }
        _ => {}
    }
    note
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn phase_notes_say_why() {
        let now = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), now);
        flight.arm(now);
        assert_eq!(
            phase_note(&flight, Some(FlightPhase::Disarmed)),
            "phase Disarmed -> Ready"
        );
        flight.take_off(now).unwrap();
        assert_eq!(
            phase_note(&flight, Some(FlightPhase::Ready)),
            "phase Ready -> TakingOff: no spot to hold"
        );
        flight.stop();
        assert_eq!(
            phase_note(&flight, Some(FlightPhase::TakingOff)),
            "phase TakingOff -> Disarmed: stopped (Stop or Esc, or Land before lifting off)"
        );
    }
}
