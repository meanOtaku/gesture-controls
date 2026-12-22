//! Records a LiteWing flight to a CSV file: one row per telemetry update, about 20 a second, with what the flight was
//! asking for and what the drone's controllers did. These files are how the drone gets tuned from real data.
//!
//! Rows go to their own thread, so a slow disk cannot delay a setpoint. Nothing here affects flight: a failed write just
//! ends the recording. Setting changes go in as `#` comment lines, so a row can be read against the tuning in force.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use super::flight::{FlightPhase, Motion, Setpoint, Spot};
use super::log::Telemetry;
use super::reckoning::Reckoned;

pub const HEADER: &str = "seconds,phase,target,spot_x,spot_y,z,range,x,y,vx,vy,vz,roll,pitch,yaw,flow,battery,m1,m2,m3,m4,thrust,\
want_roll,want_pitch,out_roll,out_pitch,gyro_x,gyro_y,roll_rate_p,roll_rate_i,roll_rate_d,roll_angle_i,pitch_rate_i,\
pitch_angle_i,flow_dx,flow_dy,ax,ay,az,gyro_z,laptop_x,laptop_y,laptop_vx,laptop_vy,\
ask_forward,ask_left,flow_noise,flow_sum_x,flow_sum_y,shutter,rtt_ms,steer_forward,steer_left,steer_up,steer_turn,setpoint,cmd_x,cmd_y,cmd_z,cmd_yaw,cmd_vx,cmd_vy,cmd_turn,cmd_lean_forward,cmd_lean_left,nav_age_ms,attitude_age_ms,flow_age_ms,tof_age_ms,pred_x,pred_y,meas_x,meas_y,var_x,var_y,flow_corr_x,flow_corr_y,tof_corr_x,tof_corr_y,flow_rejects,tof_rejects,pid_ix,pid_iy,pid_iz,pid_ivx,pid_ivy,pid_ivz,pid_limited,var_z,var_vx,var_vy,var_vz,target_vz,ground_phase,ekf_age_ms,correction_age_ms,pid_age_ms,cov_age_ms,flow_ms,launch_phase,velocity_error,xy_conflict,xy_limited,drift_roll,flow_softened,launch_age_ms";

fn row(
    seconds: f32,
    phase: FlightPhase,
    target: f32,
    spot: Option<Spot>,
    laptop: Option<Reckoned>,
    t: &Telemetry,
    rtt: Option<Duration>,
) -> String {
    let v = |value: Option<f32>| value.map_or_else(String::new, |v| format!("{v}"));
    [
        format!("{seconds:.3}"),
        format!("{phase:?}"),
        format!("{target}"),
        v(spot.map(|spot| spot.x)),
        v(spot.map(|spot| spot.y)),
        v(t.z),
        v(t.range),
        v(t.x),
        v(t.y),
        v(t.vx),
        v(t.vy),
        v(t.vz),
        v(t.roll),
        v(t.pitch),
        v(t.yaw),
        v(t.flow_quality),
        v(t.battery),
        v(t.motors[0]),
        v(t.motors[1]),
        v(t.motors[2]),
        v(t.motors[3]),
        v(t.thrust_command),
        v(t.desired_roll),
        v(t.desired_pitch),
        v(t.roll_output),
        v(t.pitch_output),
        v(t.gyro_x),
        v(t.gyro_y),
        v(t.roll_rate_p),
        v(t.roll_rate_i),
        v(t.roll_rate_d),
        v(t.roll_angle_i),
        v(t.pitch_rate_i),
        v(t.pitch_angle_i),
        v(t.flow_dx),
        v(t.flow_dy),
        v(t.ax),
        v(t.ay),
        v(t.az),
        v(t.gyro_z),
        v(laptop.map(|l| l.x)),
        v(laptop.map(|l| l.y)),
        v(laptop.map(|l| l.vx)),
        v(laptop.map(|l| l.vy)),
        v(laptop.map(|l| l.correction.0)),
        v(laptop.map(|l| l.correction.1)),
        v(t.flow_noise),
        v(t.flow_sum_x),
        v(t.flow_sum_y),
        v(t.shutter),
        rtt.map_or_else(String::new, |rtt| rtt.as_millis().to_string()),
    ]
    .join(",")
}

#[derive(Debug)]
pub struct FlightRecorder {
    rows: Sender<String>,
    started: Instant,
    last_update: Option<Instant>,
    controls: (Motion, Setpoint),
}

