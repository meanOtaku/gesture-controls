//! Laptop comparison track. Integrate differences of the firmware's body-axis
//! counters on the drone clock, then rotate into the same world frame as Spot.
//! This shares the onboard optical sensor and is not an absolute reference.

use std::time::{Duration, Instant};

use super::log::Telemetry;

/// How strongly a controller reacts: to the error, to the error built up over time, and to how fast it changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gains {
    pub p: f32,
    pub i: f32,
    pub d: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReckoningConfig {
    /// The share of the newest reading in each speed, from 0 to 1. The rest is the one before.
    pub smoothing: f32,
    /// Slower than this counts as standing still, in metres a second. A slow enough drift is then never seen.
    pub still_below: f32,
    /// While standing still the position is pulled towards the spot by this share each second.
    pub pull_back: f32,
    /// The position starts again from the spot after this long. Zero never does.
    pub restart_every: Duration,
    /// The most the position may be from where it was counted from, in metres.
    pub farthest: f32,
    /// Multiplies every speed, to match a measured distance.
    pub scale: f32,
    /// Turns the flow round, for a module fitted the other way.
    pub invert: bool,
    /// Work the speed out from the height, as the same movement looks smaller from higher up.
    pub use_height: bool,
    /// The speed for one count of flow, in centimetres a second, when the height is not used.
    pub flat_scale: f32,
    pub position: Gains,
    pub speed: Gains,
    /// The fastest correction asked for, in metres a second.
    pub limit: f32,
}

impl Default for ReckoningConfig {
    fn default() -> Self {
        Self {
            smoothing: 0.85,
            still_below: 0.005,
            pull_back: 0.004,
            restart_every: Duration::from_secs(90),
            farthest: 2.0,
            scale: 1.0,
            invert: false,
            use_height: true,
            flat_scale: 4.4,
            position: Gains {
                p: 1.0,
                i: 0.03,
                d: 0.0,
            },
            speed: Gains {
                p: 0.7,
                i: 0.01,
                d: 0.0,
            },
            // The script allows 0.7, which is a lot in a small room.
            limit: 0.3,
        }
    }
}

/// The installed Kalman model uses 4.2 degrees per 30 counts. This is a
/// nominal optical scale, not a measurement of this individual module.
const RAD_PER_COUNT: f32 = 4.2 * std::f32::consts::PI / (180.0 * 30.0);
const MAX_GAP: Duration = Duration::from_millis(100);
const MAX_SPEED: f32 = 2.0;

#[derive(Clone, Copy, Debug)]
struct Sample {
    ms: u32,
    sums: [f32; 2],
    gyro: [f32; 2],
    yaw: f32,
    height: f32,
    calibration: [f32; 3],
    restarts: Option<f32>,
}

impl Sample {
    fn read(t: &Telemetry) -> Option<Self> {
        let roll = t.roll?.to_radians();
        let pitch = t.pitch?.to_radians();
        let vertical = roll.cos() * pitch.cos();
        let z = t.z?;
        let yaw = t.yaw?;
        let sums = [t.flow_sum_x?, t.flow_sum_y?];
        let gyro = [t.gyro_x?.to_radians(), t.gyro_y?.to_radians()];
        let [sx, sy, g] = t.flow_calibration.unwrap_or([1., 1., 1.25]);
        if !yaw.is_finite()
            || !(0.7..=1.3).contains(&sx)
            || !(0.7..=1.3).contains(&sy)
            || !(0.5..=1.5).contains(&g)
            || !sums.iter().chain(&gyro).all(|v| v.is_finite())
            || !(0.1..4.).contains(&z)
            || !(0.7..=1.).contains(&vertical)
            || !(10.0..=255.0).contains(&t.flow_quality?)
            || t.tof_age_ms.is_some_and(|age| !(0.0..=150.).contains(&age))
        {
            return None;
        }
        Some(Self {
            ms: t.flow_ms?,
            sums,
            gyro,
            yaw,
            height: z / vertical,
            calibration: [sx, sy, g],
            restarts: t.flow_restarts,
        })
    }

