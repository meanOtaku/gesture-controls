//! Reads and writes the drone's tuning settings through the Crazyflie parameter service, so the desktop can show how the
//! drone is tuned and change it live, without rebuilding the firmware.
//!
//! Like telemetry, it looks the names up in the drone's table of contents, one request at a time, sending again when
//! no answer comes. Only the newer table requests, with two-byte ids, are used, as ESP-Drone answers those.
//!
//! Only the settings in [`SETTINGS`] can be written, and only within their range, so a typo cannot ask the motors for
//! something wild. The drone echoes a write once it has applied it; an id it does not know comes back as `ENOENT`, and a
//! read-only setting gets no answer at all.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::crtp::{Packet, Port};

const TOC: u8 = 0;
const READ: u8 = 1;
const WRITE: u8 = 2;
const TOC_GET_ITEM_V2: u8 = 2;
const TOC_GET_INFO_V2: u8 = 3;

const RETRY_AFTER: Duration = Duration::from_millis(250);
const MAX_TRIES: u32 = 8;

/// A setting the desktop reads, and may write within `range`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Setting {
    /// The name in the drone's table of contents.
    pub name: &'static str,
    /// What it does, for a person tuning it.
    pub about: &'static str,
    /// The values it may be set to, or `None` if the desktop only reads it.
    pub range: Option<(f64, f64)>,
}

const fn read_only(name: &'static str, about: &'static str) -> Setting {
    Setting {
        name,
        about,
        range: None,
    }
}

const fn tunable(name: &'static str, about: &'static str, low: f64, high: f64) -> Setting {
    Setting {
        name,
        about,
        range: Some((low, high)),
    }
}

/// Says whether the optical-flow sensor was found at power-up. If not, the firmware never looks for it again.
pub const FLOW_FOUND: &str = "deck.bcFlow2";
/// How many RGB LEDs the firmware drives. Firmware without it may still do so: CircuitDigest's does.
pub const LED_COUNT_SETTING: &str = "led.count";
/// Set to 1, they keep a sensor out of the drone's estimate, which then cannot be flown by.
pub const FLOW_IGNORED: &str = "motion.disable";
pub const RANGE_IGNORED: &str = "range.disable";
/// Set to 1, it restarts the flow sensor. The firmware puts it back to 0, so the value read stays 0.
pub const FLOW_RESTART: &str = "motion.restart";
/// Set to 1, the position estimate starts again from 0, 0 and level. Also put back to 0 by the firmware.
pub const HOME_RESET: &str = "kalman.resetEstimation";

