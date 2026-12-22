//! Reads telemetry through the Crazyflie log service: find the variables we want in the drone's table of contents,
//! group them into log blocks, and ask the drone to stream those blocks.
//!
//! The steps run one request at a time, and each is sent again if no answer comes, since UDP loses packets. Firmware
//! of different ages answers either the newer table requests, with two-byte ids, or the older ones, with one-byte ids,
//! so the newer are tried first. Variables the drone does not have are left out rather than failing the rest. Time is
//! passed in, so all of it can be tested without waiting.

use std::time::{Duration, Instant};

use super::crtp::{Packet, Port};

const TOC: u8 = 0;
const CONTROL: u8 = 1;
const DATA: u8 = 2;

const TOC_GET_ITEM: u8 = 0;
const TOC_GET_INFO: u8 = 1;
const TOC_GET_ITEM_V2: u8 = 2;
const TOC_GET_INFO_V2: u8 = 3;

const CONTROL_CREATE_BLOCK: u8 = 0;
const CONTROL_START_BLOCK: u8 = 3;
const CONTROL_RESET: u8 = 5;
const CONTROL_CREATE_BLOCK_V2: u8 = 6;

/// The type the drone converts every value to before sending it, so all of them decode the same way.
const FETCH_AS_FLOAT: u8 = 7;
/// "Already exists", which only means a block survived from an earlier session.
const ERROR_EXISTS: u8 = 17;

/// A request with no answer by then is sent again.
const RETRY_AFTER: Duration = Duration::from_millis(250);
/// The newer table request is tried this often before falling back to the older one.
const V2_TRIES: u32 = 3;
/// Any other request is given up on after this many tries.
const MAX_TRIES: u32 = 8;
/// One value we read from the drone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Battery,
    X,
    Y,
    Z,
    Range,
    Roll,
    Pitch,
    Yaw,
    FlowQuality,
    Motor1,
    Motor2,
    Motor3,
    Motor4,
    DesiredRoll,
    DesiredPitch,
    RollOutput,
    PitchOutput,
    ThrustCommand,
    GyroX,
    GyroY,
    VelocityZ,
    VelocityX,
    VelocityY,
    RollRateP,
    RollRateI,
    RollRateD,
    RollAngleI,
    PitchRateI,
    PitchAngleI,
    FlowX,
    FlowY,
    AccX,
    AccY,
    AccZ,
    GyroZ,
    Shutter,
    MaxRaw,
    MinRaw,
    GroundPhase,
    FlowRestarts,
    YawOutput,
    RawAccX,
    RawAccY,
    RawAccZ,
    FlowNoise,
    FlowSumX,
    FlowSumY,
    TofAge,
    PredX,
    PredY,
    MeasX,
    MeasY,
    VarX,
    VarY,
    FlowCorrX,
    FlowCorrY,
    TofCorrX,
    TofCorrY,
    FlowRejects,
    TofRejects,
    PidIX,
    PidIY,
    PidIZ,
    PidIVX,
    PidIVY,
    PidIVZ,
    PidLimited,
    VarZ,
    VarVX,
    VarVY,
    VarVZ,
    TargetVz,
    LaunchPhase,
    VelocityError,
    XyConflict,
    XyLimited,
    DriftRoll,
    FlowSoftened,
}

impl Field {
    /// The name in the drone's table of contents.
    fn name(self) -> &'static str {
        match self {
            Self::Battery => "pm.vbat",
            Self::X => "stateEstimate.x",
            Self::Y => "stateEstimate.y",
            Self::Z => "stateEstimate.z",
            Self::Range => "range.zrange",
            Self::Roll => "stabilizer.roll",
            Self::Pitch => "stabilizer.pitch",
            Self::Yaw => "stabilizer.yaw",
            Self::FlowQuality => "motion.squal",
            Self::Motor1 => "motor.m1",
            Self::Motor2 => "motor.m2",
            Self::Motor3 => "motor.m3",
            Self::Motor4 => "motor.m4",
            Self::DesiredRoll => "controller.roll",
            Self::DesiredPitch => "controller.pitch",
            Self::RollOutput => "controller.cmd_roll",
            Self::PitchOutput => "controller.cmd_pitch",
            Self::ThrustCommand => "controller.actuatorThrust",
            Self::GyroX => "gyro.x",
            Self::GyroY => "gyro.y",
            Self::VelocityZ => "stateEstimate.vz",
            Self::VelocityX => "stateEstimate.vx",
            Self::VelocityY => "stateEstimate.vy",
            Self::RollRateP => "pid_rate.roll_outP",
            Self::RollRateI => "pid_rate.roll_outI",
            Self::RollRateD => "pid_rate.roll_outD",
            Self::RollAngleI => "pid_attitude.roll_outI",
            Self::PitchRateI => "pid_rate.pitch_outI",
            Self::PitchAngleI => "pid_attitude.pitch_outI",
            Self::FlowX => "motion.deltaX",
            Self::FlowY => "motion.deltaY",
            Self::AccX => "stateEstimate.ax",
            Self::AccY => "stateEstimate.ay",
            Self::AccZ => "stateEstimate.az",
            Self::GyroZ => "gyro.z",
            Self::Shutter => "motion.shutter",
            Self::MaxRaw => "motion.maxRaw",
            Self::MinRaw => "motion.minRaw",
            Self::GroundPhase => "kalman.ground",
            Self::FlowRestarts => "motion.restarts",
            Self::YawOutput => "controller.cmd_yaw",
            Self::RawAccX => "acc.x",
            Self::RawAccY => "acc.y",
            Self::RawAccZ => "acc.z",
            Self::FlowNoise => "motion.noise",
            Self::FlowSumX => "motion.sumX",
            Self::FlowSumY => "motion.sumY",
            Self::TofAge => "tofHealth.ageMs",
            Self::PredX => "kalman_pred.predNX",
            Self::PredY => "kalman_pred.predNY",
            Self::MeasX => "kalman_pred.measNX",
            Self::MeasY => "kalman_pred.measNY",
            Self::VarX => "kalman.varX",
            Self::VarY => "kalman.varY",
            Self::FlowCorrX => "kalman_pred.flowX",
            Self::FlowCorrY => "kalman_pred.flowY",
            Self::TofCorrX => "kalman_pred.tofX",
            Self::TofCorrY => "kalman_pred.tofY",
            Self::FlowRejects => "kalman_pred.rejects",
            Self::TofRejects => "tofHealth.rejected",
            Self::PidIX => "posCtl.Xi",
            Self::PidIY => "posCtl.Yi",
            Self::PidIZ => "posCtl.Zi",
            Self::PidIVX => "posCtl.VXi",
            Self::PidIVY => "posCtl.VYi",
            Self::PidIVZ => "posCtl.VZi",
            Self::PidLimited => "posCtl.limited",
            Self::VarZ => "kalman.varZ",
            Self::VarVX => "kalman.varPX",
            Self::VarVY => "kalman.varPY",
            Self::VarVZ => "kalman.varPZ",
            Self::TargetVz => "posCtl.targetVZ",
            Self::LaunchPhase => "kalman.launch",
            Self::VelocityError => "kalman.dvError",
            Self::XyConflict => "kalman.conflict",
            Self::XyLimited => "kalman.xyLimited",
            Self::DriftRoll => "posCtl.driftRoll",
            Self::FlowSoftened => "kalman_pred.softened",
        }
    }

    /// Turns the drone's value into the unit [`Telemetry`] keeps. The distance sensor reports millimetres.
    fn scale(self) -> f32 {
        match self {
            Self::Range => 0.001,
            _ => 1.0,
        }
    }
}