    fn movement(self, prev: Self, config: &ReckoningConfig) -> Option<(f32, f32, f32)> {
        let ms = self.ms.wrapping_sub(prev.ms) & 0xff_ffff;
        if !(1..=100).contains(&ms)
            || self.restarts != prev.restarts
            || self.calibration != prev.calibration
        {
            return None;
        }
        let dt = ms as f32 * 0.001;
        let [sx, sy, g] = self.calibration;
        let sign = if config.invert { -1. } else { 1. };
        // sumX and sumY already include the mounting transform (-deltaY,-deltaX).
        // Solve the two observation equations in kalmanCoreUpdateWithFlow.
        let forward = sign * (self.sums[0] - prev.sums[0]) * sx * RAD_PER_COUNT
            + g * 0.5 * (self.gyro[1] + prev.gyro[1]) * dt;
        let left = sign * (self.sums[1] - prev.sums[1]) * sy * RAD_PER_COUNT
            - g * 0.5 * (self.gyro[0] + prev.gyro[0]) * dt;
        let metres = config.scale
            * if config.use_height {
                (self.height + prev.height) * 0.5
            } else {
                // Preserve the old cm/s at one count per 10 ms setting as distance/count.
                config.flat_scale * 0.0001 / RAD_PER_COUNT
            };
        let turn = (self.yaw - prev.yaw + 180.).rem_euclid(360.) - 180.;
        let (sin, cos) = (prev.yaw + 0.5 * turn).to_radians().sin_cos();
        let x = metres * (forward * cos - left * sin);
        let y = metres * (forward * sin + left * cos);
        (x.hypot(y) <= MAX_SPEED * dt).then_some((x, y, dt))
    }
}

const POSITION_WINDUP: f32 = 0.1;
const SPEED_WINDUP: f32 = 0.05;
/// This close to the spot and still moving, corrections are softened so it does not overshoot.
const NEAR: f32 = 0.1;
const NEAR_AND_FASTER_THAN: f32 = 0.05;
const SOFTER: f32 = 0.8;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Axis {
    built_up: f32,
    last: f32,
}

impl Axis {
    fn run(&mut self, gains: Gains, error: f32, windup: f32, elapsed: f32) -> f32 {
        self.built_up = (self.built_up + error * elapsed).clamp(-windup, windup);
        let change = if elapsed > 0.0 {
            (error - self.last) / elapsed
        } else {
            0.0
        };
        self.last = error;
        error * gains.p + self.built_up * gains.i + change * gains.d
    }
}

/// What this computer makes of the flow, in metres and metres a second, in the drone's map frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reckoned {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    /// The last correction asked for, forward and left as the drone faces.
    pub correction: (f32, f32),
}

#[derive(Debug, Default)]
pub struct Reckoning {
    now: Reckoned,
    origin: (f32, f32),
    last_raw: (f32, f32),
    seen: Option<Instant>,
    previous: Option<Sample>,
    clear: bool,
    valid: bool,
    restarted_at: Option<Instant>,
    /// Forward and left parts of each controller, in the map frame.
    position: [Axis; 2],
    speed: [Axis; 2],
}

impl Reckoning {
    /// `None` until the flow has been seen.
    pub fn reckoned(&self) -> Option<Reckoned> {
        self.valid.then_some(self.now)
    }

    /// Counts from here on, and forgets what the controllers built up.
    pub fn restart(&mut self, x: f32, y: f32, now: Instant) {
        self.now = Reckoned {
            x,
            y,
            ..Reckoned::default()
        };
        self.origin = (x, y);
        self.previous = None;
        self.valid = false;
        self.last_raw = (0.0, 0.0);
        self.restarted_at = Some(now);
        self.position = Default::default();
        self.speed = Default::default();
    }

    fn invalidate(&mut self) {
        self.previous = None;
        self.valid = false;
        self.now.vx = 0.;
        self.now.vy = 0.;
        self.now.correction = (0., 0.);
        self.last_raw = (0., 0.);
        self.position = Default::default();
        self.speed = Default::default();
    }

