//! Decides which setpoint the LiteWing gets, whatever its callers ask for.
//!
//! The drone holds its own height and position with its optical-flow and distance sensors, so this only asks for a
//! height and gentle speeds. It holds to the same rules as the WIFI UAV pilot: nothing flies until armed, speeds are
//! limited, a command that goes stale stops the drone in place, and a caller that goes quiet is treated as lost and the
//! drone lands.
//!
//! It also watches the drone's telemetry, because the first real flight showed what goes wrong without that: a
//! takeoff that ramped the height up slowly left the drone sitting on the ground with its controllers winding up, until
//! it jumped, read a nonsense distance and flipped. So takeoff asks for the full height at once, as CircuitDigest's own
//! scripts do, and the motors are cut if the drone has not left the ground soon after, if it tilts too far, or if its
//! height readings stop making sense. Time is passed in, so all of it can be tested without waiting.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::crtp::{Hover, Lean, Position};
use super::log::Telemetry;
use super::reckoning::{Reckoned, Reckoning, ReckoningConfig};

/// What keeps the drone in place once it is up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HoldMode {
    /// The drone holds a spot by its own position estimate.
    #[default]
    Spot,
    /// This computer holds the spot from the raw flow, and asks the drone for speeds. See [`Reckoning`].
    Laptop,
    /// The drone holds still by speed alone, so it slowly wanders.
    Speed,
    /// Only the height is held. It drifts freely, and the optical flow is not needed.
    Level,
}

/// What happens when steering stops.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AfterSteering {
    /// Hold where it stopped.
    #[default]
    HoldHere,
    /// Glide back to where it took off.
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlightConfig {
    /// The height takeoff asks for at once, in metres.
    pub takeoff_height: f32,
    /// Lowest and highest heights a climb command may reach, in metres.
    pub min_height: f32,
    pub max_height: f32,
    /// Fastest forward or sideways speed, in metres a second.
    pub speed_limit: f32,
    /// Fastest climb or descent, in metres a second. Landing uses it too.
    pub climb_limit: f32,
    /// Fastest turn, in degrees a second.
    pub yaw_rate_limit: f32,
    /// Landing asks for lower and lower heights until this, then waits for the drone to get there.
    pub touchdown_height: f32,
    /// The motors stop once the distance sensor reads this or less, in metres: the drone is on the ground. Its
    /// height can lag the height asked for by 10 cm or more, so stopping on the height asked for alone dropped it.
    pub touchdown_range: f32,
    /// The motors stop anyway this long after the height asked for reached the ground, in case the sensor never
    /// reads the ground.
    pub touchdown_wait: Duration,
    /// A command older than this is replaced by hovering in place.
    pub stale_after: Duration,
    /// With no command for this long the drone lands, or, on the ground, disarms.
    pub land_after: Duration,
    /// The distance sensor reading this much or more counts as having left the ground, in metres.
    pub liftoff_height: f32,
    /// Takeoff that has not left the ground by then is a failed takeoff, and the motors are cut.
    pub liftoff_timeout: Duration,
    /// Roll or pitch beyond this, in degrees, cuts the motors.
    pub max_tilt: f32,
    /// A distance reading at or beyond this, in metres, is the sensor failing, not a real height. The VL53L1X reports
    /// 65.535 m when it has no reading.
    pub max_valid_range: f32,
    /// A height estimate below this, in metres, means the drone's estimate has gone wrong.
    pub min_height_estimate: f32,
    /// Telemetry older than this is not trusted.
    pub telemetry_stale_after: Duration,
    /// The optical flow sees the floor from this height, in metres, by the distance sensor. Below it, its readings are
    /// noise, and acting on them threw the drone sideways at takeoff, so the drone is only held level and at height.
    pub flow_clear_height: f32,
    /// Coming down, the flow is treated as blind again below this, in metres. Lower than the clear height, so a
    /// reading wavering around one value does not switch back and forth.
    pub flow_blind_height: f32,
    pub hold: HoldMode,
    /// Lift off low, then climb to the takeoff height at the climb limit, rather than going straight there.
    pub gentle_climb: bool,
    pub hover_test: bool,
    /// Fastest descent when landing, in metres a second.
    pub landing_speed: f32,
    /// Lands by itself this long after takeoff. Zero never does.
    pub auto_land: Duration,
    /// Added to every speed asked for, forward and left in metres a second, against a steady drift.
    pub trim_forward: f32,
    pub trim_left: f32,
    /// Lean while only the height is held, forward and left in degrees. Takeoff's first moments count too.
    pub lean_forward: f32,
    pub lean_left: f32,
    /// How far full steering leans while only the height is held, in degrees.
    pub steer_lean: f32,
    pub after_steering: AfterSteering,
    /// A route's corner counts as reached this close to it, in metres, for this long.
    pub arrive_within: f32,
    pub settle: Duration,
    /// A route is given up, holding the spot, when one side takes longer than this.
    pub leg_timeout: Duration,
    pub reckoning: ReckoningConfig,
    /// The fence: further than this from the spot being held, in metres, and the drone lands at once, before it can
    /// reach a wall. It stops holding the spot as it does, in case the position estimate is what went wrong, and
    /// lands by speed instead.
    pub max_drift: f32,
    /// Steps may not move the held spot further than this from where it took off, in metres.
    pub room_limit: f32,
    /// The drone lands if it gets this much further out than [`room_limit`](Self::room_limit), whatever it was asked
    /// to do. The held spot moves with steps, so the fence alone would not keep the drone in the room.
    pub room_margin: f32,
    /// A step glides the held spot there at this speed, in metres a second, rather than jumping.
    pub step_speed: f32,
    /// Lands when the floor has been too dark for the optical flow for [`dark_for`](Self::dark_for). It comes down
    /// level, as steering by readings that bad throws it about.
    pub land_when_dark: bool,
    pub dark_for: Duration,
    /// With a floor this long too dark, the drone flies level and steering leans it directly: the flow claims speeds
    /// that never happened, so holding a spot or a speed by it pushes the drone about and against the steering.
    pub blind_after: Duration,
    /// The flow is believed again once the floor has been light enough for this long.
    pub sees_after: Duration,
}

impl Default for FlightConfig {
    fn default() -> Self {
        Self {
            takeoff_height: 0.3,
            min_height: 0.2,
            max_height: 1.0,
            speed_limit: 0.3,
            climb_limit: 0.25,
            yaw_rate_limit: 45.0,
            touchdown_height: 0.05,
            touchdown_range: 0.06,
            touchdown_wait: Duration::from_secs(3),
            stale_after: Duration::from_millis(200),
            land_after: Duration::from_secs(1),
            liftoff_height: 0.08,
            liftoff_timeout: Duration::from_millis(1500),
            max_tilt: 25.0,
            max_valid_range: 4.0,
            min_height_estimate: -0.1,
            telemetry_stale_after: Duration::from_millis(500),
            flow_clear_height: 0.15,
            flow_blind_height: 0.10,
            hold: HoldMode::Spot,
            gentle_climb: false,
            hover_test: false,
            landing_speed: 0.25,
            auto_land: Duration::ZERO,
            trim_forward: 0.0,
            trim_left: 0.0,
            lean_forward: 0.0,
            lean_left: 0.0,
            steer_lean: 4.0,
            after_steering: AfterSteering::HoldHere,
            arrive_within: 0.1,
            settle: Duration::from_millis(500),
            leg_timeout: Duration::from_secs(60),
            reckoning: ReckoningConfig::default(),
            max_drift: 0.5,
            room_limit: 1.0,
            room_margin: 0.25,
            step_speed: 0.2,
            land_when_dark: true,
            dark_for: Duration::from_millis(500),
            blind_after: Duration::from_millis(200),
            sees_after: Duration::from_secs(1),
        }
    }
}

impl FlightConfig {
    /// With everything a person may set brought within what is safe to fly.
    fn sane(mut self) -> Self {
        let standard = Self::default();
        fn within(value: &mut f32, low: f32, high: f32, otherwise: f32) {
            *value = if value.is_finite() {
                value.clamp(low, high)
            } else {
                otherwise
            };
        }
        within(
            &mut self.takeoff_height,
            self.min_height,
            self.max_height,
            standard.takeoff_height,
        );
        within(&mut self.speed_limit, 0.05, 0.5, standard.speed_limit);
        within(&mut self.climb_limit, 0.05, 0.5, standard.climb_limit);
        within(
            &mut self.yaw_rate_limit,
            5.0,
            120.0,
            standard.yaw_rate_limit,
        );
        within(&mut self.landing_speed, 0.1, 0.4, standard.landing_speed);
        within(&mut self.trim_forward, -0.15, 0.15, 0.0);
        within(&mut self.trim_left, -0.15, 0.15, 0.0);
        within(&mut self.lean_forward, -5.0, 5.0, 0.0);
        within(&mut self.lean_left, -5.0, 5.0, 0.0);
        within(&mut self.steer_lean, 1.0, 8.0, standard.steer_lean);
        within(&mut self.room_limit, 0.3, 3.0, standard.room_limit);
        within(&mut self.step_speed, 0.05, 0.4, standard.step_speed);
        within(&mut self.arrive_within, 0.03, 0.3, standard.arrive_within);
        let (low, high) = Flight::FENCE_RANGE;
        within(&mut self.max_drift, low, high, standard.max_drift);
        let hold = &mut self.reckoning;
        let usual = standard.reckoning;
        within(&mut hold.smoothing, 0.05, 1.0, usual.smoothing);
        within(&mut hold.still_below, 0.0, 0.05, usual.still_below);
        within(&mut hold.pull_back, 0.0, 1.0, usual.pull_back);
        within(&mut hold.farthest, 0.2, 5.0, usual.farthest);
        within(&mut hold.scale, 0.1, 5.0, usual.scale);
        within(&mut hold.flat_scale, 0.1, 20.0, usual.flat_scale);
        within(&mut hold.limit, 0.05, 0.7, usual.limit);
        for (gains, usual) in [
            (&mut hold.position, usual.position),
            (&mut hold.speed, usual.speed),
        ] {
            within(&mut gains.p, 0.0, 3.0, usual.p);
            within(&mut gains.i, 0.0, 1.0, usual.i);
            within(&mut gains.d, 0.0, 1.0, usual.d);
        }
        self
    }

    fn holds_spot(&self) -> bool {
        matches!(self.hold, HoldMode::Spot | HoldMode::Laptop)
    }
}

/// What a caller asks for while flying. Each is limited by [`FlightConfig`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Motion {
    /// Forward, in metres a second.
    pub forward: f32,
    /// Left, in metres a second.
    pub left: f32,
    /// Up, in metres a second. It moves the height being held, within the configured range.
    pub climb: f32,
    /// Counter-clockwise from above, in degrees a second.
    pub yaw_rate: f32,
}