impl FlightRecorder {
    /// Creates the file, and its folder if needed, and writes the header.
    pub fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = BufWriter::new(File::create(path)?);
        writeln!(file, "{HEADER}")?;
        let (rows, incoming) = channel::<String>();
        std::thread::Builder::new()
            .name("litewing-flight-log".into())
            .spawn(move || {
                for row in incoming {
                    if writeln!(file, "{row}").is_err() {
                        return;
                    }
                }
                let _ = file.flush();
            })?;
        Ok(Self {
            rows,
            started: Instant::now(),
            last_update: None,
            controls: (Motion::STILL, Setpoint::None),
        })
    }

    fn seconds(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    pub(super) fn controls(&mut self, applied: Motion, packet: Setpoint) {
        self.controls = (applied, packet);
    }

    /// Adds a row if the telemetry has changed since the last one.
    pub fn record(
        &mut self,
        phase: FlightPhase,
        target: f32,
        spot: Option<Spot>,
        laptop: Option<Reckoned>,
        telemetry: &Telemetry,
        rtt: Option<Duration>,
    ) {
        if telemetry.updated_at.is_none() || telemetry.updated_at == self.last_update {
            return;
        }
        self.last_update = telemetry.updated_at;
        let mut line = row(self.seconds(), phase, target, spot, laptop, telemetry, rtt);
        let (m, packet) = self.controls;
        let mut fields = [None; 9];
        let kind = match packet {
            Setpoint::None => "none",
            Setpoint::Stop => "stop",
            Setpoint::Position(p) => {
                fields[..4].copy_from_slice(&[Some(p.x), Some(p.y), Some(p.z), Some(p.yaw)]);
                "position"
            }
            Setpoint::Hover(h) => {
                fields[2] = Some(h.height);
                fields[4..7].copy_from_slice(&[Some(h.vx), Some(h.vy), Some(h.yaw_rate)]);
                "hover"
            }
            Setpoint::Level(l) => {
                fields[2] = Some(l.height);
                fields[6..].copy_from_slice(&[Some(l.yaw_rate), Some(l.forward), Some(l.left)]);
                "level"
            }
        };
        line.push_str(&format!(
            ",{},{},{},{},{}",
            m.forward, m.left, m.climb, m.yaw_rate, kind
        ));
        for field in fields {
            line.push(',');
            if let Some(v) = field {
                line.push_str(&v.to_string());
            }
        }
        let now = Instant::now();
        for time in [
            telemetry.block_at[0],
            telemetry.block_at[1],
            telemetry.flow_at,
        ] {
            line.push(',');
            if let Some(t) = time {
                line.push_str(&now.saturating_duration_since(t).as_millis().to_string());
            }
        }
        for value in [
            telemetry.tof_age_ms,
            telemetry.pred_x,
            telemetry.pred_y,
            telemetry.meas_x,
            telemetry.meas_y,
            telemetry.var_x,
            telemetry.var_y,
            telemetry.flow_corr_x,
            telemetry.flow_corr_y,
            telemetry.tof_corr_x,
            telemetry.tof_corr_y,
            telemetry.flow_rejects,
            telemetry.tof_rejects,
            telemetry.pid_ix,
            telemetry.pid_iy,
            telemetry.pid_iz,
            telemetry.pid_ivx,
            telemetry.pid_ivy,
            telemetry.pid_ivz,
            telemetry.pid_limited,
            telemetry.var_z,
            telemetry.var_vx,
            telemetry.var_vy,
            telemetry.var_vz,
            telemetry.target_vz,
            telemetry.ground_phase,
        ] {
            line.push(',');
            if let Some(v) = value {
                line.push_str(&v.to_string());
            }
        }
        for time in &telemetry.block_at[8..12] {
            line.push(',');
            if let Some(t) = time {
                line.push_str(&now.saturating_duration_since(*t).as_millis().to_string());
            }
        }
        line.push(',');
        if let Some(stamp) = telemetry.flow_ms {
            line.push_str(&stamp.to_string());
        }
        for value in [
            telemetry.launch_phase,
            telemetry.velocity_error,
            telemetry.xy_conflict,
            telemetry.xy_limited,
            telemetry.drift_roll,
            telemetry.flow_softened,
        ] {
            line.push(',');
            if let Some(v) = value {
                line.push_str(&v.to_string());
            }
        }
        line.push(',');
        if let Some(t) = telemetry.block_at[12] {
            line.push_str(&now.saturating_duration_since(t).as_millis().to_string());
        }
        let _ = self.rows.send(line);
    }

    /// Adds a `#` comment line, such as a setting being changed.
    pub fn note(&self, text: &str) {
        let _ = self.rows.send(format!(
            "# {:.3} {}",
            self.seconds(),
            text.replace('\n', " ")
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_row_per_telemetry_update_and_notes() {
        let path =
            std::env::temp_dir().join(format!("litewing-log-test-{}.csv", std::process::id()));
        {
            let mut recorder = FlightRecorder::create(&path).unwrap();
            let mut telemetry = Telemetry {
                z: Some(0.3),
                battery: Some(3.9),
                launch_phase: Some(3.),
                velocity_error: Some(0.18),
                xy_conflict: Some(1.),
                xy_limited: Some(1.),
                drift_roll: Some(0.),
                flow_softened: Some(17.),
                ..Telemetry::default()
            };
            // Nothing has arrived yet: no row.
            recorder.record(
                FlightPhase::Ready,
                0.0,
                None,
                None,
                &Telemetry::default(),
                None,
            );
            telemetry.updated_at = Some(Instant::now());
            recorder.record(
                FlightPhase::Flying,
                0.3,
                Some(Spot {
                    x: 0.1,
                    y: 0.2,
                    yaw: 0.0,
                }),
                None,
                &telemetry,
                Some(Duration::from_millis(7)),
            );
            // The same update again: no second row.
            recorder.record(FlightPhase::Flying, 0.3, None, None, &telemetry, None);
            recorder.note("set posCtlPid.thrustBase = 36000");
        }
        // The writer thread drains the queue once the recorder is gone.
        let mut text = String::new();
        for _ in 0..50 {
            text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.lines().count() == 3 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], HEADER);
        assert!(lines[1].ends_with(",3,0.18,1,1,0,17,"));
        assert_eq!(lines[1].split(',').count(), HEADER.split(',').count());
        assert!(lines[1].contains(",Flying,0.3,0.1,0.2,0.3,"));
        assert!(lines[1].contains(",7,0,0,0,0,none,"));
        assert!(
            lines[2].starts_with("# ") && lines[2].ends_with("set posCtlPid.thrustBase = 36000")
        );
        let _ = std::fs::remove_file(&path);
    }
}