/// The blocks to stream. Each must fit one packet: 26 bytes of values, so at most six floats.
/// Blocks 3 and 4 show what the controller asks of the motors; a drone without those variables skips them.
const BLOCKS: [&[Field]; 13] = [
    &[
        Field::Battery,
        Field::X,
        Field::Y,
        Field::Z,
        Field::Range,
        Field::TofAge,
    ],
    &[
        Field::Roll,
        Field::Pitch,
        Field::Yaw,
        Field::FlowQuality,
        Field::VelocityX,
        Field::VelocityY,
    ],
    &[
        Field::Motor1,
        Field::Motor2,
        Field::Motor3,
        Field::Motor4,
        Field::DesiredRoll,
        Field::DesiredPitch,
    ],
    &[
        Field::RollOutput,
        Field::PitchOutput,
        Field::ThrustCommand,
        Field::AccX,
        Field::AccY,
        Field::VelocityZ,
    ],
    &[
        Field::RollRateP,
        Field::RollRateI,
        Field::RollRateD,
        Field::RollAngleI,
        Field::PitchRateI,
        Field::PitchAngleI,
    ],
    &[
        Field::FlowX,
        Field::FlowY,
        Field::FlowSumX,
        Field::FlowSumY,
        Field::GyroX,
        Field::GyroY,
    ],
    &[
        Field::Shutter,
        Field::MaxRaw,
        Field::MinRaw,
        Field::FlowRestarts,
        Field::YawOutput,
        Field::GroundPhase,
    ],
    &[
        Field::RawAccX,
        Field::RawAccY,
        Field::RawAccZ,
        Field::FlowNoise,
        Field::AccZ,
        Field::GyroZ,
    ],
    &[
        Field::PredX,
        Field::PredY,
        Field::MeasX,
        Field::MeasY,
        Field::VarX,
        Field::VarY,
    ],
    &[
        Field::FlowCorrX,
        Field::FlowCorrY,
        Field::TofCorrX,
        Field::TofCorrY,
        Field::FlowRejects,
        Field::TofRejects,
    ],
    &[
        Field::PidIX,
        Field::PidIY,
        Field::PidIZ,
        Field::PidIVX,
        Field::PidIVY,
        Field::PidIVZ,
    ],
    &[
        Field::PidLimited,
        Field::VarZ,
        Field::VarVX,
        Field::VarVY,
        Field::VarVZ,
        Field::TargetVz,
    ],
    &[
        Field::LaunchPhase,
        Field::VelocityError,
        Field::XyConflict,
        Field::XyLimited,
        Field::DriftRoll,
        Field::FlowSoftened,
    ],
];

/// How often the drone sends a block, in its units of 10 ms. Together they stay well under what a poor link carries,
/// about 150 packets a second. Past that they queue up in the drone, and everything comes late, the steering too: on
/// 20 December asking for 240 made a round trip take 180 ms instead of 15.
fn period(block: u8) -> u8 {
    match block {
        // Where it is and how it leans: what the safety checks and the spot need.
        1 | 2 => 5,
        // The flow counts, added up into a position here. They are running totals, so a slower rate loses nothing.
        6 => 4,
        // The raw acceleration calibrating measures, and how much the flow jumps.
        8 => 7,
        // 13 says when the drone doubts its flow: the replay scripts need it fresh.
        3 | 4 | 7 | 13 => 10,
        _ => 20,
    }
}