impl Motion {
    pub const STILL: Self = Self {
        forward: 0.0,
        left: 0.0,
        climb: 0.0,
        yaw_rate: 0.0,
    };
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FlightError {
    #[error("the drone is not armed")]
    NotArmed,
    #[error("already flying: land first")]
    AlreadyFlying,
    #[error("the drone is not flying")]
    NotFlying,
    #[error("hover test requires optical flow and a fresh position")]
    TestNeedsSpot,
    #[error("steering is locked for the hover test")]
    TestLocked,
    #[error("landing cannot be steered")]
    Landing,
    #[error("no spot is being held, so there is nothing to move")]
    NoSpot,
    #[error("that is past the limit around where it took off")]
    PastLimit,
    #[error("the distance sensor is switched off, and nothing else can tell the height")]
    NoHeight,
    #[error("it is being calibrated: wait a few seconds")]
    Calibrating,
    #[error("{0}")]
    InvalidOrigin(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightPhase {
    Disarmed,
    /// Armed on the ground: motors off, waiting for takeoff.
    Ready,
    /// The full height is asked for, and the drone has not yet left the ground.
    TakingOff,
    Flying,
    Landing,
}

/// Why the motors were last cut, when something other than a normal landing did it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cutout {
    /// Someone asked for it.
    Commanded,
    /// Takeoff did not leave the ground in time.
    NoLiftoff,
    /// Roll or pitch, whichever was larger, in degrees.
    Tilted(f32),
    /// The distance sensor's reading, in metres.
    BadRange(f32),
    /// The drone's height estimate, in metres.
    BadHeight(f32),
}

/// A spot to hold: where the drone was by its own estimate, in metres and degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub yaw: f32,
}

impl Spot {
    fn of(telemetry: &Telemetry) -> Option<Self> {
        let spot = Self {
            x: telemetry.x?,
            y: telemetry.y?,
            yaw: telemetry.yaw?,
        };
        (spot.x.is_finite() && spot.y.is_finite() && spot.yaw.is_finite()).then_some(spot)
    }

    /// How far a reading is from here, in metres, if it has a position.
    pub fn distance(&self, telemetry: &Telemetry) -> Option<f32> {
        Some((telemetry.x? - self.x).hypot(telemetry.y? - self.y))
    }
}

/// One nudge of the held spot, as the drone will be facing. Each part is limited to [`Step::LARGEST`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Step {
    /// Forward and left, in metres.
    pub forward: f32,
    pub left: f32,
    /// Up, in metres.
    pub up: f32,
    /// Counter-clockwise from above, in degrees.
    pub turn: f32,
}

impl Step {
    pub const LARGEST: Self = Self {
        forward: 1.0,
        left: 1.0,
        up: 0.3,
        turn: 90.0,
    };
}

/// Where steps have asked the held spot to glide to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Goal {
    pub spot: Spot,
    pub height: f32,
}

/// The same heading between -180 and 180 degrees.
fn wrapped(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

fn limited(value: f32, limit: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-limit, limit)
    } else {
        0.0
    }
}

/// What to send this period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Setpoint {
    /// Nothing: the drone is disarmed, so only link traffic goes out.
    None,
    Hover(Hover),
    /// Hold a spot and height.
    Position(Position),
    /// Level and at this height, in metres, with no position or speed control: while the flow cannot see, or is not used.
    Level(Lean),
    /// Motors off at once, and every controller reset. Also what goes out while armed on the ground: with the
    /// positioning module fitted, ESP-Drone reads an all-zero roll, pitch, yaw and thrust packet as "hold position
    /// and descend at 1 m/s", so that packet runs the motors and winds the controllers up before takeoff.
    Stop,
}

#[derive(Debug)]
pub struct Flight {
    config: FlightConfig,
    phase: FlightPhase,
    motion: Motion,
    pub(super) applied: Motion,
    motion_at: Instant,
    /// The caller last checked in then. Commands, takeoff and landing all count.
    heard_at: Instant,
    height: f32,
    last_tick: Instant,
    took_off_at: Instant,
    /// The distance sensor has shown the drone off the ground since takeoff.
    lifted: bool,
    telemetry: Telemetry,
    /// A stop is sent for a few periods after the motors are cut, in case one is lost.
    stops_left: u8,
    failsafe: bool,
    cutout: Option<Cutout>,
    /// The spot being held, while flying with [`FlightConfig::hold_spot`].
    spot: Option<Spot>,
    /// Where the held spot is gliding to, after steps.
    goal: Option<Goal>,
    /// The first spot held since takeoff. Kept after landing, until the next arming.
    home: Option<Spot>,
    /// The drone got this far, in metres, from home, so it landed.
    strayed: Option<f32>,
    /// Steering moved the drone off its spot; a new one is taken once it stops.
    steered: bool,
    /// The drone drifted this far, in metres, from its spot, so it gave up holding it and landed.
    drifted: Option<f32>,
    /// When landing's height asked for reached the ground.
    bottomed_at: Option<Instant>,
    /// The optical flow can see the floor: high enough, by the distance sensor.
    flow_clear: bool,
    /// The drone uses its optical flow. Without it there is no position to hold or to keep within limits.
    flow_used: bool,
    /// Go through the motions with the motors stopped, for trying things out by hand.
    dry_run: bool,
    /// What would be sent if this were not a dry run. The same as what is sent otherwise.
    wanted: Setpoint,
    /// A gentle takeoff is still climbing to this height.
    climbing_to: Option<f32>,
    /// It landed because the set flight time was up.
    time_up: bool,
    route: Option<Route>,
    /// The last route was given up because a side took too long.
    route_abandoned: bool,
    reckoning: Reckoning,
    /// Once desktop tracking loses continuity, keep position control onboard until landing.
    laptop_fallback: bool,
    laptop_wait_since: Option<Instant>,
    /// The floor has been too dark since then.
    dark_since: Option<Instant>,
    /// It was too dark for too long: the flow is not used again this flight.
    too_dark: bool,
    /// The flow is not believed for now.
    blind: bool,
    light_since: Option<Instant>,
}

#[derive(Debug)]
struct Route {
    left: VecDeque<Goal>,
    heading_for: Goal,
    sides: usize,
    leg_started: Instant,
    arrived_at: Option<Instant>,
}

/// How far along a route the drone is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteProgress {
    /// Sides finished.
    pub done: usize,
    pub sides: usize,
}

/// Stop is sent this many times, as UDP can lose one.
const STOP_REPEATS: u8 = 5;

/// A dry run counts as having left the ground after this long, lifted by hand or not.
const DRY_LIFTOFF: Duration = Duration::from_secs(1);

/// Holding the spot from here needs flow readings no older than this.
const FLOW_STALE_AFTER: Duration = Duration::from_millis(200);

impl Flight {
    pub fn new(config: FlightConfig, now: Instant) -> Self {
        Self {
            config: config.sane(),
            phase: FlightPhase::Disarmed,
            motion: Motion::STILL,
            applied: Motion::STILL,
            motion_at: now,
            heard_at: now,
            height: 0.0,
            last_tick: now,
            took_off_at: now,
            lifted: false,
            telemetry: Telemetry::default(),
            stops_left: 0,
            failsafe: false,
            cutout: None,
            spot: None,
            goal: None,
            home: None,
            strayed: None,
            steered: false,
            drifted: None,
            bottomed_at: None,
            flow_clear: false,
            flow_used: true,
            dry_run: false,
            wanted: Setpoint::None,
            climbing_to: None,
            time_up: false,
            route: None,
            route_abandoned: false,
            reckoning: Reckoning::default(),
            laptop_fallback: false,
            laptop_wait_since: None,
            dark_since: None,
            too_dark: false,
            blind: false,
            light_since: None,
        }
    }

    /// Changes how it flies. Refused in the air. Values are brought within safe limits.
    pub fn configure(&mut self, config: FlightConfig) -> Result<(), FlightError> {
        if self.is_airborne() {
            return Err(FlightError::AlreadyFlying);
        }
        self.config = config.sane();
        Ok(())
    }

    pub fn config(&self) -> &FlightConfig {
        &self.config
    }

    /// Goes through the motions with the motors stopped. Refused in the air.
    pub fn set_dry_run(&mut self, dry_run: bool) -> Result<(), FlightError> {
        if self.is_airborne() && dry_run != self.dry_run {
            return Err(FlightError::AlreadyFlying);
        }
        self.dry_run = dry_run;
        Ok(())
    }

    pub fn is_dry_run(&self) -> bool {
        self.dry_run
    }

    /// Whether the drone uses its optical flow. Ignored in the air, where it cannot change.
    pub fn set_flow_used(&mut self, used: bool) {
        if !self.is_airborne() {
            self.flow_used = used;
        }
    }

    /// What was last asked for, or in a dry run would have been.
    pub fn wanted(&self) -> Setpoint {
        self.wanted
    }

    /// It landed because the floor was too dark for the optical flow.
    pub fn too_dark(&self) -> bool {
        self.too_dark
    }

    pub fn time_up(&self) -> bool {
        self.time_up
    }

    pub fn route(&self) -> Option<RouteProgress> {
        self.route.as_ref().map(|route| RouteProgress {
            done: route.sides - route.left.len() - 1,
            sides: route.sides,
        })
    }

    pub fn route_abandoned(&self) -> bool {
        self.route_abandoned
    }

    pub fn laptop_fallback(&self) -> bool {
        self.laptop_fallback
    }

    /// The position this computer works out from cumulative flow.
    pub fn reckoned(&self) -> Option<Reckoned> {
        self.reckoning.reckoned()
    }

    /// Starts this computer's position again from the drone's, to compare the two from here. Refused in the air.
    pub fn match_reckoning(&mut self, now: Instant) -> Result<(), FlightError> {
        if self.is_airborne() {
            return Err(FlightError::AlreadyFlying);
        }
        let here = self.fresh(now).and_then(Spot::of);
        let (x, y) = here.map_or((0.0, 0.0), |here| (here.x, here.y));
        self.reckoning.restart(x, y, now);
        Ok(())
    }

    /// The smallest and largest fence that may be set, in metres. Smaller trips on the hold's own wobble.
    pub const FENCE_RANGE: (f32, f32) = (0.2, 2.0);

    /// Sets the fence around the spot, within [`Self::FENCE_RANGE`]. Takes effect at once, even in the air.
    pub fn set_fence(&mut self, metres: f32) {
        let (low, high) = Self::FENCE_RANGE;
        if metres.is_finite() {
            self.config.max_drift = metres.clamp(low, high);
        }
    }

    /// The fence around the spot, in metres.
    pub fn fence(&self) -> f32 {
        self.config.max_drift
    }

    /// The spot being held, if any.
    pub fn spot(&self) -> Option<Spot> {
        self.spot
    }

    /// Where the held spot is gliding to, if steps moved it and it is not there yet.
    pub fn goal(&self) -> Option<Goal> {
        self.goal
    }

    /// Where the current or last flight took off from.
    pub fn home(&self) -> Option<Spot> {
        self.home
    }

    /// How far from home steps may go, in metres.
    pub fn room_limit(&self) -> f32 {
        self.config.room_limit
    }