/// The settings read, in the order they are reported.
pub const SETTINGS: [Setting; 58] = [
    read_only(
        FLOW_FOUND,
        "The optical-flow sensor answered when the drone started: 1 yes, 0 no",
    ),
    read_only(
        "stabilizer.estimator",
        "State estimator: 1 complementary, 2 Kalman",
    ),
    read_only("stabilizer.controller", "Controller: 1 PID"),
    tunable(
        "posCtlPid.thrustBase",
        "Motor power for a steady hover, 0 to 65535. Too low and it sinks or cannot lift; too high and it climbs",
        20000.0,
        50000.0,
    ),
    tunable(
        "posCtlPid.thrustMin",
        "The least motor power the height controller asks for",
        0.0,
        30000.0,
    ),
    tunable("posCtlPid.zKp", "Height error to climb speed", 0.0, 5.0),
    tunable("posCtlPid.zKi", "Height error built up over time", 0.0, 5.0),
    tunable("velCtlPid.vzKp", "Climb-speed error to thrust", 0.0, 60.0),
    tunable(
        "velCtlPid.vzKi",
        "Climb-speed error built up over time",
        0.0,
        60.0,
    ),
    tunable("posCtlPid.xKp", "Forward position error to speed", 0.0, 5.0),
    tunable(
        "posCtlPid.yKp",
        "Sideways position error to speed",
        0.0,
        5.0,
    ),
    tunable("velCtlPid.vxKp", "Forward speed error to lean", 0.0, 60.0),
    tunable(
        "velCtlPid.vxKi",
        "Forward speed error built up over time",
        0.0,
        20.0,
    ),
    tunable("velCtlPid.vyKp", "Sideways speed error to lean", 0.0, 60.0),
    tunable(
        "velCtlPid.vyKi",
        "Sideways speed error built up over time",
        0.0,
        20.0,
    ),
    tunable(
        "posCtlPid.rpLimit",
        "The most the position controller may lean, in degrees",
        5.0,
        30.0,
    ),
    tunable(
        "posCtlPid.xKi",
        "Forward position error that lasts, to speed: pulls it back the last few centimetres",
        0.0,
        2.0,
    ),
    tunable(
        "posCtlPid.yKi",
        "Sideways position error that lasts, to speed: pulls it back the last few centimetres",
        0.0,
        2.0,
    ),
    tunable(
        "posCtlPid.xyVelMax",
        "Fastest the position hold may fly back to its spot, in metres a second",
        0.1,
        1.0,
    ),
    read_only(LED_COUNT_SETTING, "RGB LEDs this firmware can drive"),
    tunable(
        "motion.disable",
        "Keep the optical flow out of the drone's position estimate: 1 to ignore it. Then only the height is held in flight",
        0.0,
        1.0,
    ),
    tunable(
        "range.disable",
        "Keep the distance sensor out of the drone's height estimate: 1 to ignore it. For tests on the ground; takeoff is refused",
        0.0,
        1.0,
    ),
    tunable(
        "motion.autoRestart",
        "Restart the optical-flow sensor by itself when it stops working: 1 yes, 0 no",
        0.0,
        1.0,
    ),
    tunable(
        "motion.restart",
        "Restart the optical-flow sensor now: set to 1",
        0.0,
        1.0,
    ),
    tunable(
        HOME_RESET,
        "Start the position estimate again from 0, 0: set to 1",
        0.0,
        1.0,
    ),
    tunable(
        "motion.adaptive",
        "Trust the optical flow less in poor light: 1 yes, 0 the same always",
        0.0,
        1.0,
    ),
    tunable(
        "motion.factoryCal",
        "Use the flow sensor's own factory calibration: 1 yes, 0 no. Changing it restarts the sensor",
        0.0,
        1.0,
    ),
    tunable(
        "motion.measured",
        "Measure how much the optical flow jumps about, and trust it no more than that: 1 yes, 0 no",
        0.0,
        1.0,
    ),
    tunable(
        "flowCal.scaleX",
        "Forward count scale from level carry calibration",
        0.7,
        1.3,
    ),
    tunable(
        "flowCal.scaleY",
        "Left count scale from level carry calibration",
        0.7,
        1.3,
    ),
    tunable(
        "flowCal.gyroFactor",
        "Flow rotation compensation from fixed-centre rotation tests",
        0.5,
        1.5,
    ),
    tunable(
        "motion.flowStdFixed",
        "How unsure the optical flow counts as being, in pixels, when not adaptive",
        0.1,
        10.0,
    ),
    tunable(
        "controller.tiltComp",
        "Add motor power while leaning: 1 yes, 0 no",
        0.0,
        1.0,
    ),
    tunable(
        "posCtlPid.zKd",
        "Height error changing, to climb speed",
        0.0,
        2.0,
    ),
    tunable(
        "posCtlPid.xKd",
        "Forward position error changing, to speed",
        0.0,
        2.0,
    ),
    tunable(
        "posCtlPid.yKd",
        "Sideways position error changing, to speed",
        0.0,
        2.0,
    ),
    tunable(
        "posCtlPid.zVelMax",
        "Fastest climb or descent the height hold may use, in metres a second",
        0.1,
        1.5,
    ),
    tunable(
        "velCtlPid.vxKd",
        "Forward speed error changing, to lean",
        0.0,
        10.0,
    ),
    tunable(
        "velCtlPid.vyKd",
        "Sideways speed error changing, to lean",
        0.0,
        10.0,
    ),
    tunable(
        "velCtlPid.vzKd",
        "Climb-speed error changing, to thrust",
        0.0,
        10.0,
    ),
    tunable(
        "pid_attitude.roll_kp",
        "Roll: angle error to turn rate",
        1.0,
        12.0,
    ),
    tunable(
        "pid_attitude.roll_ki",
        "Roll: angle error built up over time",
        0.0,
        10.0,
    ),
    tunable(
        "pid_attitude.roll_kd",
        "Roll: angle error changing",
        0.0,
        2.0,
    ),
    tunable(
        "pid_attitude.pitch_kp",
        "Pitch: angle error to turn rate",
        1.0,
        12.0,
    ),
    tunable(
        "pid_attitude.pitch_ki",
        "Pitch: angle error built up over time",
        0.0,
        10.0,
    ),
    tunable(
        "pid_attitude.pitch_kd",
        "Pitch: angle error changing",
        0.0,
        2.0,
    ),
    tunable(
        "pid_attitude.yaw_kp",
        "Yaw: angle error to turn rate",
        1.0,
        12.0,
    ),
    tunable(
        "pid_attitude.yaw_ki",
        "Yaw: angle error built up over time",
        0.0,
        10.0,
    ),
    tunable("pid_attitude.yaw_kd", "Yaw: angle error changing", 0.0, 2.0),
    tunable(
        "pid_rate.roll_kp",
        "Roll: turn-rate error to motor power",
        40.0,
        400.0,
    ),
    tunable(
        "pid_rate.roll_ki",
        "Roll: turn-rate error built up over time",
        0.0,
        800.0,
    ),
    tunable(
        "pid_rate.roll_kd",
        "Roll: turn-rate error changing",
        0.0,
        8.0,
    ),
    tunable(
        "pid_rate.pitch_kp",
        "Pitch: turn-rate error to motor power",
        40.0,
        400.0,
    ),
    tunable(
        "pid_rate.pitch_ki",
        "Pitch: turn-rate error built up over time",
        0.0,
        800.0,
    ),
    tunable(
        "pid_rate.pitch_kd",
        "Pitch: turn-rate error changing",
        0.0,
        8.0,
    ),
    tunable(
        "pid_rate.yaw_kp",
        "Yaw: turn-rate error to motor power",
        40.0,
        400.0,
    ),
    tunable(
        "pid_rate.yaw_ki",
        "Yaw: turn-rate error built up over time",
        0.0,
        800.0,
    ),
    tunable("pid_rate.yaw_kd", "Yaw: turn-rate error changing", 0.0, 8.0),
];