    /// Adds the newest flow reading, once. `spot` is what the position is pulled to while standing still.
    pub fn observe(
        &mut self,
        config: &ReckoningConfig,
        telemetry: &Telemetry,
        spot: Option<(f32, f32)>,
        now: Instant,
    ) {
        let fresh = telemetry.navigation_fresh(now, Duration::from_millis(150));
        if !fresh || !telemetry.range.is_some_and(|r| (0.10..4.).contains(&r)) {
            self.clear = false;
        } else if telemetry.range.is_some_and(|r| r >= 0.15) {
            self.clear = true;
        }
        let Some(at) = telemetry
            .flow_at
            .filter(|at| *at <= now && now.duration_since(*at) <= MAX_GAP && self.clear)
        else {
            self.invalidate();
            return;
        };
        if self.seen == Some(at)
            || self
                .previous
                .is_some_and(|sample| Some(sample.ms) == telemetry.flow_ms)
        {
            return;
        }
        if self
            .seen
            .is_some_and(|last| at < last || at.duration_since(last) > MAX_GAP)
        {
            self.invalidate();
        }
        self.seen = Some(at);
        let Some(sample) = Sample::read(telemetry) else {
            self.invalidate();
            return;
        };
        let Some(prev) = self.previous.replace(sample) else {
            return;
        };
        let Some((dx, dy, elapsed)) = sample.movement(prev, config) else {
            self.invalidate();
            return;
        };
        self.valid = true;
        if let Some(every) = (!config.restart_every.is_zero()).then_some(config.restart_every) {
            let since = *self.restarted_at.get_or_insert(now);
            if now.saturating_duration_since(since) >= every {
                let (x, y) = spot.unwrap_or(self.origin);
                (self.now.x, self.now.y) = (x, y);
                self.origin = (x, y);
                self.restarted_at = Some(now);
            }
        }
        let raw = (dx / elapsed, dy / elapsed);
        let smooth = |new: f32, last: f32| {
            let speed = new * config.smoothing + last * (1.0 - config.smoothing);
            if speed.is_finite() && speed.abs() >= config.still_below {
                speed
            } else {
                0.0
            }
        };
        self.now.vx = smooth(raw.0, self.last_raw.0);
        self.now.vy = smooth(raw.1, self.last_raw.1);
        self.last_raw = raw;
        // Smooth velocity for damping only. Displacement already covers
        // the exact counter interval, including skipped packets.
        if raw.0.hypot(raw.1) >= config.still_below {
            self.now.x += dx;
            self.now.y += dy;
        }
        let (to_x, to_y) = spot.unwrap_or(self.origin);
        if self.now.vx.hypot(self.now.vy) < config.still_below * 2.0 {
            self.now.x += (to_x - self.now.x) * config.pull_back * elapsed;
            self.now.y += (to_y - self.now.y) * config.pull_back * elapsed;
        }
        let far = config.farthest;
        self.now.x = self.now.x.clamp(self.origin.0 - far, self.origin.0 + far);
        self.now.y = self.now.y.clamp(self.origin.1 - far, self.origin.1 + far);
    }

