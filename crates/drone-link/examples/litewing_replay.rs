//! Replay the comparison estimator without opening a drone link. The recorder
//! emits plain, unquoted numeric fields and comments, not arbitrary user CSV.
use drone_link::litewing::{Reckoning, ReckoningConfig, Telemetry};
use std::{
    env,
    error::Error,
    fs::File,
    io::{BufRead, BufReader},
    time::{Duration, Instant},
};

fn replay(path: &str) -> Result<(), Box<dyn Error>> {
    let file = BufReader::new(File::open(path)?);
    let mut lines = file
        .lines()
        .filter(|line| !matches!(line,Ok(s) if s.starts_with('#') || s.trim().is_empty()));
    let header = lines.next().ok_or("no header")??;
    let columns: Vec<_> = header.split(',').collect();
    for key in [
        "flow_sum_x",
        "flow_sum_y",
        "range",
        "seconds",
        "gyro_x",
        "gyro_y",
    ] {
        if !columns.contains(&key) {
            return Err(format!("{path}: missing {key}").into());
        }
    }
    let legacy = !columns.contains(&"flow_ms");
    let start = Instant::now();
    let cfg = ReckoningConfig::default();
    let mut track = Reckoning::default();
    let mut previous_ms = None;
    let (mut usable, mut samples, mut drops, mut below) = (0, 0, 0, 0);
    let mut active = false;
    for line in lines {
        let line = line?;
        let fields: Vec<_> = line.split(',').collect();
        let value = |key: &str| -> Option<f32> {
            let i = columns.iter().position(|name| *name == key)?;
            fields.get(i)?.parse::<f32>().ok().filter(|n| n.is_finite())
        };
        let seconds = value("seconds").ok_or("missing recording time")?;
        let now = start + Duration::try_from_secs_f32(seconds)?;
        // Legacy sums were in a different block without an arrival timestamp.
        // Use row time only for a qualitative check of gate behaviour.
        let stamp = if legacy {
            Some((seconds * 1000.).round() as u32 & 0xff_ffff)
        } else {
            value("flow_ms").map(|x| x as u32)
        };
        let at = |key| now.checked_sub(Duration::try_from_secs_f32(value(key)? * 0.001).ok()?);
        let mut t = Telemetry {
            updated_at: Some(now),
            flow_ms: stamp,
            flow_at: at("flow_age_ms"),
            flow_sum_x: value("flow_sum_x"),
            flow_sum_y: value("flow_sum_y"),
            gyro_x: value("gyro_x"),
            gyro_y: value("gyro_y"),
            yaw: value("yaw"),
            roll: value("roll"),
            pitch: value("pitch"),
            z: value("z"),
            range: value("range"),
            flow_quality: value("flow"),
            tof_age_ms: value("tof_age_ms"),
            ..Telemetry::default()
        };
        t.block_at[0] = at("nav_age_ms");
        t.block_at[1] = at("attitude_age_ms");
        track.observe(&cfg, &t, None, now);
        let valid = track.reckoned().is_some();
        if active && !valid {
            drops += 1;
        }
        active = valid;
        if stamp.is_some() && stamp != previous_ms {
            previous_ms = stamp;
            samples += 1;
            if valid {
                usable += 1;
            }
            if t.range.is_some_and(|r| r < 0.1) && valid {
                below += 1;
            }
        }
    }
    println!(
        "{path}: {}  {usable}/{samples} usable, {drops} interruptions, {below} used below 10 cm",
        if legacy {
            "approximate (row clock)"
        } else {
            "drone clock"
        }
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let paths = env::args().skip(1);
    if paths.len() == 0 {
        return Err("provide LiteWing recording paths".into());
    }
    for path in paths {
        replay(&path)?;
    }
    Ok(())
}
