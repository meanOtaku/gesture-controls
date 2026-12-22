//! CRTP, the Crazyflie packet format, as ESP-Drone carries it over UDP: one packet per datagram, a header byte, up to
//! 31 bytes of data, and a checksum byte (the sum of all the others, modulo 256) in both directions.
//!
//! Only what the desktop needs is here: the link echo, the console, setpoints, and the parts of the log service that
//! read telemetry. Everything is little-endian.

/// The most data one packet carries, after the header.
pub const MAX_DATA: usize = 30;

/// Where a packet goes on the drone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    Console = 0,
    Param = 2,
    Commander = 3,
    Log = 5,
    GenericSetpoint = 7,
    Leds = 9,
    Link = 15,
}

impl Port {
    fn from_number(number: u8) -> Option<Self> {
        Some(match number {
            0 => Self::Console,
            2 => Self::Param,
            3 => Self::Commander,
            5 => Self::Log,
            7 => Self::GenericSetpoint,
            9 => Self::Leds,
            15 => Self::Link,
            _ => return None,
        })
    }
}

/// Link service channel 0 sends back whatever it receives.
pub const LINK_ECHO: u8 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// The raw port number, so packets for ports this crate does not know still parse.
    pub port: u8,
    pub channel: u8,
    pub data: Vec<u8>,
}

impl Packet {
    pub fn new(port: Port, channel: u8, data: Vec<u8>) -> Self {
        debug_assert!(data.len() <= MAX_DATA, "CRTP data too long: {}", data.len());
        debug_assert!(channel < 4);
        Self {
            port: port as u8,
            channel,
            data,
        }
    }

    pub fn known_port(&self) -> Option<Port> {
        Port::from_number(self.port)
    }

    pub fn is(&self, port: Port, channel: u8) -> bool {
        self.port == port as u8 && self.channel == channel
    }

    /// The header byte. The two link bits in the middle are set, as cflib sets them.
    pub fn header(&self) -> u8 {
        (self.port & 0x0f) << 4 | 0x0c | (self.channel & 0x03)
    }

    /// The datagram to send. `checksum` adds the trailing sum byte that ESP-Drone firmware requires.
    pub fn encode(&self, checksum: bool) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.data.len() + 2);
        bytes.push(self.header());
        bytes.extend_from_slice(&self.data);
        if checksum {
            bytes.push(sum(&bytes));
        }
        bytes
    }

    /// Reads a datagram. With `checksum`, the last byte must be the sum of the others, or the datagram is refused.
    pub fn decode(bytes: &[u8], checksum: bool) -> Result<Self, DecodeError> {
        let body = if checksum {
            let (&last, body) = bytes.split_last().ok_or(DecodeError::Empty)?;
            if body.is_empty() {
                return Err(DecodeError::Empty);
            }
            if sum(body) != last {
                return Err(DecodeError::Checksum);
            }
            body
        } else {
            bytes
        };
        let (&header, data) = body.split_first().ok_or(DecodeError::Empty)?;
        Ok(Self {
            port: header >> 4,
            channel: header & 0x03,
            data: data.to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Empty,
    Checksum,
}

/// ESP-Drone's checksum: every byte added up, keeping the low eight bits.
pub fn sum(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(0u8, |total, byte| total.wrapping_add(*byte))
}

/// A link echo carrying a sequence number, used to measure the round trip and to show the drone is listening.
pub fn echo(sequence: u32) -> Packet {
    Packet::new(Port::Link, LINK_ECHO, sequence.to_le_bytes().to_vec())
}

/// The sequence number in an echo that came back, if it is one of ours.
pub fn echo_sequence(packet: &Packet) -> Option<u32> {
    if !packet.is(Port::Link, LINK_ECHO) {
        return None;
    }
    Some(u32::from_le_bytes(packet.data.get(..4)?.try_into().ok()?))
}

const SETPOINT_STOP: u8 = 0;
const SETPOINT_LEVEL: u8 = 2;
const SETPOINT_HOVER: u8 = 5;
const SETPOINT_POSITION: u8 = 7;

/// Cuts the motors at once.
pub fn stop_setpoint() -> Packet {
    Packet::new(Port::GenericSetpoint, 0, vec![SETPOINT_STOP])
}

/// What the flight controller is asked to do while hovering: speeds in the drone's own frame and a height above the
/// ground, which it holds with the optical-flow and distance sensors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hover {
    /// Forward, in metres a second.
    pub vx: f32,
    /// Left, in metres a second.
    pub vy: f32,
    /// Counter-clockwise from above, in degrees a second.
    pub yaw_rate: f32,
    /// Height above the ground, in metres.
    pub height: f32,
}

pub fn hover_setpoint(hover: Hover) -> Packet {
    let mut data = Vec::with_capacity(17);
    data.push(SETPOINT_HOVER);
    for value in [hover.vx, hover.vy, hover.yaw_rate, hover.height] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    Packet::new(Port::GenericSetpoint, 0, data)
}

/// A spot to hold, in the drone's own estimate of where it is: the position controller on the drone pulls it back
/// there, where [`Hover`] only asks for zero speed and so lets small errors add up to drift.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// Metres, in the frame the drone's estimator started in when it powered on.
    pub x: f32,
    pub y: f32,
    /// Height above the ground, in metres.
    pub z: f32,
    /// Heading, in degrees.
    pub yaw: f32,
}