    /// How far from home it got when that made it land, since the last arming.
    pub fn strayed(&self) -> Option<f32> {
        self.strayed
    }

    /// How far it drifted from its spot when it gave up holding it and landed, since the last arming.
    pub fn drifted(&self) -> Option<f32> {
        self.drifted
    }

    pub fn phase(&self) -> FlightPhase {
        self.phase
    }

    pub fn is_armed(&self) -> bool {
        self.phase != FlightPhase::Disarmed
    }

    pub fn is_airborne(&self) -> bool {
        matches!(
            self.phase,
            FlightPhase::TakingOff | FlightPhase::Flying | FlightPhase::Landing
        )
    }

    /// The failsafe landed, disarmed or cut the motors since the last arming.
    pub fn failsafe_tripped(&self) -> bool {
        self.failsafe
    }

    /// Why the motors were cut since the last arming, if they were.
    pub fn cutout(&self) -> Option<Cutout> {
        self.cutout
    }

    /// The height being asked for, in metres.
    pub fn target_height(&self) -> f32 {
        self.height
    }

    pub fn arm(&mut self, now: Instant) {
        if self.phase == FlightPhase::Disarmed {
            self.phase = FlightPhase::Ready;
            self.failsafe = false;
            self.cutout = None;
            self.drifted = None;
            self.spot = None;
            self.home = None;
            self.strayed = None;
            self.time_up = false;
            self.too_dark = false;
            self.dark_since = None;
            self.blind = false;
            self.light_since = None;
            self.route_abandoned = false;
            self.heard_at = now;
            self.height = 0.0;
        }
    }

    /// Disarms on the ground. In the air it is refused: land or stop instead.
    pub fn disarm(&mut self) -> Result<(), FlightError> {
        if self.is_airborne() {
            return Err(FlightError::AlreadyFlying);
        }
        self.phase = FlightPhase::Disarmed;
        Ok(())
    }

    pub fn take_off(&mut self, now: Instant) -> Result<(), FlightError> {
        match self.phase {
            FlightPhase::Disarmed => Err(FlightError::NotArmed),
            FlightPhase::Ready => {
                if self.config.hover_test
                    && (!self.flow_used
                        || !matches!(self.config.hold, HoldMode::Spot | HoldMode::Level)
                        || self.fresh(now).and_then(Spot::of).is_none())
                {
                    return Err(FlightError::TestNeedsSpot);
                }
                self.laptop_fallback = false;
                self.laptop_wait_since = None;
                self.phase = FlightPhase::TakingOff;
                let full = self.config.takeoff_height;
                // Even a gentle takeoff asks for enough to leave the ground at once: ramping up from nothing winds
                // the controllers up until the drone jumps.
                let first = if self.config.gentle_climb {
                    full.min(self.config.min_height)
                } else {
                    full
                };
                self.height = first;
                self.climbing_to = (first < full).then_some(full);
                self.motion = Motion::STILL;
                self.heard_at = now;
                self.last_tick = now;
                self.took_off_at = now;
                self.lifted = false;
                self.flow_clear = false;
                self.steered = false;
                // Where it sits now is the spot to hold. Without a reading it hovers by speed alone, as before.
                let here = if self.flow_used {
                    self.fresh(now).and_then(Spot::of)
                } else {
                    None
                };
                self.spot = here.filter(|_| self.config.holds_spot());
                // Holding only the height, nothing may act on the position: a false one would cancel the steering or land
                // the drone. The hover test keeps its limits, as its steering is locked.
                self.home =
                    here.filter(|_| self.config.hold != HoldMode::Level || self.config.hover_test);
                self.goal = None;
                self.route = None;
                if let Some(here) = here {
                    self.reckoning.restart(here.x, here.y, now);
                }
                Ok(())
            }
            _ => Err(FlightError::AlreadyFlying),
        }
    }

    pub fn land(&mut self, now: Instant) -> Result<(), FlightError> {
        if !self.is_airborne() {
            return Err(FlightError::NotFlying);
        }
        self.heard_at = now;
        if self.phase == FlightPhase::TakingOff && !self.lifted {
            // Still on the ground: there is nothing to descend from.
            self.cut(Cutout::Commanded, false);
        } else {
            self.start_landing();
        }
        Ok(())
    }

    fn start_landing(&mut self) {
        if self.phase != FlightPhase::Landing {
            self.phase = FlightPhase::Landing;
            self.motion = Motion::STILL;
            self.goal = None;
            self.route = None;
            self.climbing_to = None;
            self.bottomed_at = None;
        }
    }

    /// Cuts the motors and disarms, wherever the drone is. Nothing can interrupt it. On the ground it still sends the
    /// stop packets, in case something else, such as another program, left the motors running.
    pub fn stop(&mut self) {
        if self.is_armed() {
            self.cut(Cutout::Commanded, false);
        } else {
            self.stops_left = STOP_REPEATS;
        }
    }

    fn cut(&mut self, reason: Cutout, failsafe: bool) {
        let was_armed = self.is_armed();
        self.phase = FlightPhase::Disarmed;
        self.motion = Motion::STILL;
        self.height = 0.0;
        self.spot = None;
        self.goal = None;
        self.route = None;
        self.climbing_to = None;
        self.steered = false;
        if was_armed {
            self.stops_left = STOP_REPEATS;
            self.cutout = Some(reason);
            self.failsafe |= failsafe;
        }
    }

    /// The caller is still there, with nothing to ask for. Keeps the failsafe from landing.
    pub fn check_in(&mut self, now: Instant) {
        self.heard_at = now;
    }

    /// The drone's latest telemetry. Its `updated_at` says how fresh it is.
    pub fn observe(&mut self, telemetry: Telemetry) {
        self.telemetry = telemetry;
    }

    /// Sets what the drone should do. Counts as checking in.
    pub fn command(&mut self, motion: Motion, now: Instant) -> Result<(), FlightError> {
        if self.config.hover_test {
            return Err(FlightError::TestLocked);
        }
        match self.phase {
            FlightPhase::Disarmed => return Err(FlightError::NotArmed),
            FlightPhase::Ready => return Err(FlightError::NotFlying),
            FlightPhase::Landing => return Err(FlightError::Landing),
            FlightPhase::TakingOff | FlightPhase::Flying => {}
        }
        self.heard_at = now;
        self.motion = self.limited(motion);
        self.motion_at = now;
        Ok(())
    }

    /// Where the next step starts from, once there is a spot that can be moved.
    fn step_from(&self) -> Result<Goal, FlightError> {
        if self.config.hover_test {
            return Err(FlightError::TestLocked);
        }
        match self.phase {
            FlightPhase::Disarmed => return Err(FlightError::NotArmed),
            FlightPhase::Ready | FlightPhase::TakingOff => return Err(FlightError::NotFlying),
            FlightPhase::Landing => return Err(FlightError::Landing),
            FlightPhase::Flying => {}
        }
        match self.spot {
            Some(spot) if self.flow_clear && !self.steered => Ok(self.goal.unwrap_or(Goal {
                spot,
                height: self.height,
            })),
            _ => Err(FlightError::NoSpot),
        }
    }

    /// Where a step leads, if that is within the room.
    fn step_to(&self, from: Goal, step: Step) -> Result<Goal, FlightError> {
        let home = self.home.ok_or(FlightError::NoSpot)?;
        let forward = limited(step.forward, Step::LARGEST.forward);
        let left = limited(step.left, Step::LARGEST.left);
        let yaw = wrapped(from.spot.yaw + limited(step.turn, Step::LARGEST.turn));
        let (sin, cos) = from.spot.yaw.to_radians().sin_cos();
        let to = Spot {
            x: from.spot.x + forward * cos - left * sin,
            y: from.spot.y + forward * sin + left * cos,
            yaw,
        };
        let out = |spot: Spot| (spot.x - home.x).hypot(spot.y - home.y);
        // Coming back is always allowed. The sliver is for rounding: ten steps of 10 cm reach 1 m.
        if out(to) > self.config.room_limit + 1e-3 && out(to) > out(from.spot) {
            return Err(FlightError::PastLimit);
        }
        Ok(Goal {
            spot: to,
            height: (from.height + limited(step.up, Step::LARGEST.up))
                .clamp(self.config.min_height, self.config.max_height),
        })
    }

    /// Moves the held spot a little. It glides there, and steps add up. Refused past the room limit, leaving the spot
    /// where it was going. Does not count as checking in, as one press says little about the next second.
    pub fn step(&mut self, step: Step) -> Result<(), FlightError> {
        let to = self.step_to(self.step_from()?, step)?;
        self.climbing_to = None;
        self.route = None;
        self.goal = Some(to);
        Ok(())
    }

    /// Flies these steps one after the other, letting the drone settle after each. Refused whole, before anything
    /// moves, if any of them would leave the room.
    pub fn fly_route(&mut self, steps: &[Step], now: Instant) -> Result<(), FlightError> {
        let mut at = self.step_from()?;
        let mut goals = VecDeque::new();
        for step in steps {
            at = self.step_to(at, *step)?;
            goals.push_back(at);
        }
        let sides = goals.len();
        self.route_abandoned = false;
        if let Some(first) = goals.pop_front() {
            self.climbing_to = None;
            self.goal = Some(first);
            self.route = Some(Route {
                left: goals,
                heading_for: first,
                sides,
                leg_started: now,
                arrived_at: None,
            });
        }
        Ok(())
    }

    /// Drops any steps still to be made, and holds the spot it has glided to so far.
    pub fn stay(&mut self) {
        self.goal = None;
        self.route = None;
        self.climbing_to = None;
    }

    /// Starts a route's next side once the drone has settled at the corner.
    fn follow_route(&mut self, now: Instant) {
        let distance = self.route.as_ref().and_then(|route| {
            let corner = route.heading_for.spot;
            self.fresh(now)
                .and_then(|telemetry| corner.distance(telemetry))
        });
        let gliding = self.goal.is_some();
        let Some(route) = &mut self.route else {
            return;
        };
        if now.saturating_duration_since(route.leg_started) >= self.config.leg_timeout {
            self.stay();
            self.route_abandoned = true;
            return;
        }
        if gliding || distance.is_none_or(|distance| distance > self.config.arrive_within) {
            route.arrived_at = None;
            return;
        }
        let arrived = *route.arrived_at.get_or_insert(now);
        if now.saturating_duration_since(arrived) < self.config.settle {
            return;
        }
        match route.left.pop_front() {
            Some(next) => {
                route.heading_for = next;
                route.leg_started = now;
                route.arrived_at = None;
                self.goal = Some(next);
            }
            None => self.route = None,
        }
    }

