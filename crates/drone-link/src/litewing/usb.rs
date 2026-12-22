//! Reaches the drone through flipzero's USB port, so the computer does not have to join the drone's network.
//!
//! flipzero is a small ESP32-C3 board whose hub network the drone joins. Plugged into the computer, it passes CRTP
//! packets between USB and the drone. Each frame, both ways, is `0x00 COBS(type, payload, crc16) 0x00`; log text
//! shares the port and never contains a zero, so it falls out as frames that do not decode. flipzero adds and checks
//! the sum byte that ESP-Drone wants, so packets cross USB without it. The other end is `src/dongle.cpp` in the
//! flipzero repository.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use serialport::{SerialPort, SerialPortType};

use super::crtp::{DecodeError, Packet};

const HELLO: u8 = 0x01;
const TO_DRONE: u8 = 0x02;
const STATUS: u8 = 0x81;
const FROM_DRONE: u8 = 0x82;

/// flipzero forwards only while it hears from the computer, and answers each hello with its status.
const HELLO_EVERY: Duration = Duration::from_millis(500);
const WRITE_TIMEOUT: Duration = Duration::from_millis(100);
/// The built-in USB of ESP32 chips, which flipzero uses. Other boards share it, so a port must also answer a hello.
const USB_ID: (u16, u16) = (0x303a, 0x1001);
/// The longest run of bytes kept while waiting for the end of a frame. Frames are far shorter; log text may not be.
const LONGEST_FRAME: usize = 512;

