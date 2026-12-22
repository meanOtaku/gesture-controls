//! Measures what the drone's sensors read while it sits still on the ground, then makes that spot home.
//!
//! The tilt comes from the raw accelerometer. The drone's own roll and pitch will not do: until it flies, the firmware
//! keeps pulling them towards level, so they read less than the real tilt.
//!
//! One measurement cannot tell a sloping floor from a sensor mounted at an angle. A second one, with the drone turned
//! half round on the same spot, can: the floor's share changes sign and the drone's own does not.

use std::time::{Duration, Instant};

use super::log::Telemetry;

const MEASURE_FOR: Duration = Duration::from_secs(3);
/// About 20 readings a second are expected.
const FEWEST_READINGS: usize = 20;
/// Turning faster than this, in degrees a second, is being handled and not sensor noise.
const MOVING: f32 = 15.0;
/// Higher than this, in metres, it is not on the ground.
const OFF_THE_GROUND: f32 = 0.15;
/// The estimate needs a moment after being reset, and is given up on after the longer one.
const SETTLE_FOR: Duration = Duration::from_secs(1);
const SETTLE_LIMIT: Duration = Duration::from_secs(4);
const AT_HOME: f32 = 0.1;
/// How far round counts as turned half round, in degrees.
const HALF_TURN: (f32, f32) = (135.0, 225.0);

/// Tilt, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    pub nose_up: f32,
    pub left_up: f32,
}

impl Tilt {
    /// From acceleration at rest, in g, which points straight up.
    fn of(x: f32, y: f32, z: f32) -> Option<Self> {
        let size = (x * x + y * y + z * z).sqrt();
        (size > 0.5).then(|| Self {
            nose_up: (x / size).asin().to_degrees(),
            left_up: (y / size).asin().to_degrees(),
        })
    }

    pub fn size(self) -> f32 {
        self.nose_up.hypot(self.left_up)
    }
}

/// Averages over one measurement. `None` is a sensor that sent nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundReading {
    pub tilt: Tilt,
    /// The gyro's average while still, in degrees a second. It should be nearly nothing.
    pub gyro: Option<f32>,
    /// Height of the distance sensor above the floor, in metres.
    pub range: Option<f32>,
    pub flow_quality: Option<f32>,
    /// The average size of the flow counts. Anything here is movement that is not there.
    pub flow_counts: Option<f32>,
    pub shutter: Option<f32>,
    pub brightest: Option<f32>,
    /// How far the position estimate wandered while measuring, in metres.
    pub wandered: Option<f32>,
    pub battery: Option<f32>,
}

