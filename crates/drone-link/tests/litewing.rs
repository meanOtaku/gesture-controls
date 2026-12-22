//! Runs the LiteWing link against a stand-in drone on loopback that answers as ESP-Drone firmware does: checksummed
//! CRTP, replies to whoever last sent a valid packet, and nothing at all before that.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

use drone_link::litewing::crtp::{Packet, Port, sum};
use drone_link::litewing::{
    FlightConfig, FlightError, FlightPhase, HoldMode, Leds, LiteWing, LiteWingConfig,
    LiteWingEndpoint, LiteWingError, Motion, ParamPhase, ParamWrite, TelemetryPhase, WriteError,
    WriteOutcome,
};

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const TOC: [&str; 6] = [
    "acc.x",
    "pm.vbat",
    "stateEstimate.z",
    "range.zrange",
    "stabilizer.roll",
    "motion.squal",
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    Idle,
    Stop,
    Hover {
        vx: f32,
        height: f32,
    },
    /// Roll and pitch, as the firmware reads them.
    Level {
        roll: f32,
        pitch: f32,
    },
}

#[derive(Default)]
struct Log {
    setpoints: Vec<Seen>,
    bad_checksums: usize,
    /// Channel and data of every packet for the LEDs.
    leds: Vec<(u8, Vec<u8>)>,
}