/// What flipzero says about itself and the drone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlipzeroStatus {
    /// Its hub network is on.
    pub hub: bool,
    /// The drone is on that network.
    pub drone: bool,
    /// The drone's signal there in dBm, 0 if unknown.
    pub rssi: i8,
    /// Packets it could not pass on.
    pub dropped: u32,
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xffff, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte) << 8, |crc, _| {
            if crc & 0x8000 != 0 {
                crc << 1 ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

fn encode_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut raw = vec![kind];
    raw.extend_from_slice(payload);
    raw.extend_from_slice(&crc16(&raw).to_le_bytes());
    let mut frame = vec![0];
    // Frames are shorter than 254 bytes, so COBS never needs its long-run case.
    for part in raw.split(|byte| *byte == 0) {
        frame.push(part.len() as u8 + 1);
        frame.extend_from_slice(part);
    }
    frame.push(0);
    frame
}

/// The type and payload of what stood between two zeros, or `None` if it is not a sound frame, such as log text.
fn decode_frame(frame: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut raw = Vec::with_capacity(frame.len());
    let mut rest = frame;
    while let Some((&code, after)) = rest.split_first() {
        let length = usize::from(code).checked_sub(1)?;
        raw.extend_from_slice(after.get(..length)?);
        rest = &after[length..];
        if !rest.is_empty() {
            raw.push(0);
        }
    }
    let (body, crc) = raw.split_last_chunk::<2>()?;
    let (&kind, payload) = body.split_first()?;
    (crc16(body) == u16::from_le_bytes(*crc)).then(|| (kind, payload.to_vec()))
}

fn read_status(payload: &[u8]) -> Option<FlipzeroStatus> {
    let payload: &[u8; 18] = payload.try_into().ok()?;
    Some(FlipzeroStatus {
        hub: payload[4] & 1 != 0,
        drone: payload[4] & 2 != 0,
        rssi: payload[5] as i8,
        dropped: u32::from_le_bytes([payload[14], payload[15], payload[16], payload[17]]),
    })
}

/// An open USB connection to flipzero.
pub struct Flipzero {
    port: Box<dyn SerialPort>,
    pending: Vec<u8>,
    said_hello: Option<Instant>,
    token: u32,
    status: Option<FlipzeroStatus>,
}

impl Flipzero {
    /// The USB ports that could be a flipzero.
    pub fn ports() -> Vec<String> {
        serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .filter(|port| {
                matches!(&port.port_type, SerialPortType::UsbPort(usb) if (usb.vid, usb.pid) == USB_ID)
            })
            .map(|port| port.port_name)
            // macOS lists every port twice; the tty one waits for a modem's carrier when opened.
            .filter(|name| !name.starts_with("/dev/tty."))
            .collect()
    }

    /// Opens a port for this program alone. The control lines are left as the system sets them: switching them by
    /// hand restarts the board, which would cut the drone's link.
    pub fn open(name: &str) -> io::Result<Self> {
        let port = serialport::new(name, 115_200)
            .timeout(WRITE_TIMEOUT)
            .open()?;
        Ok(Self::on(port))
    }

    /// Speaks over a port that is already open.
    pub fn on(port: Box<dyn SerialPort>) -> Self {
        Self {
            port,
            pending: Vec::new(),
            said_hello: None,
            token: 0,
            status: None,
        }
    }

    /// Asks for flipzero's status. `None` means nothing on this port answers like a flipzero with the dongle firmware.
    pub fn probe(&mut self, limit: Duration) -> io::Result<Option<FlipzeroStatus>> {
        let end = Instant::now() + limit;
        while self.status.is_none() && Instant::now() < end {
            self.keep_awake(Instant::now())?;
            self.receive(Duration::from_millis(20))?;
        }
        Ok(self.status)
    }

    pub fn status(&self) -> Option<FlipzeroStatus> {
        self.status
    }

    /// Says hello when one is due.
    pub(super) fn keep_awake(&mut self, now: Instant) -> io::Result<()> {
        if self
            .said_hello
            .is_some_and(|at| now.saturating_duration_since(at) < HELLO_EVERY)
        {
            return Ok(());
        }
        self.said_hello = Some(now);
        self.token = self.token.wrapping_add(1);
        self.write(&encode_frame(HELLO, &self.token.to_le_bytes()))
    }

    pub(super) fn send(&mut self, packet: &Packet) -> io::Result<()> {
        self.write(&encode_frame(TO_DRONE, &packet.encode(false)))
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.port.set_timeout(WRITE_TIMEOUT)?;
        self.port.write_all(bytes)
    }

    /// Waits up to `wait` for bytes, and returns the packets they complete. An error means the cable or board is gone.
    pub(super) fn receive(
        &mut self,
        wait: Duration,
    ) -> io::Result<Vec<Result<Packet, DecodeError>>> {
        self.port.set_timeout(wait)?;
        let mut buffer = [0u8; 512];
        let length = match self.port.read(&mut buffer) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(length) => length,
            Err(error) if is_quiet(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut packets = Vec::new();
        for &byte in &buffer[..length] {
            if byte != 0 {
                if self.pending.len() < LONGEST_FRAME {
                    self.pending.push(byte);
                }
                continue;
            }
            match decode_frame(&std::mem::take(&mut self.pending)) {
                Some((FROM_DRONE, payload)) => packets.push(Packet::decode(&payload, false)),
                Some((STATUS, payload)) => self.status = read_status(&payload).or(self.status),
                _ => {}
            }
        }
        Ok(packets)
    }
}

/// Nothing arrived, or nothing could be taken, in time: the port itself is fine.
pub(super) fn is_quiet(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// Made with flipzero's own `dongle/flipzero_link.py`.
    const HELLO_FRAME: &str = "00080104030201bf5e00";
    const PACKET_FRAME: &str = "0003027c0102050308ec00";
    const STATUS_FRAME: &str = "0003810701010503e1480801034708010101010103b9c300";

    #[test]
    fn frames_match_flipzeros_own_code() {
        assert_eq!(
            encode_frame(HELLO, &0x0102_0304u32.to_le_bytes()),
            hex(HELLO_FRAME)
        );
        assert_eq!(
            encode_frame(TO_DRONE, &[0x7c, 0, 0, 5, 0]),
            hex(PACKET_FRAME)
        );
    }

    #[test]
    fn reads_flipzeros_status() {
        let frame = hex(STATUS_FRAME);
        let (kind, payload) = decode_frame(&frame[1..frame.len() - 1]).unwrap();
        assert_eq!(kind, STATUS);
        assert_eq!(
            read_status(&payload),
            Some(FlipzeroStatus {
                hub: true,
                drone: true,
                rssi: -31,
                dropped: 0
            })
        );
    }

    #[test]
    fn every_payload_length_survives_the_round_trip() {
        for length in 0..=31 {
            for fill in [0, 1, 0xff] {
                let payload = vec![fill; length];
                let frame = encode_frame(FROM_DRONE, &payload);
                assert!(!frame[1..frame.len() - 1].contains(&0));
                assert_eq!(
                    decode_frame(&frame[1..frame.len() - 1]),
                    Some((FROM_DRONE, payload))
                );
            }
        }
    }

    #[test]
    fn refuses_log_text_and_damaged_frames() {
        assert_eq!(decode_frame(b""), None);
        assert_eq!(decode_frame(b"Hub: device joined\r\n"), None);
        let mut frame = hex(PACKET_FRAME);
        frame[3] ^= 1;
        assert_eq!(decode_frame(&frame[1..frame.len() - 1]), None);
    }

    /// A flipzero on a virtual serial port whose drone only answers link echoes. It prints log text between frames.
    #[cfg(unix)]
    fn fake_flipzero(
        unplug: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> (Flipzero, std::thread::JoinHandle<Vec<Packet>>) {
        use std::sync::atomic::Ordering;
        let (mut board, computer) = serialport::TTYPort::pair().unwrap();
        let worker = std::thread::spawn(move || {
            board.set_timeout(Duration::from_millis(5)).unwrap();
            let (mut pending, mut heard) = (Vec::new(), Vec::new());
            while !unplug.load(Ordering::SeqCst) {
                let mut buffer = [0; 256];
                let Ok(length) = board.read(&mut buffer) else {
                    continue;
                };
                for &byte in &buffer[..length] {
                    if byte != 0 {
                        pending.push(byte);
                        continue;
                    }
                    match decode_frame(&std::mem::take(&mut pending)) {
                        Some((HELLO, token)) => {
                            let mut status = token;
                            status.extend([3, -31i8 as u8]);
                            status.extend([0; 12]);
                            let _ = board.write_all(b"Hub: devices connected\r\n");
                            let _ = board.write_all(&encode_frame(STATUS, &status));
                        }
                        Some((TO_DRONE, packet)) => {
                            let parsed = Packet::decode(&packet, false).unwrap();
                            if super::super::crtp::echo_sequence(&parsed).is_some() {
                                let _ = board.write_all(&encode_frame(FROM_DRONE, &packet));
                            }
                            heard.push(parsed);
                        }
                        _ => {}
                    }
                }
            }
            heard
        });
        (Flipzero::on(Box::new(computer)), worker)
    }

    #[cfg(unix)]
    #[test]
    fn flies_the_link_over_usb_until_it_is_unplugged() {
        use super::super::{LiteWing, LiteWingConfig};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        fn wait_for(what: &str, ready: impl Fn() -> bool) {
            let end = Instant::now() + Duration::from_secs(5);
            while !ready() {
                assert!(Instant::now() < end, "never happened: {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let unplug = Arc::new(AtomicBool::new(false));
        let (mut flipzero, board) = fake_flipzero(unplug.clone());
        let status = flipzero.probe(Duration::from_secs(2)).unwrap().unwrap();
        assert!(status.hub && status.drone);

        let link = LiteWing::open_usb(flipzero, LiteWingConfig::default()).unwrap();
        wait_for("the drone answering", || {
            link.status().connected && link.status().round_trip.is_some()
        });
        assert_eq!(link.status().flipzero, Some(status));
        link.arm().unwrap();

        unplug.store(true, Ordering::SeqCst);
        let heard = board.join().unwrap();
        assert!(!heard.is_empty());
        wait_for("the session ending", || link.status().closed);
        assert!(!link.status().connected);
        assert!(link.arm().is_err());
    }
}
