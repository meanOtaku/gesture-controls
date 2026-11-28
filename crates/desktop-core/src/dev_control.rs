//! Debug builds only: a control channel on this machine (127.0.0.1) for driving the pointer simulator from a script,
//! to test the head pointer end to end with no watch, no headphones and no clicks in the app's window.
//!
//! Plain `GET` requests, one per connection, answering JSON:
//! - `/sim/on`, `/sim/off`: start or stop standing in for the watch and headphones.
//! - `/sim/look?x=0.5&y=0.5`: where the head looks, as fractions of the main screen.
//! - `/sim/detect?risen=snap_fingers,pinch_in&held=pinch_hold`: model detections; `held` replaces what is held
//!   (leave it out to keep it, give it empty to let go).
//! - `/status`: the simulator, and whether the app's own pointer is shown and where.
//! - `/train/plan?request=/path/to/request.json`, `/train/start?request=...`: plan or start a Model Lab training run from
//!   a `TrainRequest` in a file, as the Train panel would (a model of many gestures is long to pick by hand);
//!   `/train/status`: the run under way.
//! - `/models/activate?id=<model version>`: activates an approved model, as Model Lab's Activate does (rolled back there).
//!
//! Release builds have none of this: anything on the machine could otherwise move the pointer and click.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use crate::host::Host;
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
fn answer(app: &Host, path: &str) -> (u16, String) {
    let simulator = app.state::<PointerSimulator>();
    let route = path.split('?').next().unwrap_or("");
    if let Some(answer) = training(app, route, path) {
        return answer;
    }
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

/// The training routes, or None for another path.
fn training(app: &Host, route: &str, path: &str) -> Option<(u16, String)> {
    use crate::label_training;
    let request = || -> Result<label_training::TrainRequest, String> {
        let file =
            query(path, "request").ok_or("give request=<path of a TrainRequest JSON file>")?;
        let text =
            std::fs::read_to_string(file).map_err(|e| format!("could not read {file}: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("not a TrainRequest: {e}"))
    };
    let json = |value: Result<serde_json::Value, String>| match value {
        Ok(value) => (200, value.to_string()),
        Err(error) => (400, serde_json::json!({ "error": error }).to_string()),
    };
    Some(match route {
        "/train/plan" => json(request().and_then(|r| {
            let plan =
                crate::runtime::block_on(label_training::plan_label_training(app.clone(), r))?;
            serde_json::to_value(plan).map_err(|e| e.to_string())
        })),
        "/train/start" => json(request().and_then(|r| {
            let run = crate::runtime::block_on(label_training::start_label_training(
                app.clone(),
                app.state(),
                app.state(),
                r,
            ))?;
            Ok(serde_json::json!({ "runId": run }))
        })),
        "/models/activate" => json(
            query(path, "id")
                .ok_or_else(|| "give id=<model version>".to_string())
                .and_then(|id| {
                    app.state::<crate::label_runtime::LabelRuntimeHost>()
                        .activate_model(app, id)?;
                    Ok(serde_json::json!({ "activated": id }))
                }),
        ),
        // How long the Recordings page's calls take, in ms.
        "/time/recordings" => json((|| {
            let started = std::time::Instant::now();
            let list =
                crate::runtime::block_on(crate::model_lab::list_model_datasets(app.clone()))?;
            let listed = started.elapsed().as_millis();
            let started = std::time::Instant::now();
            crate::runtime::block_on(label_training::find_same_session_recordings(app.clone()))?;
            let sessions = started.elapsed().as_millis();
            let bytes = serde_json::to_string(&list)
                .map_err(|e| e.to_string())?
                .len();
            Ok(
                serde_json::json!({ "listMs": listed, "recordings": list.len(), "listBytes": bytes, "sameSessionsMs": sessions }),
            )
        })()),
        // How long the Labelling page's and Inspect's calls take for one recording or model, in ms.
        "/time/labelling" => json((|| {
            let id = query(path, "dataset")
                .ok_or("give dataset=<recording id>")?
                .to_string();
            let source = || crate::labelling::LabellingSource::Dataset { id: id.clone() };
            let mut times = serde_json::Map::new();
            let started = std::time::Instant::now();
            let opened = crate::labelling::open_labelling_recording(source(), app.clone())?;
            times.insert(
                "openMs".into(),
                (started.elapsed().as_millis() as u64).into(),
            );
            times.insert(
                "openBytes".into(),
                serde_json::to_string(&opened)
                    .map_err(|e| e.to_string())?
                    .len()
                    .into(),
            );
            let started = std::time::Instant::now();
            let packed = crate::labelling::pack_recording(&opened).len();
            times.insert(
                "packMs".into(),
                (started.elapsed().as_millis() as u64).into(),
            );
            times.insert("packedBytes".into(), packed.into());
            let started = std::time::Instant::now();
            let _ = crate::labelling::labelling_camera_evidence(source(), app.clone());
            times.insert(
                "cameraMs".into(),
                (started.elapsed().as_millis() as u64).into(),
            );
            let started = std::time::Instant::now();
            let _ = crate::labelling::labelling_haptics(source(), app.clone());
            times.insert(
                "hapticsMs".into(),
                (started.elapsed().as_millis() as u64).into(),
            );
            if query(path, "replay") != Some("1") {
                return Ok(serde_json::Value::Object(times));
            }
            let started = std::time::Instant::now();
            let replay = crate::runtime::block_on(crate::labelling::labelling_model_replay(
                source(),
                app.clone(),
            ));
            times.insert(
                "replayMs".into(),
                (started.elapsed().as_millis() as u64).into(),
            );
            times.insert(
                "replayBytes".into(),
                replay
                    .ok()
                    .and_then(|r| serde_json::to_string(&r).ok())
                    .map_or(0, |s| s.len())
                    .into(),
            );
            Ok(serde_json::Value::Object(times))
        })()),
        "/time/inspect" => json((|| {
            let id = query(path, "id").ok_or("give id=<model version>")?;
            let started = std::time::Instant::now();
            let view = app
                .state::<crate::label_runtime::LabelRuntimeHost>()
                .inspect_model(app, id, query(path, "output"))?;
            let ms = started.elapsed().as_millis();
            let bytes = serde_json::to_string(&view)
                .map_err(|e| e.to_string())?
                .len();
            Ok(serde_json::json!({ "inspectMs": ms, "bytes": bytes }))
        })()),
        "/train/status" => json(
            serde_json::to_value(label_training::get_label_training_status(app.state()))
                .map_err(|e| e.to_string()),
        ),
        _ => return None,
    })
}

pub fn spawn(app: Host) {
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
