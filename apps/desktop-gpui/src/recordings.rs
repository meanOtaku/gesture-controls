//! What `apps/desktop/src/features/model-lab/types.ts` says about a recording (a `DatasetSummary`): its quality, its
//! gaps, its copies and its day.

use serde_json::Value;

use crate::data::{f64_at, str_at};

pub const POOR_CONTACT_WARNING: f64 = 0.1;
pub const STALL_WARNING_SHARE: f64 = 0.1;

/// `describeQuality`: the holds it has, short holds and poor contact, and whether any of it is a warning.
pub fn describe_quality(dataset: &Value) -> Option<(String, bool)> {
    let quality = dataset.get("quality").filter(|q| !q.is_null())?;
    let holds = quality.get("holds").and_then(Value::as_object);
    let mut parts: Vec<String> = holds
        .map(|h| {
            h.iter()
                .map(|(label, count)| {
                    format!(
                        "{} {}",
                        count.as_f64().unwrap_or(0.),
                        label.replace('_', " ")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let no_holds = parts.is_empty();
    if no_holds {
        parts.push("no hold long enough to train on".into());
    }
    let short = f64_at(quality, "shortHolds").unwrap_or(0.);
    if short > 0. {
        parts.push(format!(
            "{short} hold{} under 200 ms (ignored)",
            if short == 1. { "" } else { "s" }
        ));
    }
    let poor = f64_at(quality, "poorContactShare").unwrap_or(0.);
    if poor > 0. {
        parts.push(format!(
            "pulse contact flagged on {}% of samples",
            (poor * 100.).round()
        ));
    }
    Some((
        parts.join(" · "),
        poor > POOR_CONTACT_WARNING || short > 0. || no_holds,
    ))
}

/// `describeGaps`: how steady the pulse and motion streams were, and whether stalls are a warning.
pub fn describe_gaps(dataset: &Value) -> Option<(String, bool)> {
    let gaps = dataset.get("gaps").filter(|g| !g.is_null())?;
    let part = |name: &str, s: &Value| {
        let count = f64_at(s, "gaps").unwrap_or(0.);
        if count == 0. {
            format!(
                "{name} steady at {:.0} Hz",
                f64_at(s, "rateHz").unwrap_or(0.)
            )
        } else {
            format!(
                "{name}: {count} stall{}, longest {:.1} s, {}% of the time",
                if count == 1. { "" } else { "s" },
                f64_at(s, "longestGapS").unwrap_or(0.),
                (f64_at(s, "shareInGaps").unwrap_or(0.) * 100.).round()
            )
        }
    };
    let ppg = &gaps["ppg"];
    let imu = &gaps["imu"];
    let worst = f64_at(ppg, "shareInGaps")
        .unwrap_or(0.)
        .max(f64_at(imu, "shareInGaps").unwrap_or(0.));
    Some((
        format!("{} · {}", part("pulse", ppg), part("motion", imu)),
        worst > STALL_WARNING_SHARE,
    ))
}

/// `sameDataAs`: the other recordings holding the same data (by `contentSha`).
pub fn same_data_as<'a>(dataset: &Value, all: &'a [Value]) -> Vec<&'a Value> {
    let Some(sha) = str_at(dataset, "contentSha").filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let id = str_at(dataset, "id");
    all.iter()
        .filter(|o| str_at(o, "id") != id && str_at(o, "contentSha") == Some(sha))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quality_gaps_and_copies_read_as_in_the_react_app() {
        let d = json!({ "id": "a", "contentSha": "x", "quality": { "holds": { "pinch_hold": 3 }, "shortHolds": 0, "poorContactShare": 0.2 } });
        let (text, warn) = describe_quality(&d).unwrap();
        assert_eq!(
            text,
            "3 pinch hold · pulse contact flagged on 20% of samples"
        );
        assert!(warn);
        let all = vec![d.clone(), json!({ "id": "b", "contentSha": "x" })];
        assert_eq!(same_data_as(&d, &all).len(), 1);
        assert!(describe_gaps(&d).is_none());
    }
}

/// `recordingWhen`: when the session was recorded, from its Recorder recording, its file name, or its import.
pub fn recording_when(dataset: &Value) -> Option<String> {
    if let Some(at) = str_at(dataset, "recordedAt").filter(|s| !s.is_empty()) {
        return Some(at.to_string());
    }
    let name = str_at(dataset, "originalFilename").unwrap_or("");
    // "2026-11-03T06-35-12.123Z" in a Recorder export's name.
    let bytes = name.as_bytes();
    for i in 0..bytes.len().saturating_sub(19) {
        let s = &name[i..];
        let ok = s.len() >= 20
            && s.as_bytes()[4] == b'-'
            && s.as_bytes()[7] == b'-'
            && s.as_bytes()[10] == b'T'
            && s.as_bytes()[13] == b'-'
            && s.as_bytes()[16] == b'-'
            && s[..4].chars().all(|c| c.is_ascii_digit());
        if ok {
            let rest = &s[19..];
            let (millis, z) = match rest.strip_prefix('.') {
                Some(r) => {
                    let digits: String =
                        r.chars().take_while(char::is_ascii_digit).take(3).collect();
                    let after = &r[digits.len()..];
                    (digits, after.starts_with('Z'))
                }
                None => ("000".into(), rest.starts_with('Z')),
            };
            if z {
                return Some(format!(
                    "{}T{}:{}:{}.{}Z",
                    &s[..10],
                    &s[11..13],
                    &s[14..16],
                    &s[17..19],
                    millis
                ));
            }
        }
    }
    str_at(dataset, "importedAt")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `formatTime`: "03/11/2026 06:35 AM" in local time.
pub fn format_time(iso: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(at) => at
            .with_timezone(&chrono::Local)
            .format("%d/%m/%Y %I:%M %p")
            .to_string(),
        Err(_) => iso.to_string(),
    }
}

/// `gestureSummary`: the gestures it holds, most first; a pinch's in, hold and out count once.
pub fn gesture_summary(dataset: &Value) -> String {
    let holds = dataset
        .get("quality")
        .and_then(|q| q.get("holds"))
        .and_then(Value::as_object);
    let Some(holds) = holds else {
        return String::new();
    };
    let n = |k: &str| holds.get(k).and_then(Value::as_f64).unwrap_or(0.);
    let pinches = n("pinch").max(n("pinch_in")).max(n("pinch_hold"));
    let mut counted: Vec<(String, f64)> = holds
        .iter()
        .filter(|(l, _)| {
            !["pinch", "pinch_in", "pinch_hold", "pinch_out", "left_out"].contains(&l.as_str())
        })
        .map(|(l, c)| (l.clone(), c.as_f64().unwrap_or(0.)))
        .collect();
    if pinches > 0. {
        counted.push((
            if pinches == 1. {
                "pinch".into()
            } else {
                "pinches".into()
            },
            pinches,
        ));
    }
    counted.retain(|(_, c)| *c > 0.);
    counted.sort_by(|a, b| b.1.total_cmp(&a.1));
    counted
        .iter()
        .map(|(l, c)| format!("{c} {}", l.replace('_', " ")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `recordingTitle`: your name for it, else when it was recorded and what it holds, else its file name.
pub fn recording_title(dataset: &Value) -> String {
    if let Some(name) = str_at(dataset, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        return name.to_string();
    }
    let parts: Vec<String> = [
        recording_when(dataset)
            .map(|w| format_time(&w))
            .unwrap_or_default(),
        gesture_summary(dataset),
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect();
    if parts.is_empty() {
        str_at(dataset, "originalFilename")
            .unwrap_or("")
            .to_string()
    } else {
        parts.join(" · ")
    }
}

/// `recordingName`: "#30 Monday pinches".
pub fn recording_name(dataset: &Value) -> String {
    let number = f64_at(dataset, "sequence")
        .filter(|s| *s > 0.)
        .map(|s| format!("#{s}"));
    [number.unwrap_or_default(), recording_title(dataset)]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `datasetLabels`: the labels a recording trains on.
pub fn dataset_labels(dataset: &Value) -> Vec<String> {
    let labels: Vec<String> = crate::data::list_at(dataset, "labels")
        .iter()
        .filter_map(|l| l.as_str().map(str::to_string))
        .collect();
    if !labels.is_empty() {
        return labels;
    }
    str_at(dataset, "label")
        .filter(|l| !l.is_empty())
        .map(|l| vec![l.to_string()])
        .unwrap_or_default()
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_and_summaries_read_as_in_the_react_app() {
        let d = json!({ "sequence": 30, "originalFilename": "x.csv", "quality": { "holds": { "pinch_in": 20, "pinch_out": 20, "hand_open": 15 } } });
        assert_eq!(gesture_summary(&d), "20 pinches, 15 hand open");
        assert_eq!(
            recording_when(&json!({ "originalFilename": "rec-2026-11-03T06-35-12.5Z.csv" }))
                .as_deref(),
            Some("2026-11-03T06:35:12.5Z")
        );
        assert!(recording_name(&d).starts_with("#30 20 pinches"));
        assert_eq!(dataset_labels(&json!({ "label": "snap" })), ["snap"]);
    }
}
