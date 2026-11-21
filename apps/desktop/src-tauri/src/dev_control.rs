//! Debug builds only: a control channel on this machine (127.0.0.1) for driving the pointer simulator from a script,
//! to test the head pointer end to end with no watch, no headphones and no clicks in the app's window.
//!
//! Plain `GET` requests, one per connection, answering JSON:
//! - `/sim/on`, `/sim/off`: start or stop standing in for the watch and headphones.
//! - `/sim/look?x=0.5&y=0.5`: where the head looks, as fractions of the main screen.
//! - `/sim/detect?risen=snap_fingers,pinch_in&held=pinch_hold`: model detections; `held` replaces what is held
//!   (leave it out to keep it, give it empty to let go).
//! - `/status`: the simulator, and whether the app's own pointer is shown and where.
//!
//! Release builds have none of this: anything on the machine could otherwise move the pointer and click.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use tauri::{AppHandle, Manager};
use tracing::{info, warn};

use crate::pointer_simulator::PointerSimulator;

pub const DEFAULT_PORT: u16 = 47321;

fn query<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|pair| {
        pair.split_once('=')
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v)
    })
}

fn labels(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
        .collect()
}

/// Answers one request: the status code and the JSON body.
fn answer(app: &AppHandle, path: &str) -> (u16, String) {
    let simulator = app.state::<PointerSimulator>();
    let route = path.split('?').next().unwrap_or("");
    let result: Result<(), String> = match route {
        "/sim/on" => {
            simulator.start(app);
            Ok(())
        }
        "/sim/off" => {
            simulator.stop(app);
            Ok(())
        }
        "/sim/look" => match (
            query(path, "x").and_then(|v| v.parse::<f64>().ok()),
            query(path, "y").and_then(|v| v.parse::<f64>().ok()),
        ) {
            (Some(x), Some(y)) => simulator.look(x, y),
            _ => Err("give x and y as numbers".into()),
        },
        "/sim/detect" => simulator.detect(
            query(path, "risen").map(labels).unwrap_or_default(),
            query(path, "held").map(labels),
        ),
        "/status" => Ok(()),
        _ => return (404, r#"{"error":"unknown path"}"#.into()),
    };
    if let Err(error) = result {
        return (400, serde_json::json!({ "error": error }).to_string());
    }
    let pointer = crate::own_pointer::last_shown();
    (
        200,
        serde_json::json!({
            "simulator": simulator.status(),
            "ownPointer": pointer.map(|(x, y)| serde_json::json!({ "x": x, "y": y })),
        })
        .to_string(),
    )
}

pub fn spawn(app: AppHandle) {
    let port = std::env::var("SPATIAL_DEV_CONTROL_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(error) => {
            warn!(%error, port, "the debug control channel is unavailable");
            return;
        }
    };
    info!(port, "debug control channel listening on 127.0.0.1");
    let spawned = std::thread::Builder::new()
        .name("dev-control".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (code, body) = answer(&app, &path);
                let mut stream = &stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
    if let Err(error) = spawned {
        warn!(%error, "the debug control channel could not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_query() {
        let path = "/sim/detect?risen=snap_fingers,pinch_in&held=";
        assert_eq!(
            query(path, "risen").map(labels),
            Some(vec!["snap_fingers".into(), "pinch_in".into()])
        );
        assert_eq!(query(path, "held").map(labels), Some(vec![]));
        assert_eq!(query("/sim/look?x=0.25&y=1", "y"), Some("1"));
        assert_eq!(query("/status", "x"), None);
    }
}