struct FakeDrone {
    endpoint: LiteWingEndpoint,
    log: Arc<Mutex<Log>>,
    /// While set the drone hears everything and answers nothing, as if out of range.
    mute: Arc<AtomicBool>,
    /// Set to restart the drone at once: it keeps answering but forgets which readings to send.
    restart: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

fn reply(socket: &UdpSocket, to: SocketAddr, port: Port, channel: u8, data: Vec<u8>) {
    let _ = socket.send_to(&Packet::new(port, channel, data).encode(true), to);
}

fn floats(header: &[u8], values: &[f32]) -> Vec<u8> {
    let mut data = header.to_vec();
    for value in values {
        data.extend_from_slice(&value.to_le_bytes());
    }
    data
}

impl FakeDrone {
    fn start() -> Self {
        let socket = UdpSocket::bind((LOOPBACK, 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        let endpoint = LiteWingEndpoint {
            host: LOOPBACK,
            port: socket.local_addr().unwrap().port(),
        };
        let log = Arc::new(Mutex::new(Log::default()));
        let mute = Arc::new(AtomicBool::new(false));
        let restart = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker = {
            let (log, mute, finished) = (log.clone(), mute.clone(), finished.clone());
            let restart = restart.clone();
            std::thread::spawn(move || {
                let mut buffer = [0; 256];
                let mut client: Option<SocketAddr> = None;
                let mut streaming = Vec::new();
                let mut last_stream = Instant::now();
                let mut greeted = false;
                while !finished.load(Ordering::SeqCst) {
                    if restart.swap(false, Ordering::SeqCst) {
                        streaming.clear();
                    }
                    if let Some(to) = client
                        && !mute.load(Ordering::SeqCst)
                        && last_stream.elapsed() >= Duration::from_millis(50)
                    {
                        last_stream = Instant::now();
                        for block in &streaming {
                            let values: &[f32] = if *block == 1 {
                                &[3.95, 0.31, 312.0]
                            } else {
                                &[1.5, 120.0]
                            };
                            reply(
                                &socket,
                                to,
                                Port::Log,
                                2,
                                floats(&[*block, 0, 0, 0], values),
                            );
                        }
                    }
                    let Ok((length, source)) = socket.recv_from(&mut buffer) else {
                        continue;
                    };
                    let bytes = &buffer[..length];
                    let (&checksum, body) = bytes.split_last().unwrap();
                    if sum(body) != checksum {
                        log.lock().unwrap().bad_checksums += 1;
                        continue;
                    }
                    client = Some(source);
                    let packet = Packet::decode(bytes, true).unwrap();
                    let data = packet.data.clone();
                    match (packet.port, packet.channel) {
                        (3, 0) => log.lock().unwrap().setpoints.push(Seen::Idle),
                        (7, 0) if data == [0] => log.lock().unwrap().setpoints.push(Seen::Stop),
                        (7, 0) if data[0] == 5 => {
                            let value = |at: usize| {
                                f32::from_le_bytes(data[at..at + 4].try_into().unwrap())
                            };
                            log.lock().unwrap().setpoints.push(Seen::Hover {
                                vx: value(1),
                                height: value(13),
                            });
                        }
                        (7, 0) if data[0] == 2 => {
                            let value = |at: usize| {
                                f32::from_le_bytes(data[at..at + 4].try_into().unwrap())
                            };
                            log.lock().unwrap().setpoints.push(Seen::Level {
                                roll: value(1),
                                pitch: value(5),
                            });
                        }
                        (9, channel) => {
                            log.lock().unwrap().leds.push((channel, data.clone()));
                        }
                        _ => {}
                    }
                    if mute.load(Ordering::SeqCst) {
                        continue;
                    }
                    if !greeted {
                        greeted = true;
                        reply(
                            &socket,
                            source,
                            Port::Console,
                            0,
                            b"ESP-Drone ready\n".to_vec(),
                        );
                    }
                    match (packet.port, packet.channel, data.as_slice()) {
                        (15, 0, _) => reply(&socket, source, Port::Link, 0, data),
                        (5, 1, [5]) => reply(&socket, source, Port::Log, 1, vec![5, 0, 0]),
                        (5, 0, [3]) => {
                            let mut answer = vec![3];
                            answer.extend_from_slice(&(TOC.len() as u16).to_le_bytes());
                            answer.extend_from_slice(&[0, 0, 0, 0, 30, 16]);
                            reply(&socket, source, Port::Log, 0, answer);
                        }
                        (5, 0, [2, low, high]) => {
                            let id = u16::from_le_bytes([*low, *high]);
                            let (group, name) = TOC[usize::from(id)].split_once('.').unwrap();
                            let mut answer = vec![2, *low, *high, 7];
                            answer.extend_from_slice(group.as_bytes());
                            answer.push(0);
                            answer.extend_from_slice(name.as_bytes());
                            answer.push(0);
                            reply(&socket, source, Port::Log, 0, answer);
                        }
                        (5, 1, [6, block, ..]) => {
                            reply(&socket, source, Port::Log, 1, vec![6, *block, 0])
                        }
                        (2, 0, [3]) => {
                            reply(&socket, source, Port::Param, 0, vec![3, 1, 0, 0, 0, 0, 0]);
                        }
                        (2, 0, [2, 0, 0]) => {
                            let mut answer = vec![2, 0, 0, 0x09];
                            answer.extend_from_slice(b"posCtlPid\0thrustBase\0");
                            reply(&socket, source, Port::Param, 0, answer);
                        }
                        (2, 2, [0, 0, value @ ..]) => {
                            // Echoes a write, as the firmware does once it has applied it.
                            let mut answer = vec![0, 0];
                            answer.extend_from_slice(value);
                            reply(&socket, source, Port::Param, 2, answer);
                        }
                        (2, 1, [0, 0]) => {
                            let mut answer = vec![0, 0, 0];
                            answer.extend_from_slice(&24000u16.to_le_bytes());
                            reply(&socket, source, Port::Param, 1, answer);
                        }
                        (5, 1, [3, block, _]) => {
                            streaming.push(*block);
                            reply(&socket, source, Port::Log, 1, vec![3, *block, 0]);
                        }
                        _ => {}
                    }
                }
            })
        };
        Self {
            endpoint,
            log,
            mute,
            restart,
            finished,
            worker: Some(worker),
        }
    }

    fn setpoints(&self) -> Vec<Seen> {
        self.log.lock().unwrap().setpoints.clone()
    }
}

impl Drop for FakeDrone {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        sleep(Duration::from_millis(5));
    }
    done()
}

/// Keeps checking in, as the desktop's heartbeat does, until `done` or the limit.
fn fly_until(drone: &LiteWing, limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    wait_for(limit, || {
        drone.check_in();
        done()
    })
}

#[test]
fn connects_reads_telemetry_and_flies_a_takeoff_and_landing() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    assert!(wait_for(Duration::from_secs(3), || {
        drone.status().telemetry_phase == Some(TelemetryPhase::Streaming)
            && drone.status().telemetry.flow_quality.is_some()
    }));
    let status = drone.status();
    assert_eq!(status.telemetry.battery, Some(3.95));
    assert_eq!(status.telemetry.z, Some(0.31));
    assert_eq!(status.telemetry.range, Some(0.312));
    assert_eq!(status.telemetry.roll, Some(1.5));
    assert_eq!(status.telemetry.x, None, "not in this drone's table");
    assert!(status.round_trip.is_some());
    assert_eq!(status.console, vec!["ESP-Drone ready".to_string()]);
    assert!(wait_for(Duration::from_secs(3), || {
        drone.status().params_phase == Some(ParamPhase::Done)
    }));
    assert_eq!(
        drone.status().params,
        vec![("posCtlPid.thrustBase", 24000.0)]
    );
    drone.set_param("posCtlPid.thrustBase", 36000.0).unwrap();
    assert!(wait_for(Duration::from_secs(2), || {
        drone.status().last_param_write
            == Some(ParamWrite {
                name: "posCtlPid.thrustBase",
                value: 36000.0,
                outcome: WriteOutcome::Applied,
            })
    }));
    assert_eq!(
        drone.status().params,
        vec![("posCtlPid.thrustBase", 36000.0)]
    );
    assert!(matches!(
        drone.set_param("posCtlPid.thrustBase", 64000.0),
        Err(LiteWingError::Setting(WriteError::OutOfRange { .. }))
    ));
    assert_eq!(fake.log.lock().unwrap().bad_checksums, 0);
    assert!(
        fake.setpoints().is_empty(),
        "nothing is commanded before arming"
    );

