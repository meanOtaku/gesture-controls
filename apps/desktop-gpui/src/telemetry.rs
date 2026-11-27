//! Watch motion samples, shared between the bridge thread (writer) and the GPUI windows (readers).
//!
//! The bridge runs on its own Tokio runtime, exactly as `watch-bridge` expects; GPUI never awaits it.
//! The windows poll [`Telemetry::version`] once a frame and redraw only when it moved.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tracing::{error, info, warn};
use watch_bridge::{WatchBridgeServer, WatchEvent};

/// The same listener the Tauri app binds, so the watch needs no change to talk to either app.
const WATCH_WEBSOCKET_ADDRESS: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8766);
const WATCH_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(3);
/// Ten seconds at the watch's 100 Hz ceiling.
const HISTORY: usize = 1000;

#[derive(Clone, Copy, Debug)]
pub struct MotionSample {
    /// Seconds since the app started, on the desktop clock (when the sample arrived).
    pub t: f64,
    /// w, x, y, z.
    pub quaternion: [f64; 4],
    pub accelerometer: [f64; 3],
    pub gyroscope: [f64; 3],
}

impl MotionSample {
    /// Yaw, pitch and roll in radians.
    pub fn euler(&self) -> [f64; 3] {
        let [w, x, y, z] = self.quaternion;
        let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
        let pitch = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin();
        let roll = (2.0 * (w * x + y * z)).atan2(1.0 - 2.0 * (x * x + y * y));
        [yaw, pitch, roll]
    }
}

#[derive(Default)]
pub struct Telemetry {
    /// Bumped on every change; a window redraws when the version it last drew differs.
    pub version: u64,
    pub link: String,
    pub connected: bool,
    pub battery_percent: Option<u8>,
    pub samples: VecDeque<MotionSample>,
    /// Arrival times of the last second of samples, for the rate readout.
    arrivals: VecDeque<f64>,
    pub invalid_messages: u64,
}

impl Telemetry {
    pub fn rate_hz(&self) -> usize {
        self.arrivals.len()
    }

    pub fn latest(&self) -> Option<MotionSample> {
        self.samples.back().copied()
    }

    fn push(&mut self, sample: MotionSample) {
        if self.samples.len() == HISTORY {
            self.samples.pop_front();
        }
        self.arrivals.push_back(sample.t);
        while self.arrivals.front().is_some_and(|t| sample.t - t > 1.0) {
            self.arrivals.pop_front();
        }
        self.samples.push_back(sample);
        self.version += 1;
    }

    fn set_link(&mut self, link: impl Into<String>) {
        let link = link.into();
        if self.link != link {
            self.link = link;
            self.version += 1;
        }
    }
}

pub type SharedTelemetry = Arc<Mutex<Telemetry>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Bluetooth,
    WiFi,
    /// Synthetic 100 Hz motion, for working on the UI without a watch.
    Demo,
}

impl Source {
    /// `SPIKE_SOURCE=wifi|demo`; Bluetooth otherwise, as in the Tauri app.
    pub fn from_env() -> Self {
        match std::env::var("SPIKE_SOURCE").as_deref() {
            Ok("wifi") => Self::WiFi,
            Ok("demo") => Self::Demo,
            _ => Self::Bluetooth,
        }
    }
}

pub fn start(source: Source) -> SharedTelemetry {
    let telemetry: SharedTelemetry = Arc::default();
    let started = Instant::now();
    let writer = Arc::clone(&telemetry);
    thread::Builder::new()
        .name("watch-bridge".into())
        .spawn(move || match source {
            Source::Demo => run_demo(&writer, started),
            Source::Bluetooth | Source::WiFi => {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build()
                    .expect("tokio runtime");
                runtime.block_on(run_bridge(writer, source, started));
            }
        })
        .expect("spawn the watch bridge thread");
    telemetry
}