/// What two measurements, half a turn apart, say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Separated {
    /// The floor, as the drone faced for the first measurement.
    pub floor: Tilt,
    /// The drone's own sensor.
    pub drone: Tilt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundStage {
    Idle,
    Measuring,
    /// Waiting for the estimate to come back at 0, 0.
    Settling,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundStatus {
    pub stage: GroundStage,
    pub first: Option<GroundReading>,
    pub separated: Option<Separated>,
    /// Why the last measurement came to nothing.
    pub failed: Option<&'static str>,
    /// Whether the estimate came back at 0, 0. `None` until that is known.
    pub home_set: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundAction {
    ResetEstimate,
    /// All done; `true` if home is set.
    Done(bool),
}

#[derive(Debug)]
pub struct GroundCheck {
    stage: GroundStage,
    since: Instant,
    turned_round: bool,
    readings: Vec<Telemetry>,
    first: Option<GroundReading>,
    separated: Option<Separated>,
    failed: Option<&'static str>,
    home_set: Option<bool>,
    /// How far it has turned since the first measurement, in degrees.
    turned: f32,
    seen: Instant,
}

impl GroundCheck {
    pub fn new(now: Instant) -> Self {
        Self {
            stage: GroundStage::Idle,
            since: now,
            turned_round: false,
            readings: Vec::new(),
            first: None,
            separated: None,
            failed: None,
            home_set: None,
            turned: 0.0,
            seen: now,
        }
    }

    pub fn status(&self) -> GroundStatus {
        GroundStatus {
            stage: self.stage,
            first: self.first,
            separated: self.separated,
            failed: self.failed,
            home_set: self.home_set,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.stage != GroundStage::Idle
    }

    /// Starts measuring. With `turned_round` it is compared with the last one; otherwise it starts afresh.
    pub fn start(&mut self, turned_round: bool, now: Instant) {
        self.turned_round = turned_round && self.first.is_some();
        if !self.turned_round {
            self.first = None;
        }
        self.separated = None;
        self.failed = None;
        self.home_set = None;
        self.readings.clear();
        self.stage = GroundStage::Measuring;
        self.since = now;
    }

    /// Takes in what the drone last sent, as often as the link runs.
    pub fn observe(&mut self, telemetry: &Telemetry, now: Instant) -> Option<GroundAction> {
        let passed = now.saturating_duration_since(self.seen).as_secs_f32();
        self.seen = now;
        if self.first.is_some() {
            self.turned += telemetry.gyro_z.unwrap_or(0.0) * passed.min(0.2);
        }
        let waited = now.saturating_duration_since(self.since);
        // Count independent accelerometer samples, not unrelated log packets.
        let tracked = telemetry.block_at.iter().any(Option::is_some);
        let sample = |t: &Telemetry| if tracked { t.block_at[7] } else { t.updated_at };
        match self.stage {
            GroundStage::Idle => None,
            GroundStage::Measuring => {
                let new = telemetry.navigation_fresh(now, Duration::from_millis(500))
                    && sample(telemetry).is_some_and(|at| at >= self.since)
                    && self.readings.last().and_then(sample) != sample(telemetry);
                if new {
                    self.readings.push(*telemetry);
                }
                if waited < MEASURE_FOR {
                    return None;
                }
                match self.finish() {
                    Ok(()) => {
                        self.stage = GroundStage::Settling;
                        self.since = now;
                        Some(GroundAction::ResetEstimate)
                    }
                    Err(why) => {
                        self.failed = Some(why);
                        self.stage = GroundStage::Idle;
                        None
                    }
                }
            }
            GroundStage::Settling => {
                let position_at = if tracked {
                    telemetry.block_at[0]
                } else {
                    telemetry.updated_at
                };
                let home = position_at.is_some_and(|at| {
                    at > self.since
                        && now.saturating_duration_since(at) < Duration::from_millis(500)
                }) && matches!((telemetry.x, telemetry.y), (Some(x), Some(y)) if x.hypot(y) < AT_HOME);
                let done = (home && waited >= SETTLE_FOR) || waited >= SETTLE_LIMIT;
                done.then(|| {
                    self.stage = GroundStage::Idle;
                    self.home_set = Some(home);
                    GroundAction::Done(home)
                })
            }
        }
    }

    /// The drone could not be asked to reset its estimate, so there is nothing to wait for.
    pub fn could_not_reset(&mut self) {
        self.stage = GroundStage::Idle;
        self.home_set = Some(false);
    }

    fn finish(&mut self) -> Result<(), &'static str> {
        let readings = std::mem::take(&mut self.readings);
        if readings.len() < FEWEST_READINGS {
            return Err("too few readings came in: check the connection");
        }
        let turning = |t: &Telemetry| {
            [t.gyro_x, t.gyro_y, t.gyro_z]
                .into_iter()
                .flatten()
                .fold(0.0f32, |most, rate| most.max(rate.abs()))
        };
        if readings.iter().any(|t| turning(t) > MOVING) {
            return Err("it moved: leave it still for three seconds");
        }
        let mean = |pick: &dyn Fn(&Telemetry) -> Option<f32>| {
            let values: Vec<f32> = readings.iter().filter_map(pick).collect();
            (!values.is_empty()).then(|| values.iter().sum::<f32>() / values.len() as f32)
        };
        let range = mean(&|t| t.range);
        if range.is_some_and(|range| range > OFF_THE_GROUND) {
            return Err("it is not on the ground");
        }
        let (Some(x), Some(y), Some(z)) = (
            mean(&|t| t.raw_ax),
            mean(&|t| t.raw_ay),
            mean(&|t| t.raw_az),
        ) else {
            return Err("the drone does not send its accelerometer's readings");
        };
        let tilt = Tilt::of(x, y, z).ok_or("the accelerometer's readings make no sense")?;
        let gyro = match (
            mean(&|t| t.gyro_x),
            mean(&|t| t.gyro_y),
            mean(&|t| t.gyro_z),
        ) {
            (Some(x), Some(y), Some(z)) => Some((x * x + y * y + z * z).sqrt()),
            _ => None,
        };
        let place = |t: &Telemetry| Some((t.x?, t.y?));
        let start = readings.iter().find_map(place);
        let wandered = start.map(|(x0, y0)| {
            readings
                .iter()
                .filter_map(place)
                .fold(0.0f32, |most, (x, y)| most.max((x - x0).hypot(y - y0)))
        });
        let reading = GroundReading {
            tilt,
            gyro,
            range,
            flow_quality: mean(&|t| t.flow_quality),
            flow_counts: mean(&|t| Some(t.flow_dx?.abs().max(t.flow_dy?.abs()))),
            shutter: mean(&|t| t.shutter),
            brightest: mean(&|t| t.flow_brightest),
            wandered,
            battery: mean(&|t| t.battery),
        };
        match self.first {
            Some(first) if self.turned_round => {
                let turned = self.turned.rem_euclid(360.0);
                if !(HALF_TURN.0..=HALF_TURN.1).contains(&turned) {
                    return Err(
                        "it was not turned half round: turn it to face the other way on the same spot",
                    );
                }
                let half = |a: f32, b: f32| (a + b) / 2.0;
                self.separated = Some(Separated {
                    floor: Tilt {
                        nose_up: half(first.tilt.nose_up, -tilt.nose_up),
                        left_up: half(first.tilt.left_up, -tilt.left_up),
                    },
                    drone: Tilt {
                        nose_up: half(first.tilt.nose_up, tilt.nose_up),
                        left_up: half(first.tilt.left_up, tilt.left_up),
                    },
                });
            }
            _ => {
                self.first = Some(reading);
                self.turned = 0.0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(50);

    /// At rest with these tilts, in degrees.
    fn at_rest(nose_up: f32, left_up: f32) -> Telemetry {
        Telemetry {
            raw_ax: Some(nose_up.to_radians().sin()),
            raw_ay: Some(left_up.to_radians().sin()),
            raw_az: Some(nose_up.to_radians().cos() * left_up.to_radians().cos()),
            gyro_x: Some(0.1),
            gyro_y: Some(0.0),
            gyro_z: Some(0.0),
            range: Some(0.03),
            x: Some(2.0),
            y: Some(-9.0),
            ..Telemetry::default()
        }
    }

    struct Bench {
        check: GroundCheck,
        now: Instant,
    }

    impl Bench {
        fn new() -> Self {
            let now = Instant::now();
            Self {
                check: GroundCheck::new(now),
                now,
            }
        }

        fn run(&mut self, telemetry: Telemetry, steps: usize) -> Option<GroundAction> {
            let mut last = None;
            for _ in 0..steps {
                self.now += STEP;
                let sent = Telemetry {
                    updated_at: Some(self.now),
                    ..telemetry
                };
                if let Some(action) = self.check.observe(&sent, self.now) {
                    last = Some(action);
                }
            }
            last
        }

        fn measure(&mut self, turned_round: bool, telemetry: Telemetry) -> Option<GroundAction> {
            self.check.start(turned_round, self.now);
            self.run(telemetry, 61)
        }

        fn home(&mut self) -> Option<GroundAction> {
            let home = Telemetry {
                x: Some(0.01),
                y: Some(0.0),
                ..at_rest(0.0, 0.0)
            };
            self.run(home, 25)
        }
    }

    fn close(a: Tilt, nose_up: f32, left_up: f32) {
        assert!((a.nose_up - nose_up).abs() < 0.05, "{a:?}");
        assert!((a.left_up - left_up).abs() < 0.05, "{a:?}");
    }

    #[test]
    fn measures_the_tilt_then_sets_home() {
        let mut bench = Bench::new();
        assert_eq!(
            bench.measure(false, at_rest(2.0, -3.0)),
            Some(GroundAction::ResetEstimate)
        );
        close(bench.check.status().first.unwrap().tilt, 2.0, -3.0);
        assert!(bench.check.is_busy());
        assert_eq!(bench.home(), Some(GroundAction::Done(true)));
        assert!(!bench.check.is_busy());
        assert_eq!(bench.check.status().home_set, Some(true));
    }

    #[test]
    fn says_when_home_did_not_take() {
        let mut bench = Bench::new();
        bench.measure(false, at_rest(0.0, 0.0));
        assert_eq!(
            bench.run(at_rest(0.0, 0.0), 85),
            Some(GroundAction::Done(false))
        );
    }

    #[test]
    fn turning_it_round_tells_the_floor_from_the_drone() {
        let mut bench = Bench::new();
        // A floor 3° nose-up, and a sensor that reads 1° nose-up and 2° left-up when level.
        bench.measure(false, at_rest(4.0, 2.0));
        bench.home();
        let turning = Telemetry {
            gyro_z: Some(90.0),
            ..at_rest(0.0, 0.0)
        };
        bench.run(turning, 40);
        bench.measure(true, at_rest(-2.0, 2.0));
        let separated = bench.check.status().separated.unwrap();
        close(separated.floor, 3.0, 0.0);
        close(separated.drone, 1.0, 2.0);
    }

    #[test]
    fn a_second_measurement_without_turning_is_refused() {
        let mut bench = Bench::new();
        bench.measure(false, at_rest(4.0, 2.0));
        bench.home();
        assert_eq!(bench.measure(true, at_rest(4.0, 2.0)), None);
        let status = bench.check.status();
        assert!(status.failed.unwrap().contains("half round"));
        assert!(
            status.first.is_some(),
            "the first one is kept for another go"
        );
        assert_eq!(status.separated, None);
    }

    #[test]
    fn moving_lifted_or_silent_comes_to_nothing() {
        let moving = Telemetry {
            gyro_x: Some(40.0),
            ..at_rest(0.0, 0.0)
        };
        let lifted = Telemetry {
            range: Some(0.3),
            ..at_rest(0.0, 0.0)
        };
        for (telemetry, why) in [(moving, "moved"), (lifted, "not on the ground")] {
            let mut bench = Bench::new();
            assert_eq!(bench.measure(false, telemetry), None);
            assert!(bench.check.status().failed.unwrap().contains(why));
        }
        // The same old reading over and over is not a measurement.
        let mut bench = Bench::new();
        bench.check.start(false, bench.now);
        let old = Telemetry {
            updated_at: Some(bench.now),
            ..at_rest(0.0, 0.0)
        };
        for _ in 0..61 {
            bench.now += STEP;
            bench.check.observe(&old, bench.now);
        }
        assert!(
            bench
                .check
                .status()
                .failed
                .unwrap()
                .contains("too few readings")
        );
    }
}