    assert!(matches!(
        drone.take_off(),
        Err(LiteWingError::Flight(FlightError::NotArmed))
    ));
    drone.arm().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(1), || {
        fake.setpoints().contains(&Seen::Stop)
    }));
    // A zero roll, pitch, yaw and thrust packet would run the motors in the firmware's position-hold mode.
    assert!(!fake.setpoints().contains(&Seen::Idle));
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(4), || {
        drone.status().phase == FlightPhase::Flying
    }));
    let forward = Motion {
        forward: 2.0,
        ..Motion::STILL
    };
    assert!(wait_for(Duration::from_secs(1), || {
        drone.command(forward).unwrap();
        fake.setpoints()
            .iter()
            .any(|seen| matches!(seen, Seen::Hover { vx, .. } if *vx == 0.3))
    }));
    drone.land().unwrap();
    // The fake always reads 0.312 m, never the ground, so landing waits out `touchdown_wait` before stopping.
    assert!(fly_until(&drone, Duration::from_secs(7), || {
        drone.status().phase == FlightPhase::Disarmed
    }));
    sleep(Duration::from_millis(150));

    let seen = fake.setpoints();
    let hovers: Vec<f32> = seen
        .iter()
        .filter_map(|seen| match seen {
            Seen::Hover { height, .. } => Some(*height),
            _ => None,
        })
        .collect();
    let peak = hovers.iter().copied().fold(0.0, f32::max);
    assert!((peak - 0.3).abs() < 1e-6, "climbed to {peak}");
    assert_eq!(
        hovers.first(),
        Some(&0.3),
        "takeoff asks for the full height at once"
    );
    assert!(
        seen.ends_with(&[Seen::Stop]),
        "landing ends with the motors stopped"
    );
    assert!(!drone.status().failsafe_tripped);
}

#[test]
fn a_silent_drone_cannot_be_armed() {
    let socket = UdpSocket::bind((LOOPBACK, 0)).unwrap();
    let endpoint = LiteWingEndpoint {
        host: LOOPBACK,
        port: socket.local_addr().unwrap().port(),
    };
    let drone = LiteWing::open(endpoint, LiteWingConfig::default()).unwrap();
    sleep(Duration::from_millis(200));
    assert!(matches!(drone.arm(), Err(LiteWingError::NotConnected)));
    let mut buffer = [0; 64];
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let (length, _) = socket.recv_from(&mut buffer).unwrap();
    assert_eq!(buffer[0], 0xfc, "only link echoes go out");
    assert_eq!(sum(&buffer[..length - 1]), buffer[length - 1]);
}

#[test]
fn a_quick_restart_gets_the_readings_going_again() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    let battery = || drone.status().telemetry.battery;
    assert!(wait_for(Duration::from_secs(5), || battery().is_some()));

    assert!(wait_for(Duration::from_secs(5), || {
        drone.status().params_phase == Some(ParamPhase::Done)
    }));
    fake.restart.store(true, Ordering::SeqCst);
    assert!(
        wait_for(Duration::from_secs(3), || battery().is_none()),
        "readings from before the restart must not pass for new ones"
    );
    assert!(
        drone.calibrate(false).is_err(),
        "home cannot be set before the settings are read"
    );
    assert!(drone.status().connected);
    assert!(wait_for(Duration::from_secs(5), || battery().is_some()));
    assert!(
        drone
            .status()
            .events
            .iter()
            .any(|event| event.text.contains("probably restarted"))
    );
}