    /// Moves the held spot towards the goal. It waits for a drone that has fallen behind, so a slow drone does not
    /// trip the fence.
    fn glide(&mut self, elapsed: f32, now: Instant) {
        let (Some(goal), Some(spot)) = (self.goal, self.spot) else {
            return;
        };
        let behind = self
            .fresh(now)
            .and_then(|telemetry| spot.distance(telemetry))
            .is_none_or(|distance| distance > self.config.max_drift / 2.0);
        if behind {
            return;
        }
        let (dx, dy) = (goal.spot.x - spot.x, goal.spot.y - spot.y);
        let far = dx.hypot(dy);
        let part = if far > 0.0 {
            (self.config.step_speed * elapsed / far).min(1.0)
        } else {
            1.0
        };
        let turn = wrapped(goal.spot.yaw - spot.yaw);
        let turned = limited(turn, self.config.yaw_rate_limit * elapsed);
        let climb = goal.height - self.height;
        let climbed = limited(climb, self.config.climb_limit * elapsed);
        self.height += climbed;
        self.spot = Some(Spot {
            x: spot.x + dx * part,
            y: spot.y + dy * part,
            yaw: wrapped(spot.yaw + turned),
        });
        if part >= 1.0 && turned == turn && climbed == climb {
            self.spot = Some(goal.spot);
            self.height = goal.height;
            self.goal = None;
        }
    }

    /// Lands, from the air, because something outside the pilot failed, such as the link.
    pub fn emergency_land(&mut self) {
        if !self.is_airborne() {
            return;
        }
        if self.phase == FlightPhase::TakingOff && !self.lifted {
            self.cut(Cutout::NoLiftoff, true);
        } else {
            self.failsafe = true;
            self.start_landing();
        }
    }

    fn limited(&self, motion: Motion) -> Motion {
        Motion {
            forward: limited(motion.forward, self.config.speed_limit),
            left: limited(motion.left, self.config.speed_limit),
            climb: limited(motion.climb, self.config.climb_limit),
            yaw_rate: limited(motion.yaw_rate, self.config.yaw_rate_limit),
        }
    }

    /// Telemetry recent enough to act on.
    fn fresh(&self, now: Instant) -> Option<&Telemetry> {
        self.telemetry
            .navigation_fresh(now, self.config.telemetry_stale_after)
            .then_some(&self.telemetry)
    }

    /// Cuts the motors if the telemetry shows something dangerous. Only while airborne.
    fn check_telemetry(&mut self, now: Instant) {
        if !self.is_airborne() {
            return;
        }
        let Some(telemetry) = self.fresh(now).copied() else {
            if self.phase == FlightPhase::Flying {
                // Blind in the air: come down rather than keep going.
                self.failsafe = true;
                self.start_landing();
            }
            return;
        };
        let tilt = telemetry
            .roll
            .unwrap_or(0.0)
            .abs()
            .max(telemetry.pitch.unwrap_or(0.0).abs());
        if !self.dry_run && (!tilt.is_finite() || tilt > self.config.max_tilt) {
            self.cut(Cutout::Tilted(tilt), true);
            return;
        }
        if let Some(range) = telemetry.range {
            if range >= self.config.liftoff_height {
                self.lifted = true;
            }
            if range >= self.config.flow_clear_height {
                if !self.flow_clear && self.flow_used {
                    // It may have slid while the flow could not see. The drone's estimate knows better by how much.
                    if let Some(here) = Spot::of(&telemetry) {
                        self.reckoning.restart(here.x, here.y, now);
                    }
                }
                self.flow_clear = true;
            } else if range < self.config.flow_blind_height {
                self.flow_clear = false;
            }
            if self.lifted
                && !self.dry_run
                && (!range.is_finite() || range >= self.config.max_valid_range)
            {
                self.cut(Cutout::BadRange(range), true);
                return;
            }
        }
        if let Some(z) = telemetry.z
            && self.lifted
            && !self.dry_run
            && (!z.is_finite() || z < self.config.min_height_estimate)
        {
            self.cut(Cutout::BadHeight(z), true);
            return;
        }
        if self.check_light(&telemetry, now) {
            return;
        }
        // Close to the floor the optical flow cannot see, and the estimate jumps, so the fence waits until it can.
        let fence_origin = if self.config.hover_test {
            self.home
        } else {
            self.spot
        };
        if let Some(distance) = fence_origin.and_then(|spot| spot.distance(&telemetry))
            && self.flow_clear
            && !self.steered
            && (!distance.is_finite() || distance > self.config.max_drift)
        {
            self.spot = None;
            self.drifted = Some(distance);
            self.start_landing();
            return;
        }
        if let Some(distance) = self.home.and_then(|home| home.distance(&telemetry))
            && self.flow_clear
            && self.phase != FlightPhase::Landing
            && distance > self.config.room_limit + self.config.room_margin
        {
            self.strayed = Some(distance);
            self.start_landing();
        }
    }

    /// Stops believing the flow when it is too dark, and lands when that lasts. Returns whether the position means
    /// nothing now, so no limit on it does either.
    fn check_light(&mut self, telemetry: &Telemetry, now: Instant) -> bool {
        if self.too_dark {
            return true;
        }
        if self.config.hold == HoldMode::Level
            || !self.flow_used
            || self.phase == FlightPhase::TakingOff
        {
            return false;
        }
        if !telemetry.too_dark() {
            self.dark_since = None;
            if self.blind {
                let since = *self.light_since.get_or_insert(now);
                self.blind = now.saturating_duration_since(since) < self.config.sees_after;
            }
            return self.without_limits();
        }
        self.light_since = None;
        let dark = now.saturating_duration_since(*self.dark_since.get_or_insert(now));
        if dark >= self.config.blind_after && !self.blind {
            self.blind = true;
            // The estimate has been led astray, so a new spot is taken once it can see again.
            self.spot = None;
            self.goal = None;
            self.route = None;
            self.steered = false;
            if !self.config.hover_test {
                self.home = None;
            }
        }
        if !self.config.land_when_dark || dark < self.config.dark_for {
            return self.without_limits();
        }
        self.too_dark = true;
        self.spot = None;
        self.steered = false;
        self.start_landing();
        true
    }

    /// The hover test keeps its limits: its steering is locked, so nobody could bring the drone back.
    fn without_limits(&self) -> bool {
        self.blind && !self.config.hover_test
    }

    /// Moves time on and returns what to send now.
    pub fn tick(&mut self, now: Instant) -> Setpoint {
        let had_track = self.reckoning.reckoned().is_some();
        let aim = self.spot.map(|spot| (spot.x, spot.y));
        self.reckoning
            .observe(&self.config.reckoning, &self.telemetry, aim, now);
        if self.is_airborne() && self.flow_clear && self.config.hold == HoldMode::Laptop {
            if self.reckoning.reckoned().is_some() {
                self.laptop_wait_since = None;
            } else {
                let since = *self.laptop_wait_since.get_or_insert(now);
                self.laptop_fallback |=
                    had_track || now.saturating_duration_since(since) >= FLOW_STALE_AFTER;
            }
        }
        self.applied = Motion::STILL;
        self.wanted = self.decide(now);
        match self.wanted {
            Setpoint::None => Setpoint::None,
            // The motors stay stopped, whatever was worked out.
            _ if self.dry_run => Setpoint::Stop,
            wanted => wanted,
        }
    }

    fn decide(&mut self, now: Instant) -> Setpoint {
        let elapsed = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        let quiet = now.saturating_duration_since(self.heard_at) >= self.config.land_after;
        match self.phase {
            FlightPhase::Ready if quiet => {
                self.failsafe = true;
                self.phase = FlightPhase::Disarmed;
            }
            FlightPhase::TakingOff | FlightPhase::Flying if quiet => self.emergency_land(),
            _ => {}
        }
        self.check_telemetry(now);
        if self.phase == FlightPhase::TakingOff {
            let pretend_lifted =
                self.dry_run && now.saturating_duration_since(self.took_off_at) >= DRY_LIFTOFF;
            if self.lifted || pretend_lifted {
                self.lifted = true;
                self.phase = FlightPhase::Flying;
            } else if now.saturating_duration_since(self.took_off_at) >= self.config.liftoff_timeout
            {
                self.cut(Cutout::NoLiftoff, true);
            }
        }
        if self.phase == FlightPhase::Flying
            && !self.config.auto_land.is_zero()
            && now.saturating_duration_since(self.took_off_at) >= self.config.auto_land
        {
            self.time_up = true;
            self.start_landing();
        }
        match self.phase {
            FlightPhase::Disarmed => {
                if self.stops_left > 0 {
                    self.stops_left -= 1;
                    Setpoint::Stop
                } else {
                    Setpoint::None
                }
            }
            FlightPhase::Ready => Setpoint::Stop,
            FlightPhase::TakingOff => self.hold(Motion::STILL, elapsed, now),
            FlightPhase::Flying => {
                let motion =
                    if now.saturating_duration_since(self.motion_at) < self.config.stale_after {
                        self.motion
                    } else {
                        Motion::STILL
                    };
                let motion = self.kept_in_room(motion, now);
                self.applied = motion;
                if motion.climb != 0.0 {
                    self.climbing_to = None;
                }
                if let Some(full) = self.climbing_to {
                    self.height = (self.height + self.config.climb_limit * elapsed).min(full);
                    self.climbing_to = (self.height < full).then_some(full);
                }
                self.height = (self.height + motion.climb * elapsed)
                    .clamp(self.config.min_height, self.config.max_height);
                self.follow_route(now);
                self.glide(elapsed, now);
                self.hold(motion, elapsed, now)
            }
            FlightPhase::Landing => {
                self.height = (self.height - self.config.landing_speed * elapsed).max(0.0);
                let bottomed = self.height <= self.config.touchdown_height;
                if bottomed && self.bottomed_at.is_none() {
                    self.bottomed_at = Some(now);
                }
                // Without telemetry there is nothing to wait for. With it, wait for the ground, up to a limit.
                let on_ground = match self.fresh(now) {
                    None => true,
                    Some(telemetry) => telemetry
                        .range
                        .is_some_and(|range| range <= self.config.touchdown_range),
                };
                let waited_out = self.bottomed_at.is_some_and(|at| {
                    now.saturating_duration_since(at) >= self.config.touchdown_wait
                });
                if bottomed && (on_ground || waited_out) {
                    let failsafe = self.failsafe;
                    self.cut(Cutout::Commanded, failsafe);
                    // A normal touchdown is not a cutout.
                    if !failsafe {
                        self.cutout = None;
                    }
                    self.stops_left -= 1;
                    return Setpoint::Stop;
                }
                self.hold(Motion::STILL, elapsed, now)
            }
        }
    }

    /// Steering stops at the room limit rather than flying on into the landing beyond it.
    fn kept_in_room(&self, motion: Motion, now: Instant) -> Motion {
        let (Some(home), Some(here)) = (self.home, self.fresh(now).and_then(Spot::of)) else {
            return motion;
        };
        let (out_x, out_y) = (here.x - home.x, here.y - home.y);
        let (sin, cos) = here.yaw.to_radians().sin_cos();
        let outward = (motion.forward * cos - motion.left * sin) * out_x
            + (motion.forward * sin + motion.left * cos) * out_y;
        if out_x.hypot(out_y) >= self.config.room_limit && outward > 0.0 {
            Motion {
                forward: 0.0,
                left: 0.0,
                ..motion
            }
        } else {
            motion
        }
    }

