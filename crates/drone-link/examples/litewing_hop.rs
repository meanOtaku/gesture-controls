//! A first real flight: take off to 0.3 m, hover, land. The drone holds its own position with its optical-flow and
//! distance sensors; this sends only a height and zero speeds.
//!
//! Takeoff asks for the full height at once, as CircuitDigest's scripts do. The flight rules in `Flight` cut the
//! motors if the drone has not left the ground 1.5 s after takeoff, tilts past 25°, or reports a failed distance
//! reading or a negative height. The drone's height-controller settings are printed before arming, for the record.
//!
//! Before arming it checks the link, battery, attitude and sensors, and refuses if any looks wrong. Press Enter at
//! any time to cut the motors at once. Ctrl-C also ends it, after which the firmware's own watchdog levels the drone
//! and stops the motors within about two seconds, so Enter is the better kill switch.
//!
//! `cargo run -p drone-link --example litewing_hop -- [host] [airborne seconds]`, host defaulting to litewing.local.

use std::io::BufRead;
use std::net::{IpAddr, ToSocketAddrs};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use drone_link::litewing::{
    FlightConfig, FlightPhase, LiteWing, LiteWingConfig, LiteWingEndpoint, LiteWingStatus,
    ParamPhase, TelemetryPhase,
};

const TAKEOFF_HEIGHT: f32 = 0.3;
const MIN_BATTERY: f32 = 3.8;
const MAX_TILT_ON_GROUND: f32 = 8.0;
/// Above this the drone is somewhere it was never asked to go.
const MAX_HEIGHT: f32 = 0.8;
const COUNTDOWN: u32 = 3;
const LANDING_LIMIT: Duration = Duration::from_secs(8);

fn resolve(host: &str) -> Result<IpAddr, String> {
    if let Ok(ip) = host.parse() {
        return Ok(ip);
    }
    (host, 2390)
        .to_socket_addrs()
        .map_err(|error| format!("cannot find {host}: {error}"))?
        .map(|address| address.ip())
        .find(IpAddr::is_ipv4)
        .ok_or_else(|| format!("{host} has no IPv4 address"))
}

fn line(status: &LiteWingStatus, since: Instant) -> String {
    let t = status.telemetry;
    let show = |value: Option<f32>| value.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
    format!(
        "{:>5.2}s {:<9} target {:.2}m  height {} range {}  pos {} {}  roll {} pitch {}  flow {}  battery {}V  rtt {}",
        since.elapsed().as_secs_f32(),
        format!("{:?}", status.phase),
        status.target_height,
        show(t.z),
        show(t.range),
        show(t.x),
        show(t.y),
        show(t.roll),
        show(t.pitch),
        show(t.flow_quality),
        show(t.battery),
        status
            .round_trip
            .map_or_else(|| "—".into(), |rtt| format!("{}ms", rtt.as_millis())),
    )
}

/// What the controller asks of the motors: M1..M4 output, desired roll and pitch, the roll and pitch outputs the
/// mixer adds to one side and takes from the other, and the thrust asked for.
fn motor_line(status: &LiteWingStatus) -> String {
    let t = status.telemetry;
    let int = |value: Option<f32>| value.map_or_else(|| "—".into(), |v| format!("{v:.0}"));
    let show = |value: Option<f32>| value.map_or_else(|| "—".into(), |v| format!("{v:.1}"));
    format!(
        "        motors {} {} {} {}  thrust {}  want roll {} pitch {}  out roll {} pitch {}",
        int(t.motors[0]),
        int(t.motors[1]),
        int(t.motors[2]),
        int(t.motors[3]),
        int(t.thrust_command),
        show(t.desired_roll),
        show(t.desired_pitch),
        int(t.roll_output),
        int(t.pitch_output),
    )
}

const CSV_PATH: &str = "target/litewing_hop.csv";