#[test]
fn losing_the_link_in_the_air_lands() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.arm().unwrap();
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(4), || {
        drone.status().phase == FlightPhase::Flying
    }));
    fake.mute.store(true, Ordering::SeqCst);
    assert!(fly_until(&drone, Duration::from_secs(2), || {
        drone.status().phase == FlightPhase::Landing
    }));
    assert!(drone.status().failsafe_tripped);
}

#[test]
fn a_quiet_caller_lands() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.arm().unwrap();
    drone.take_off().unwrap();
    // No check-ins: after a second the failsafe takes over.
    assert!(wait_for(Duration::from_secs(3), || {
        drone.status().phase == FlightPhase::Landing
    }));
    assert!(drone.status().failsafe_tripped);
}

#[test]
fn closing_in_the_air_lands_first() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.arm().unwrap();
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(4), || {
        drone.status().phase == FlightPhase::Flying
    }));
    drone.close();
    let seen = fake.setpoints();
    assert!(seen.ends_with(&[Seen::Stop]));
    let last_hover = seen.iter().rev().find_map(|seen| match seen {
        Seen::Hover { height, .. } => Some(*height),
        _ => None,
    });
    assert!(last_hover.unwrap() < 0.1, "descended before stopping");
}

#[test]
fn stop_cuts_the_motors() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.arm().unwrap();
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_millis(500), || {
        fake.setpoints()
            .iter()
            .any(|seen| matches!(seen, Seen::Hover { .. }))
    }));
    drone.stop();
    assert!(wait_for(Duration::from_secs(1), || {
        fake.setpoints().ends_with(&[Seen::Stop])
    }));
    assert_eq!(drone.status().phase, FlightPhase::Disarmed);
}

#[test]
fn lights_are_sent_whole_again_and_again_and_in_order() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    drone.set_leds(Some(Leds::all([9, 8, 7]).blinking(300, 200)));
    let seen = || fake.log.lock().unwrap().leds.clone();
    // Six packets, then the same six about two seconds later.
    assert!(wait_for(Duration::from_secs(5), || seen().len() >= 12));
    let once: Vec<(u8, Vec<u8>)> = vec![
        (0, vec![0, 9, 8, 7]),
        (0, vec![1, 9, 8, 7]),
        (0, vec![2, 9, 8, 7]),
        (0, vec![3, 9, 8, 7]),
        (1, vec![]),
        (3, vec![1, 0x01, 0x2c, 0x00, 0xc8]),
    ];
    assert_eq!(seen()[..6], once);
    assert_eq!(seen()[6..12], once);
}

#[test]
fn height_only_leans_the_way_it_is_steered() {
    let fake = FakeDrone::start();
    let config = LiteWingConfig {
        flight: FlightConfig {
            hold: HoldMode::Level,
            ..FlightConfig::default()
        },
        ..LiteWingConfig::default()
    };
    let drone = LiteWing::open(fake.endpoint, config).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.arm().unwrap();
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(4), || {
        drone.status().phase == FlightPhase::Flying
    }));
    let forward_left = Motion {
        forward: 0.3,
        left: 0.15,
        ..Motion::STILL
    };
    // ESP-Drone leans forward with a negative pitch and left with a negative roll.
    assert!(wait_for(Duration::from_secs(1), || {
        drone.command(forward_left).unwrap();
        fake.setpoints().iter().any(|seen| {
            matches!(seen, Seen::Level { roll, pitch } if (roll + 2.0).abs() < 1e-3 && (pitch + 4.0).abs() < 1e-3)
        })
    }));
    assert!(
        !fake
            .setpoints()
            .iter()
            .any(|seen| matches!(seen, Seen::Hover { .. }))
    );
}

#[test]
fn a_dry_run_never_sends_anything_but_stop() {
    let fake = FakeDrone::start();
    let drone = LiteWing::open(fake.endpoint, LiteWingConfig::default()).unwrap();
    assert!(wait_for(Duration::from_secs(2), || drone
        .status()
        .connected));
    drone.set_dry_run(true).unwrap();
    drone.arm().unwrap();
    drone.take_off().unwrap();
    assert!(fly_until(&drone, Duration::from_secs(4), || {
        drone.status().phase == FlightPhase::Flying
    }));
    let _ = drone.command(Motion {
        forward: 0.3,
        ..Motion::STILL
    });
    sleep(Duration::from_millis(100));
    let seen = fake.setpoints();
    assert!(!seen.is_empty() && seen.iter().all(|seen| *seen == Seen::Stop));
    let events = drone.status().events;
    assert!(
        events.iter().any(|event| event.text.contains("dry run")),
        "{events:?}"
    );
}