/// The names of [`SETTINGS`].
pub fn setting_names() -> impl Iterator<Item = &'static str> {
    SETTINGS.iter().map(|setting| setting.name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamPhase {
    Counting,
    Reading { read: u16, total: u16 },
    Fetching,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum WriteError {
    #[error("{0} is not a setting the desktop may change")]
    NotWritable(String),
    #[error("{name} must be between {low} and {high}")]
    OutOfRange { name: String, low: f64, high: f64 },
    #[error("the drone's settings have not been read yet")]
    NotReady,
    #[error("the drone has no setting called {0}")]
    NotOnDrone(String),
}

/// How the last write ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WriteOutcome {
    /// The drone echoed it, so it is in use.
    Applied,
    /// The drone answered that it does not know the setting.
    Refused,
    /// No answer after every try; the setting may or may not have changed.
    NoAnswer,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamWrite {
    pub name: &'static str,
    pub value: f64,
    pub outcome: WriteOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Found {
    name: &'static str,
    id: u16,
    kind: u8,
}

/// A value's bytes, as the drone stores it. At most eight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bytes {
    data: [u8; 8],
    len: u8,
}

impl Bytes {
    fn as_slice(&self) -> &[u8] {
        &self.data[..usize::from(self.len)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Info,
    Item(u16),
    Value(u16),
    Write { id: u16, bytes: Bytes, value: f64 },
}

#[derive(Debug)]
pub struct ParamReader {
    phase: ParamPhase,
    total: u16,
    found: Vec<Found>,
    values: Vec<(&'static str, f64)>,
    next: Option<Step>,
    pending: Option<(Step, Instant, u32)>,
    writes: VecDeque<Step>,
    last_write: Option<ParamWrite>,
    /// What each setting was when first read, to go back to.
    first: Vec<(&'static str, f64)>,
}

impl Default for ParamReader {
    fn default() -> Self {
        Self::new()
    }
}

impl ParamReader {
    pub fn new() -> Self {
        Self {
            phase: ParamPhase::Counting,
            total: 0,
            found: Vec::new(),
            values: Vec::new(),
            next: Some(Step::Info),
            pending: None,
            writes: VecDeque::new(),
            last_write: None,
            first: Vec::new(),
        }
    }

    /// Puts every changed setting back to what it was when this session first read it. Returns how many.
    pub fn put_back(&mut self) -> Result<usize, WriteError> {
        let changed: Vec<(&'static str, f64)> = self
            .first
            .iter()
            .filter(|first| !self.values.contains(first))
            .copied()
            .collect();
        for (name, value) in &changed {
            // As read from the drone, so it is allowed even if it is outside the range offered.
            let found = self
                .found
                .iter()
                .find(|found| found.name == *name)
                .ok_or_else(|| WriteError::NotOnDrone((*name).to_string()))?;
            let bytes = encode(found.kind, *value)
                .ok_or_else(|| WriteError::NotWritable((*name).to_string()))?;
            self.writes.push_back(Step::Write {
                id: found.id,
                bytes,
                value: *value,
            });
        }
        Ok(changed.len())
    }

    pub fn phase(&self) -> ParamPhase {
        self.phase
    }

    /// The settings read so far, by name, with any written since.
    pub fn values(&self) -> &[(&'static str, f64)] {
        &self.values
    }

    /// Writes waiting for the drone to confirm them, the one in flight included.
    pub fn writes_pending(&self) -> usize {
        self.writes.len() + usize::from(matches!(self.pending, Some((Step::Write { .. }, _, _))))
    }

    pub fn last_write(&self) -> Option<ParamWrite> {
        self.last_write
    }

    /// Queues a change to one of [`SETTINGS`]. It goes out once the settings are read, after any earlier writes.
    pub fn write(&mut self, name: &str, value: f64) -> Result<(), WriteError> {
        let setting = SETTINGS
            .iter()
            .find(|setting| setting.name == name)
            .ok_or_else(|| WriteError::NotWritable(name.to_string()))?;
        let (low, high) = setting
            .range
            .ok_or_else(|| WriteError::NotWritable(name.to_string()))?;
        if !(low..=high).contains(&value) {
            return Err(WriteError::OutOfRange {
                name: name.to_string(),
                low,
                high,
            });
        }
        if !matches!(self.phase, ParamPhase::Done) {
            return Err(WriteError::NotReady);
        }
        let found = self
            .found
            .iter()
            .find(|found| found.name == name)
            .ok_or_else(|| WriteError::NotOnDrone(name.to_string()))?;
        let bytes =
            encode(found.kind, value).ok_or_else(|| WriteError::NotWritable(name.to_string()))?;
        self.writes.push_back(Step::Write {
            id: found.id,
            bytes,
            value: decode(found.kind, bytes.as_slice()).unwrap_or(value),
        });
        Ok(())
    }

    fn request(step: Step) -> Packet {
        match step {
            Step::Info => Packet::new(Port::Param, TOC, vec![TOC_GET_INFO_V2]),
            Step::Item(id) => {
                let [low, high] = id.to_le_bytes();
                Packet::new(Port::Param, TOC, vec![TOC_GET_ITEM_V2, low, high])
            }
            Step::Value(id) => Packet::new(Port::Param, READ, id.to_le_bytes().to_vec()),
            Step::Write { id, bytes, .. } => {
                let mut data = id.to_le_bytes().to_vec();
                data.extend_from_slice(bytes.as_slice());
                Packet::new(Port::Param, WRITE, data)
            }
        }
    }

    pub fn poll(&mut self, now: Instant) -> Option<Packet> {
        if let Some((step, sent_at, tries)) = &mut self.pending {
            if now.duration_since(*sent_at) < RETRY_AFTER {
                return None;
            }
            if *tries >= MAX_TRIES {
                let step = *step;
                self.pending = None;
                if let Step::Write { id, value, .. } = step {
                    self.finish_write(id, value, WriteOutcome::NoAnswer);
                    return self.poll(now);
                }
                self.next = None;
                self.phase = ParamPhase::Failed;
                return None;
            }
            *tries += 1;
            *sent_at = now;
            return Some(Self::request(*step));
        }
        let step = match self.next.take() {
            Some(step) => step,
            None if self.phase == ParamPhase::Done => self.writes.pop_front()?,
            None => return None,
        };
        self.pending = Some((step, now, 1));
        Some(Self::request(step))
    }

    pub fn on_packet(&mut self, packet: &Packet) {
        if packet.port != Port::Param as u8 {
            return;
        }
        let Some((step, _, _)) = self.pending else {
            return;
        };
        let data = packet.data.as_slice();
        if let (Step::Write { id, bytes, value }, WRITE) = (step, packet.channel) {
            let [low, high, rest @ ..] = data else {
                return;
            };
            if u16::from_le_bytes([*low, *high]) != id {
                return;
            }
            self.pending = None;
            // `ENOENT` means the drone does not know the id. Any other answer that is not the value sent is counted
            // as refused too, rather than guessed at.
            let outcome = if rest == bytes.as_slice() {
                WriteOutcome::Applied
            } else {
                WriteOutcome::Refused
            };
            self.finish_write(id, value, outcome);
            return;
        }
        let answered = match (step, packet.channel) {
            (Step::Info, TOC) => match data {
                [TOC_GET_INFO_V2, low, high, ..] => {
                    self.total = u16::from_le_bytes([*low, *high]);
                    true
                }
                _ => false,
            },
            (Step::Item(id), TOC) => self.on_item(id, data),
            (Step::Value(id), READ) => self.on_value(id, data),
            _ => false,
        };
        if answered {
            self.pending = None;
            self.advance(step);
        }
    }

    fn finish_write(&mut self, id: u16, value: f64, outcome: WriteOutcome) {
        let Some(found) = self.found.iter().find(|found| found.id == id).copied() else {
            return;
        };
        // The firmware puts these back to 0 as soon as it has acted on them.
        if outcome == WriteOutcome::Applied && !matches!(found.name, FLOW_RESTART | HOME_RESET) {
            match self.values.iter_mut().find(|(name, _)| *name == found.name) {
                Some(entry) => entry.1 = value,
                None => self.values.push((found.name, value)),
            }
        }
        self.last_write = Some(ParamWrite {
            name: found.name,
            value,
            outcome,
        });
    }

    fn on_item(&mut self, id: u16, data: &[u8]) -> bool {
        let [TOC_GET_ITEM_V2, low, high, kind, names @ ..] = data else {
            return false;
        };
        if u16::from_le_bytes([*low, *high]) != id {
            return false;
        }
        let mut parts = names.split(|byte| *byte == 0);
        let (Some(group), Some(name)) = (parts.next(), parts.next()) else {
            return false;
        };
        let full = format!(
            "{}.{}",
            String::from_utf8_lossy(group),
            String::from_utf8_lossy(name)
        );
        if let Some(wanted) = setting_names().find(|wanted| *wanted == full) {
            self.found.push(Found {
                name: wanted,
                id,
                kind: *kind,
            });
        }
        true
    }

    fn on_value(&mut self, id: u16, data: &[u8]) -> bool {
        let Some(found) = self.found.iter().find(|found| found.id == id).copied() else {
            return false;
        };
        let [low, high, rest @ ..] = data else {
            return false;
        };
        if u16::from_le_bytes([*low, *high]) != id {
            return false;
        }
        let size = 1usize << (found.kind & 0x03);
        // Newer firmware puts a status byte before the value; older sends the value alone.
        let bytes = if rest.len() == size + 1 {
            if rest[0] != 0 {
                return true;
            }
            &rest[1..]
        } else if rest.len() == size {
            rest
        } else {
            return false;
        };
        if let Some(value) = decode(found.kind, bytes) {
            self.values.push((found.name, value));
            self.first.push((found.name, value));
        }
        true
    }

    fn advance(&mut self, done: Step) {
        let next_value = |found: &[Found], after: Option<u16>| {
            let position = after.map_or(0, |id| {
                found
                    .iter()
                    .position(|f| f.id == id)
                    .map_or(found.len(), |at| at + 1)
            });
            found.get(position).map(|f| Step::Value(f.id))
        };
        self.next = match done {
            Step::Info | Step::Item(_) => {
                let read = match done {
                    Step::Item(id) => id + 1,
                    _ => 0,
                };
                self.phase = ParamPhase::Reading {
                    read,
                    total: self.total,
                };
                if read < self.total && self.found.len() < SETTINGS.len() {
                    Some(Step::Item(read))
                } else {
                    self.phase = ParamPhase::Fetching;
                    next_value(&self.found, None)
                }
            }
            Step::Value(id) => next_value(&self.found, Some(id)),
            Step::Write { .. } => None,
        };
        if self.next.is_none() {
            self.phase = if self.found.is_empty() {
                ParamPhase::Failed
            } else {
                ParamPhase::Done
            };
        }
    }
}

/// A Crazyflie parameter type: the low two bits give the size, 0x04 marks a float and 0x08 an unsigned integer.
fn decode(kind: u8, bytes: &[u8]) -> Option<f64> {
    let float = kind & 0x04 != 0;
    let unsigned = kind & 0x08 != 0;
    Some(match (bytes.len(), float, unsigned) {
        (4, true, _) => f64::from(f32::from_le_bytes(bytes.try_into().ok()?)),
        (8, true, _) => f64::from_le_bytes(bytes.try_into().ok()?),
        (1, false, true) => f64::from(bytes[0]),
        (1, false, false) => f64::from(bytes[0] as i8),
        (2, false, true) => f64::from(u16::from_le_bytes(bytes.try_into().ok()?)),
        (2, false, false) => f64::from(i16::from_le_bytes(bytes.try_into().ok()?)),
        (4, false, true) => f64::from(u32::from_le_bytes(bytes.try_into().ok()?)),
        (4, false, false) => f64::from(i32::from_le_bytes(bytes.try_into().ok()?)),
        _ => return None,
    })
}

/// The bytes the drone stores `value` as, for a setting of type `kind`. Integers are rounded; a value the type cannot
/// hold gives `None`.
fn encode(kind: u8, value: f64) -> Option<Bytes> {
    let float = kind & 0x04 != 0;
    let unsigned = kind & 0x08 != 0;
    let size = 1usize << (kind & 0x03);
    let rounded = value.round();
    let fits = |low: f64, high: f64| (low..=high).contains(&rounded).then_some(rounded);
    let mut data = [0u8; 8];
    match (size, float, unsigned) {
        (4, true, _) => data[..4].copy_from_slice(&(value as f32).to_le_bytes()),
        (8, true, _) => data.copy_from_slice(&value.to_le_bytes()),
        (1, false, true) => data[0] = fits(0.0, 255.0)? as u8,
        (1, false, false) => data[0] = (fits(-128.0, 127.0)? as i8) as u8,
        (2, false, true) => data[..2].copy_from_slice(&(fits(0.0, 65535.0)? as u16).to_le_bytes()),
        (2, false, false) => {
            data[..2].copy_from_slice(&(fits(-32768.0, 32767.0)? as i16).to_le_bytes())
        }
        (4, false, true) => {
            data[..4].copy_from_slice(&(fits(0.0, f64::from(u32::MAX))? as u32).to_le_bytes())
        }
        (4, false, false) => data[..4].copy_from_slice(
            &(fits(f64::from(i32::MIN), f64::from(i32::MAX))? as i32).to_le_bytes(),
        ),
        _ => return None,
    }
    Some(Bytes {
        data,
        len: size as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the firmware puts after the id when it does not know a setting.
    const ENOENT: u8 = 2;

    /// A stand-in parameter service. `status` adds the newer firmware's status byte to each value.
    fn answer(table: &[(&str, u8, Vec<u8>)], request: &Packet, status: bool) -> Option<Packet> {
        let data = match (request.channel, request.data.as_slice()) {
            (TOC, [TOC_GET_INFO_V2]) => {
                let mut reply = vec![TOC_GET_INFO_V2];
                reply.extend_from_slice(&(table.len() as u16).to_le_bytes());
                reply.extend_from_slice(&[0; 4]);
                reply
            }
            (TOC, [TOC_GET_ITEM_V2, low, high]) => {
                let (name, kind, _) = &table[usize::from(u16::from_le_bytes([*low, *high]))];
                let (group, name) = name.split_once('.').unwrap();
                let mut reply = vec![TOC_GET_ITEM_V2, *low, *high, *kind];
                reply.extend_from_slice(group.as_bytes());
                reply.push(0);
                reply.extend_from_slice(name.as_bytes());
                reply.push(0);
                reply
            }
            (WRITE, [low, high, value @ ..]) => {
                let id = usize::from(u16::from_le_bytes([*low, *high]));
                if id >= table.len() {
                    vec![*low, *high, ENOENT]
                } else {
                    let mut reply = vec![*low, *high];
                    reply.extend_from_slice(value);
                    reply
                }
            }
            (READ, [low, high]) => {
                let (_, _, value) = &table[usize::from(u16::from_le_bytes([*low, *high]))];
                let mut reply = vec![*low, *high];
                if status {
                    reply.push(0);
                }
                reply.extend_from_slice(value);
                reply
            }
            _ => return None,
        };
        Some(Packet::new(Port::Param, request.channel, data))
    }

    fn table() -> Vec<(&'static str, u8, Vec<u8>)> {
        vec![
            ("imu.gyro", 0x06, 1.0f32.to_le_bytes().to_vec()),
            (
                "posCtlPid.thrustBase",
                0x09,
                24000u16.to_le_bytes().to_vec(),
            ),
            ("posCtlPid.zKp", 0x06, 1.6f32.to_le_bytes().to_vec()),
            ("stabilizer.estimator", 0x08, vec![2]),
            ("velCtlPid.vzKp", 0x06, 22.0f32.to_le_bytes().to_vec()),
        ]
    }

    fn run(status: bool) -> ParamReader {
        let mut reader = ParamReader::new();
        step(&mut reader, &table(), status, Instant::now());
        reader
    }

    /// Lets the reader talk to the stand-in for two simulated seconds, starting at `now`.
    fn step(
        reader: &mut ParamReader,
        table: &[(&str, u8, Vec<u8>)],
        status: bool,
        mut now: Instant,
    ) {
        for _ in 0..100 {
            if let Some(request) = reader.poll(now)
                && let Some(reply) = answer(table, &request, status)
            {
                reader.on_packet(&reply);
            }
            now += Duration::from_millis(20);
        }
    }

    #[test]
    fn reads_the_wanted_settings_with_or_without_a_status_byte() {
        for status in [true, false] {
            let reader = run(status);
            assert_eq!(reader.phase(), ParamPhase::Done);
            assert_eq!(
                reader.values(),
                &[
                    ("posCtlPid.thrustBase", 24000.0),
                    ("posCtlPid.zKp", f64::from(1.6f32)),
                    ("stabilizer.estimator", 2.0),
                    ("velCtlPid.vzKp", 22.0),
                ]
            );
        }
    }

    #[test]
    fn writes_a_setting_and_keeps_the_new_value() {
        let mut reader = run(true);
        reader.write("posCtlPid.thrustBase", 36000.0).unwrap();
        reader.write("velCtlPid.vzKp", 18.5).unwrap();
        assert_eq!(reader.writes_pending(), 2);
        let mut sent = Vec::new();
        let start = Instant::now();
        if let Some(request) = reader.poll(start) {
            sent.push(request.clone());
            reader.on_packet(&answer(&table(), &request, true).unwrap());
        }
        assert_eq!(sent[0].channel, WRITE);
        assert_eq!(
            sent[0].data,
            [&1u16.to_le_bytes()[..], &36000u16.to_le_bytes()].concat()
        );
        step(&mut reader, &table(), true, start);
        assert_eq!(reader.writes_pending(), 0);
        assert_eq!(
            reader.last_write(),
            Some(ParamWrite {
                name: "velCtlPid.vzKp",
                value: 18.5,
                outcome: WriteOutcome::Applied
            })
        );
        let value = |name| reader.values().iter().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(value("posCtlPid.thrustBase"), 36000.0);
        assert_eq!(value("velCtlPid.vzKp"), 18.5);
    }

    #[test]
    fn refuses_writes_it_should_not_send() {
        let mut reader = ParamReader::new();
        assert_eq!(
            reader.write("posCtlPid.thrustBase", 36000.0),
            Err(WriteError::NotReady)
        );
        let mut reader = run(true);
        assert!(matches!(
            reader.write("posCtlPid.thrustBase", 65000.0),
            Err(WriteError::OutOfRange { .. })
        ));
        assert!(matches!(
            reader.write("stabilizer.estimator", 1.0),
            Err(WriteError::NotWritable(_))
        ));
        assert!(matches!(
            reader.write("motorPowerSet.m1", 1.0),
            Err(WriteError::NotWritable(_))
        ));
        // In the list, but this stand-in drone has no such setting.
        assert_eq!(
            reader.write("posCtlPid.xKp", 1.0),
            Err(WriteError::NotOnDrone("posCtlPid.xKp".into()))
        );
        assert_eq!(reader.writes_pending(), 0);
    }

    #[test]
    fn a_write_nobody_answers_is_reported_and_the_rest_go_on() {
        let mut reader = run(true);
        reader.write("posCtlPid.zKp", 1.2).unwrap();
        reader.write("posCtlPid.thrustBase", 35000.0).unwrap();
        let start = Instant::now();
        let mut now = start;
        // The drone stays silent for the first write.
        while reader.writes_pending() == 2 {
            reader.poll(now);
            now += Duration::from_millis(100);
            assert!(now - start < Duration::from_secs(10));
        }
        assert_eq!(
            reader.last_write().map(|write| write.outcome),
            Some(WriteOutcome::NoAnswer)
        );
        assert_eq!(reader.phase(), ParamPhase::Done);
        step(&mut reader, &table(), true, now);
        assert_eq!(
            reader.last_write(),
            Some(ParamWrite {
                name: "posCtlPid.thrustBase",
                value: 35000.0,
                outcome: WriteOutcome::Applied
            })
        );
    }

    #[test]
    fn encodes_what_decode_reads() {
        for (kind, value) in [
            (0x08, 200.0),
            (0x00, -1.0),
            (0x01, -2.0),
            (0x09, 36000.0),
            (0x0a, 7.0),
            (0x06, 0.5),
        ] {
            let bytes = encode(kind, value).unwrap();
            assert_eq!(decode(kind, bytes.as_slice()), Some(value));
        }
        assert_eq!(encode(0x09, 70000.0), None);
        assert_eq!(
            encode(0x09, 36000.4).map(|b| b.as_slice().to_vec()),
            Some(36000u16.to_le_bytes().to_vec())
        );
    }

    #[test]
    fn gives_up_on_a_silent_drone() {
        let mut reader = ParamReader::new();
        let start = Instant::now();
        let sent = (0..100)
            .filter(|step| {
                reader
                    .poll(start + Duration::from_millis(step * 100))
                    .is_some()
            })
            .count();
        assert_eq!(sent, MAX_TRIES as usize);
        assert_eq!(reader.phase(), ParamPhase::Failed);
    }

    #[test]
    fn decodes_parameter_types() {
        assert_eq!(decode(0x08, &[200]), Some(200.0));
        assert_eq!(decode(0x00, &[0xff]), Some(-1.0));
        assert_eq!(decode(0x01, &(-2i16).to_le_bytes()), Some(-2.0));
        assert_eq!(decode(0x0a, &7u32.to_le_bytes()), Some(7.0));
        assert_eq!(decode(0x06, &0.5f32.to_le_bytes()), Some(0.5));
    }
}