    /// Holds the spot while there is no sideways steering, and hovers by speed while there is. When steering stops,
    /// wherever the drone has got to becomes the new spot, or it glides back, as set.
    fn hold(&mut self, motion: Motion, elapsed: f32, now: Instant) -> Setpoint {
        let blind = self.blind && self.flow_clear && !self.too_dark;
        if self.config.hold == HoldMode::Level || !self.flow_used || blind {
            let per_speed = self.config.steer_lean / self.config.speed_limit;
            return Setpoint::Level(Lean {
                forward: self.config.lean_forward + motion.forward * per_speed,
                left: self.config.lean_left + motion.left * per_speed,
                yaw_rate: motion.yaw_rate,
                height: self.height,
            });
        }
        if !self.flow_clear || self.too_dark {
            return Setpoint::Level(Lean {
                forward: self.config.lean_forward,
                left: self.config.lean_left,
                yaw_rate: 0.0,
                height: self.height,
            });
        }
        // Absolute yaw and XY can share a position packet. A turn alone must not
        // switch to velocity control and recapture the drifted XY on release.
        if self.config.hold == HoldMode::Spot
            && !self.steered
            && motion.forward == 0.0
            && motion.left == 0.0
            && motion.yaw_rate != 0.0
            && let Some(spot) = &mut self.spot
        {
            self.goal = None;
            self.route = None;
            spot.yaw = wrapped(spot.yaw + motion.yaw_rate * elapsed.min(0.05));
            return Setpoint::Position(Position {
                x: spot.x,
                y: spot.y,
                z: self.height,
                yaw: spot.yaw,
            });
        }
        let steering = motion.forward != 0.0 || motion.left != 0.0 || motion.yaw_rate != 0.0;
        if steering {
            self.goal = None;
            self.route = None;
            self.steered = self.spot.is_some() || self.steered;
            return self.hover(motion);
        }
        // A takeoff without a position reading takes its spot once one comes, unless the spot was given up on.
        let unset = self.config.holds_spot()
            && self.spot.is_none()
            && self.drifted.is_none()
            && self.phase != FlightPhase::Landing;
        if self.steered || unset {
            let here = self.fresh(now).and_then(Spot::of);
            if let Some(here) = here {
                self.spot = Some(here);
                self.home = self.home.or(Some(here));
                self.reckoning.restart(here.x, here.y, now);
                if self.steered
                    && self.config.after_steering == AfterSteering::Return
                    && self.phase == FlightPhase::Flying
                    && let Some(home) = self.home
                {
                    self.goal = Some(Goal {
                        spot: Spot {
                            yaw: here.yaw,
                            ..home
                        },
                        height: self.height,
                    });
                }
                self.steered = false;
            } else if self.steered {
                return self.hover(motion);
            }
        }
        let Some(spot) = self.spot else {
            return self.hover(motion);
        };
        if self.config.hold == HoldMode::Laptop
            && !self.laptop_fallback
            && let Some(yaw) = self.seeing(now)
        {
            let (forward, left) =
                self.reckoning
                    .correct(&self.config.reckoning, (spot.x, spot.y), yaw, elapsed);
            let turn = wrapped(spot.yaw - yaw);
            return self.hover(Motion {
                forward,
                left,
                climb: 0.0,
                // A hover packet asks for a turning speed, so the heading is held here too.
                yaw_rate: limited(turn, self.config.yaw_rate_limit),
            });
        }
        Setpoint::Position(Position {
            x: spot.x,
            y: spot.y,
            z: self.height,
            yaw: spot.yaw,
        })
    }

    /// The heading, if the flow readings this computer holds the spot with are still coming. If they stop, the drone
    /// takes over with its own estimate.
    fn seeing(&self, now: Instant) -> Option<f32> {
        let telemetry = self.fresh(now)?;
        self.reckoning.reckoned()?;
        let at = telemetry.flow_at?;
        (now.saturating_duration_since(at) < FLOW_STALE_AFTER)
            .then_some(telemetry.yaw)
            .flatten()
    }