async fn run_bridge(telemetry: SharedTelemetry, source: Source, started: Instant) {
    let server =
        match WatchBridgeServer::bind(WATCH_WEBSOCKET_ADDRESS, WATCH_HEARTBEAT_TIMEOUT).await {
            Ok(server) => Arc::new(server),
            Err(error) => {
                error!(%error, "watch listener failed to bind (is the Tauri app running?)");
                telemetry
                    .lock()
                    .unwrap()
                    .set_link(format!("bind failed: {error}"));
                return;
            }
        };
    let mut events = server.subscribe();
    let started_transport = match source {
        Source::WiFi => server.start().await,
        _ => server.start_ble(),
    };
    if let Err(error) = started_transport {
        error!(%error, ?source, "watch transport failed to start");
        telemetry
            .lock()
            .unwrap()
            .set_link(format!("{source:?} failed: {error}"));
        return;
    }
    info!(?source, "watch bridge started");

    // The BLE status (scanning, awaiting trust, …) is polled; the events below carry the data.
    if source == Source::Bluetooth {
        let status_server = Arc::clone(&server);
        let status_telemetry = Arc::clone(&telemetry);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            loop {
                ticker.tick().await;
                let status = status_server.ble_status();
                let mut telemetry = status_telemetry.lock().unwrap();
                if !telemetry.connected {
                    telemetry.set_link(format!("Bluetooth: {status:?}"));
                }
            }
        });
    }

    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                warn!(skipped, "telemetry fell behind the watch stream");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        };
        let mut telemetry = telemetry.lock().unwrap();
        match event {
            WatchEvent::Connected => {
                telemetry.connected = true;
                telemetry.set_link("connected");
            }
            WatchEvent::Disconnected => {
                telemetry.connected = false;
                telemetry.set_link("disconnected");
            }
            WatchEvent::Orientation(sample) => telemetry.push(MotionSample {
                t: started.elapsed().as_secs_f64(),
                quaternion: sample.quaternion,
                accelerometer: sample.accelerometer.unwrap_or_default(),
                gyroscope: sample.gyroscope.unwrap_or_default(),
            }),
            WatchEvent::Heartbeat(heartbeat) => {
                if heartbeat.battery_percent.is_some()
                    && heartbeat.battery_percent != telemetry.battery_percent
                {
                    telemetry.battery_percent = heartbeat.battery_percent;
                    telemetry.version += 1;
                }
            }
            WatchEvent::InvalidMessage { .. } => telemetry.invalid_messages += 1,
            _ => {}
        }
    }
}

fn run_demo(telemetry: &SharedTelemetry, started: Instant) {
    {
        let mut telemetry = telemetry.lock().unwrap();
        telemetry.connected = true;
        telemetry.set_link("demo (synthetic 100 Hz)");
        telemetry.battery_percent = Some(87);
    }
    let period = Duration::from_millis(10);
    let mut next = Instant::now();
    loop {
        let t = started.elapsed().as_secs_f64();
        // A slow wander in yaw/pitch, a wrist roll back and forth, and a "pinch" jolt every 3 s.
        let yaw = 0.5 * (t * 0.4).sin();
        let pitch = 0.3 * (t * 0.7).cos();
        let roll = 1.2 * (t * 0.25).sin();
        let jolt = if t % 3.0 < 0.08 {
            6.0 * ((t % 3.0) * 80.0).sin()
        } else {
            0.0
        };
        let quaternion = quaternion_from_euler(yaw, pitch, roll);
        telemetry.lock().unwrap().push(MotionSample {
            t,
            quaternion,
            accelerometer: [
                0.2 * (t * 3.1).sin() + jolt,
                0.15 * (t * 2.3).cos(),
                9.81 + 0.1 * (t * 5.0).sin(),
            ],
            gyroscope: [
                0.4 * (t * 0.25).cos(),
                0.3 * (t * 0.7).sin(),
                0.2 * (t * 0.4).cos() + jolt * 0.5,
            ],
        });
        next += period;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

fn quaternion_from_euler(yaw: f64, pitch: f64, roll: f64) -> [f64; 4] {
    let (sy, cy) = (yaw * 0.5).sin_cos();
    let (sp, cp) = (pitch * 0.5).sin_cos();
    let (sr, cr) = (roll * 0.5).sin_cos();
    [
        cr * cp * cy + sr * sp * sy,
        sr * cp * cy - cr * sp * sy,
        cr * sp * cy + sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn euler_round_trips() {
        let q = quaternion_from_euler(0.3, -0.2, 0.9);
        let sample = MotionSample {
            t: 0.0,
            quaternion: q,
            accelerometer: [0.0; 3],
            gyroscope: [0.0; 3],
        };
        let [yaw, pitch, roll] = sample.euler();
        assert!(
            (yaw - 0.3).abs() < 1e-9 && (pitch + 0.2).abs() < 1e-9 && (roll - 0.9).abs() < 1e-9
        );
    }

    #[test]
    fn rate_counts_the_last_second() {
        let mut telemetry = Telemetry::default();
        for i in 0..250 {
            telemetry.push(MotionSample {
                t: i as f64 * 0.01,
                quaternion: [1.0, 0.0, 0.0, 0.0],
                accelerometer: [0.0; 3],
                gyroscope: [0.0; 3],
            });
        }
        // 100 Hz for 2.5 s; the sample exactly 1 s old is in or out depending on float rounding.
        assert!(
            (100..=101).contains(&telemetry.rate_hz()),
            "{}",
            telemetry.rate_hz()
        );
    }
}