fn preflight(status: &LiteWingStatus) -> Result<(), String> {
    let t = status.telemetry;
    let battery = t.battery.ok_or("no battery reading")?;
    if battery < MIN_BATTERY {
        return Err(format!(
            "battery {battery:.2} V is below {MIN_BATTERY} V: charge it first"
        ));
    }
    let (roll, pitch) = (t.roll.ok_or("no attitude")?, t.pitch.ok_or("no attitude")?);
    if roll.abs() > MAX_TILT_ON_GROUND || pitch.abs() > MAX_TILT_ON_GROUND {
        return Err(format!(
            "tilted (roll {roll:.1}°, pitch {pitch:.1}°): put it on a flat surface"
        ));
    }
    let range = t.range.ok_or("no distance-sensor reading")?;
    if range > 0.15 {
        return Err(format!(
            "distance sensor reads {range:.2} m: it should be on the ground"
        ));
    }
    t.flow_quality.ok_or("no optical-flow reading")?;
    Ok(())
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let host = arguments.next().unwrap_or_else(|| "litewing.local".into());
    let airborne: f32 = arguments
        .next()
        .map(|value| value.parse().map_err(|_| format!("bad seconds {value}")))
        .transpose()?
        .unwrap_or(5.0);
    let endpoint = LiteWingEndpoint {
        host: resolve(&host)?,
        ..LiteWingEndpoint::default()
    };
    if !endpoint.is_reachable() {
        return Err(format!(
            "{} is not on this computer's local network (is a VPN routing it?)",
            endpoint.host
        ));
    }
    let config = LiteWingConfig {
        flight: FlightConfig {
            takeoff_height: TAKEOFF_HEIGHT,
            ..FlightConfig::default()
        },
        ..LiteWingConfig::default()
    };
    println!(
        "LiteWing at {} — {airborne:.0} s hop at {TAKEOFF_HEIGHT} m",
        endpoint.host
    );
    let drone = LiteWing::open(endpoint, config).map_err(|error| error.to_string())?;

    let kill = Arc::new(AtomicBool::new(false));
    {
        let kill = Arc::clone(&kill);
        std::thread::spawn(move || {
            let mut input = String::new();
            let _ = std::io::stdin().lock().read_line(&mut input);
            kill.store(true, Ordering::SeqCst);
        });
    }

    let start = Instant::now();
    while !(drone.status().connected
        && drone.status().telemetry_phase == Some(TelemetryPhase::Streaming)
        && drone.status().telemetry.flow_quality.is_some())
    {
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!(
                "telemetry did not start: {:?}",
                drone.status().telemetry_phase
            ));
        }
        sleep(Duration::from_millis(50));
    }
    while !matches!(
        drone.status().params_phase,
        Some(ParamPhase::Done | ParamPhase::Failed)
    ) && start.elapsed() < Duration::from_secs(15)
    {
        sleep(Duration::from_millis(50));
    }
    let status = drone.status();
    println!("drone settings ({:?}):", status.params_phase);
    for (name, value) in &status.params {
        println!("  {name} = {value}");
    }
    println!("{}", line(&status, start));
    preflight(&status).map_err(|reason| format!("not flying: {reason}"))?;
    println!("pre-flight checks passed. PRESS ENTER AT ANY TIME TO CUT THE MOTORS.");

    // The recording starts at arming, so it shows the controllers during the countdown too.
    drone
        .record_flight(std::path::Path::new(CSV_PATH))
        .map_err(|error| format!("cannot write {CSV_PATH}: {error}"))?;
    drone.arm().map_err(|error| error.to_string())?;
    for count in (1..=COUNTDOWN).rev() {
        println!("taking off in {count}…");
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            drone.check_in();
            if kill.load(Ordering::SeqCst) {
                drone.stop();
                return Err("stopped before takeoff".into());
            }
            sleep(Duration::from_millis(20));
        }
    }

    drone.take_off().map_err(|error| error.to_string())?;
    let flight = Instant::now();
    let mut landing_at: Option<Instant> = None;
    let mut last_print = Instant::now() - Duration::from_secs(1);
    let mut outcome = Ok(());
    loop {
        drone.check_in();
        let status = drone.status();
        if last_print.elapsed() >= Duration::from_millis(250) {
            println!("{}", line(&status, flight));
            println!("{}", motor_line(&status));
            last_print = Instant::now();
        }
        if kill.load(Ordering::SeqCst) {
            drone.stop();
            outcome = Err("motors cut by Enter".to_string());
            break;
        }
        let t = status.telemetry;
        if status.phase == FlightPhase::Disarmed {
            if let Some(cutout) = status.cutout {
                outcome = Err(format!("motors cut by the flight rules: {cutout:?}"));
            } else if status.failsafe_tripped {
                outcome = Err("the failsafe landed it (link, telemetry or check-ins lost)".into());
            }
            break;
        }
        if landing_at.is_none() {
            let too_high = t.z.is_some_and(|z| z > MAX_HEIGHT);
            if too_high || flight.elapsed().as_secs_f32() >= airborne {
                if too_high {
                    println!("higher than {MAX_HEIGHT} m: landing");
                }
                let _ = drone.land();
                landing_at = Some(Instant::now());
            }
        } else if landing_at.is_some_and(|at| at.elapsed() > LANDING_LIMIT) {
            drone.stop();
            outcome = Err("landing took too long: motors cut".into());
            break;
        }
        sleep(Duration::from_millis(20));
    }
    sleep(Duration::from_millis(300));
    println!("{}", line(&drone.status(), flight));
    let status = drone.status();
    drone.close();
    println!(
        "sent {}, received {}, bad checksums {}",
        status.packets_sent, status.packets_received, status.bad_checksums
    );
    outcome
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => {
            println!("landed.");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("litewing_hop: {error}");
            ExitCode::FAILURE
        }
    }
}