    /// The speeds to ask for to get back to the spot, forward and left as the drone faces.
    pub fn correct(
        &mut self,
        config: &ReckoningConfig,
        spot: (f32, f32),
        yaw: f32,
        elapsed: f32,
    ) -> (f32, f32) {
        let errors = [spot.0 - self.now.x, spot.1 - self.now.y];
        let speeds = [self.now.vx, self.now.vy];
        let mut wanted = [0.0f32; 2];
        for axis in 0..2 {
            wanted[axis] =
                self.position[axis].run(config.position, errors[axis], POSITION_WINDUP, elapsed)
                    + self.speed[axis].run(config.speed, -speeds[axis], SPEED_WINDUP, elapsed);
        }
        if errors[0].hypot(errors[1]) < NEAR && speeds[0].hypot(speeds[1]) > NEAR_AND_FASTER_THAN {
            wanted = wanted.map(|speed| speed * SOFTER);
        }
        let (sin, cos) = yaw.to_radians().sin_cos();
        let limit = config.limit;
        let bounded = |speed: f32| {
            if speed.is_finite() {
                speed.clamp(-limit, limit)
            } else {
                0.0
            }
        };
        self.now.correction = (
            bounded(wanted[0] * cos + wanted[1] * sin),
            bounded(-wanted[0] * sin + wanted[1] * cos),
        );
        self.now.correction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: Duration = Duration::from_millis(20);

    fn flow(forward: f32, left: f32, yaw: f32, ms: u32, at: Instant) -> Telemetry {
        Telemetry {
            flow_sum_x: Some(forward),
            flow_sum_y: Some(left),
            flow_ms: Some(ms),
            updated_at: Some(at),
            range: Some(0.3),
            flow_quality: Some(60.),
            roll: Some(0.),
            pitch: Some(0.),
            gyro_x: Some(0.),
            gyro_y: Some(0.),
            flow_at: Some(at),
            z: Some(0.3),
            yaw: Some(yaw),
            ..Telemetry::default()
        }
    }

    fn run(config: &ReckoningConfig, dx: f32, dy: f32, yaw: f32, readings: u32) -> Reckoned {
        let start = Instant::now();
        let mut reckoning = Reckoning::default();
        reckoning.restart(0.0, 0.0, start);
        for n in 0..readings {
            let at = start + EVERY * n;
            reckoning.observe(
                config,
                &flow(-dy * n as f32, -dx * n as f32, yaw, n * 20, at),
                None,
                at,
            );
        }
        reckoning.reckoned().unwrap()
    }

    #[test]
    fn cumulative_counts_match_the_firmware_axes_and_scale() {
        let config = ReckoningConfig::default();
        // 100 counts over one second at 30 cm with 4.2 degrees per 30 counts.
        let expected = 0.073_303_83;
        let forward = run(&config, 0.0, -2.0, 0.0, 51);
        assert!((forward.vx - expected).abs() < 1e-4, "{forward:?}");
        // A second of it. The first reading has nothing to be joined to.
        assert!((forward.x - expected).abs() < 2e-3, "{forward:?}");
        assert!(forward.y.abs() < 1e-6);
        let left = run(&config, -2.0, 0.0, 0.0, 51);
        assert!((left.y - expected).abs() < 2e-3 && left.x.abs() < 1e-6);
        // Facing left, forward is +y.
        let turned = run(&config, 0.0, -2.0, 90.0, 51);
        assert!((turned.y - expected).abs() < 2e-3 && turned.x.abs() < 1e-4);
    }

    #[test]
    fn without_the_height_every_count_is_worth_the_same() {
        let config = ReckoningConfig {
            use_height: false,
            ..ReckoningConfig::default()
        };
        assert!((run(&config, 0.0, -2.0, 0.0, 10).vx - 0.044).abs() < 1e-5);
    }

    #[test]
    fn duplicate_gap_reset_and_bad_height_cannot_create_motion() {
        let cfg = ReckoningConfig::default();
        let mut track = Reckoning::default();
        let start = Instant::now();
        for (ms, x) in [(0, 500.), (20, 510.), (20, 510.)] {
            let t = start + Duration::from_millis(ms);
            track.observe(&cfg, &flow(x, 0., 0., ms as u32, t), None, t);
        }
        let later = start + Duration::from_millis(25);
        track.observe(&cfg, &flow(510., 0., 0., 20, later), None, later);
        let x = track.reckoned().unwrap().x;
        assert!((x - 10. * 0.3 * RAD_PER_COUNT).abs() < 1e-6);
        for (ms, sum, range) in [
            (200, 700., 0.3),
            (220, 0., 0.3),
            (240, 1., 0.03),
            (260, 2., 0.12),
            (280, 3., 0.3),
        ] {
            let t = start + Duration::from_millis(ms);
            let mut sample = flow(sum, 0., 0., ms as u32, t);
            sample.range = Some(range);
            track.observe(&cfg, &sample, None, t);
            assert!(track.reckoned().is_none());
        }
    }

    #[test]
    fn clock_wrap_jitter_and_packet_loss_preserve_distance() {
        let cfg = ReckoningConfig::default();
        let mut track = Reckoning::default();
        let start = Instant::now();
        for (host, stamp, counts) in [(0, 0xffffec, 0.), (38, 0, 4.), (41, 40, 12.), (85, 60, 16.)]
        {
            let at = start + Duration::from_millis(host);
            track.observe(&cfg, &flow(counts, 0., 0., stamp, at), None, at);
        }
        let actual = track.reckoned().unwrap();
        assert!((actual.x - 16. * 0.3 * RAD_PER_COUNT).abs() < 1e-6);
        assert!((actual.vx - 200. * 0.3 * RAD_PER_COUNT).abs() < 1e-6);
    }

    #[test]
    fn pure_tilt_cancels_and_heading_wrap_uses_short_arc() {
        let cfg = ReckoningConfig::default();
        let start = Instant::now();
        let mut a = flow(0., 0., 179., 0, start);
        a.gyro_x = Some(14.);
        a.gyro_y = Some(28.);
        a.flow_calibration = Some([1., 1., 1.]);
        let b = Telemetry {
            flow_ms: Some(20),
            yaw: Some(-179.),
            flow_sum_x: Some(-4.),
            flow_sum_y: Some(2.),
            ..a
        };
        let (dx, dy, _) = Sample::read(&b)
            .unwrap()
            .movement(Sample::read(&a).unwrap(), &cfg)
            .unwrap();
        assert!(dx.hypot(dy) < 1e-6);
        let b = Telemetry {
            flow_sum_x: Some(6.),
            ..b
        };
        let (dx, dy, _) = Sample::read(&b)
            .unwrap()
            .movement(Sample::read(&a).unwrap(), &cfg)
            .unwrap();
        assert!((dx + 10. * 0.3 * RAD_PER_COUNT).abs() < 1e-6 && dy.abs() < 1e-6);
    }

    #[test]
    fn corrections_point_back_to_the_spot_as_the_drone_faces_and_are_limited() {
        let config = ReckoningConfig::default();
        let now = Instant::now();
        let mut reckoning = Reckoning::default();
        reckoning.restart(0.2, 0.0, now);
        let (forward, left) = reckoning.correct(&config, (0.0, 0.0), 0.0, 0.02);
        assert!((forward + 0.2).abs() < 0.01 && left.abs() < 1e-6);
        // Facing +y, the spot behind in x is now to the left.
        let (forward, left) = reckoning.correct(&config, (0.0, 0.0), 90.0, 0.02);
        assert!(forward.abs() < 1e-4 && (left - 0.2).abs() < 0.01, "{left}");
        let (forward, _) = reckoning.correct(&config, (9.0, 0.0), 0.0, 0.02);
        assert_eq!(forward, config.limit);
    }

    #[test]
    fn holds_a_pushed_drone_on_its_spot() {
        // A drone that simply flies at the speed asked for, with a steady push, watched by a perfect flow sensor.
        // With the script's threshold a drift slower than 5 mm a second would not be seen at all.
        let config = ReckoningConfig {
            still_below: 0.0,
            ..ReckoningConfig::default()
        };
        let start = Instant::now();
        let mut reckoning = Reckoning::default();
        reckoning.restart(0.0, 0.0, start);
        let (mut x, mut speed) = (0.0f32, 0.0f32);
        let mut counts = 0.;
        for n in 0..1500u32 {
            let at = start + EVERY * n;
            counts += speed * 0.02 / (0.3 * RAD_PER_COUNT);
            reckoning.observe(
                &config,
                &flow(counts, 0.0, 0.0, n * 20, at),
                Some((0.0, 0.0)),
                at,
            );
            let (forward, _) = reckoning.correct(&config, (0.0, 0.0), 0.0, 0.02);
            speed += (forward + 0.03 - speed) * 0.1;
            x += speed * 0.02;
            assert!(x.abs() < 0.1, "{x} after {n}");
        }
    }

    #[test]
    fn starts_again_from_the_spot_now_and_then() {
        let config = ReckoningConfig {
            restart_every: Duration::from_secs(1),
            ..ReckoningConfig::default()
        };
        let start = Instant::now();
        let mut reckoning = Reckoning::default();
        reckoning.restart(0.5, 0.0, start);
        let first = start + Duration::from_millis(981);
        reckoning.observe(&config, &flow(0., 0., 0., 981, first), None, first);
        let at = start + Duration::from_millis(1001);
        reckoning.observe(
            &config,
            &flow(0.0, 0.0, 0.0, 1001, at),
            Some((0.1, 0.2)),
            at,
        );
        let now = reckoning.reckoned().unwrap();
        assert_eq!((now.x, now.y), (0.1, 0.2));
    }
}