    fn hover(&self, motion: Motion) -> Setpoint {
        Setpoint::Hover(Hover {
            vx: motion.forward + self.config.trim_forward,
            vy: motion.left + self.config.trim_left,
            yaw_rate: motion.yaw_rate,
            height: self.height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD: Duration = Duration::from_millis(20);

    fn reading(range: f32, roll: f32, now: Instant) -> Telemetry {
        Telemetry {
            range: Some(range),
            z: Some(range),
            roll: Some(roll),
            pitch: Some(0.0),
            updated_at: Some(now),
            ..Telemetry::default()
        }
    }

    fn placed(x: f32, y: f32, yaw: f32, range: f32, now: Instant) -> Telemetry {
        Telemetry {
            x: Some(x),
            y: Some(y),
            yaw: Some(yaw),
            ..reading(range, 0.0, now)
        }
    }

    fn position(setpoint: Setpoint) -> Position {
        match setpoint {
            Setpoint::Position(position) => position,
            other => panic!("expected a position, got {other:?}"),
        }
    }

    /// Takes off from (0.4, -0.2) facing 30° and climbs off the ground.
    fn holding(start: Instant) -> (Flight, Instant) {
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.observe(placed(0.4, -0.2, 30.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        let mut now = start;
        for _ in 0..10 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(placed(0.4, -0.2, 30.0, 0.3, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        (flight, now)
    }

    #[test]
    fn holds_the_spot_it_took_off_from() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.observe(placed(0.4, -0.2, 30.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        // On the floor the flow cannot see: level, at the full height, holding nothing sideways.
        assert_eq!(
            flight.tick(start),
            Setpoint::Level(Lean {
                height: 0.3,
                ..Lean::default()
            })
        );
        // Clear of the floor, it holds the spot noted before takeoff, even though the reading wandered meanwhile.
        let now = start + PERIOD;
        flight.observe(placed(0.45, -0.18, 31.0, 0.16, now));
        let held = position(flight.tick(now));
        assert_eq!((held.x, held.y, held.yaw, held.z), (0.4, -0.2, 30.0, 0.3));

        let (mut flight, mut now) = holding(start);
        // Blown 0.3 m off: the spot asked for stays where it took off.
        now += PERIOD;
        flight.observe(placed(0.7, -0.2, 30.0, 0.3, now));
        let held = position(flight.tick(now));
        assert_eq!((held.x, held.y), (0.4, -0.2));
        assert_eq!(
            flight.spot(),
            Some(Spot {
                x: 0.4,
                y: -0.2,
                yaw: 30.0
            })
        );

        // Landing comes down on the same spot.
        flight.land(now).unwrap();
        now += PERIOD;
        let held = position(flight.tick(now));
        assert_eq!((held.x, held.y), (0.4, -0.2));
        assert!(held.z < 0.3);
    }

    /// A drone that follows the spot exactly, for this many periods.
    fn follow(flight: &mut Flight, now: &mut Instant, periods: usize) -> Position {
        let mut held = None;
        for _ in 0..periods {
            *now += PERIOD;
            let spot = flight.spot().unwrap();
            flight.check_in(*now);
            flight.observe(placed(spot.x, spot.y, spot.yaw, 0.3, *now));
            held = Some(position(flight.tick(*now)));
        }
        held.unwrap()
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn a_step_glides_the_spot_the_way_the_drone_faces() {
        let (mut flight, mut now) = holding(Instant::now());
        // Facing 30°, 10 cm forward is mostly +x and a little +y.
        let step = Step {
            forward: 0.1,
            ..Step::default()
        };
        flight.step(step).unwrap();
        let held = follow(&mut flight, &mut now, 1);
        let moved = (held.x - 0.4).hypot(held.y + 0.2);
        assert!(near(moved, 0.004), "glides at 0.2 m/s, not {moved} at once");
        let held = follow(&mut flight, &mut now, 40);
        assert!(near(held.x, 0.4 + 0.1 * 30f32.to_radians().cos()));
        assert!(near(held.y, -0.2 + 0.1 * 30f32.to_radians().sin()));
        assert_eq!(flight.goal(), None, "arrived");

        // Turning, climbing and quick presses all add up.
        for _ in 0..2 {
            flight
                .step(Step {
                    up: 0.05,
                    turn: 15.0,
                    ..Step::default()
                })
                .unwrap();
        }
        let held = follow(&mut flight, &mut now, 60);
        assert!(near(held.yaw, 60.0) && near(held.z, 0.4), "{held:?}");
    }

    #[test]
    fn turning_past_half_way_round_stays_a_heading() {
        let (mut flight, mut now) = holding(Instant::now());
        for _ in 0..4 {
            flight
                .step(Step {
                    turn: 45.0,
                    ..Step::default()
                })
                .unwrap();
            follow(&mut flight, &mut now, 60);
        }
        assert!(near(flight.spot().unwrap().yaw, -150.0));
    }

    #[test]
    fn steps_stop_at_the_limit_around_takeoff_and_may_come_back() {
        let (mut flight, mut now) = holding(Instant::now());
        let out = Step {
            forward: 0.1,
            ..Step::default()
        };
        for _ in 0..10 {
            flight.step(out).unwrap();
        }
        assert_eq!(flight.step(out), Err(FlightError::PastLimit));
        follow(&mut flight, &mut now, 300);
        let (spot, home) = (flight.spot().unwrap(), flight.home().unwrap());
        assert!(near((spot.x - home.x).hypot(spot.y - home.y), 1.0));
        assert_eq!(flight.phase(), FlightPhase::Flying);
        assert_eq!(flight.step(out), Err(FlightError::PastLimit));
        flight
            .step(Step {
                forward: -0.1,
                ..Step::default()
            })
            .unwrap();
    }

    #[test]
    fn height_steps_stay_within_the_height_range() {
        let (mut flight, mut now) = holding(Instant::now());
        for (up, expected) in [(0.1, 1.0), (-0.1, 0.2)] {
            for _ in 0..20 {
                flight
                    .step(Step {
                        up,
                        ..Step::default()
                    })
                    .unwrap();
            }
            assert!(near(follow(&mut flight, &mut now, 250).z, expected));
        }
    }

    #[test]
    fn the_spot_waits_for_a_drone_that_falls_behind() {
        let (mut flight, mut now) = holding(Instant::now());
        for _ in 0..8 {
            flight
                .step(Step {
                    forward: 0.1,
                    ..Step::default()
                })
                .unwrap();
        }
        // It never moves from where it took off, yet the fence is not tripped.
        for _ in 0..300 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(placed(0.4, -0.2, 30.0, 0.3, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        let spot = flight.spot().unwrap();
        let ahead = (spot.x - 0.4).hypot(spot.y + 0.2);
        assert!((0.25..0.26).contains(&ahead), "{ahead}");
    }

    #[test]
    fn staying_and_landing_drop_the_steps_left() {
        let (mut flight, mut now) = holding(Instant::now());
        let step = Step {
            left: 0.2,
            ..Step::default()
        };
        flight.step(step).unwrap();
        follow(&mut flight, &mut now, 10);
        flight.stay();
        let before = flight.spot();
        follow(&mut flight, &mut now, 10);
        assert_eq!(flight.spot(), before);
        flight.step(step).unwrap();
        flight.land(now).unwrap();
        assert_eq!(flight.goal(), None);
        assert_eq!(flight.step(step), Err(FlightError::Landing));
    }

    #[test]
    fn steps_are_refused_on_the_ground_and_do_not_keep_the_drone_up() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        assert_eq!(flight.step(Step::default()), Err(FlightError::NotArmed));
        flight.arm(start);
        assert_eq!(flight.step(Step::default()), Err(FlightError::NotFlying));
        let (mut flight, mut now) = holding(start);
        for _ in 0..60 {
            now += PERIOD;
            let _ = flight.step(Step::default());
            flight.observe(placed(0.4, -0.2, 30.0, 0.3, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Landing, "nobody checked in");
    }

    #[test]
    fn getting_out_of_the_room_lands_even_inside_the_fence() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.set_fence(2.0);
        now += PERIOD;
        flight.check_in(now);
        flight.observe(placed(1.6, -0.2, 30.0, 0.3, now));
        flight.tick(now);
        assert_eq!(
            flight.phase(),
            FlightPhase::Flying,
            "1.2 m: within the margin"
        );
        now += PERIOD;
        flight.check_in(now);
        flight.observe(placed(1.7, -0.2, 30.0, 0.3, now));
        flight.tick(now);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(near(flight.strayed().unwrap(), 1.3));
        assert_eq!(flight.drifted(), None);
    }

    #[test]
    fn drifting_too_far_gives_up_the_spot_and_lands_by_speed() {
        let (mut flight, mut now) = holding(Instant::now());
        now += PERIOD;
        flight.observe(placed(1.5, -0.2, 30.0, 0.3, now));
        let setpoint = flight.tick(now);
        assert!(matches!(setpoint, Setpoint::Hover(_)), "{setpoint:?}");
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!((flight.drifted().unwrap() - 1.1).abs() < 1e-5);
        assert_eq!(flight.spot(), None);
        now += PERIOD;
        flight.observe(placed(1.5, -0.2, 30.0, 0.3, now));
        assert!(
            matches!(flight.tick(now), Setpoint::Hover(_)),
            "never takes a new spot"
        );
    }

    #[test]
    fn landing_waits_for_the_ground_before_stopping_the_motors() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.land(now).unwrap();
        // The drone lags, still at 0.35 m long after the height asked for reached the ground.
        for _ in 0..100 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(placed(0.4, -0.2, 30.0, 0.35, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Landing, "still in the air");
        now += PERIOD;
        flight.observe(placed(0.4, -0.2, 30.0, 0.03, now));
        assert_eq!(flight.tick(now), Setpoint::Stop);
        assert_eq!(flight.phase(), FlightPhase::Disarmed);
        assert_eq!(flight.cutout(), None);
    }

    #[test]
    fn landing_stops_the_motors_in_the_end_even_if_the_ground_never_shows() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.land(now).unwrap();
        let mut stopped_after = None;
        for step in 0..400 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(placed(0.4, -0.2, 30.0, 0.35, now));
            if flight.tick(now) == Setpoint::Stop {
                stopped_after = Some(step);
                break;
            }
        }
        // About 1.3 s to bring the height asked for down, then the 3 s wait.
        let steps = stopped_after.expect("stops in the end");
        assert!((200..250).contains(&steps), "{steps}");
    }

    #[test]
    fn the_fence_waits_for_liftoff() {
        let start = Instant::now();
        let config = FlightConfig {
            max_drift: 0.3,
            ..FlightConfig::default()
        };
        let mut flight = Flight::new(config, start);
        flight.observe(placed(8.55, -0.3, 144.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        // On the floor the flow jumps 0.4 m: not a drift.
        let now = start + PERIOD;
        flight.observe(placed(8.55, 0.1, 144.0, 0.03, now));
        flight.tick(now);
        assert_eq!(flight.phase(), FlightPhase::TakingOff);
        assert!(flight.spot().is_some());
    }

    #[test]
    fn the_fence_can_be_moved_in_the_air_within_limits() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.set_fence(0.25);
        assert_eq!(flight.fence(), 0.25);
        now += PERIOD;
        flight.observe(placed(0.7, -0.2, 30.0, 0.3, now));
        flight.tick(now);
        assert_eq!(
            flight.phase(),
            FlightPhase::Landing,
            "0.3 m off is past a 0.25 m fence"
        );
        flight.set_fence(0.01);
        assert_eq!(flight.fence(), Flight::FENCE_RANGE.0);
        flight.set_fence(f32::NAN);
        assert_eq!(flight.fence(), Flight::FENCE_RANGE.0);
    }

    #[test]
    fn turning_keeps_the_original_xy_even_after_release() {
        let (mut flight, mut now) = holding(Instant::now());
        flight
            .command(
                Motion {
                    yaw_rate: 30.0,
                    ..Motion::STILL
                },
                now,
            )
            .unwrap();
        now += PERIOD;
        flight.observe(placed(0.5, -0.1, 30.0, 0.3, now));
        let p = position(flight.tick(now));
        assert!(p.yaw > 30.0);
        assert_eq!((p.x, p.y), (0.4, -0.2));
        flight.command(Motion::STILL, now).unwrap();
        assert_eq!(position(flight.tick(now + PERIOD)), p);
    }

    #[test]
    fn fresh_motor_data_cannot_hide_a_lost_position_stream() {
        let (mut flight, now) = holding(Instant::now());
        let later = now + Duration::from_millis(510);
        let mut sample = placed(0.4, -0.2, 30.0, 0.3, later);
        sample.block_at[0] = Some(now);
        sample.block_at[1] = Some(later);
        sample.block_at[2] = Some(later);
        flight.observe(sample);
        flight.check_in(later);
        flight.tick(later);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.failsafe_tripped());
    }

    #[test]
    fn height_test_has_no_horizontal_control_but_keeps_the_home_fence() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            hover_test: true,
            hold: HoldMode::Level,
            max_drift: 0.3,
            ..Default::default()
        });
        assert!(matches!(
            at(&mut flight, &mut now, 0.05, 0.),
            Setpoint::Level(_)
        ));
        assert!(flight.spot().is_none());
        at(&mut flight, &mut now, 0.31, 0.);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.drifted().is_some());
    }

    #[test]
    fn hover_test_locks_controls_but_not_landing_or_stop() {
        let (mut flight, now) = flying_with(FlightConfig {
            hover_test: true,
            ..FlightConfig::default()
        });
        assert_eq!(
            flight.command(Motion::STILL, now),
            Err(FlightError::TestLocked)
        );
        assert_eq!(flight.step(Step::default()), Err(FlightError::TestLocked));
        assert_eq!(
            flight.fly_route(&[Step::default()], now),
            Err(FlightError::TestLocked)
        );
        flight.land(now).unwrap();
        flight.stop();
        assert_eq!(flight.tick(now), Setpoint::Stop);
    }

    #[test]
    fn steering_moves_by_speed_then_holds_where_it_stopped() {
        let (mut flight, mut now) = holding(Instant::now());
        flight
            .command(
                Motion {
                    forward: 0.2,
                    ..Motion::STILL
                },
                now,
            )
            .unwrap();
        now += PERIOD;
        flight.observe(placed(0.6, -0.2, 30.0, 0.3, now));
        assert!(matches!(flight.tick(now), Setpoint::Hover(_)));
        flight.command(Motion::STILL, now).unwrap();
        now += PERIOD;
        flight.observe(placed(0.65, -0.1, 32.0, 0.3, now));
        let held = position(flight.tick(now));
        assert_eq!((held.x, held.y, held.yaw), (0.65, -0.1, 32.0));
    }

    #[test]
    fn a_takeoff_without_a_position_takes_its_spot_once_one_comes() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.observe(reading(0.02, 0.0, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        assert!(matches!(flight.tick(start), Setpoint::Level(_)));
        let now = start + PERIOD;
        flight.observe(placed(0.1, 0.2, 5.0, 0.2, now));
        let held = position(flight.tick(now));
        assert_eq!((held.x, held.y, held.yaw), (0.1, 0.2, 5.0));
    }

    #[test]
    fn spot_holding_can_be_turned_off() {
        let start = Instant::now();
        let config = FlightConfig {
            hold: HoldMode::Speed,
            ..FlightConfig::default()
        };
        let mut flight = Flight::new(config, start);
        flight.observe(placed(0.4, -0.2, 30.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        let now = start + PERIOD;
        flight.observe(placed(0.4, -0.2, 30.0, 0.2, now));
        assert!(matches!(flight.tick(now), Setpoint::Hover(_)));
    }

    #[test]
    fn landing_goes_level_again_close_to_the_floor() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.land(now).unwrap();
        now += PERIOD;
        flight.observe(placed(0.4, -0.2, 30.0, 0.12, now));
        assert!(
            matches!(flight.tick(now), Setpoint::Position(_)),
            "still sees at 12 cm"
        );
        now += PERIOD;
        flight.observe(placed(0.4, -0.2, 30.0, 0.09, now));
        assert!(
            matches!(flight.tick(now), Setpoint::Level(_)),
            "blind below 10 cm"
        );
    }

    fn flying(start: Instant) -> (Flight, Instant) {
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        let mut now = start;
        for _ in 0..10 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(reading(0.3, 0.0, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        (flight, now)
    }

    fn hover(setpoint: Setpoint) -> Hover {
        match setpoint {
            Setpoint::Hover(hover) => hover,
            other => panic!("expected hover, got {other:?}"),
        }
    }

    #[test]
    fn disarmed_sends_nothing_and_refuses_everything() {
        let now = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), now);
        assert_eq!(flight.tick(now), Setpoint::None);
        assert_eq!(flight.take_off(now), Err(FlightError::NotArmed));
        assert_eq!(
            flight.command(Motion::STILL, now),
            Err(FlightError::NotArmed)
        );
        assert_eq!(flight.land(now), Err(FlightError::NotFlying));
        assert_eq!(flight.tick(now), Setpoint::None);
    }

    #[test]
    fn stop_on_the_ground_still_sends_stop_packets_then_goes_quiet() {
        let now = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), now);
        flight.stop();
        for _ in 0..STOP_REPEATS {
            assert_eq!(flight.tick(now), Setpoint::Stop);
        }
        assert_eq!(flight.tick(now), Setpoint::None);
        assert_eq!(
            flight.cutout(),
            None,
            "nothing was flying, so nothing was cut"
        );
    }

    #[test]
    fn armed_on_the_ground_keeps_the_motors_stopped_and_cannot_be_steered() {
        let now = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), now);
        flight.arm(now);
        assert_eq!(flight.tick(now), Setpoint::Stop);
        assert_eq!(
            flight.command(Motion::STILL, now),
            Err(FlightError::NotFlying)
        );
    }

    #[test]
    fn takeoff_asks_for_the_full_height_at_once() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        flight.observe(reading(0.02, 0.0, start));
        assert_eq!(
            flight.tick(start + PERIOD),
            Setpoint::Level(Lean {
                height: 0.3,
                ..Lean::default()
            })
        );
        assert_eq!(
            flight.phase(),
            FlightPhase::TakingOff,
            "still on the ground"
        );
        assert_eq!(
            flight.take_off(start).err(),
            Some(FlightError::AlreadyFlying)
        );
    }

    #[test]
    fn a_takeoff_that_never_leaves_the_ground_cuts_the_motors() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        let mut now = start;
        let mut stopped_at = None;
        while now < start + Duration::from_secs(3) {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(reading(0.02, 2.0, now));
            if flight.tick(now) == Setpoint::Stop && stopped_at.is_none() {
                stopped_at = Some(now - start);
            }
        }
        let stopped_at = stopped_at.expect("stopped");
        assert!(
            stopped_at >= Duration::from_millis(1500) && stopped_at < Duration::from_millis(1600)
        );
        assert_eq!(flight.cutout(), Some(Cutout::NoLiftoff));
        assert!(flight.failsafe_tripped());
    }

    #[test]
    fn no_telemetry_during_takeoff_also_cuts_the_motors() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        flight.check_in(start + Duration::from_millis(1500));
        flight.tick(start + Duration::from_millis(1500));
        assert_eq!(flight.cutout(), Some(Cutout::NoLiftoff));
    }

