//! What calibrating the LiteWing on the ground found, in words for the Drone page.

use drone_link::litewing::{GroundReading, GroundStage, GroundStatus, Tilt};
use serde::Serialize;

/// Up to this much tilt counts as level, in degrees.
const LEVEL: f32 = 2.0;
/// A still gyro should read less than this, in degrees a second.
const STILL: f32 = 1.0;
/// More movement than this while sitting still is the flow sensor making it up, in counts.
const FLOW_COUNTS: f32 = 2.0;
const FLOW_QUALITY: f32 = 10.0;
/// The estimate should stay within this while still, in metres.
const WANDER: f32 = 0.05;
/// The longest the flow sensor's shutter has been seen to stay open: it cannot gather more light than that.
const SHUTTER_LIMIT: f32 = 8191.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundLine {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiteWingGround {
    pub busy: bool,
    /// Why the last measurement came to nothing.
    pub failed: Option<&'static str>,
    /// What was measured, or empty before the first time.
    pub lines: Vec<GroundLine>,
    /// What turning the drone round told apart.
    pub separated: Vec<GroundLine>,
}

fn line(name: &'static str, ok: bool, detail: String) -> GroundLine {
    GroundLine { name, ok, detail }
}

/// Such as `1.2° nose up, 0.4° left side down`.
fn tilt_text(tilt: Tilt) -> String {
    let way = |degrees: f32, side: &str| {
        let up = if degrees < 0.0 { "down" } else { "up" };
        format!("{:.1}° {side} {up}", degrees.abs())
    };
    format!(
        "{}, {}",
        way(tilt.nose_up, "nose"),
        way(tilt.left_up, "left side")
    )
}

fn lines(reading: &GroundReading, status: &GroundStatus) -> Vec<GroundLine> {
    let level = reading.tilt.size() <= LEVEL;
    let mut lines = vec![line(
        "Tilt",
        level,
        format!(
            "{}{}",
            tilt_text(reading.tilt),
            if level { ": level" } else { "" }
        ),
    )];
    let mut add = |name, value: Option<f32>, judge: &dyn Fn(f32) -> (bool, String)| {
        let (ok, detail) = value.map_or((false, "no reading".into()), judge);
        lines.push(line(name, ok, detail));
    };
    add("Gyro", reading.gyro, &|rate| {
        if rate < STILL {
            (true, format!("{rate:.2} °/s while still"))
        } else {
            (
                false,
                format!("{rate:.1} °/s while still: restart the drone without touching it"),
            )
        }
    });
    add("Distance sensor", reading.range, &|range| {
        (true, format!("{:.1} cm above the floor", range * 100.0))
    });
    add("Flow picture", reading.flow_quality, &|quality| {
        (quality >= FLOW_QUALITY, format!("quality {quality:.0}"))
    });
    add("Flow movement", reading.flow_counts, &|counts| {
        if counts <= FLOW_COUNTS {
            (true, format!("{counts:.1} counts while still"))
        } else {
            (
                false,
                format!("{counts:.1} counts while still: it sees movement that is not there"),
            )
        }
    });
    add("Light under it", reading.shutter, &|shutter| {
        let brightest = reading.brightest.map_or_else(String::new, |value| {
            format!(", brightest spot {value:.0} of 255")
        });
        if shutter < SHUTTER_LIMIT {
            (true, format!("shutter {shutter:.0}{brightest}"))
        } else {
            (
                false,
                format!(
                    "shutter at its limit{brightest}: dark, though the drone's own shadow does this too"
                ),
            )
        }
    });
    add("Position", reading.wandered, &|metres| {
        (
            metres <= WANDER,
            format!("wandered {:.0} cm in 3 seconds", metres * 100.0),
        )
    });
    add("Battery", reading.battery, &|volts| {
        (
            volts >= crate::litewing::MIN_BATTERY,
            format!("{volts:.2} V"),
        )
    });
    if let Some(set) = status.home_set {
        lines.push(line(
            "Home",
            set,
            if set {
                "this spot is now 0, 0".into()
            } else {
                "the position did not go back to 0, 0: try again".into()
            },
        ));
    }
    lines
}

impl From<GroundStatus> for LiteWingGround {
    fn from(status: GroundStatus) -> Self {
        Self {
            busy: status.stage != GroundStage::Idle,
            failed: status.failed,
            lines: status
                .first
                .map(|reading| lines(&reading, &status))
                .unwrap_or_default(),
            separated: status
                .separated
                .map(|found| {
                    vec![
                        line(
                            "The floor",
                            found.floor.size() <= LEVEL,
                            tilt_text(found.floor),
                        ),
                        line(
                            "The drone's sensor",
                            found.drone.size() <= LEVEL,
                            tilt_text(found.drone),
                        ),
                    ]
                })
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drone_link::litewing::Separated;

    fn reading(tilt: Tilt) -> GroundReading {
        GroundReading {
            tilt,
            gyro: Some(0.05),
            range: Some(0.031),
            flow_quality: Some(130.0),
            flow_counts: Some(0.4),
            shutter: Some(5000.0),
            brightest: Some(180.0),
            wandered: Some(0.01),
            battery: Some(4.05),
        }
    }

    fn status(tilt: Tilt) -> GroundStatus {
        GroundStatus {
            stage: GroundStage::Idle,
            first: Some(reading(tilt)),
            separated: None,
            failed: None,
            home_set: Some(true),
        }
    }

    #[test]
    fn a_level_still_drone_passes_everything() {
        let ground = LiteWingGround::from(status(Tilt {
            nose_up: 1.2,
            left_up: -0.4,
        }));
        assert!(ground.lines.iter().all(|line| line.ok), "{ground:?}");
        assert_eq!(
            ground.lines[0].detail,
            "1.2° nose up, 0.4° left side down: level"
        );
    }

    #[test]
    fn a_slope_and_a_crooked_sensor_are_named() {
        let mut found = status(Tilt {
            nose_up: 5.0,
            left_up: 0.0,
        });
        found.separated = Some(Separated {
            floor: Tilt {
                nose_up: 4.5,
                left_up: 0.0,
            },
            drone: Tilt {
                nose_up: 0.5,
                left_up: 0.0,
            },
        });
        let ground = LiteWingGround::from(found);
        assert!(!ground.lines[0].ok);
        assert!(!ground.separated[0].ok && ground.separated[1].ok);
    }

    #[test]
    fn a_sensor_that_sent_nothing_does_not_pass() {
        let mut found = status(Tilt {
            nose_up: 0.0,
            left_up: 0.0,
        });
        found.first.as_mut().unwrap().range = None;
        let ground = LiteWingGround::from(found);
        let line = ground
            .lines
            .iter()
            .find(|line| line.name == "Distance sensor");
        assert!(!line.unwrap().ok);
    }
}