/// What the drone last reported. A value stays `None` until it has arrived at least once.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Telemetry {
    /// Battery, in volts.
    pub battery: Option<f32>,
    /// Position from the drone's own estimate, in metres from where it started, forward, left and up.
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub z: Option<f32>,
    /// What the downward distance sensor reads, in metres.
    pub range: Option<f32>,
    /// Attitude, in degrees.
    pub roll: Option<f32>,
    pub pitch: Option<f32>,
    pub yaw: Option<f32>,
    /// How much texture the optical-flow sensor sees, 0 to 255. Low means it cannot track the ground.
    pub flow_quality: Option<f32>,
    /// What the mixer sends each motor, M1 to M4, 0 to 65535.
    pub motors: [Option<f32>; 4],
    /// The attitude the controller wants, in degrees.
    pub desired_roll: Option<f32>,
    pub desired_pitch: Option<f32>,
    /// The attitude controller's roll and pitch outputs, which the mixer adds to one side and takes from the other.
    pub roll_output: Option<f32>,
    pub pitch_output: Option<f32>,
    /// The thrust the controller asks for, before mixing, 0 to 65535.
    pub thrust_command: Option<f32>,
    /// Raw roll and pitch rates from the gyro, in degrees per second.
    pub gyro_x: Option<f32>,
    pub gyro_y: Option<f32>,
    /// Vertical speed from the drone's own estimate, in metres per second, up positive.
    pub vz: Option<f32>,
    /// Speed from the drone's own estimate, in metres per second, in the same frame as `x` and `y`.
    pub vx: Option<f32>,
    pub vy: Option<f32>,
    /// Parts of the roll rate controller's output: immediate, built-up and rate-of-change.
    pub roll_rate_p: Option<f32>,
    pub roll_rate_i: Option<f32>,
    pub roll_rate_d: Option<f32>,
    /// The built-up part of the roll angle controller's output, in degrees per second asked of the rate controller.
    pub roll_angle_i: Option<f32>,
    /// The built-up parts for pitch: rate controller, then angle controller.
    pub pitch_rate_i: Option<f32>,
    pub pitch_angle_i: Option<f32>,
    /// Counts the flow sensor last saw move, along its own two axes.
    pub flow_dx: Option<f32>,
    pub flow_dy: Option<f32>,
    /// Acceleration along the map axes and up, in g, with gravity taken out.
    pub ax: Option<f32>,
    pub ay: Option<f32>,
    pub az: Option<f32>,
    /// Raw yaw rate from the gyro, in degrees per second.
    pub gyro_z: Option<f32>,
    /// How long the flow sensor's shutter stays open. Higher means darker.
    pub shutter: Option<f32>,
    /// The brightest and darkest pixel the flow sensor sees, 0 to 255.
    pub flow_brightest: Option<f32>,
    pub flow_darkest: Option<f32>,
    /// How often the firmware restarted the flow sensor since power-up. Only our firmware reports it.
    pub flow_restarts: Option<f32>,
    /// 0 free, 1 settling, 2 launch frame fixed. Absent on older firmware.
    pub ground_phase: Option<f32>,
    pub has_ground_phase: bool,
    /// The attitude controller's yaw output.
    pub yaw_output: Option<f32>,
    /// What the accelerometer reads, in g, with gravity: at rest it points straight up. Forward, left and up.
    pub raw_ax: Option<f32>,
    pub raw_ay: Option<f32>,
    pub raw_az: Option<f32>,
    /// How much the flow counts jump about, as the firmware measures it. Only our firmware reports this and the sums.
    pub flow_noise: Option<f32>,
    /// Every count the firmware used since power-up, added up, forward and left.
    pub flow_sum_x: Option<f32>,
    pub flow_sum_y: Option<f32>,
    pub tof_age_ms: Option<f32>,
    pub pred_x: Option<f32>,
    pub pred_y: Option<f32>,
    pub meas_x: Option<f32>,
    pub meas_y: Option<f32>,
    pub var_x: Option<f32>,
    pub var_y: Option<f32>,
    pub flow_corr_x: Option<f32>,
    pub flow_corr_y: Option<f32>,
    pub tof_corr_x: Option<f32>,
    pub tof_corr_y: Option<f32>,
    pub flow_rejects: Option<f32>,
    pub flow_softened: Option<f32>,
    pub tof_rejects: Option<f32>,
    pub pid_ix: Option<f32>,
    pub pid_iy: Option<f32>,
    pub pid_iz: Option<f32>,
    pub pid_ivx: Option<f32>,
    pub pid_ivy: Option<f32>,
    pub pid_ivz: Option<f32>,
    pub pid_limited: Option<f32>,
    pub var_z: Option<f32>,
    pub var_vx: Option<f32>,
    pub var_vy: Option<f32>,
    pub var_vz: Option<f32>,
    pub target_vz: Option<f32>,
    pub launch_phase: Option<f32>,
    pub velocity_error: Option<f32>,
    pub xy_conflict: Option<f32>,
    pub xy_limited: Option<f32>,
    pub drift_roll: Option<f32>,
    /// 24-bit drone milliseconds from the packet containing both flow sums and roll/pitch rates.
    pub flow_ms: Option<u32>,
    /// Acknowledged firmware scale X, scale Y, gyro factor. Absent before parameter discovery.
    pub flow_calibration: Option<[f32; 3]>,
    /// When the last flow counts arrived.
    pub flow_at: Option<Instant>,
    /// Arrival times by log block (one-based id minus one). Synthetic samples can omit these.
    pub block_at: [Option<Instant>; BLOCKS.len()],
    /// When the last block arrived.
    pub updated_at: Option<Instant>,
}