    #[test]
    fn tilting_on_the_ground_during_takeoff_cuts_the_motors() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        let now = start + Duration::from_millis(600);
        flight.check_in(now);
        flight.observe(reading(0.02, -26.0, now));
        assert_eq!(flight.tick(now), Setpoint::Stop);
        assert_eq!(flight.cutout(), Some(Cutout::Tilted(26.0)));
    }

    #[test]
    fn a_failed_distance_reading_in_the_air_cuts_the_motors() {
        let (mut flight, now) = flying(Instant::now());
        flight.observe(reading(65.535, 0.0, now));
        assert_eq!(flight.tick(now + PERIOD), Setpoint::Stop);
        assert_eq!(flight.cutout(), Some(Cutout::BadRange(65.535)));
    }

    #[test]
    fn a_negative_height_estimate_in_the_air_cuts_the_motors() {
        let (mut flight, now) = flying(Instant::now());
        let mut telemetry = reading(0.3, 0.0, now);
        telemetry.z = Some(-0.37);
        flight.observe(telemetry);
        assert_eq!(flight.tick(now + PERIOD), Setpoint::Stop);
        assert_eq!(flight.cutout(), Some(Cutout::BadHeight(-0.37)));
    }

    #[test]
    fn stale_telemetry_in_the_air_lands() {
        let (mut flight, now) = flying(Instant::now());
        let later = now + Duration::from_millis(600);
        flight.check_in(later);
        flight.tick(later);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.failsafe_tripped());
    }

    #[test]
    fn commands_are_limited_and_go_stale() {
        let (mut flight, mut now) = flying(Instant::now());
        flight
            .command(
                Motion {
                    forward: 5.0,
                    left: -5.0,
                    climb: 0.0,
                    yaw_rate: f32::NAN,
                },
                now,
            )
            .unwrap();
        now += PERIOD;
        flight.observe(reading(0.3, 0.0, now));
        let sent = hover(flight.tick(now));
        assert_eq!((sent.vx, sent.vy, sent.yaw_rate), (0.3, -0.3, 0.0));
        now += Duration::from_millis(200);
        flight.check_in(now);
        flight.observe(reading(0.3, 0.0, now));
        let sent = hover(flight.tick(now));
        assert_eq!(
            (sent.vx, sent.vy),
            (0.0, 0.0),
            "a stale command hovers in place"
        );
    }

    #[test]
    fn climb_moves_the_height_within_range() {
        let (mut flight, mut now) = flying(Instant::now());
        for _ in 0..500 {
            now += PERIOD;
            flight
                .command(
                    Motion {
                        climb: 1.0,
                        ..Motion::STILL
                    },
                    now,
                )
                .unwrap();
            flight.observe(reading(0.5, 0.0, now));
            flight.tick(now);
        }
        assert_eq!(flight.target_height(), FlightConfig::default().max_height);
    }

    #[test]
    fn landing_ramps_down_then_stops_the_motors() {
        let (mut flight, mut now) = flying(Instant::now());
        flight.land(now).unwrap();
        assert_eq!(
            flight.command(Motion::STILL, now),
            Err(FlightError::Landing)
        );
        let mut stops = 0;
        let mut last_height = flight.target_height();
        for _ in 0..200 {
            now += PERIOD;
            flight.observe(reading(last_height.max(0.02), 0.0, now));
            match flight.tick(now) {
                Setpoint::Hover(Hover { height, .. }) | Setpoint::Level(Lean { height, .. }) => {
                    assert!(height <= last_height);
                    last_height = height;
                }
                Setpoint::Stop => stops += 1,
                Setpoint::None => {}
                Setpoint::Position(_) => panic!("no position reading, so no spot to hold"),
            }
        }
        assert_eq!(stops, usize::from(STOP_REPEATS));
        assert_eq!(flight.phase(), FlightPhase::Disarmed);
        assert!(!flight.failsafe_tripped());
        assert_eq!(flight.cutout(), None, "a normal landing is not a cutout");
    }

    #[test]
    fn landing_before_leaving_the_ground_just_stops() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.arm(start);
        flight.take_off(start).unwrap();
        flight.land(start).unwrap();
        assert_eq!(flight.tick(start), Setpoint::Stop);
        assert!(!flight.failsafe_tripped());
    }

    #[test]
    fn a_quiet_caller_lands_the_drone() {
        let (mut flight, now) = flying(Instant::now());
        let later = now + Duration::from_secs(1);
        flight.observe(reading(0.3, 0.0, later));
        flight.tick(later);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.failsafe_tripped());
    }

    #[test]
    fn a_quiet_caller_disarms_on_the_ground() {
        let now = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), now);
        flight.arm(now);
        flight.tick(now + Duration::from_secs(1));
        assert_eq!(flight.phase(), FlightPhase::Disarmed);
    }

    #[test]
    fn stop_cuts_the_motors_from_the_air() {
        let (mut flight, now) = flying(Instant::now());
        flight.stop();
        assert_eq!(flight.tick(now), Setpoint::Stop);
        assert!(!flight.is_armed());
        assert_eq!(flight.cutout(), Some(Cutout::Commanded));
        assert_eq!(flight.disarm(), Ok(()));
    }

    #[test]
    fn disarm_is_refused_in_the_air() {
        let (mut flight, _) = flying(Instant::now());
        assert_eq!(flight.disarm(), Err(FlightError::AlreadyFlying));
    }

    /// Takes off with this config from the origin facing along x, and gets clear of the floor at 0.3 m.
    fn flying_with(config: FlightConfig) -> (Flight, Instant) {
        let start = Instant::now();
        let mut flight = Flight::new(config, start);
        flight.observe(placed(0.0, 0.0, 0.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        let now = start + PERIOD;
        flight.observe(placed(0.0, 0.0, 0.0, 0.3, now));
        flight.tick(now);
        assert_eq!(flight.phase(), FlightPhase::Flying);
        (flight, now)
    }

    fn at(flight: &mut Flight, now: &mut Instant, x: f32, y: f32) -> Setpoint {
        *now += PERIOD;
        flight.check_in(*now);
        flight.observe(placed(x, y, 0.0, 0.3, *now));
        flight.tick(*now)
    }

    #[test]
    fn steering_further_than_the_fence_is_not_a_drift_but_stops_at_the_room_limit() {
        let (mut flight, mut now) = flying_with(FlightConfig::default());
        let forward = Motion {
            forward: 0.3,
            ..Motion::STILL
        };
        for x in [0.2, 0.6, 0.9] {
            flight.command(forward, now).unwrap();
            let asked = hover(at(&mut flight, &mut now, x, 0.0));
            assert_eq!(asked.vx, 0.3);
            assert_eq!(flight.phase(), FlightPhase::Flying, "at {x}");
        }
        flight.command(forward, now).unwrap();
        let held = position(at(&mut flight, &mut now, 1.02, 0.0));
        assert_eq!(held.x, 1.02, "held at the limit rather than flown past");
        let back = Motion {
            forward: -0.3,
            ..Motion::STILL
        };
        flight.command(back, now).unwrap();
        assert_eq!(hover(at(&mut flight, &mut now, 1.02, 0.0)).vx, -0.3);
    }

    #[test]
    fn steering_can_end_by_gliding_back() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            after_steering: AfterSteering::Return,
            ..FlightConfig::default()
        });
        let left = Motion {
            left: 0.3,
            ..Motion::STILL
        };
        flight.command(left, now).unwrap();
        at(&mut flight, &mut now, 0.0, 0.5);
        flight.command(Motion::STILL, now).unwrap();
        assert_eq!(position(at(&mut flight, &mut now, 0.0, 0.5)).y, 0.5);
        let goal = flight.goal().unwrap();
        assert_eq!((goal.spot.x, goal.spot.y), (0.0, 0.0));
        assert!(position(at(&mut flight, &mut now, 0.0, 0.5)).y < 0.5);
    }

    #[test]
    fn height_only_leans_and_needs_no_position() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            hold: HoldMode::Level,
            lean_left: 1.0,
            ..FlightConfig::default()
        });
        assert_eq!(flight.spot(), None);
        let full = Motion {
            forward: 0.3,
            ..Motion::STILL
        };
        flight.command(full, now).unwrap();
        let Setpoint::Level(lean) = at(&mut flight, &mut now, 0.0, 0.0) else {
            panic!("only level");
        };
        assert!(near(lean.forward, 4.0) && near(lean.left, 1.0) && lean.height == 0.3);
        assert_eq!(
            flight.step(Step {
                forward: 0.1,
                ..Step::default()
            }),
            Err(FlightError::NoSpot)
        );
        // However far off the position claims to be, it neither lands nor loses its steering.
        for x in [1.3, 5.0, 50.0] {
            flight.command(full, now).unwrap();
            let Setpoint::Level(lean) = at(&mut flight, &mut now, x, 0.0) else {
                panic!("only level");
            };
            assert!(near(lean.forward, 4.0));
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
    }

    /// A reading 30 cm up with this shutter and these jumps, the estimate claiming to be `x` from the spot.
    fn lit(shutter: f32, jumps: f32, x: f32, now: Instant) -> Telemetry {
        Telemetry {
            shutter: Some(shutter),
            flow_noise: Some(jumps),
            ..placed(x, 0.0, 0.0, 0.3, now)
        }
    }

    fn fly_lit(
        flight: &mut Flight,
        now: &mut Instant,
        periods: usize,
        shutter: f32,
        jumps: f32,
    ) -> Setpoint {
        let mut sent = Setpoint::None;
        for _ in 0..periods {
            *now += PERIOD;
            flight.check_in(*now);
            flight.observe(lit(shutter, jumps, 0.0, *now));
            sent = flight.tick(*now);
        }
        sent
    }

    #[test]
    fn a_floor_too_dark_lands_level_without_believing_the_position() {
        let (mut flight, mut now) = holding(Instant::now());
        let sent = fly_lit(&mut flight, &mut now, 20, 8191.0, 14.0);
        assert!(matches!(sent, Setpoint::Level(_)), "not believed: {sent:?}");
        assert_eq!(flight.phase(), FlightPhase::Flying, "a moment is fine");
        let sent = fly_lit(&mut flight, &mut now, 10, 8191.0, 14.0);
        assert!(matches!(sent, Setpoint::Level(_)), "{sent:?}");
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.too_dark());

        // The position running away changes nothing, nor does a better picture: it comes down level to the end.
        now += PERIOD;
        flight.check_in(now);
        flight.observe(lit(2000.0, 1.0, 9.0, now));
        assert!(matches!(flight.tick(now), Setpoint::Level(_)));
        assert_eq!((flight.drifted(), flight.strayed()), (None, None));
        for _ in 0..200 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(placed(9.0, 0.0, 0.0, 0.03, now));
            flight.tick(now);
        }
        assert_eq!(flight.phase(), FlightPhase::Disarmed);
        assert_eq!((flight.cutout(), flight.too_dark()), (None, true));
        flight.arm(now);
        assert!(!flight.too_dark(), "forgotten by the next flight");
    }

    #[test]
    fn passing_shade_or_a_dark_but_clean_picture_does_not_land() {
        let (mut flight, mut now) = holding(Instant::now());
        for _ in 0..6 {
            fly_lit(&mut flight, &mut now, 20, 8191.0, 14.0);
            fly_lit(&mut flight, &mut now, 2, 3000.0, 2.0);
        }
        fly_lit(&mut flight, &mut now, 60, 8191.0, 3.0);
        fly_lit(&mut flight, &mut now, 60, 2000.0, 14.0);
        assert_eq!(flight.phase(), FlightPhase::Flying);
    }

    #[test]
    fn landing_in_the_dark_can_be_turned_off_and_height_only_does_not_need_it() {
        for config in [
            FlightConfig {
                land_when_dark: false,
                ..Default::default()
            },
            FlightConfig {
                hold: HoldMode::Level,
                ..Default::default()
            },
        ] {
            let (mut flight, mut now) = flying_with(config);
            fly_lit(&mut flight, &mut now, 100, 8191.0, 14.0);
            assert_eq!(flight.phase(), FlightPhase::Flying);
            assert!(!flight.too_dark());
        }
    }

    #[test]
    fn in_the_dark_steering_leans_the_drone_and_a_new_spot_is_taken_in_the_light() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            land_when_dark: false,
            ..Default::default()
        });
        fly_lit(&mut flight, &mut now, 15, 8191.0, 14.0);
        let back = Motion {
            forward: -flight.config().speed_limit,
            ..Motion::STILL
        };
        // However far the estimate claims to have gone, even past the room limit, it leans the way it is steered.
        for step in 0..50 {
            now += PERIOD;
            flight.command(back, now).unwrap();
            flight.observe(lit(8191.0, 14.0, -0.1 * step as f32, now));
            let Setpoint::Level(lean) = flight.tick(now) else {
                panic!("believed the flow");
            };
            assert!(near(lean.forward, -flight.config().steer_lean));
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        assert_eq!((flight.drifted(), flight.strayed()), (None, None));

        let seen = |flight: &mut Flight, now: &mut Instant, periods: usize| {
            let mut sent = Setpoint::None;
            for _ in 0..periods {
                *now += PERIOD;
                flight.check_in(*now);
                flight.observe(lit(2000.0, 2.0, 3.0, *now));
                sent = flight.tick(*now);
            }
            sent
        };
        let sent = seen(&mut flight, &mut now, 40);
        assert!(matches!(sent, Setpoint::Level(_)), "not yet: {sent:?}");
        let held = position(seen(&mut flight, &mut now, 30));
        assert!(near(held.x, 3.0), "the spot is where it is now");
        assert_eq!(flight.phase(), FlightPhase::Flying);
    }

    #[test]
    fn landing_when_asked_in_the_dark_also_goes_level() {
        let (mut flight, mut now) = holding(Instant::now());
        flight.land(now).unwrap();
        let sent = fly_lit(&mut flight, &mut now, 30, 8191.0, 14.0);
        assert!(matches!(sent, Setpoint::Level(_)), "{sent:?}");
    }

    #[test]
    fn without_the_flow_only_the_height_is_held_and_the_position_is_not_believed() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.set_flow_used(false);
        flight.observe(placed(0.0, 0.0, 0.0, 0.02, start));
        flight.arm(start);
        flight.take_off(start).unwrap();
        let mut now = start;
        for _ in 0..5 {
            let asked = at(&mut flight, &mut now, 5.0, 5.0);
            assert!(matches!(asked, Setpoint::Level(_)));
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
    }

    #[test]
    fn the_laptop_steers_back_to_the_spot_and_hands_over_when_the_flow_stops() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            hold: HoldMode::Laptop,
            ..FlightConfig::default()
        });
        let mut asked = Setpoint::None;
        for n in 0..25 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(Telemetry {
                flow_sum_x: Some(n as f32 * 6.),
                flow_sum_y: Some(0.),
                flow_ms: Some(n * 20),
                gyro_x: Some(0.),
                gyro_y: Some(0.),
                flow_quality: Some(100.),
                flow_at: Some(now),
                ..placed(0.0, 0.0, 0.0, 0.3, now)
            });
            asked = flight.tick(now);
        }
        let back = hover(asked);
        assert!(back.vx < -0.1 && back.vy.abs() < 1e-4, "{back:?}");
        // Only the flow stops; the rest of the telemetry goes on.
        for _ in 0..11 {
            asked = at(&mut flight, &mut now, 0.0, 0.0);
        }
        assert_eq!(position(asked).x, 0.0);
        assert!(flight.laptop_fallback());
        // A new burst cannot silently bring back a track with missing displacement.
        for n in 0..6 {
            now += PERIOD;
            flight.check_in(now);
            flight.observe(Telemetry {
                flow_sum_x: Some(n as f32 * 6.),
                flow_sum_y: Some(0.),
                flow_ms: Some(900 + n * 20),
                flow_at: Some(now),
                gyro_x: Some(0.),
                gyro_y: Some(0.),
                flow_quality: Some(100.),
                ..placed(0.0, 0.0, 0.0, 0.3, now)
            });
            assert_eq!(position(flight.tick(now)).x, 0.);
        }
        assert!(flight.reckoned().is_some());
    }

    #[test]
    fn a_gentle_takeoff_lifts_off_low_then_climbs() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            gentle_climb: true,
            takeoff_height: 0.5,
            ..FlightConfig::default()
        });
        assert!(flight.target_height() < 0.21);
        for _ in 0..70 {
            at(&mut flight, &mut now, 0.0, 0.0);
        }
        assert_eq!(flight.target_height(), 0.5);
    }

    #[test]
    fn lands_by_itself_when_the_time_is_up() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            auto_land: Duration::from_secs(1),
            ..FlightConfig::default()
        });
        for _ in 0..48 {
            at(&mut flight, &mut now, 0.0, 0.0);
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        at(&mut flight, &mut now, 0.0, 0.0);
        assert_eq!(flight.phase(), FlightPhase::Landing);
        assert!(flight.time_up() && !flight.failsafe_tripped());
    }

    #[test]
    fn a_route_goes_corner_to_corner_and_settles_at_each() {
        let (mut flight, mut now) = flying_with(FlightConfig::default());
        let side = |forward: f32, left: f32| Step {
            forward,
            left,
            ..Step::default()
        };
        assert_eq!(
            flight.fly_route(&[side(0.5, 0.0), side(0.9, 0.0)], now),
            Err(FlightError::PastLimit)
        );
        assert_eq!(flight.goal(), None, "refused whole");
        let square = [
            side(0.0, -0.4),
            side(0.4, 0.0),
            side(0.0, 0.4),
            side(-0.4, 0.0),
        ];
        flight.fly_route(&square, now).unwrap();
        let mut corners = vec![];
        let mut last = flight.route();
        let mut here = (0.0, 0.0);
        for _ in 0..1000 {
            let held = position(at(&mut flight, &mut now, here.0, here.1));
            here = (held.x, held.y);
            if flight.route() != last {
                last = flight.route();
                corners.push(here);
            }
        }
        assert_eq!(flight.route(), None);
        assert_eq!(corners.len(), 4);
        // The spot has already begun the next side when the corner is noticed.
        for (corner, (x, y)) in
            corners
                .iter()
                .zip([(0.0, -0.4), (0.4, -0.4), (0.4, 0.0), (0.0, 0.0)])
        {
            assert!((corner.0 - x).hypot(corner.1 - y) < 0.01, "{corners:?}");
        }
    }

    #[test]
    fn a_route_that_gets_stuck_is_given_up() {
        let (mut flight, mut now) = flying_with(FlightConfig {
            leg_timeout: Duration::from_secs(2),
            ..FlightConfig::default()
        });
        let forward = Step {
            forward: 0.5,
            ..Step::default()
        };
        flight.fly_route(&[forward], now).unwrap();
        for _ in 0..110 {
            at(&mut flight, &mut now, 0.0, 0.0);
        }
        assert!(flight.route_abandoned() && flight.route().is_none());
        assert_eq!(flight.phase(), FlightPhase::Flying);
    }

    #[test]
    fn a_dry_run_works_everything_out_but_only_ever_sends_stop() {
        let start = Instant::now();
        let mut flight = Flight::new(FlightConfig::default(), start);
        flight.set_dry_run(true).unwrap();
        flight.arm(start);
        let mut now = start;
        flight.observe(placed(0.0, 0.0, 0.0, 0.02, now));
        flight.take_off(now).unwrap();
        for _ in 0..60 {
            assert_eq!(at(&mut flight, &mut now, 0.0, 0.0), Setpoint::Stop);
        }
        assert_eq!(flight.phase(), FlightPhase::Flying);
        assert!(matches!(flight.wanted(), Setpoint::Position(_)));
        assert_eq!(flight.set_dry_run(false), Err(FlightError::AlreadyFlying));
        assert_eq!(
            flight.configure(FlightConfig::default()),
            Err(FlightError::AlreadyFlying)
        );
    }

    #[test]
    fn settings_are_kept_within_safe_limits() {
        let mut flight = Flight::new(FlightConfig::default(), Instant::now());
        flight
            .configure(FlightConfig {
                takeoff_height: 9.0,
                speed_limit: f32::NAN,
                trim_left: -2.0,
                room_limit: 0.0,
                ..FlightConfig::default()
            })
            .unwrap();
        let config = flight.config();
        assert_eq!(config.takeoff_height, config.max_height);
        assert_eq!(config.speed_limit, 0.3);
        assert_eq!((config.trim_left, config.room_limit), (-0.15, 0.3));
    }
}
