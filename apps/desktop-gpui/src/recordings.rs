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