impl Telemetry {
    /// Check only before launch. A valid flight can intentionally travel away from home.
    pub fn launch_origin_problem(&self, now: Instant) -> Option<&'static str> {
        if let (Some(x), Some(y)) = (self.x, self.y) {
            let radius = x.hypot(y);
            if !radius.is_finite() || radius > 2.0 {
                return Some(
                    "position is outside the launch area. Set the drone down and recalibrate home",
                );
            }
        }
        if self.has_ground_phase {
            if !self.block_at[6]
                .is_some_and(|at| at <= now && now.duration_since(at) < Duration::from_millis(500))
            {
                return Some("waiting for a fresh ground reference from the drone");
            }
            if self.ground_phase != Some(2.0) {
                if self.tof_age_ms.is_some_and(|age| age > 150.)
                    || !self.range.is_some_and(|r| r > 0. && r <= 0.06)
                {
                    return Some(
                        "ground reference needs a fresh distance reading within 6 cm. Check the underside sensor",
                    );
                }
                if [self.gyro_x, self.gyro_y, self.gyro_z]
                    .into_iter()
                    .flatten()
                    .any(|r| r.abs() >= 3.)
                {
                    return Some("the drone is rotating. Let it settle before takeoff");
                }
                if self.flow_noise.is_some_and(|v| v >= 3.)
                    && self.shutter.is_some_and(|v| v >= 8191.)
                {
                    return Some(
                        "optical flow is noisy at maximum exposure. Improve the light or use a patterned surface",
                    );
                }
                return Some(
                    "waiting for a steady ground reference. Leave the drone still for a second",
                );
            }
        }
        None
    }

    /// The floor is too dark for the optical flow: the shutter is at its longest and the counts jump about. Then they
    /// claim movement that never happened. Either alone can be fine: a plain picture still reads well at the longest
    /// shutter. False on firmware that does not report the jumps, and below 15 cm, where the drone's lights help.
    pub fn too_dark(&self) -> bool {
        const DARK_SHUTTER: f32 = 8000.0;
        const DARK_JUMPS: f32 = 8.0;
        const ABOVE: f32 = 0.15;
        self.shutter.is_some_and(|shutter| shutter >= DARK_SHUTTER)
            && self.flow_noise.is_some_and(|jumps| jumps >= DARK_JUMPS)
            && self.range.is_some_and(|range| range >= ABOVE)
    }

    /// Block 1 carries range and XYZ, block 2 attitude, speed and flow quality.
    /// A stream of diagnostic or motor packets must never refresh these values.
    pub fn navigation_fresh(&self, now: Instant, limit: Duration) -> bool {
        let recent =
            |at: Option<Instant>| at.is_some_and(|at| at <= now && now.duration_since(at) < limit);
        // Firmware retains the last valid range through a transient bad sample.
        // Include its age on the drone as well as time since the packet arrived.
        self.tof_age_ms.is_none_or(|age| {
            let transport = self.block_at[0].map_or(0., |t| {
                now.saturating_duration_since(t).as_secs_f32() * 1000.
            });
            age.is_finite() && age >= 0. && age + transport < limit.as_secs_f32() * 1000.
        }) && recent(self.updated_at)
            && (self.block_at.iter().all(Option::is_none)
                || (recent(self.block_at[0]) && recent(self.block_at[1])))
    }

    fn set(&mut self, field: Field, value: f32) {
        let value = Some(value * field.scale());
        match field {
            Field::Battery => self.battery = value,
            Field::X => self.x = value,
            Field::Y => self.y = value,
            Field::Z => self.z = value,
            Field::Range => self.range = value,
            Field::Roll => self.roll = value,
            Field::Pitch => self.pitch = value,
            Field::Yaw => self.yaw = value,
            Field::FlowQuality => self.flow_quality = value,
            Field::Motor1 => self.motors[0] = value,
            Field::Motor2 => self.motors[1] = value,
            Field::Motor3 => self.motors[2] = value,
            Field::Motor4 => self.motors[3] = value,
            Field::DesiredRoll => self.desired_roll = value,
            Field::DesiredPitch => self.desired_pitch = value,
            Field::RollOutput => self.roll_output = value,
            Field::PitchOutput => self.pitch_output = value,
            Field::ThrustCommand => self.thrust_command = value,
            Field::GyroX => self.gyro_x = value,
            Field::GyroY => self.gyro_y = value,
            Field::VelocityZ => self.vz = value,
            Field::VelocityX => self.vx = value,
            Field::VelocityY => self.vy = value,
            Field::RollRateP => self.roll_rate_p = value,
            Field::RollRateI => self.roll_rate_i = value,
            Field::RollRateD => self.roll_rate_d = value,
            Field::RollAngleI => self.roll_angle_i = value,
            Field::PitchRateI => self.pitch_rate_i = value,
            Field::PitchAngleI => self.pitch_angle_i = value,
            Field::FlowX => self.flow_dx = value,
            Field::FlowY => self.flow_dy = value,
            Field::AccX => self.ax = value,
            Field::AccY => self.ay = value,
            Field::AccZ => self.az = value,
            Field::GyroZ => self.gyro_z = value,
            Field::Shutter => self.shutter = value,
            Field::MaxRaw => self.flow_brightest = value,
            Field::MinRaw => self.flow_darkest = value,
            Field::FlowRestarts => self.flow_restarts = value,
            Field::GroundPhase => self.ground_phase = value,
            Field::YawOutput => self.yaw_output = value,
            Field::RawAccX => self.raw_ax = value,
            Field::RawAccY => self.raw_ay = value,
            Field::RawAccZ => self.raw_az = value,
            Field::FlowNoise => self.flow_noise = value,
            Field::FlowSumX => self.flow_sum_x = value,
            Field::FlowSumY => self.flow_sum_y = value,
            Field::TofAge => self.tof_age_ms = value,
            Field::PredX => self.pred_x = value,
            Field::PredY => self.pred_y = value,
            Field::MeasX => self.meas_x = value,
            Field::MeasY => self.meas_y = value,
            Field::VarX => self.var_x = value,
            Field::VarY => self.var_y = value,
            Field::FlowCorrX => self.flow_corr_x = value,
            Field::FlowCorrY => self.flow_corr_y = value,
            Field::TofCorrX => self.tof_corr_x = value,
            Field::TofCorrY => self.tof_corr_y = value,
            Field::FlowRejects => self.flow_rejects = value,
            Field::TofRejects => self.tof_rejects = value,
            Field::PidIX => self.pid_ix = value,
            Field::PidIY => self.pid_iy = value,
            Field::PidIZ => self.pid_iz = value,
            Field::PidIVX => self.pid_ivx = value,
            Field::PidIVY => self.pid_ivy = value,
            Field::PidIVZ => self.pid_ivz = value,
            Field::PidLimited => self.pid_limited = value,
            Field::VarZ => self.var_z = value,
            Field::VarVX => self.var_vx = value,
            Field::VarVY => self.var_vy = value,
            Field::VarVZ => self.var_vz = value,
            Field::TargetVz => self.target_vz = value,
            Field::LaunchPhase => self.launch_phase = value,
            Field::VelocityError => self.velocity_error = value,
            Field::XyConflict => self.xy_conflict = value,
            Field::XyLimited => self.xy_limited = value,
            Field::DriftRoll => self.drift_roll = value,
            Field::FlowSoftened => self.flow_softened = value,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemetryPhase {
    /// Clearing blocks an earlier session may have left.
    Resetting,
    /// Asking how many variables the drone has.
    Counting,
    /// Looking through the table for the variables we want.
    Reading {
        read: u16,
        total: u16,
    },
    /// Setting up and starting the blocks.
    Starting,
    Streaming,
    /// The drone stopped answering a step. Telemetry is not available, but flying is unaffected.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TocVersion {
    V1,
    V2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Variable {
    field: Field,
    id: u16,
    stored_as: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Reset,
    Info(TocVersion),
    Item(u16),
    Create(u8),
    Start(u8),
}

#[derive(Debug)]
struct Pending {
    step: Step,
    packet: Packet,
    sent_at: Instant,
    tries: u32,
}

#[derive(Debug)]
pub struct TelemetryReader {
    phase: TelemetryPhase,
    version: TocVersion,
    total: u16,
    found: Vec<Variable>,
    /// The blocks that will be or are streaming, by block id, with the variables in the order they arrive.
    blocks: Vec<(u8, Vec<Variable>)>,
    next: Option<Step>,
    pending: Option<Pending>,
    telemetry: Telemetry,
    /// When the last reading came, or streaming was set up if none has yet.
    data_at: Option<Instant>,
}

impl Default for TelemetryReader {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryReader {
    pub fn new() -> Self {
        Self {
            phase: TelemetryPhase::Resetting,
            version: TocVersion::V2,
            total: 0,
            found: Vec::new(),
            blocks: Vec::new(),
            next: Some(Step::Reset),
            pending: None,
            telemetry: Telemetry::default(),
            data_at: None,
        }
    }

    pub fn phase(&self) -> TelemetryPhase {
        self.phase
    }

    pub fn telemetry(&self) -> &Telemetry {
        &self.telemetry
    }

    /// Streaming was set up, yet nothing has come for `limit`. A drone that restarts forgets what it was asked to send.
    pub fn has_gone_quiet(&self, now: Instant, limit: Duration) -> bool {
        self.phase == TelemetryPhase::Streaming
            && self
                .data_at
                .is_some_and(|at| now.saturating_duration_since(at) >= limit)
    }

    /// The packet to send now, if any: the next step, or the last one again when its answer is overdue.
    pub fn poll(&mut self, now: Instant) -> Option<Packet> {
        if let Some(pending) = &mut self.pending {
            if now.duration_since(pending.sent_at) < RETRY_AFTER {
                return None;
            }
            if pending.step == Step::Info(TocVersion::V2) && pending.tries >= V2_TRIES {
                self.version = TocVersion::V1;
                self.pending = None;
                self.next = Some(Step::Info(TocVersion::V1));
            } else if pending.tries >= MAX_TRIES {
                self.pending = None;
                self.next = None;
                self.phase = TelemetryPhase::Failed;
                return None;
            } else {
                pending.tries += 1;
                pending.sent_at = now;
                return Some(pending.packet.clone());
            }
        }
        let step = self.next.take()?;
        let packet = self.request(&step);
        self.pending = Some(Pending {
            step,
            packet: packet.clone(),
            sent_at: now,
            tries: 1,
        });
        Some(packet)
    }

    fn request(&self, step: &Step) -> Packet {
        match *step {
            Step::Reset => Packet::new(Port::Log, CONTROL, vec![CONTROL_RESET]),
            Step::Info(TocVersion::V2) => Packet::new(Port::Log, TOC, vec![TOC_GET_INFO_V2]),
            Step::Info(TocVersion::V1) => Packet::new(Port::Log, TOC, vec![TOC_GET_INFO]),
            Step::Item(id) => match self.version {
                TocVersion::V2 => {
                    let [low, high] = id.to_le_bytes();
                    Packet::new(Port::Log, TOC, vec![TOC_GET_ITEM_V2, low, high])
                }
                TocVersion::V1 => Packet::new(Port::Log, TOC, vec![TOC_GET_ITEM, id as u8]),
            },
            Step::Create(block) => {
                let variables = self.block(block);
                let mut data = match self.version {
                    TocVersion::V2 => vec![CONTROL_CREATE_BLOCK_V2, block],
                    TocVersion::V1 => vec![CONTROL_CREATE_BLOCK, block],
                };
                for variable in variables {
                    data.push(variable.stored_as << 4 | FETCH_AS_FLOAT);
                    match self.version {
                        TocVersion::V2 => data.extend_from_slice(&variable.id.to_le_bytes()),
                        TocVersion::V1 => data.push(variable.id as u8),
                    }
                }
                Packet::new(Port::Log, CONTROL, data)
            }
            Step::Start(block) => Packet::new(
                Port::Log,
                CONTROL,
                vec![CONTROL_START_BLOCK, block, period(block)],
            ),
        }
    }

    fn block(&self, id: u8) -> &[Variable] {
        self.blocks
            .iter()
            .find(|(block, _)| *block == id)
            .map_or(&[], |(_, variables)| variables)
    }

    /// Reads a packet from the drone. Anything that is not an answer to the current step is ignored, except data.
    pub fn on_packet(&mut self, packet: &Packet, now: Instant) {
        if packet.port != Port::Log as u8 {
            return;
        }
        if packet.channel == DATA {
            self.on_data(&packet.data, now);
            return;
        }
        let Some(pending) = &self.pending else {
            return;
        };
        let step = pending.step.clone();
        let data = packet.data.as_slice();
        let answered = match (&step, packet.channel) {
            (Step::Reset, CONTROL) => data.first() == Some(&CONTROL_RESET),
            (Step::Info(version), TOC) => self.on_info(*version, data),
            (Step::Item(id), TOC) => self.on_item(*id, data),
            (Step::Create(block), CONTROL) => {
                let command = match self.version {
                    TocVersion::V2 => CONTROL_CREATE_BLOCK_V2,
                    TocVersion::V1 => CONTROL_CREATE_BLOCK,
                };
                matches!(data, [c, b, error, ..] if *c == command && b == block
                    && (*error == 0 || *error == ERROR_EXISTS))
            }
            (Step::Start(block), CONTROL) => {
                matches!(data, [CONTROL_START_BLOCK, b, 0, ..] if b == block)
            }
            _ => false,
        };
        if answered {
            self.pending = None;
            self.advance(step);
            if self.phase == TelemetryPhase::Streaming {
                self.data_at = Some(now);
            }
        }
    }

    fn on_info(&mut self, version: TocVersion, data: &[u8]) -> bool {
        let total = match (version, data) {
            (TocVersion::V2, [TOC_GET_INFO_V2, low, high, ..]) => u16::from_le_bytes([*low, *high]),
            (TocVersion::V1, [TOC_GET_INFO, count, ..]) => u16::from(*count),
            _ => return false,
        };
        self.version = version;
        self.total = total;
        true
    }

    fn on_item(&mut self, id: u16, data: &[u8]) -> bool {
        let rest = match (self.version, data) {
            (TocVersion::V2, [TOC_GET_ITEM_V2, low, high, rest @ ..])
                if u16::from_le_bytes([*low, *high]) == id =>
            {
                rest
            }
            (TocVersion::V1, [TOC_GET_ITEM, item, rest @ ..]) if u16::from(*item) == id => rest,
            _ => return false,
        };
        let Some((&kind, names)) = rest.split_first() else {
            return false;
        };
        let mut parts = names.split(|byte| *byte == 0);
        let (Some(group), Some(name)) = (parts.next(), parts.next()) else {
            return false;
        };
        let full = format!(
            "{}.{}",
            String::from_utf8_lossy(group),
            String::from_utf8_lossy(name)
        );
        let wanted = BLOCKS
            .iter()
            .flat_map(|fields| fields.iter())
            .find(|field| field.name() == full);
        if let Some(&field) = wanted {
            self.found.push(Variable {
                field,
                id,
                stored_as: kind & 0x0f,
            });
        }
        true
    }

    fn all_found(&self) -> bool {
        self.found.len() == BLOCKS.iter().map(|fields| fields.len()).sum::<usize>()
    }

    fn advance(&mut self, done: Step) {
        self.next = match done {
            Step::Reset => {
                self.phase = TelemetryPhase::Counting;
                Some(Step::Info(self.version))
            }
            Step::Info(_) | Step::Item(_) => {
                let read = match done {
                    Step::Item(id) => id + 1,
                    _ => 0,
                };
                self.phase = TelemetryPhase::Reading {
                    read,
                    total: self.total,
                };
                if read < self.total && !self.all_found() {
                    Some(Step::Item(read))
                } else {
                    self.plan_blocks();
                    self.blocks.first().map(|(block, _)| Step::Create(*block))
                }
            }
            Step::Create(block) => Some(Step::Start(block)),
            Step::Start(block) => self
                .blocks
                .iter()
                .skip_while(|(id, _)| *id != block)
                .nth(1)
                .map(|(next, _)| Step::Create(*next)),
        };
        if self.next.is_none() && self.phase != TelemetryPhase::Failed {
            self.phase = if self.blocks.is_empty() {
                TelemetryPhase::Failed
            } else {
                TelemetryPhase::Streaming
            };
        } else if matches!(self.next, Some(Step::Create(_) | Step::Start(_))) {
            self.phase = TelemetryPhase::Starting;
        }
    }

    fn plan_blocks(&mut self) {
        self.telemetry.has_ground_phase = self.found.iter().any(|v| v.field == Field::GroundPhase);
        // Avoid requesting extra packets on legacy firmware.
        let diagnostics = self.found.iter().any(|v| v.field == Field::TofAge);
        self.blocks = BLOCKS
            .iter()
            .take(if diagnostics { BLOCKS.len() } else { 8 })
            .zip(1u8..)
            .filter_map(|(fields, id)| {
                let variables: Vec<Variable> = fields
                    .iter()
                    .filter_map(|field| self.found.iter().find(|v| v.field == *field).copied())
                    .collect();
                (!variables.is_empty()).then_some((id, variables))
            })
            .collect();
    }

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let Some((&block, rest)) = data.split_first() else {
            return;
        };
        // Three bytes of drone timestamp come before the values.
        let Some(values) = rest.get(3..) else {
            return;
        };
        let Some((_, variables)) = self.blocks.iter().find(|(id, _)| *id == block) else {
            return;
        };
        if values.len() < variables.len() * 4 {
            return;
        }
        if block == 6 {
            let stamp = u32::from_le_bytes([rest[0], rest[1], rest[2], 0]);
            if let (Some(last), Some(at)) = (self.telemetry.flow_ms, self.telemetry.flow_at) {
                let delta = stamp.wrapping_sub(last) & 0xff_ffff;
                // Do not refresh a stale reading with a delayed or duplicate datagram.
                // Reacquire after a long silence, including a drone reboot.
                if (delta == 0 || delta >= 0x80_0000)
                    && now.saturating_duration_since(at) < Duration::from_secs(1)
                {
                    return;
                }
            }
            self.telemetry.flow_ms = Some(stamp);
            self.telemetry.flow_at = Some(now);
        }
        for (variable, bytes) in variables.iter().zip(values.chunks_exact(4)) {
            let value = f32::from_le_bytes(bytes.try_into().expect("chunks of four"));
            self.telemetry.set(variable.field, value);
        }
        self.telemetry.block_at[usize::from(block) - 1] = Some(now);
        self.telemetry.updated_at = Some(now);
        self.data_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the drone's log service, with a table holding `names` in order.
    struct Toc {
        names: Vec<&'static str>,
        v2: bool,
    }

    impl Toc {
        fn answer(&self, request: &Packet) -> Option<Packet> {
            let data = &request.data;
            let reply = match (request.channel, data.as_slice()) {
                (CONTROL, [CONTROL_RESET, ..]) => vec![CONTROL_RESET, 0, 0],
                (TOC, [TOC_GET_INFO_V2]) if self.v2 => {
                    let mut reply = vec![TOC_GET_INFO_V2];
                    reply.extend_from_slice(&(self.names.len() as u16).to_le_bytes());
                    reply.extend_from_slice(&[0, 0, 0, 0, 30, 16]);
                    reply
                }
                (TOC, [TOC_GET_INFO]) => vec![TOC_GET_INFO, self.names.len() as u8, 0, 0, 0, 0],
                (TOC, [TOC_GET_ITEM_V2, low, high]) if self.v2 => {
                    let id = u16::from_le_bytes([*low, *high]);
                    let mut reply = vec![TOC_GET_ITEM_V2, *low, *high];
                    reply.extend(self.item(id));
                    reply
                }
                (TOC, [TOC_GET_ITEM, id]) => {
                    let mut reply = vec![TOC_GET_ITEM, *id];
                    reply.extend(self.item(u16::from(*id)));
                    reply
                }
                (
                    CONTROL,
                    [
                        command @ (CONTROL_CREATE_BLOCK | CONTROL_CREATE_BLOCK_V2),
                        block,
                        ..,
                    ],
                ) => {
                    vec![*command, *block, 0]
                }
                (CONTROL, [CONTROL_START_BLOCK, block, _]) => vec![CONTROL_START_BLOCK, *block, 0],
                _ => return None,
            };
            Some(Packet::new(Port::Log, request.channel, reply))
        }

        fn item(&self, id: u16) -> Vec<u8> {
            let (group, name) = self.names[usize::from(id)].split_once('.').unwrap();
            // Type 7 is a float, as most of these are on the drone.
            let mut item = vec![7];
            item.extend_from_slice(group.as_bytes());
            item.push(0);
            item.extend_from_slice(name.as_bytes());
            item.push(0);
            item
        }
    }

    fn run(reader: &mut TelemetryReader, toc: &Toc, start: Instant) -> Vec<Packet> {
        let mut sent = Vec::new();
        let mut now = start;
        for _ in 0..200 {
            if let Some(request) = reader.poll(now) {
                sent.push(request.clone());
                if let Some(reply) = toc.answer(&request) {
                    reader.on_packet(&reply, now);
                }
            }
            now += Duration::from_millis(50);
        }
        sent
    }

    fn names() -> Vec<&'static str> {
        vec![
            "acc.x",
            "pm.vbat",
            "stateEstimate.x",
            "stateEstimate.y",
            "stateEstimate.z",
            "range.zrange",
            "stabilizer.roll",
            "stabilizer.pitch",
            "stabilizer.yaw",
            "motion.squal",
            "motor.m1",
            "motor.m2",
            "motor.m3",
            "motor.m4",
            "controller.roll",
            "controller.pitch",
            "controller.cmd_roll",
            "controller.cmd_pitch",
            "controller.actuatorThrust",
            "gyro.x",
            "gyro.y",
            "stateEstimate.vz",
            "pid_rate.roll_outP",
            "pid_rate.roll_outI",
            "pid_rate.roll_outD",
            "pid_attitude.roll_outI",
            "pid_rate.pitch_outI",
            "pid_attitude.pitch_outI",
            "stateEstimate.vx",
            "stateEstimate.vy",
            "motion.deltaX",
            "motion.deltaY",
            "stateEstimate.ax",
            "stateEstimate.ay",
            "stateEstimate.az",
            "gyro.z",
            "motion.shutter",
            "motion.maxRaw",
            "motion.minRaw",
            "motion.restarts",
            "kalman.ground",
            "controller.cmd_yaw",
            "acc.y",
            "acc.z",
            "motion.noise",
            "motion.sumX",
            "motion.sumY",
            "tofHealth.ageMs",
            "kalman_pred.predNX",
            "kalman_pred.predNY",
            "kalman_pred.measNX",
            "kalman_pred.measNY",
            "kalman.varX",
            "kalman.varY",
            "kalman_pred.flowX",
            "kalman_pred.flowY",
            "kalman_pred.tofX",
            "kalman_pred.tofY",
            "kalman_pred.rejects",
            "tofHealth.rejected",
            "posCtl.Xi",
            "posCtl.Yi",
            "posCtl.Zi",
            "posCtl.VXi",
            "posCtl.VYi",
            "posCtl.VZi",
            "posCtl.limited",
            "kalman.varZ",
            "kalman.varPX",
            "kalman.varPY",
            "kalman.varPZ",
            "posCtl.targetVZ",
            "kalman.launch",
            "kalman.dvError",
            "kalman.conflict",
            "kalman.xyLimited",
            "posCtl.driftRoll",
            "kalman_pred.softened",
            "never.asked",
        ]
    }

    #[test]
    fn finds_the_variables_and_starts_every_block() {
        let mut reader = TelemetryReader::new();
        let sent = run(
            &mut reader,
            &Toc {
                names: names(),
                v2: true,
            },
            Instant::now(),
        );
        assert_eq!(reader.phase(), TelemetryPhase::Streaming);
        // Stops reading the table once everything is found, so the last item is never asked for.
        assert!(
            !sent
                .iter()
                .any(|p| p.data == vec![TOC_GET_ITEM_V2, (names().len() - 1) as u8, 0])
        );
        let creates: Vec<_> = sent
            .iter()
            .filter(|p| p.data.first() == Some(&CONTROL_CREATE_BLOCK_V2))
            .collect();
        assert_eq!(creates.len(), BLOCKS.len());
        // Block 1: pm.vbat is id 1, stored as float, fetched as float.
        assert_eq!(
            &creates[0].data[..5],
            &[CONTROL_CREATE_BLOCK_V2, 1, 0x77, 1, 0]
        );
        assert_eq!(creates[0].data.len(), 2 + 6 * 3);
    }

    #[test]
    fn flow_packet_has_a_single_clock_and_rejects_reordering() {
        let mut reader = TelemetryReader::new();
        let start = Instant::now();
        run(
            &mut reader,
            &Toc {
                names: names(),
                v2: true,
            },
            start,
        );
        for (idx, ms) in [0xfffff6u32, 10, 10, 9].iter().enumerate() {
            let mut data = vec![6];
            data.extend_from_slice(&ms.to_le_bytes()[..3]);
            for value in [1., 2., idx as f32, 4., 5., 6.] {
                data.extend_from_slice(&value.to_le_bytes());
            }
            reader.on_packet(
                &Packet::new(Port::Log, DATA, data),
                start + Duration::from_millis(idx as u64 * 20),
            );
        }
        let t = reader.telemetry();
        assert_eq!(t.flow_ms, Some(10));
        assert_eq!(t.flow_sum_x, Some(1.));
        assert_eq!(t.flow_sum_y, Some(4.));
        assert_eq!(t.gyro_x, Some(5.));
        assert_eq!(t.gyro_y, Some(6.));
        assert_eq!(t.flow_at, Some(start + Duration::from_millis(20)));
    }

    #[test]
    fn decodes_streamed_blocks() {
        let mut reader = TelemetryReader::new();
        let start = Instant::now();
        run(
            &mut reader,
            &Toc {
                names: names(),
                v2: true,
            },
            start,
        );
        assert!(reader.telemetry().launch_origin_problem(start).is_some());
        let mut phase = vec![7, 0, 0, 0];
        for v in [0f32, 0., 0., 0., 0., 2.] {
            phase.extend_from_slice(&v.to_le_bytes());
        }
        reader.on_packet(&Packet::new(Port::Log, DATA, phase), start);
        assert!(reader.telemetry().launch_origin_problem(start).is_none());
        assert!(
            reader
                .telemetry()
                .launch_origin_problem(start + Duration::from_secs(1))
                .is_some()
        );
        let mut data = vec![1, 0, 0, 0];
        for value in [3.9f32, 0.1, -0.2, 0.5, 512.0, 0.0] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        reader.on_packet(&Packet::new(Port::Log, DATA, data), start);
        let telemetry = reader.telemetry();
        assert_eq!(telemetry.battery, Some(3.9));
        assert_eq!(telemetry.z, Some(0.5));
        assert_eq!(telemetry.range, Some(0.512));
        assert_eq!(telemetry.roll, None);
        assert_eq!(telemetry.updated_at, Some(start));
        let limit = Duration::from_millis(500);
        assert!(!telemetry.navigation_fresh(start, limit));
        let mut snapshot = *telemetry;
        snapshot.block_at[1] = Some(start);
        assert!(snapshot.navigation_fresh(start, limit));
        snapshot.tof_age_ms = Some(450.);
        assert!(!snapshot.navigation_fresh(start + Duration::from_millis(60), limit));
        snapshot.tof_age_ms = Some(0.);
        snapshot.updated_at = Some(start + limit);
        snapshot.block_at[1] = snapshot.updated_at;
        assert!(!snapshot.navigation_fresh(start + limit, limit));
        // A short block is ignored rather than half read.
        reader.on_packet(&Packet::new(Port::Log, DATA, vec![2, 0, 0, 0, 1, 2]), start);
        assert_eq!(reader.telemetry().roll, None);
    }

    #[test]
    fn falls_back_to_the_older_table_requests() {
        let mut reader = TelemetryReader::new();
        let sent = run(
            &mut reader,
            &Toc {
                names: names(),
                v2: false,
            },
            Instant::now(),
        );
        assert_eq!(reader.phase(), TelemetryPhase::Streaming);
        assert!(sent.iter().any(|p| p.data == vec![TOC_GET_ITEM, 1]));
        let create = sent
            .iter()
            .find(|p| p.data.first() == Some(&CONTROL_CREATE_BLOCK) && p.channel == CONTROL)
            .unwrap();
        assert_eq!(&create.data[..4], &[CONTROL_CREATE_BLOCK, 1, 0x77, 1]);
    }

    #[test]
    fn missing_variables_are_left_out() {
        let mut reader = TelemetryReader::new();
        run(
            &mut reader,
            &Toc {
                names: vec!["pm.vbat", "never.asked"],
                v2: true,
            },
            Instant::now(),
        );
        assert_eq!(reader.phase(), TelemetryPhase::Streaming);
        assert_eq!(reader.blocks.len(), 1);
        assert_eq!(reader.blocks[0].1.len(), 1);
    }

    #[test]
    fn a_silent_drone_fails_without_spinning() {
        let mut reader = TelemetryReader::new();
        let start = Instant::now();
        let mut sent = 0;
        for step in 0..100 {
            if reader
                .poll(start + Duration::from_millis(step * 100))
                .is_some()
            {
                sent += 1;
            }
        }
        assert_eq!(reader.phase(), TelemetryPhase::Failed);
        assert_eq!(sent, MAX_TRIES);
    }

    #[test]
    fn retries_a_lost_request() {
        let mut reader = TelemetryReader::new();
        let start = Instant::now();
        let first = reader.poll(start).unwrap();
        assert_eq!(reader.poll(start + Duration::from_millis(100)), None);
        assert_eq!(reader.poll(start + RETRY_AFTER), Some(first));
    }
}