/// Level, holding a height, with no position or speed control at all: for when the optical flow cannot see the
/// floor, within about 10 cm of it, and its readings would push the drone sideways.
pub fn level_setpoint(height: f32) -> Packet {
    lean_setpoint(Lean {
        height,
        ..Lean::default()
    })
}

/// Holding a height while leaning, with no position or speed control: the drone drifts the way it leans.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Lean {
    /// Forward and left, in degrees.
    pub forward: f32,
    pub left: f32,
    /// Counter-clockwise from above, in degrees a second.
    pub yaw_rate: f32,
    /// Height above the ground, in metres.
    pub height: f32,
}

pub fn lean_setpoint(lean: Lean) -> Packet {
    let mut data = Vec::with_capacity(17);
    data.push(SETPOINT_LEVEL);
    // Roll and pitch in degrees, yaw rate in degrees a second, then the height.
    // The firmware's own speed controller leans forward with a negative pitch and left with a negative roll.
    for value in [
        0.0 - lean.left,
        0.0 - lean.forward,
        lean.yaw_rate,
        lean.height,
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    Packet::new(Port::GenericSetpoint, 0, data)
}

pub fn position_setpoint(position: Position) -> Packet {
    let mut data = Vec::with_capacity(17);
    data.push(SETPOINT_POSITION);
    for value in [position.x, position.y, position.z, position.yaw] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    Packet::new(Port::GenericSetpoint, 0, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_the_esp_drone_docs() {
        // The docs' worked example: header 0x30 with data 01 02 sums to 0x33.
        let bytes = [0x30, 0x01, 0x02];
        assert_eq!(sum(&bytes), 0x33);
    }

    #[test]
    fn round_trips_with_and_without_checksum() {
        let packet = Packet::new(Port::Log, 2, vec![1, 2, 3]);
        for checksum in [true, false] {
            let bytes = packet.encode(checksum);
            assert_eq!(Packet::decode(&bytes, checksum), Ok(packet.clone()));
        }
        assert_eq!(packet.encode(true), vec![0x5e, 1, 2, 3, 0x5e + 6]);
    }

    #[test]
    fn refuses_a_bad_checksum_and_empty_datagrams() {
        let mut bytes = echo(7).encode(true);
        *bytes.last_mut().unwrap() ^= 1;
        assert_eq!(Packet::decode(&bytes, true), Err(DecodeError::Checksum));
        assert_eq!(Packet::decode(&[], true), Err(DecodeError::Empty));
        assert_eq!(Packet::decode(&[0x12], true), Err(DecodeError::Empty));
        assert_eq!(Packet::decode(&[], false), Err(DecodeError::Empty));
    }

    #[test]
    fn checksum_wraps() {
        assert_eq!(sum(&[0xff, 0x02]), 0x01);
    }

    #[test]
    fn echo_carries_its_sequence() {
        let packet = echo(0x0102_0304);
        assert_eq!(packet.header(), 0xfc);
        assert_eq!(echo_sequence(&packet), Some(0x0102_0304));
        assert_eq!(
            echo_sequence(&Packet::new(Port::Console, 0, vec![0; 4])),
            None
        );
    }

    #[test]
    fn hover_is_type_five_then_four_floats() {
        let packet = hover_setpoint(Hover {
            vx: 0.25,
            vy: -0.5,
            yaw_rate: 10.0,
            height: 0.4,
        });
        assert_eq!(packet.header(), 0x7c);
        assert_eq!(packet.data.len(), 17);
        assert_eq!(packet.data[0], 5);
        assert_eq!(&packet.data[1..5], &0.25f32.to_le_bytes());
        assert_eq!(&packet.data[13..17], &0.4f32.to_le_bytes());
    }

    #[test]
    fn position_is_type_seven_then_x_y_z_yaw() {
        let packet = position_setpoint(Position {
            x: 0.5,
            y: -0.25,
            z: 0.3,
            yaw: 90.0,
        });
        assert_eq!(packet.header(), 0x7c);
        assert_eq!(packet.data.len(), 17);
        assert_eq!(packet.data[0], 7);
        assert_eq!(&packet.data[1..5], &0.5f32.to_le_bytes());
        assert_eq!(&packet.data[5..9], &(-0.25f32).to_le_bytes());
        assert_eq!(&packet.data[9..13], &0.3f32.to_le_bytes());
        assert_eq!(&packet.data[13..17], &90.0f32.to_le_bytes());
    }

    #[test]
    fn level_is_type_two_with_zero_roll_pitch_and_turn() {
        let packet = level_setpoint(0.3);
        assert_eq!(packet.data.len(), 17);
        assert_eq!(packet.data[0], 2);
        assert_eq!(&packet.data[1..13], &[0u8; 12]);
        assert_eq!(&packet.data[13..17], &0.3f32.to_le_bytes());
    }

    #[test]
    fn stop_setpoint_is_type_zero() {
        assert_eq!(stop_setpoint().data, vec![0]);
    }
}
