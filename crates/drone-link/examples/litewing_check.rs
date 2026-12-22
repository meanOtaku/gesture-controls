//! Checks the link to a real LiteWing without flying it: connects, reads telemetry, and reports.
//!
//! This never arms, so no setpoint is ever sent: only link echoes and telemetry requests go out, and the motors
//! cannot start. Join the drone's Wi-Fi first, then: `cargo run -p drone-link --example litewing_check`
//!
//! `usb` as the first argument goes through a flipzero plugged into this computer instead.
//!
//! Otherwise, arguments, all optional: host, port, and `nochecksum` for firmware that sends CRTP without ESP-Drone's sum byte.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use drone_link::litewing::{Flipzero, LiteWing, LiteWingConfig, LiteWingEndpoint, TelemetryPhase};

const RUN_FOR: Duration = Duration::from_secs(10);
const REPORT_EVERY: Duration = Duration::from_secs(1);
const CONNECT_LIMIT: Duration = Duration::from_secs(3);

fn options() -> Result<(LiteWingEndpoint, LiteWingConfig), String> {
    let mut endpoint = LiteWingEndpoint::default();
    let mut config = LiteWingConfig::default();
    let mut positional = 0;
    for argument in std::env::args().skip(1) {
        if argument == "nochecksum" {
            config.checksum = false;
            continue;
        }
        match positional {
            0 => {
                endpoint.host = argument
                    .parse()
                    .map_err(|_| format!("bad host {argument}"))?
            }
            1 => {
                endpoint.port = argument
                    .parse()
                    .map_err(|_| format!("bad port {argument}"))?
            }
            _ => return Err(format!("unexpected argument {argument}")),
        }
        positional += 1;
    }
    Ok((endpoint, config))
}

fn show(value: Option<f32>, unit: &str) -> String {
    value.map_or_else(|| "—".to_string(), |value| format!("{value:.2}{unit}"))
}

fn open_usb() -> Result<LiteWing, String> {
    let name = Flipzero::ports()
        .into_iter()
        .next()
        .ok_or("no flipzero plugged in")?;
    let mut flipzero = Flipzero::open(&name).map_err(|error| format!("{name}: {error}"))?;
    let status = flipzero
        .probe(Duration::from_secs(2))
        .map_err(|error| format!("{name}: {error}"))?
        .ok_or_else(|| format!("{name} does not answer like a flipzero"))?;
    println!("flipzero on {name}: {status:?}, never arming");
    LiteWing::open_usb(flipzero, LiteWingConfig::default()).map_err(|error| error.to_string())
}

fn open_wifi() -> Result<LiteWing, String> {
    let (endpoint, config) = options()?;
    if !endpoint.is_reachable() {
        return Err(format!(
            "not on the drone's network at {}: join the LiteWing's Wi-Fi first",
            endpoint.host
        ));
    }
    println!(
        "talking to {}:{} ({}checksum), never arming",
        endpoint.host,
        endpoint.port,
        if config.checksum { "" } else { "no " }
    );
    LiteWing::open(endpoint, config).map_err(|error| error.to_string())
}

fn run() -> Result<(), String> {
    let drone = if std::env::args().nth(1).as_deref() == Some("usb") {
        open_usb()?
    } else {
        open_wifi()?
    };
    let start = Instant::now();
    while !drone.status().connected {
        if start.elapsed() > CONNECT_LIMIT {
            let status = drone.status();
            let hint = if status.bad_checksums > 0 {
                " Replies failed the checksum: try `nochecksum`."
            } else if status.strangers > 0 {
                " Packets came from another address."
            } else {
                ""
            };
            return Err(format!(
                "no answer after {} packets.{hint}",
                status.packets_sent
            ));
        }
        sleep(Duration::from_millis(20));
    }
    println!("answering after {:?}", start.elapsed());
    let mut printed_console = 0;
    while start.elapsed() < RUN_FOR {
        sleep(REPORT_EVERY);
        let status = drone.status();
        for line in status.console.iter().skip(printed_console) {
            println!("  console: {line}");
        }
        printed_console = status.console.len();
        let t = status.telemetry;
        println!(
            "{:>4.1}s  {}  rtt {}  battery {}  height {} (range {})  pos {} {}  roll {} pitch {} yaw {}  flow {}  telemetry {:?}",
            start.elapsed().as_secs_f32(),
            if status.connected { "up  " } else { "LOST" },
            status
                .round_trip
                .map_or_else(|| "—".into(), |rtt| format!("{}ms", rtt.as_millis())),
            show(t.battery, "V"),
            show(t.z, "m"),
            show(t.range, "m"),
            show(t.x, "m"),
            show(t.y, "m"),
            show(t.roll, "°"),
            show(t.pitch, "°"),
            show(t.yaw, "°"),
            show(t.flow_quality, ""),
            status.telemetry_phase,
        );
    }
    let status = drone.status();
    drone.close();
    println!(
        "sent {}, received {}, bad checksums {}, send errors {}",
        status.packets_sent, status.packets_received, status.bad_checksums, status.send_errors
    );
    if status.telemetry_phase != Some(TelemetryPhase::Streaming) {
        return Err(format!(
            "telemetry never started streaming ({:?})",
            status.telemetry_phase
        ));
    }
    if status.telemetry.flow_quality.is_none() || status.telemetry.range.is_none() {
        println!(
            "note: no optical-flow or distance readings: check the positioning module is fitted and enabled"
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("litewing_check: {error}");
            ExitCode::FAILURE
        }
    }
}
