//! Persistence boundary for the immutable recording-bundle contract from
//! `docs/decisions/2026-09-dataset-capture-recording-contract.md`.
//!
//! Each completed capture is written once as:
//! ```text
//! recording/<recording-id>/
//!   raw.csv           # immutable; never rewritten
//!   recording.json    # capture/session metadata
//!   annotations.json  # label intervals + curation state; may change later
//!   hand_landmarks.csv  # optional camera evidence: MediaPipe hand landmarks per frame (never video)
//!   clock_sync.csv      # optional: watch-clock vs browser-clock pairs, to line the camera up with the watch
//! ```
//! The two optional files are evidence like `raw.csv`: written once with the bundle, never rewritten.
//! This module never touches the legacy single-label dataset CSV pipeline in
//! `model_lab.rs` (`import_model_dataset`/`DATASET_CSV_HEADER`), which stays the
//! compatibility path for existing exports and training. `import_recording_from_raw_csv`
//! additionally *accepts* a document in that legacy dataset-export shape as an input
//! format, converting it server-side into a canonical `raw.csv` plus derived
//! `annotations.json` intervals from its label column (see
//! `convert_legacy_dataset_csv`); it never writes back to the legacy pipeline.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::host::Host;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model_lab::DATASET_CSV_HEADER;

pub(crate) const RECORDING_BUNDLES_DIR_NAME: &str = "recording";
const RAW_CSV_FILE_NAME: &str = "raw.csv";
const RECORDING_METADATA_FILE_NAME: &str = "recording.json";
const ANNOTATIONS_FILE_NAME: &str = "annotations.json";
pub(crate) const HAND_LANDMARKS_FILE_NAME: &str = "hand_landmarks.csv";
/// The second camera's landmarks, when a recording used two cameras. Same format as the first's.
pub(crate) const HAND_LANDMARKS_SECOND_FILE_NAME: &str = "hand_landmarks_2.csv";
pub(crate) const CLOCK_SYNC_FILE_NAME: &str = "clock_sync.csv";
/// How the pulse sensor's own timestamps were placed on the watch clock, batch by batch (see `PPG_CLOCK_HEADER`).
pub(crate) const PPG_CLOCK_FILE_NAME: &str = "ppg_clock.csv";
/// One row per pulse batch: its `sequence` (as on its rows), when the watch sent it (`sent_ns`, watch clock), its newest
/// sample's own timestamp (`newest_sensor_ns`, the sensor's clock) and the offset added to every sample's own timestamp to
/// put it on the watch clock (`offset_ns`). A row's own timestamp is its `timestamp_ns` less its batch's offset, so the
/// mapping can be redone later.
pub(crate) const PPG_CLOCK_HEADER: &str = "sequence,sent_ns,newest_sensor_ns,offset_ns";
/// The vibrations the desktop sent to the watch during the recording (the volume knob's ticks, the ready buzz, a noise
/// session's knob-like bursts), written by the desktop itself when the bundle is saved: they shake the very sensors the
/// models read, so a recording keeps when they were. One row per vibration, on the watch clock like `raw.csv`.
pub(crate) const HAPTICS_FILE_NAME: &str = "haptics.csv";
pub(crate) const HAPTICS_HEADER: &str = "timestamp_ns,duration_ms,source";

/// `haptics.csv` for a recording: the vibrations whose watch time lies within its first and last sample, or None when
/// there were none (or `raw.csv` has no timed rows).
pub(crate) fn haptics_csv(
    raw_csv: &str,
    haptics: impl Fn(i64, i64) -> Vec<watch_bridge::HapticRecord>,
) -> Option<String> {
    let (mut from, mut to) = (i64::MAX, i64::MIN);
    for line in raw_csv.lines().skip(1) {
        if let Some(ts) = line
            .split(',')
            .next()
            .and_then(|t| t.trim().parse::<i64>().ok())
        {
            from = from.min(ts);
            to = to.max(ts);
        }
    }
    if from > to {
        return None;
    }
    let records = haptics(from, to);
    if records.is_empty() {
        return None;
    }
    let mut csv = String::from(HAPTICS_HEADER);
    for r in records {
        if let Some(ts) = r.watch_ns {
            csv.push_str(&format!("\n{ts},{},{}", r.duration_ms, r.source));
        }
    }
    csv.push('\n');
    Some(csv)
}

/// The optional evidence files a webview may add to a bundle, and nothing else.
const EXTRA_FILE_NAMES: [&str; 4] = [
    HAND_LANDMARKS_FILE_NAME,
    HAND_LANDMARKS_SECOND_FILE_NAME,
    CLOCK_SYNC_FILE_NAME,
    PPG_CLOCK_FILE_NAME,
];
const MAX_EXTRA_FILE_BYTES: usize = 64 * 1024 * 1024;
const LANDMARKS_PER_HAND: usize = 21;
/// Matches `model_lab::MAX_DATASET_CSV_BYTES`; kept as its own constant since
/// the two csv contracts (legacy fused dataset vs. new immutable raw capture)
/// are intentionally independent.
const MAX_RAW_CSV_BYTES: usize = 512 * 1024 * 1024;
/// Stable `RecordingSource.source_id` for every bundle created by
/// `import_recording_from_raw_csv`, so imported bundles are always
/// identifiable by source rather than by a browser-supplied label.
const IMPORTED_SOURCE_ID: &str = "timeline_capture_csv_import";

/// The exact `raw.csv` header written by `RAW_RECORDING_CSV_COLUMNS`
/// (`telemetryStore.ts`): `DATASET_CSV_COLUMNS` minus `label`.
const RAW_CSV_HEADER: [&str; 16] = [
    "timestamp_ns",
    "sequence",
    "ppg_green",
    "ppg_red",
    "ppg_ir",
    "accel_x",
    "accel_y",
    "accel_z",
    "gyro_x",
    "gyro_y",
    "gyro_z",
    "quat_w",
    "quat_x",
    "quat_y",
    "quat_z",
    "contact_quality",
];

/// The subset of `RAW_CSV_HEADER` inspectable as an image-viewer channel;
/// `timestamp_ns` and `sequence` are exposed separately in every window
/// response and are not themselves selectable channels.
const RAW_WINDOW_ALLOWED_COLUMNS: [&str; 14] = [
    "ppg_green",
    "ppg_red",
    "ppg_ir",
    "accel_x",
    "accel_y",
    "accel_z",
    "gyro_x",
    "gyro_y",
    "gyro_z",
    "quat_w",
    "quat_x",
    "quat_y",
    "quat_z",
    "contact_quality",
];

/// Allow-listed square grid sizes (GC-012). The hop equals the grid size
/// (one displayed row of raw rows), and the window is always `size * size`
/// values, so `RAW_WINDOW_MAX_VALUES` (the largest allowed size squared)
/// remains the absolute upper bound on any response.
const RAW_GRID_SIZES: [u32; 16] = [4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64];
// Only exercised by the invariant assertions in `mod tests` below, so both
// consts are otherwise dead outside test builds.
#[allow(dead_code)]
const DEFAULT_RAW_GRID_SIZE: u32 = 64;
/// Absolute upper bound on values returned by any allow-listed grid size.
#[allow(dead_code)]
const RAW_WINDOW_MAX_VALUES: usize = 4_096;

fn validate_grid_size(grid_size: u32) -> Result<usize, String> {
    if !RAW_GRID_SIZES.contains(&grid_size) {
        return Err(format!(
            "unsupported grid size {grid_size}; must be one of {RAW_GRID_SIZES:?}"
        ));
    }
    Ok(grid_size as usize)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonotonicWallClock {
    pub monotonic_ns: i64,
    pub wall_clock_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    TimerElapsed,
    ManualStop,
    SourceUnavailable,
    CancelledBeforeFirstSample,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingSource {
    pub source_id: String,
    pub configuration: serde_json::Value,
}

/// Mirrors the ADR's `recording.json` fixture exactly (field-for-field, same
/// names) so this struct is both the wire contract from the webview and the
/// on-disk format, with no separate translation layer to drift.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingMetadata {
    pub format_version: u32,
    pub recording_id: String,
    pub requested_start_at: String,
    pub actual_start: MonotonicWallClock,
    pub actual_end: MonotonicWallClock,
    pub requested_duration_ms: Option<u64>,
    pub actual_duration_ms: u64,
    pub stop_reason: StopReason,
    pub sources: Vec<RecordingSource>,
    pub raw_row_count: usize,
    pub raw_source_row_counts: BTreeMap<String, usize>,
    /// How the session was recorded: the Recorder's session details (wrist, arm, activity, strap, pinch style, notes). Absent
    /// from recordings made before they existed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
    /// What the watch reported over the minute before the recording stopped (`watch_power::PowerRates`): its sensors'
    /// achieved rates, wakes, link traffic and drops, battery draw. Absent when the watch did not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_power: Option<crate::watch_power::PowerRates>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedBoundary {
    pub raw_row: usize,
    pub source_timestamp_ns: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreationMechanism {
    QuickCapture,
    HotkeyHold,
    HotkeyToggle,
    TimelineEdit,
    /// Found by running a calibrated camera gesture over the saved hand landmarks; awaits review like any other.
    CameraProposal,
    /// Opened by a guided session's cue: the label starts when the app said to make the gesture.
    GuidedCue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurationStatus {
    Unreviewed,
    Approved,
    Excluded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationInterval {
    pub interval_id: String,
    pub label_id: String,
    pub requested_start_monotonic_ns: i64,
    pub requested_end_monotonic_ns: i64,
    pub resolved_start: ResolvedBoundary,
    pub resolved_end: ResolvedBoundary,
    pub resolution_rule_version: u32,
    pub creation_mechanism: CreationMechanism,
    pub curation_status: CurationStatus,
    pub created_at: String,
    pub revision: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationsFile {
    pub format_version: u32,
    pub recording_id: String,
    pub intervals: Vec<AnnotationInterval>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingBundleSummary {
    pub recording_id: String,
    pub raw_row_count: usize,
    pub interval_count: usize,
    pub actual_duration_ms: u64,
    pub stop_reason: StopReason,
    pub label_ids: Vec<String>,
    pub unreviewed_count: usize,
    pub approved_count: usize,
    pub excluded_count: usize,
    /// Informational only: true when `recording.json`'s `sources` is exactly
    /// the single imported source written by `import_recording_from_raw_csv`
    /// (see `is_imported_only`). Every saved bundle — imported or manually
    /// captured — is equally eligible for `delete_recording_bundle`; this
    /// field is not a deletion gate.
    pub is_imported: bool,
    /// Which recording this is in the order they came in (1 is the first); see `recording_sequence`. 0 until numbered.
    pub sequence: u32,
    /// When it was saved (the wall clock at its start).
    pub saved_at: String,
    /// Whether a recording on the Datasets tab was made from it. Datasets owns those: they are deleted there. Filled in
    /// when listing.
    pub in_datasets: bool,
    /// Only on a save: the recording it became on the Datasets tab, which every recording joins as it is saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dataset: Option<crate::model_lab::DatasetSummary>,
    /// Only on a save: why it did not join the Datasets tab (for example, nothing in it was labelled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_in_datasets: Option<String>,
}

/// True only when `recording.sources` is exactly the single
/// `IMPORTED_SOURCE_ID` source written by `import_recording_from_raw_csv` —
/// never for a manually-saved bundle, which always carries its own recorder
/// sources (e.g. `"watch"`) instead.
fn is_imported_only(recording: &RecordingMetadata) -> bool {
    recording.sources.len() == 1 && recording.sources[0].source_id == IMPORTED_SOURCE_ID
}

/// The read side of a saved bundle for curation review: full metadata plus
/// annotation intervals, deliberately excluding `raw.csv` since curation UI
/// only needs interval/label/curation-state data, not the raw samples.
#[derive(Debug, Clone, Serialize)]
pub struct RecordingBundleDetail {
    pub recording: RecordingMetadata,
    pub annotations: AnnotationsFile,
}

fn summarize_bundle(
    recording: &RecordingMetadata,
    annotations: &AnnotationsFile,
) -> RecordingBundleSummary {
    let mut label_ids: Vec<String> = annotations
        .intervals
        .iter()
        .map(|interval| interval.label_id.clone())
        .collect();
    label_ids.sort();
    label_ids.dedup();
    let count_where = |status: CurationStatus| {
        annotations
            .intervals
            .iter()
            .filter(|interval| interval.curation_status == status)
            .count()
    };
    RecordingBundleSummary {
        recording_id: recording.recording_id.clone(),
        raw_row_count: recording.raw_row_count,
        interval_count: annotations.intervals.len(),
        actual_duration_ms: recording.actual_duration_ms,
        stop_reason: recording.stop_reason,
        label_ids,
        unreviewed_count: count_where(CurationStatus::Unreviewed),
        approved_count: count_where(CurationStatus::Approved),
        excluded_count: count_where(CurationStatus::Excluded),
        is_imported: is_imported_only(recording),
        sequence: 0,
        saved_at: recording.actual_start.wall_clock_at.clone(),
        in_datasets: false,
        dataset: None,
        not_in_datasets: None,
    }
}

/// Puts each summary's sequence number on it, numbering recordings that have none yet.
fn number_summaries(dir: &Path, summaries: &mut [RecordingBundleSummary]) {
    let present: Vec<(String, String)> = summaries
        .iter()
        .map(|s| (s.recording_id.clone(), s.saved_at.clone()))
        .collect();
    let numbers = crate::recording_sequence::numbers_for(dir, &present);
    for summary in summaries {
        summary.sequence = numbers.get(&summary.recording_id).copied().unwrap_or(0);
    }
}

fn load_bundle_pair(dir: &std::path::Path) -> Result<(RecordingMetadata, AnnotationsFile), String> {
    let recording_json = fs::read_to_string(dir.join(RECORDING_METADATA_FILE_NAME))
        .map_err(|error| error.to_string())?;
    let recording: RecordingMetadata =
        serde_json::from_str(&recording_json).map_err(|error| error.to_string())?;
    let annotations_json =
        fs::read_to_string(dir.join(ANNOTATIONS_FILE_NAME)).map_err(|error| error.to_string())?;
    let annotations: AnnotationsFile =
        serde_json::from_str(&annotations_json).map_err(|error| error.to_string())?;
    Ok((recording, annotations))
}

/// Recording ids are always generated by the caller with `crypto.randomUUID()`
/// on the webview side, but this also gates untrusted input before it ever
/// reaches a `Path::join`, mirroring `model_lab::validate_dataset_id`.
fn validate_recording_id(id: &str) -> Result<(), String> {
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        Ok(())
    } else {
        Err("invalid recording id".to_string())
    }
}

pub(crate) fn recording_bundles_dir(app: &Host) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("failed to resolve app data directory: {error}"))?;
    Ok(base.join(RECORDING_BUNDLES_DIR_NAME))
}

/// The exact `hand_landmarks.csv` header: one row per hand per camera frame (a frame with no hand gets one row with
/// the hand fields empty, so "no hand seen" is recorded, not silently missing). The webview writes the same string
/// (`handLandmarkCsv.ts`); a test on each side pins it.
pub(crate) fn hand_landmarks_header() -> String {
    let mut columns: Vec<String> = [
        "frame_index",
        "capture_ms",
        "hand_index",
        "hand_count",
        "model_handedness",
        "score",
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    for prefix in ["i", "w"] {
        for index in 0..LANDMARKS_PER_HAND {
            for axis in ["x", "y", "z"] {
                columns.push(format!("{prefix}{axis}{index}"));
            }
        }
    }
    columns.join(",")
}

pub(crate) const CLOCK_SYNC_HEADER: &str = "watch_timestamp_ns,browser_arrival_ms";

/// Checks one optional evidence file: a known name, a size within the limit, the exact header, and every row with the
/// header's number of fields. It cannot check the camera data is true, only that it is well formed.
fn validate_extra_file(name: &str, content: &str) -> Result<(), String> {
    if !EXTRA_FILE_NAMES.contains(&name) {
        return Err(format!(
            "'{name}' is not a file a recording bundle may contain"
        ));
    }
    if content.len() > MAX_EXTRA_FILE_BYTES {
        return Err(format!(
            "{name} exceeds the {MAX_EXTRA_FILE_BYTES}-byte limit (got {} bytes)",
            content.len()
        ));
    }
    let expected = if name == HAND_LANDMARKS_FILE_NAME || name == HAND_LANDMARKS_SECOND_FILE_NAME {
        hand_landmarks_header()
    } else if name == PPG_CLOCK_FILE_NAME {
        PPG_CLOCK_HEADER.to_string()
    } else {
        CLOCK_SYNC_HEADER.to_string()
    };
    let mut lines = content.lines();
    let header = lines.next().ok_or_else(|| format!("{name} is empty"))?;
    if header != expected {
        return Err(format!(
            "malformed {name}: the header is not the expected one"
        ));
    }
    let fields = expected.matches(',').count();
    for (index, line) in lines.enumerate() {
        if line.matches(',').count() != fields {
            return Err(format!(
                "malformed {name}: row {} has the wrong number of fields",
                index + 1
            ));
        }
    }
    Ok(())
}

/// The first column `hand_landmarks.csv` gets in an exported dataset folder: each frame's time on the watch's clock, so
/// the landmarks line up with the rows of `imu.csv` and `ppg.csv`.
pub(crate) const WATCH_TIME_COLUMN: &str = "watch_timestamp_ns";

/// A landmarks file (`hand_landmarks.csv` or `hand_landmarks_2.csv`) with each frame's capture time, which is on the
/// browser's clock, also put on the watch's clock as a new first column. The offset between the clocks is the smallest
/// `browser_arrival_ms - watch time` among the clock pairs: the watch sample that travelled fastest, as the camera
/// estimates it live (`clockSync.ts`). Without a usable pair the column is left empty. Both files are checked first.
pub(crate) fn landmarks_on_watch_clock(
    name: &str,
    landmarks: &str,
    clock_sync: &str,
) -> Result<String, String> {
    if name != HAND_LANDMARKS_FILE_NAME && name != HAND_LANDMARKS_SECOND_FILE_NAME {
        return Err(format!("'{name}' is not a landmarks file"));
    }
    validate_extra_file(name, landmarks)?;
    validate_extra_file(CLOCK_SYNC_FILE_NAME, clock_sync)?;
    let offset_ms = clock_sync
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (watch, arrival) = line.split_once(',')?;
            let watch: f64 = watch.trim().parse().ok()?;
            let arrival: f64 = arrival.trim().parse().ok()?;
            Some(arrival - watch / 1e6).filter(|delay| delay.is_finite())
        })
        .reduce(f64::min);
    let mut lines = landmarks.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next().unwrap_or_default();
    let mut out = vec![format!("{WATCH_TIME_COLUMN},{header}")];
    for line in lines {
        let capture_ms = line
            .split(',')
            .nth(1)
            .and_then(|field| field.trim().parse::<f64>().ok());
        let watch_ns = match (capture_ms, offset_ms) {
            (Some(capture), Some(offset)) => {
                format!("{}", ((capture - offset) * 1e6).round() as i64)
            }
            _ => String::new(),
        };
        out.push(format!("{watch_ns},{line}"));
    }
    Ok(out.join("\n") + "\n")
}

/// Checks everything in a webview-supplied save request that can be verified
/// against the `raw.csv` it ships with, so the persisted "immutable evidence"
/// bundle is never internally inconsistent: the CSV must satisfy the same
/// full header/field contract an import does, the declared row counts must
/// match what is actually in it, and every annotation interval must point at
/// rows that exist, in order. (`actual_start`/`actual_end` and
/// `actual_duration_ms` come from the webview's own clocks, not from CSV
/// timestamps, so they cannot be cross-checked here. Labels are not required
/// to exist in the label registry and CSV timestamps are not required to be
/// ordered: rejecting either would discard a capture that can never be
/// re-recorded.)
fn validate_save_request(
    raw_csv: &str,
    recording: &RecordingMetadata,
    annotations: &AnnotationsFile,
) -> Result<(), String> {
    const SUPPORTED_FORMAT_VERSION: u32 = 1;
    if recording.format_version != SUPPORTED_FORMAT_VERSION
        || annotations.format_version != SUPPORTED_FORMAT_VERSION
    {
        return Err(format!(
            "unsupported recording bundle format_version (expected {SUPPORTED_FORMAT_VERSION})"
        ));
    }
    let (row_count, _, _) = validate_raw_csv_full(raw_csv)?;
    if recording.raw_row_count != row_count {
        return Err(format!(
            "recording.raw_row_count ({}) does not match the {row_count} data rows in raw.csv",
            recording.raw_row_count
        ));
    }
    if recording.sources.is_empty() {
        return Err("recording must declare at least one source".to_string());
    }
    let source_row_total: usize = recording.raw_source_row_counts.values().sum();
    if source_row_total != row_count {
        return Err(format!(
            "recording.raw_source_row_counts sums to {source_row_total}, not the {row_count} data rows in raw.csv"
        ));
    }
    for source_id in recording.raw_source_row_counts.keys() {
        if !recording
            .sources
            .iter()
            .any(|source| &source.source_id == source_id)
        {
            return Err(format!(
                "recording.raw_source_row_counts names source '{source_id}', which is not in recording.sources"
            ));
        }
    }
    if recording.actual_end.monotonic_ns < recording.actual_start.monotonic_ns {
        return Err("recording.actual_end must not precede recording.actual_start".to_string());
    }

    let mut seen_interval_ids = std::collections::HashSet::new();
    for interval in &annotations.intervals {
        if interval.interval_id.is_empty()
            || !seen_interval_ids.insert(interval.interval_id.as_str())
        {
            return Err("annotation interval ids must be non-empty and unique".to_string());
        }
        if interval.label_id.trim().is_empty() {
            return Err("annotation interval label_id must not be empty".to_string());
        }
        if interval.revision == 0 || interval.resolution_rule_version == 0 {
            return Err(
                "annotation interval revision and resolution_rule_version must be at least 1"
                    .to_string(),
            );
        }
        let (start, end) = (&interval.resolved_start, &interval.resolved_end);
        if start.raw_row > end.raw_row || end.raw_row >= row_count {
            return Err(format!(
                "annotation interval '{}' resolves to rows {}..={}, outside the {row_count} rows in raw.csv or out of order",
                interval.interval_id, start.raw_row, end.raw_row
            ));
        }
        if interval.requested_start_monotonic_ns > interval.requested_end_monotonic_ns {
            return Err(format!(
                "annotation interval '{}' requested start follows its requested end",
                interval.interval_id
            ));
        }
    }
    Ok(())
}

/// Writes the three-file bundle atomically: everything is staged in a sibling
/// `<id>.tmp` directory, then the whole directory is renamed into place in one
/// filesystem operation, so `raw.csv` never exists half-written and a
/// recording id is never observed to exist before it is complete.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn save_recording_bundle(
    raw_csv: String,
    recording: RecordingMetadata,
    annotations: AnnotationsFile,
    extra_files: Option<BTreeMap<String, String>>,
    app: Host,
) -> Result<RecordingBundleSummary, String> {
    let mut extra_files = extra_files.unwrap_or_default();
    for (name, content) in &extra_files {
        validate_extra_file(name, content)?;
    }
    // Added by the desktop, never taken from the webview: the watch vibrations sent during the recording.
    if let Some(server) = app.try_state::<std::sync::Arc<watch_bridge::WatchBridgeServer>>()
        && let Some(csv) = haptics_csv(&raw_csv, |from, to| server.haptics_between(from, to))
    {
        extra_files.insert(HAPTICS_FILE_NAME.to_string(), csv);
    }
    validate_recording_id(&recording.recording_id)?;
    if recording.recording_id != annotations.recording_id {
        return Err("recording.recording_id and annotations.recording_id must match".to_string());
    }
    if raw_csv.trim().is_empty() {
        return Err("raw CSV must not be empty; an armed session with no accepted sample must be discarded, not saved".to_string());
    }
    if raw_csv.len() > MAX_RAW_CSV_BYTES {
        return Err(format!(
            "raw CSV exceeds the {MAX_RAW_CSV_BYTES}-byte limit (got {} bytes)",
            raw_csv.len()
        ));
    }
    validate_save_request(&raw_csv, &recording, &annotations)?;

    let dir = recording_bundles_dir(&app)?;
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;

    let final_dir = dir.join(&recording.recording_id);
    if final_dir.exists() {
        return Err(format!(
            "recording bundle '{}' already exists; raw.csv is immutable and never overwritten",
            recording.recording_id
        ));
    }

    let tmp_dir = dir.join(format!("{}.tmp", recording.recording_id));
    if tmp_dir.exists() {
        fs::remove_dir_all(&tmp_dir).map_err(|error| error.to_string())?;
    }
    let write_result =
        write_bundle_with_evidence(&tmp_dir, &raw_csv, &recording, &annotations, &extra_files);
    if let Err(error) = write_result {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp_dir, &final_dir) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(error.to_string());
    }

    let mut summary = numbered_summary(&app, &recording, &annotations);
    // Every recording joins the Datasets tab as it is saved, labelled or not. One it cannot join (a label not in the
    // catalogue) is still saved, and the reason goes back with it.
    match add_to_datasets(&app, &final_dir, &recording.recording_id) {
        Ok(dataset) => summary.dataset = Some(dataset),
        Err(reason) => summary.not_in_datasets = Some(reason),
    }
    Ok(summary)
}

/// Adds the saved recording `id` (in `dir`) to the Datasets tab, as "Add to training data" does with unreviewed
/// intervals counted and the rest left out.
fn add_to_datasets(
    app: &Host,
    dir: &Path,
    id: &str,
) -> Result<crate::model_lab::DatasetSummary, String> {
    let (filename, csv) = training_csv_of_bundle(dir, id, IntervalFilter::NotExcluded, None)?;
    let runtime = app.state::<crate::model_lab::ModelLabRuntime>();
    crate::model_lab::ingest_dataset(app, &runtime, filename, csv, Some(id.to_string()))
}

/// Rejects a data row whose field count is not `RAW_CSV_HEADER.len()`. Counting
/// the commas is a single cheap pass; collecting every field into a `Vec` just to
/// take its length cost an allocation per row (and `raw.csv` can hold hundreds of
/// thousands of rows). Callers run this *before* parsing any field, so a short or
/// long row is reported as such rather than as whichever field happened to fail.
fn check_raw_csv_field_count(line: &str, row_number: usize) -> Result<(), String> {
    let field_count = line.bytes().filter(|&byte| byte == b',').count() + 1;
    if field_count == RAW_CSV_HEADER.len() {
        Ok(())
    } else {
        Err(format!(
            "malformed raw.csv: row {row_number} has {field_count} fields, expected {}",
            RAW_CSV_HEADER.len()
        ))
    }
}

/// Validates a complete `raw.csv` document against the exact `RAW_CSV_HEADER`
/// contract and existing per-field parsing rules (empty -> null, non-empty
/// must parse as its numeric type), and returns the data row count plus the
/// first/last `timestamp_ns` for metadata generation. This is stricter than
/// `parse_raw_csv_column` (which only validates the requested column) since
/// an import must reject a malformed file in any column, not just the one
/// currently being viewed.
fn validate_raw_csv_full(content: &str) -> Result<(usize, i64, i64), String> {
    let mut lines = content.lines();
    let header = lines.next().ok_or_else(|| "raw.csv is empty".to_string())?;
    let expected_header = RAW_CSV_HEADER.join(",");
    if header != expected_header {
        return Err(format!(
            "malformed raw.csv: expected header '{expected_header}', got '{header}'"
        ));
    }

    let mut row_count = 0usize;
    let mut first_timestamp_ns: Option<i64> = None;
    let mut last_timestamp_ns: Option<i64> = None;
    for (offset, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row_number = offset + 2; // 1-indexed, plus the header line
        check_raw_csv_field_count(line, row_number)?;
        let mut fields = line.split(',');
        let timestamp_ns: i64 = fields.next().unwrap_or("").trim().parse().map_err(|_| {
            format!("malformed raw.csv: row {row_number} has a non-numeric timestamp_ns")
        })?;
        for column_name in RAW_CSV_HEADER.iter().skip(1) {
            let raw_value = fields.next().unwrap_or("").trim();
            if !raw_value.is_empty() {
                raw_value.parse::<f64>().map_err(|_| {
                    format!(
                        "malformed raw.csv: row {row_number} column '{column_name}' is not numeric"
                    )
                })?;
            }
        }
        row_count += 1;
        first_timestamp_ns.get_or_insert(timestamp_ns);
        last_timestamp_ns = Some(timestamp_ns);
    }

    if row_count == 0 {
        return Err("raw CSV must contain at least one data row".to_string());
    }
    Ok((
        row_count,
        first_timestamp_ns.unwrap(),
        last_timestamp_ns.unwrap(),
    ))
}

/// One maximal contiguous run of non-blank, same-label rows found while
/// converting a legacy dataset CSV, in terms of the resulting `raw.csv`'s
/// own 0-based row indices (post blank-line filtering) — ready to become one
/// `AnnotationInterval`.
struct LegacyLabelRun {
    label: String,
    start_row: usize,
    end_row: usize,
    start_timestamp_ns: i64,
    end_timestamp_ns: i64,
}

/// If `content` is in the legacy dataset-export shape (optional leading `#`
/// metadata lines, then the exact `DATASET_CSV_HEADER` row), converts it into
/// a canonical `raw.csv` document by dropping the metadata lines and the
/// trailing `label` field from every data row, and also derives one
/// `LegacyLabelRun` per maximal contiguous run of non-blank same-label rows
/// (a blank/whitespace-only label cell, a blank line, or a change of label
/// ends the current run). Row order and every retained field's original
/// string form are preserved unchanged; only the discarded metadata/label
/// content is removed from `raw.csv` itself — the label text lives on in the
/// returned runs instead of being dropped. Returns `None` when `content` is
/// not headed by the legacy header at all (the caller then validates it as a
/// plain `raw.csv` document instead, with no derived annotations). A
/// malformed legacy document (wrong column count) is a hard `Err`, not a
/// fall-through. The label field itself is never validated for content here
/// — raw inspection doesn't use labels, and Timeline Capture's own export
/// (`telemetryStore.ts::generateDatasetCsv`) legitimately produces this exact
/// legacy header with an empty label, e.g. for unannotated rows; label
/// presence/validity stays `model_lab.rs`'s concern for the training-import
/// path.
fn convert_legacy_dataset_csv(
    content: &str,
) -> Option<Result<(String, Vec<LegacyLabelRun>), String>> {
    let lines: Vec<&str> = content.lines().collect();
    let mut index = 0;
    while index < lines.len() && lines[index].trim_start().starts_with('#') {
        index += 1;
    }
    let header_line = lines.get(index)?;
    // The header with `manual_label` too: a row's label is then the one it trains on (its manual label where it has one).
    let columns = if *header_line == DATASET_CSV_HEADER.join(",") {
        DATASET_CSV_HEADER.len()
    } else if *header_line == crate::model_lab::DATASET_CSV_HEADER_V2.join(",") {
        crate::model_lab::DATASET_CSV_HEADER_V2.len()
    } else {
        return None;
    };

    let mut converted_lines = vec![RAW_CSV_HEADER.join(",")];
    let mut runs: Vec<LegacyLabelRun> = Vec::new();
    let mut current_run: Option<LegacyLabelRun> = None;
    let label_column = RAW_CSV_HEADER.len();
    for (offset, line) in lines[index + 1..].iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split(',').collect();
        if fields.len() != columns {
            return Some(Err(format!(
                "malformed legacy dataset CSV: row {} has {} fields, expected {columns}",
                offset + 1,
                fields.len()
            )));
        }
        converted_lines.push(fields[..RAW_CSV_HEADER.len()].join(","));
        let row_index = converted_lines.len() - 2; // 0-based, header excluded
        // A malformed timestamp fails `validate_raw_csv_full` right after this
        // function returns, so a 0 placeholder here is never actually surfaced.
        let timestamp_ns: i64 = fields[0].trim().parse().unwrap_or(0);
        let label = crate::dataset_files::effective_label(
            fields[label_column],
            fields.get(label_column + 1).copied().unwrap_or(""),
        );

        if label.is_empty() {
            if let Some(run) = current_run.take() {
                runs.push(run);
            }
            continue;
        }
        match &mut current_run {
            Some(run) if run.label == label => {
                run.end_row = row_index;
                run.end_timestamp_ns = timestamp_ns;
            }
            _ => {
                if let Some(run) = current_run.take() {
                    runs.push(run);
                }
                current_run = Some(LegacyLabelRun {
                    label: label.to_string(),
                    start_row: row_index,
                    end_row: row_index,
                    start_timestamp_ns: timestamp_ns,
                    end_timestamp_ns: timestamp_ns,
                });
            }
        }
    }
    if let Some(run) = current_run.take() {
        runs.push(run);
    }
    Some(Ok((converted_lines.join("\n"), runs)))
}

/// Imports a Timeline Capture `raw.csv` document (exact `RAW_CSV_HEADER`
/// contract), or the app's legacy dataset-export CSV (exact
/// `DATASET_CSV_HEADER` contract, converted via `convert_legacy_dataset_csv`)
/// — no arbitrary-CSV mapping — as a new, immutable, read-only recording
/// bundle. All metadata (`recording_id`, timestamps, row counts, source
/// identity) is generated server-side from the validated CSV content; no
/// browser-supplied recording metadata is trusted. A plain `raw.csv` import
/// has no annotations. A legacy dataset-export import instead gets one
/// `AnnotationInterval` per maximal contiguous same-label run from its label
/// column (see `convert_legacy_dataset_csv`); a legacy file with only blank
/// labels likewise gets no annotations. The bundle is written through the
/// same atomic stage-then-rename path as `save_recording_bundle`.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn import_recording_from_raw_csv(
    csv_text: String,
    app: Host,
) -> Result<RecordingBundleSummary, String> {
    import_recording_text(csv_text, &app)
}

/// Imports a dataset folder exported by the Recorder (`ppg.csv` and `imu.csv`) as a new recording bundle. The two files
/// are merged back by timestamp into the single-file dataset (`dataset_files::merge_to_legacy`) and imported exactly as
/// that file would be, so the labels become annotations the same way.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn import_recording_from_folder(
    path: String,
    app: Host,
) -> Result<RecordingBundleSummary, String> {
    let merged = merge_dataset_folder(std::path::Path::new(&path))?;
    import_recording_text(merged, &app)
}

/// Reads a dataset folder's two files and merges them into the single-file dataset.
fn merge_dataset_folder(folder: &std::path::Path) -> Result<String, String> {
    if !folder.is_dir() {
        return Err("choose the folder that holds ppg.csv and imu.csv".to_string());
    }
    let read = |file: &str| -> Result<String, String> {
        let path = folder.join(file);
        let meta = fs::metadata(&path).map_err(|_| {
            format!("the folder has no {file}: a dataset folder holds ppg.csv and imu.csv")
        })?;
        if meta.len() as usize > MAX_RAW_CSV_BYTES {
            return Err(format!("{file} exceeds the {MAX_RAW_CSV_BYTES}-byte limit"));
        }
        fs::read_to_string(&path).map_err(|error| format!("could not read {file}: {error}"))
    };
    crate::dataset_files::merge_to_legacy(
        &read(crate::dataset_files::PPG_FILE)?,
        &read(crate::dataset_files::IMU_FILE)?,
    )
}

pub(crate) fn import_recording_text(
    csv_text: String,
    app: &Host,
) -> Result<RecordingBundleSummary, String> {
    if csv_text.trim().is_empty() {
        return Err("raw CSV must not be empty".to_string());
    }
    if csv_text.len() > MAX_RAW_CSV_BYTES {
        return Err(format!(
            "raw CSV exceeds the {MAX_RAW_CSV_BYTES}-byte limit (got {} bytes)",
            csv_text.len()
        ));
    }
    let (csv_text, legacy_label_runs) = match convert_legacy_dataset_csv(&csv_text) {
        Some(result) => result?,
        None => (csv_text, Vec::new()),
    };
    let (row_count, first_timestamp_ns, last_timestamp_ns) = validate_raw_csv_full(&csv_text)?;

    let recording_id = Uuid::new_v4().to_string();
    let imported_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let actual_duration_ms =
        last_timestamp_ns.saturating_sub(first_timestamp_ns).max(0) as u64 / 1_000_000;

    let recording = RecordingMetadata {
        format_version: 1,
        recording_id: recording_id.clone(),
        requested_start_at: imported_at.clone(),
        actual_start: MonotonicWallClock {
            monotonic_ns: first_timestamp_ns,
            wall_clock_at: imported_at.clone(),
        },
        actual_end: MonotonicWallClock {
            monotonic_ns: last_timestamp_ns,
            wall_clock_at: imported_at,
        },
        requested_duration_ms: None,
        actual_duration_ms,
        stop_reason: StopReason::ManualStop,
        sources: vec![RecordingSource {
            source_id: IMPORTED_SOURCE_ID.to_string(),
            configuration: serde_json::json!({}),
        }],
        raw_row_count: row_count,
        raw_source_row_counts: BTreeMap::from([(IMPORTED_SOURCE_ID.to_string(), row_count)]),
        context: BTreeMap::new(),
        watch_power: None,
    };
    let intervals = legacy_label_runs
        .into_iter()
        .map(|run| AnnotationInterval {
            interval_id: Uuid::new_v4().to_string(),
            label_id: run.label,
            requested_start_monotonic_ns: run.start_timestamp_ns,
            requested_end_monotonic_ns: run.end_timestamp_ns,
            resolved_start: ResolvedBoundary {
                raw_row: run.start_row,
                source_timestamp_ns: run.start_timestamp_ns,
            },
            resolved_end: ResolvedBoundary {
                raw_row: run.end_row,
                source_timestamp_ns: run.end_timestamp_ns,
            },
            resolution_rule_version: 1,
            creation_mechanism: CreationMechanism::TimelineEdit,
            curation_status: CurationStatus::Unreviewed,
            created_at: recording.requested_start_at.clone(),
            revision: 1,
        })
        .collect();
    let annotations = AnnotationsFile {
        format_version: 1,
        recording_id: recording_id.clone(),
        intervals,
    };

    let dir = recording_bundles_dir(app)?;
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let final_dir = dir.join(&recording_id);
    if final_dir.exists() {
        return Err(format!("recording bundle '{recording_id}' already exists"));
    }
    let tmp_dir = dir.join(format!("{recording_id}.tmp"));
    if tmp_dir.exists() {
        fs::remove_dir_all(&tmp_dir).map_err(|error| error.to_string())?;
    }
    if let Err(error) = write_bundle_files(&tmp_dir, &csv_text, &recording, &annotations) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp_dir, &final_dir) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(error.to_string());
    }

    Ok(numbered_summary(app, &recording, &annotations))
}

/// Lists every saved bundle for curation review. A bundle directory that fails
/// to parse (e.g. a `.tmp` staging directory left behind by a crash between
/// `save_recording_bundle`'s write and rename) is skipped rather than failing
/// the whole listing, since curation review of the other bundles must not be
/// blocked by one partial write.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn list_recording_bundles(app: Host) -> Result<Vec<RecordingBundleSummary>, String> {
    let dir = recording_bundles_dir(&app)?;
    let mut summaries = all_summaries(&dir)?;
    let datasets = crate::model_lab::load_index(&app).datasets;
    for summary in &mut summaries {
        summary.in_datasets = session_in_use(&datasets, &summary.recording_id);
    }
    Ok(summaries)
}

/// Whether a recording on the Datasets tab was made from the session `recording_id`.
pub(crate) fn session_in_use(
    datasets: &[crate::model_lab::DatasetSummary],
    recording_id: &str,
) -> bool {
    datasets.iter().any(|dataset| {
        dataset.source_recording_id.as_deref() == Some(recording_id)
            || dataset.viewer_session_id.as_deref() == Some(recording_id)
    })
}

/// Every saved bundle, numbered and in that order.
fn all_summaries(dir: &Path) -> Result<Vec<RecordingBundleSummary>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut summaries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Ok((recording, annotations)) = load_bundle_pair(&path) {
            summaries.push(summarize_bundle(&recording, &annotations));
        }
    }
    number_summaries(dir, &mut summaries);
    summaries.sort_by(|a, b| {
        a.sequence
            .cmp(&b.sequence)
            .then_with(|| a.recording_id.cmp(&b.recording_id))
    });
    Ok(summaries)
}

/// The summary of a bundle that was just written, with its number (found among all of them, so the numbering sees
/// every recording and not only this one).
fn numbered_summary(
    app: &Host,
    recording: &RecordingMetadata,
    annotations: &AnnotationsFile,
) -> RecordingBundleSummary {
    recording_bundles_dir(app)
        .ok()
        .and_then(|dir| all_summaries(&dir).ok())
        .and_then(|all| {
            all.into_iter()
                .find(|s| s.recording_id == recording.recording_id)
        })
        .unwrap_or_else(|| summarize_bundle(recording, annotations))
}

/// Loads one bundle's metadata and annotations for curation review, without
/// its (potentially large) `raw.csv`.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn load_recording_bundle(
    recording_id: String,
    app: Host,
) -> Result<RecordingBundleDetail, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let (recording, annotations) = load_bundle_pair(&dir)?;
    Ok(RecordingBundleDetail {
        recording,
        annotations,
    })
}

/// Permanently deletes one saved recording bundle's directory (`raw.csv`,
/// `recording.json`, `annotations.json`) — manually captured and imported
/// bundles alike. `recording_id` is validated before it ever reaches a
/// `Path::join` (`validate_recording_id` rejects empty ids and anything but
/// `[A-Za-z0-9-]`, so path traversal and multi-segment ids are impossible),
/// and the bundle is loaded from disk first to confirm the id resolves to a
/// real, well-formed bundle before anything is removed — the UI is never
/// trusted to have supplied a valid id on its own. Only that one bundle's own
/// subdirectory under the recordings root is removed; the root itself is
/// never touched. This is irreversible: there is no recycle bin or undo.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn delete_recording_bundle(recording_id: String, app: Host) -> Result<(), String> {
    validate_recording_id(&recording_id)?;
    if session_in_use(&crate::model_lab::load_index(&app).datasets, &recording_id) {
        return Err(
            "this session belongs to a recording on the Datasets tab: delete it there".to_string(),
        );
    }
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    load_bundle_pair(&dir)?;
    remove_session(&app, &recording_id)
}

/// Removes a saved session's files, if it still has any. Datasets calls this when its last recording of a session goes.
pub(crate) fn remove_session(app: &Host, recording_id: &str) -> Result<(), String> {
    validate_recording_id(recording_id)?;
    let dir = recording_bundles_dir(app)?.join(recording_id);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| error.to_string())?;
    }
    app.state::<RawColumnCache>()
        .invalidate_recording(recording_id);
    Ok(())
}

/// A bounded, read-only window into one numeric `raw.csv` column, resolved
/// to at most `RAW_WINDOW_MAX_VALUES` chronological rows starting at a
/// hop-aligned raw row. This is the only path that ever parses `raw.csv`'s
/// data rows; it never writes the file and never touches
/// `recording.json`/`annotations.json`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawRecordingWindow {
    pub recording_id: String,
    pub column: String,
    pub grid_size: u32,
    pub total_raw_row_count: usize,
    pub start_raw_row: usize,
    pub end_raw_row: usize,
    pub row_indices: Vec<usize>,
    pub timestamps_ns: Vec<i64>,
    pub values: Vec<Option<f64>>,
    pub channel_available: bool,
    pub recording_min: Option<f64>,
    pub recording_max: Option<f64>,
}

/// One parsed `raw.csv` column plus every row's timestamp, shared by reference so a cache
/// hit costs a pointer copy instead of a re-parse.
#[derive(Debug)]
pub struct ParsedColumn {
    pub timestamps_ns: Vec<i64>,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawColumnKey {
    recording_id: String,
    column: String,
    /// The file's size and modification time when it was read. A recording's `raw.csv` is
    /// immutable, but keying on its fingerprint means a replaced or rewritten file can never
    /// be served from a stale entry.
    len: u64,
    modified: Option<SystemTime>,
}

/// How many parsed columns are kept. A parsed column is about 24 bytes per row (a timestamp
/// and an `Option<f64>`), so a 200,000-row recording is ~5 MB per entry and the whole cache
/// stays under ~30 MB even for the largest `raw.csv` the app accepts.
const RAW_COLUMN_CACHE_CAPACITY: usize = 4;

/// Bounded least-recently-used cache of parsed `raw.csv` columns.
///
/// Every viewer command (raw window, derivative window, compact window) used to read the
/// whole file and parse it again to serve one small window, so scrubbing the viewer paid a
/// full parse (tens of milliseconds for a realistic 15 MB recording) per step. They now share
/// this cache, so only the first request for a recording and column parses.
#[derive(Default)]
pub struct RawColumnCache {
    entries: Mutex<Vec<(RawColumnKey, Arc<ParsedColumn>)>>,
}

impl RawColumnCache {
    /// The parsed `column` of the recording whose `raw.csv` is at `csv_path`, from the cache
    /// when the file is unchanged. Parsing happens outside the lock, so a slow first parse
    /// never blocks a request for a different recording.
    pub fn get_or_parse(
        &self,
        recording_id: &str,
        column: &str,
        csv_path: &Path,
    ) -> Result<Arc<ParsedColumn>, String> {
        let read_error = |error: std::io::Error| {
            format!("failed to read raw.csv for recording '{recording_id}': {error}")
        };
        let metadata = fs::metadata(csv_path).map_err(read_error)?;
        if metadata.len() > MAX_RAW_CSV_BYTES as u64 {
            return Err(format!(
                "raw.csv exceeds the {MAX_RAW_CSV_BYTES}-byte limit (got {} bytes)",
                metadata.len()
            ));
        }
        let key = RawColumnKey {
            recording_id: recording_id.to_string(),
            column: column.to_string(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        };

        {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| "raw column cache lock was poisoned".to_string())?;
            if let Some(position) = entries.iter().position(|(existing, _)| *existing == key) {
                let entry = entries.remove(position);
                let parsed = Arc::clone(&entry.1);
                entries.push(entry); // most recently used goes last
                return Ok(parsed);
            }
        }

        let content = fs::read_to_string(csv_path).map_err(read_error)?;
        let (timestamps_ns, values) = parse_raw_csv_column(&content, column)?;
        drop(content);
        let parsed = Arc::new(ParsedColumn {
            timestamps_ns,
            values,
        });

        let mut entries = self
            .entries
            .lock()
            .map_err(|_| "raw column cache lock was poisoned".to_string())?;
        // Replace any earlier entry for this recording and column, whatever its fingerprint:
        // one that no longer matches the file is stale and only wastes the bounded space.
        entries.retain(|(existing, _)| {
            !(existing.recording_id == key.recording_id && existing.column == key.column)
        });
        entries.push((key, Arc::clone(&parsed)));
        while entries.len() > RAW_COLUMN_CACHE_CAPACITY {
            entries.remove(0);
        }
        Ok(parsed)
    }

    /// Drops everything cached for a recording (used when it is deleted).
    pub fn invalidate_recording(&self, recording_id: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|(key, _)| key.recording_id != recording_id);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0)
    }
}

fn raw_csv_path(dir: &std::path::Path) -> PathBuf {
    dir.join(RAW_CSV_FILE_NAME)
}

/// Parses `raw.csv`'s data rows for exactly one already-validated column,
/// returning that column's full per-row values alongside `timestamp_ns` for
/// every row. Empty fields become `None`, never a coerced/carried-forward
/// value; any non-empty field that fails to parse as a number, any row with
/// the wrong column count, or a header that does not match
/// `RAW_CSV_HEADER` is a malformed-CSV error.
fn parse_raw_csv_column(
    content: &str,
    column: &str,
) -> Result<(Vec<i64>, Vec<Option<f64>>), String> {
    let mut lines = content.lines();
    let header = lines.next().ok_or_else(|| "raw.csv is empty".to_string())?;
    let expected_header = RAW_CSV_HEADER.join(",");
    if header != expected_header {
        return Err(format!(
            "malformed raw.csv: expected header '{expected_header}', got '{header}'"
        ));
    }
    let column_index = RAW_CSV_HEADER
        .iter()
        .position(|candidate| *candidate == column)
        .ok_or_else(|| format!("unsupported raw column '{column}'"))?;

    let mut timestamps_ns = Vec::new();
    let mut values = Vec::new();
    for (offset, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row_number = offset + 2; // 1-indexed, plus the header line
        check_raw_csv_field_count(line, row_number)?;
        // Only the timestamp and the requested column are needed: walk the fields
        // once and stop at the column, instead of materializing all of them.
        let (mut timestamp_field, mut value_field) = ("", "");
        for (index, field) in line.split(',').enumerate() {
            if index == 0 {
                timestamp_field = field;
            }
            if index == column_index {
                value_field = field;
                break;
            }
        }
        let timestamp_ns: i64 = timestamp_field.trim().parse().map_err(|_| {
            format!("malformed raw.csv: row {row_number} has a non-numeric timestamp_ns")
        })?;
        let raw_value = value_field.trim();
        let value = if raw_value.is_empty() {
            None
        } else {
            Some(raw_value.parse::<f64>().map_err(|_| {
                format!("malformed raw.csv: row {row_number} column '{column}' is not numeric")
            })?)
        };
        timestamps_ns.push(timestamp_ns);
        values.push(value);
    }
    Ok((timestamps_ns, values))
}

/// Validates `start_raw_row` and resolves it to a hop-aligned, in-bounds
/// `[start, end)` window against `total_raw_row_count`. Negative or
/// non-hop-aligned starts are rejected outright; an aligned start beyond the
/// last reachable window is clamped deterministically down to the final
/// hop-aligned window so the end of a recording is always reachable.
fn resolve_raw_window_bounds(
    total_raw_row_count: usize,
    start_raw_row: i64,
    grid_size: usize,
) -> Result<(usize, usize), String> {
    if start_raw_row < 0 {
        return Err("start raw row must not be negative".to_string());
    }
    let row_hop = grid_size;
    let max_values = grid_size * grid_size;
    if !(start_raw_row as u64).is_multiple_of(row_hop as u64) {
        return Err(format!(
            "start raw row {start_raw_row} must be a multiple of {row_hop}"
        ));
    }

    let last_valid_start = if total_raw_row_count <= max_values {
        0
    } else {
        let max_start = total_raw_row_count - max_values;
        (max_start / row_hop) * row_hop
    };
    let requested_start = start_raw_row as usize;
    let resolved_start = requested_start.min(last_valid_start);
    let resolved_end = (resolved_start + max_values).min(total_raw_row_count);
    Ok((resolved_start, resolved_end))
}

/// Returns a bounded, chronological window of one numeric `raw.csv` column
/// for image-viewer inspection. This never writes any bundle file and never
/// changes `load_recording_bundle`'s metadata/annotation behavior.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_raw_recording_window(
    recording_id: String,
    column: String,
    start_raw_row: i64,
    grid_size: u32,
    app: Host,
) -> Result<RawRecordingWindow, String> {
    validate_recording_id(&recording_id)?;
    if !RAW_WINDOW_ALLOWED_COLUMNS.contains(&column.as_str()) {
        return Err(format!("unsupported raw column '{column}'"));
    }
    let grid_size_usize = validate_grid_size(grid_size)?;

    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let csv_path = raw_csv_path(&dir);
    let parsed = app
        .state::<RawColumnCache>()
        .get_or_parse(&recording_id, &column, &csv_path)?;
    let (timestamps_ns, all_values) = (&parsed.timestamps_ns, &parsed.values);

    let total_raw_row_count = all_values.len();
    let (resolved_start, resolved_end) =
        resolve_raw_window_bounds(total_raw_row_count, start_raw_row, grid_size_usize)?;

    let window_values = all_values[resolved_start..resolved_end].to_vec();
    let window_timestamps = timestamps_ns[resolved_start..resolved_end].to_vec();
    let row_indices: Vec<usize> = (resolved_start..resolved_end).collect();

    let channel_available = all_values.iter().any(Option::is_some);
    let recording_min = all_values
        .iter()
        .filter_map(|value| *value)
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.min(value)))
        });
    let recording_max = all_values
        .iter()
        .filter_map(|value| *value)
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.max(value)))
        });

    Ok(RawRecordingWindow {
        recording_id,
        column,
        grid_size,
        total_raw_row_count,
        start_raw_row: resolved_start,
        end_raw_row: resolved_end,
        row_indices,
        timestamps_ns: window_timestamps,
        values: window_values,
        channel_available,
        recording_min,
        recording_max,
    })
}

/// A bounded, read-only window of one numeric `raw.csv` column's **observed**
/// (finite, present) samples only, ordered by source row/timestamp, for the
/// compact sample-order image viewer
/// (`.hermes/plans/2026-09-23-compact-sample-order-image-viewer.md`). Unlike
/// `RawRecordingWindow`, absent/non-finite fields are never represented as a
/// pixel at all — pixel `i` is compact sample `startSampleIndex + i`, not raw
/// row `startSampleIndex + i` — so every entry here carries its own source
/// `raw.csv` row and timestamp rather than assuming one contiguous run of
/// rows. This is a pure read derived fresh from `raw.csv` on every call; it
/// never writes any bundle file and never changes `get_raw_recording_window`'s
/// null-preserving raw-row semantics.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactObservationWindow {
    pub recording_id: String,
    pub column: String,
    pub grid_size: u32,
    /// Count of this channel's own finite observed samples in the whole
    /// recording (never the raw row count, which may be far larger).
    pub total_observed_sample_count: usize,
    pub start_sample_index: usize,
    pub end_sample_index: usize,
    /// One entry per returned sample: the `raw.csv` row it was read from.
    /// Equal length to `timestamps_ns`/`values` and chronologically ordered.
    pub source_raw_row_indices: Vec<usize>,
    pub timestamps_ns: Vec<i64>,
    /// Always finite; a null/non-finite source field is filtered out upstream
    /// and never appears here as a fabricated or placeholder value.
    pub values: Vec<f64>,
    /// The timestamp of the observed sample immediately before
    /// `start_sample_index` in this channel's own sample sequence, or `None`
    /// when `start_sample_index` is 0 (the very first observed sample of the
    /// whole recording has no predecessor to gap against). Lets the frontend
    /// compute pixel 0's "elapsed since preceding observation" even though
    /// that predecessor sample itself lies outside this bounded window.
    pub preceding_timestamp_ns: Option<i64>,
    pub recording_min: Option<f64>,
    pub recording_max: Option<f64>,
    /// One entry per returned sample: the selected `SpikeExtractionMethod`'s
    /// transform value for that compact sample, computed over this channel's
    /// *entire* observed sample sequence before slicing to
    /// `start_sample_index` — so scrolling never resets the transform or
    /// exposes a fixed window-local edge artifact (only the true first/last
    /// present sample of the whole recording can ever be unavailable). `None`
    /// where that specific sample has no transform value (a true
    /// recording-wide edge), independent of the recording-wide
    /// `transform_available` flag. For `FirstDerivative` this is the
    /// per-sample adjacent difference (never time-based) in compact mode,
    /// matching the GC-032/033 legacy semantics.
    pub transform_values: Vec<Option<f64>>,
    /// False when this channel has fewer than two observed samples anywhere
    /// in the recording; when false every `transform_values` entry is `None`
    /// and `transform_unavailable_reason` explains why.
    pub transform_available: bool,
    pub transform_unavailable_reason: Option<String>,
    /// Maximum absolute finite transform value over the entire selected
    /// recording/channel (not just this sliced display window) — the fixed
    /// scale `"recording"`-mode normalization uses so a given magnitude keeps
    /// the same color while scrolling. `None` when unavailable or no
    /// transform value could be computed anywhere.
    pub recording_max_abs_transform: Option<f64>,
}

/// Pure computation behind `get_compact_observation_window`, kept separate
/// from file IO so it is directly unit-testable against synthetic
/// `raw.csv` column data (same split as `compute_sg_derivative_window` above).
/// `grid_size_usize` must already be allow-list-validated by the caller.
fn compute_compact_observation_window(
    recording_id: String,
    column: String,
    grid_size: u32,
    start_sample_index: i64,
    timestamps_ns: &[i64],
    all_values: &[Option<f64>],
    method: SpikeExtractionMethod,
) -> Result<CompactObservationWindow, String> {
    let grid_size_usize = grid_size as usize;
    // This channel's own finite observed samples, in source row/timestamp
    // order — the same "present" extraction `compute_sg_derivative_window`
    // uses, kept independent here since this command never derives anything.
    let present: Vec<(usize, i64, f64)> = timestamps_ns
        .iter()
        .zip(all_values.iter())
        .enumerate()
        .filter_map(|(row, (&timestamp_ns, &value))| {
            value
                .filter(|v| v.is_finite())
                .map(|v| (row, timestamp_ns, v))
        })
        .collect();

    let total_observed_sample_count = present.len();
    let (resolved_start, resolved_end) = resolve_raw_window_bounds(
        total_observed_sample_count,
        start_sample_index,
        grid_size_usize,
    )?;

    let window = &present[resolved_start..resolved_end];
    let source_raw_row_indices = window.iter().map(|(row, _, _)| *row).collect();
    let window_timestamps = window
        .iter()
        .map(|(_, timestamp_ns, _)| *timestamp_ns)
        .collect();
    let values = window.iter().map(|(_, _, value)| *value).collect();
    let preceding_timestamp_ns = if resolved_start == 0 {
        None
    } else {
        Some(present[resolved_start - 1].1)
    };

    let recording_min = present
        .iter()
        .map(|(_, _, value)| *value)
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.min(value)))
        });
    let recording_max = present
        .iter()
        .map(|(_, _, value)| *value)
        .fold(None, |acc: Option<f64>, value| {
            Some(acc.map_or(value, |current| current.max(value)))
        });

    let (
        transform_values,
        transform_available,
        transform_unavailable_reason,
        recording_max_abs_transform,
    ) = compute_compact_transform_window(method, all_values, resolved_start, resolved_end);

    Ok(CompactObservationWindow {
        recording_id,
        column,
        grid_size,
        total_observed_sample_count,
        start_sample_index: resolved_start,
        end_sample_index: resolved_end,
        source_raw_row_indices,
        timestamps_ns: window_timestamps,
        values,
        preceding_timestamp_ns,
        recording_min,
        recording_max,
        transform_values,
        transform_available,
        transform_unavailable_reason,
        recording_max_abs_transform,
    })
}

/// Computes the selected `SpikeExtractionMethod`'s transform over this
/// channel's *entire* present (finite) sample sequence — the same present
/// extraction `compute_compact_observation_window` uses (identical filter,
/// identical row order), so present-order position `i` here is exactly
/// compact sample `i` — then slices to `[start, end)` compact sample indices.
/// Computing over the whole sequence before slicing (rather than only the
/// visible window) is what lets scrolling reveal a real value at a window's
/// first pixel instead of a fixed "no predecessor loaded" artifact: only the
/// true first/last present sample of the whole recording can ever be
/// unavailable. `FirstDerivative` here is the plain per-sample adjacent
/// difference (GC-032/033 legacy semantics, never time-based); the other
/// five methods reuse their exact raw-row-mode transforms
/// (`compute_spike_extraction_window`'s per-method `*_by_row` functions),
/// looked up by present-order position instead of raw row.
fn compute_compact_transform_window(
    method: SpikeExtractionMethod,
    all_values: &[Option<f64>],
    start: usize,
    end: usize,
) -> (Vec<Option<f64>>, bool, Option<String>, Option<f64>) {
    let present = extract_present_by_row(all_values);
    let placeholder_len = end.saturating_sub(start);

    if present.len() < 2 {
        return (
            vec![None; placeholder_len],
            false,
            Some(format!(
                "fewer than 2 finite samples in this channel; {} needs at least two present samples",
                method.canonical_name()
            )),
            None,
        );
    }

    if method == SpikeExtractionMethod::FirstDerivative {
        let mut by_index: Vec<Option<f64>> = Vec::with_capacity(present.len());
        by_index.push(None);
        for i in 1..present.len() {
            by_index.push(Some(present[i].1 - present[i - 1].1));
        }
        let recording_max_abs = max_abs_finite_options(&by_index);
        return (by_index[start..end].to_vec(), true, None, recording_max_abs);
    }

    let window_samples = method.default_window_samples();
    let by_row = match method {
        SpikeExtractionMethod::FirstDerivative => unreachable!("handled above"),
        SpikeExtractionMethod::RollingMedianResidual => {
            rolling_median_residual_by_row(&present, window_samples)
        }
        SpikeExtractionMethod::MorphologicalTopHat => {
            morphological_top_hat_by_row(&present, window_samples)
        }
        SpikeExtractionMethod::ButterworthHighPass => {
            butterworth_high_pass_by_row(&present, window_samples)
        }
        SpikeExtractionMethod::SavitzkyGolayResidual => {
            savitzky_golay_residual_by_row(&present, window_samples)
        }
        SpikeExtractionMethod::HaarWaveletDetail => {
            haar_wavelet_detail_by_row(&present, window_samples)
        }
    };
    let recording_max_abs = max_abs_finite(&by_row);
    let sliced = (start..end)
        .map(|i| by_row.get(&present[i].0).copied())
        .collect();
    (sliced, true, None, recording_max_abs)
}

/// Same fold as `max_abs_finite`, over a plain present-order-indexed slice
/// instead of a `HashMap<row, value>` — used by `FirstDerivative`'s compact
/// adjacent-difference path, which has no row-keyed map to fold over.
fn max_abs_finite_options(values: &[Option<f64>]) -> Option<f64> {
    values
        .iter()
        .filter_map(|value| *value)
        .filter(|value| value.is_finite())
        .map(f64::abs)
        .fold(None, |max, abs| Some(max.map_or(abs, |m: f64| m.max(abs))))
}

/// Returns a bounded, chronological window of one numeric `raw.csv` column's
/// finite observed samples only (no nulls, no interpolation, no resampling)
/// for the compact sample-order image viewer. Navigation is in observed
/// sample-sequence positions, not raw rows: `start_sample_index` must be a
/// non-negative multiple of `grid_size`, exactly like
/// `get_raw_recording_window`'s `start_raw_row`, and is resolved/clamped by
/// the identical `resolve_raw_window_bounds` logic against this channel's own
/// observed sample count. This never writes any bundle file.
///
/// `method` (default `FirstDerivative` when omitted): which of the six
/// `SpikeExtractionMethod` transforms to compute for `transform_values`,
/// mirroring `get_raw_recording_derivative_window`'s selector. Every method
/// is computed over this channel's entire observed sample sequence before
/// slicing, so a method or navigation change never resets the transform's
/// whole-recording scale (`recording_max_abs_transform`).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_compact_observation_window(
    recording_id: String,
    column: String,
    start_sample_index: i64,
    grid_size: u32,
    app: Host,
    method: Option<SpikeExtractionMethod>,
) -> Result<CompactObservationWindow, String> {
    validate_recording_id(&recording_id)?;
    if !RAW_WINDOW_ALLOWED_COLUMNS.contains(&column.as_str()) {
        return Err(format!("unsupported raw column '{column}'"));
    }
    validate_grid_size(grid_size)?;

    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let csv_path = raw_csv_path(&dir);
    let parsed = app
        .state::<RawColumnCache>()
        .get_or_parse(&recording_id, &column, &csv_path)?;
    let (timestamps_ns, all_values) = (&parsed.timestamps_ns, &parsed.values);

    compute_compact_observation_window(
        recording_id,
        column,
        grid_size,
        start_sample_index,
        timestamps_ns,
        all_values,
        method.unwrap_or_default(),
    )
}

/// Half-width of the fixed Savitzky–Golay first-derivative window (M2): the
/// window itself is `2 * SG_HALF_WIDTH + 1` = 11 samples, centered on the row
/// being derived.
const SG_HALF_WIDTH: usize = 5;
/// Fixed, documented M2 filter window: polynomial order 2, 11 samples
/// (~220 ms at the ~50 Hz target rate). Not user-configurable in this slice.
pub const SG_WINDOW_SIZE: usize = 2 * SG_HALF_WIDTH + 1;
pub const SG_POLYNOMIAL_ORDER: u32 = 2;
/// Bumped whenever the filter math, window, order, or regularity tolerance
/// changes, so a cached/compared derivative can never silently mix versions.
pub const SG_FILTER_VERSION: &str = "savitzky_golay_order2_window11_v1";
/// A full SG window is the minimum basis for even attempting a cadence claim.
const MIN_ROWS_FOR_DERIVATIVE: usize = SG_WINDOW_SIZE;
/// Documented tolerance band around the robust (median) sample cadence: any
/// timestamp delta more than this fraction away from the median marks the
/// stream irregular for M2's purposes. Widening this (or adding resampling)
/// is a separate, reviewed decision per the milestone plan's "Irregular data
/// policy" — not something this slice tunes per recording.
const CADENCE_TOLERANCE_FRACTION: f64 = 0.25;

/// Least-squares first-derivative coefficients for a symmetric,
/// evenly-spaced Savitzky–Golay window of polynomial order >= 2: by symmetry
/// the quadratic (even-power) term is orthogonal to the linear (odd-power)
/// term at symmetric sample offsets, so the order-2 and order-1 first
/// derivative filters coincide — `c_i = i / sum(j^2 for j in -m..=m)`. The
/// result is in "value units per sample"; dividing by the cadence (seconds
/// per sample) converts it to "value units per second".
fn sg_first_derivative_coefficients(half_width: usize) -> Vec<f64> {
    let sum_of_squares: f64 = (1..=half_width).map(|i| (i * i) as f64).sum::<f64>() * 2.0;
    (0..=(2 * half_width))
        .map(|index| {
            let offset = index as f64 - half_width as f64;
            offset / sum_of_squares
        })
        .collect()
}

/// Six selectable spike-extraction transforms for the offline derivative
/// viewer, each computed over an entire selected recording/channel's own
/// present (finite) samples before any window slicing -- so scrolling never
/// resets the filter or exposes a fixed window-edge artifact. Every method
/// but `FirstDerivative` runs in this channel's own present-sample order
/// (never raw-row index) and is a pure visual-inspection view: never
/// persisted, never used for training/export/inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpikeExtractionMethod {
    #[default]
    FirstDerivative,
    RollingMedianResidual,
    MorphologicalTopHat,
    ButterworthHighPass,
    SavitzkyGolayResidual,
    HaarWaveletDetail,
}

impl SpikeExtractionMethod {
    fn canonical_name(self) -> &'static str {
        match self {
            Self::FirstDerivative => "savitzky_golay",
            Self::RollingMedianResidual => "rolling_median_residual",
            Self::MorphologicalTopHat => "morphological_top_hat",
            Self::ButterworthHighPass => "butterworth_high_pass",
            Self::SavitzkyGolayResidual => "savitzky_golay_residual",
            Self::HaarWaveletDetail => "haar_wavelet_detail",
        }
    }

    /// Sensible fixed default tunable width (in this channel's own present
    /// samples) for methods whose spike width materially depends on sensor
    /// cadence; ignored for `FirstDerivative`, whose window is the fixed M2
    /// `SG_WINDOW_SIZE` contract.
    fn default_window_samples(self) -> usize {
        match self {
            Self::FirstDerivative => SG_WINDOW_SIZE,
            Self::RollingMedianResidual => 9,
            Self::MorphologicalTopHat => 9,
            Self::ButterworthHighPass => 20,
            Self::SavitzkyGolayResidual => 11,
            Self::HaarWaveletDetail => 8,
        }
    }

    /// `"per_second"` only for the time-based first derivative; every other
    /// method's residual/detail value stays in the channel's own raw units,
    /// never time-normalized.
    fn units(self) -> &'static str {
        match self {
            Self::FirstDerivative => "per_second",
            _ => "value_units",
        }
    }
}

/// This channel's own present (finite) samples in row order, paired with
/// their original row index -- the same "present" extraction every spike
/// method other than `FirstDerivative` (which also needs timestamps) uses.
fn extract_present_by_row(values: &[Option<f64>]) -> Vec<(usize, f64)> {
    values
        .iter()
        .enumerate()
        .filter_map(|(row, &value)| value.filter(|v| v.is_finite()).map(|v| (row, v)))
        .collect()
}

/// Shared skeleton for the five non-`FirstDerivative` spike methods: resolves
/// this channel's own present samples once, fails closed with a reason when
/// there are fewer than 2 (no method here can produce anything from 0 or 1
/// samples), otherwise applies `transform` over the *entire* present
/// sequence and slices the result to `[start, end)` -- so the whole-recording
/// computation, and its whole-recording max-abs scale, are always available
/// regardless of which window is being viewed.
fn compute_present_order_spike_window(
    values: &[Option<f64>],
    start: usize,
    end: usize,
    window_samples: usize,
    method_label: &str,
    transform: impl Fn(&[(usize, f64)], usize) -> std::collections::HashMap<usize, f64>,
) -> (Vec<Option<f64>>, bool, Option<String>, Option<f64>) {
    let row_count = values.len();
    let present = extract_present_by_row(values);
    let placeholder_len = end
        .saturating_sub(start)
        .min(row_count.saturating_sub(start));

    if present.len() < 2 {
        return (
            vec![None; placeholder_len],
            false,
            Some(format!(
                "fewer than 2 finite samples in this channel; {method_label} needs at least two present samples"
            )),
            None,
        );
    }

    let by_row = transform(&present, window_samples.max(2));
    let recording_max_abs = max_abs_finite(&by_row);
    let derivative_values = (start..end).map(|row| by_row.get(&row).copied()).collect();
    (derivative_values, true, None, recording_max_abs)
}

/// Residual after subtracting a centered rolling median (window
/// `window_samples`, shrinking near the edges of the present sequence so
/// every present sample gets a value): highlights short spikes that survive
/// median smoothing while a slow drift/baseline does not.
fn rolling_median_residual_by_row(
    present: &[(usize, f64)],
    window_samples: usize,
) -> std::collections::HashMap<usize, f64> {
    let len = present.len();
    let radius = (window_samples / 2).max(1);
    let mut result = std::collections::HashMap::new();
    for i in 0..len {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius + 1).min(len);
        let mut window: Vec<f64> = present[lo..hi].iter().map(|&(_, value)| value).collect();
        window.sort_by(|a, b| {
            a.partial_cmp(b)
                .expect("finite present values are always comparable")
        });
        let mid = window.len() / 2;
        let median = if window.len().is_multiple_of(2) {
            (window[mid - 1] + window[mid]) / 2.0
        } else {
            window[mid]
        };
        let (row, value) = present[i];
        result.insert(row, value - median);
    }
    result
}

/// Grayscale morphological white top-hat (`value - opening(value)`, opening =
/// dilation(erosion(value))) over a `window_samples`-wide structuring element
/// (radius shrinking near the edges of the present sequence): highlights
/// short positive spikes an opening smooths away, near-zero on flat/drifting
/// baseline.
fn morphological_top_hat_by_row(
    present: &[(usize, f64)],
    window_samples: usize,
) -> std::collections::HashMap<usize, f64> {
    let len = present.len();
    let radius = (window_samples / 2).max(1);
    let values: Vec<f64> = present.iter().map(|&(_, value)| value).collect();
    let erosion: Vec<f64> = (0..len)
        .map(|i| {
            let lo = i.saturating_sub(radius);
            let hi = (i + radius + 1).min(len);
            values[lo..hi].iter().copied().fold(f64::INFINITY, f64::min)
        })
        .collect();
    let mut result = std::collections::HashMap::new();
    for i in 0..len {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius + 1).min(len);
        let opening = erosion[lo..hi]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let (row, _) = present[i];
        result.insert(row, values[i] - opening);
    }
    result
}

/// Dependency-free second-order Butterworth high-pass (RBJ cookbook biquad,
/// Q = 1/sqrt(2)) with cutoff period `window_samples` (in this channel's own
/// present samples), applied forward then time-reversed-and-forward again for
/// an approximately zero-phase response. Suppresses slow drift/baseline while
/// passing short spikes.
fn butterworth_high_pass_by_row(
    present: &[(usize, f64)],
    window_samples: usize,
) -> std::collections::HashMap<usize, f64> {
    let len = present.len();
    let period = window_samples.max(3) as f64;
    let w0 = 2.0 * std::f64::consts::PI / period;
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let alpha = w0.sin() / (2.0 * q);
    let cos_w0 = w0.cos();
    let a0 = 1.0 + alpha;
    let b0 = (1.0 + cos_w0) / 2.0 / a0;
    let b1 = -(1.0 + cos_w0) / a0;
    let b2 = (1.0 + cos_w0) / 2.0 / a0;
    let a1 = -2.0 * cos_w0 / a0;
    let a2 = (1.0 - alpha) / a0;

    let apply = |input: &[f64]| -> Vec<f64> {
        let mut output = vec![0.0; input.len()];
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for (i, &x0) in input.iter().enumerate() {
            let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            output[i] = y0;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y0;
        }
        output
    };

    let values: Vec<f64> = present.iter().map(|&(_, value)| value).collect();
    let forward = apply(&values);
    let mut reversed = forward;
    reversed.reverse();
    let mut backward = apply(&reversed);
    backward.reverse();

    let mut result = std::collections::HashMap::new();
    for i in 0..len {
        let (row, _) = present[i];
        result.insert(row, backward[i]);
    }
    result
}

/// Closed-form quadratic (order-2) Savitzky–Golay *smoothing* coefficients
/// for a symmetric window of `half_width` genuine neighbors on each side:
/// the least-squares quadratic fit's own-position coefficient, `(S4 - S2*i^2)
/// / (S0*S4 - S2^2)` where `S0/S2/S4` are the even power sums of the
/// symmetric integer offsets. Distinct from `sg_first_derivative_coefficients`
/// (which fits the *derivative*, not the smoothed value, at the center).
fn sg_smoothing_coefficients(half_width: usize) -> Vec<f64> {
    if half_width == 0 {
        return vec![1.0];
    }
    let m = half_width as i64;
    let s0 = (2 * half_width + 1) as f64;
    let s2: f64 = (-m..=m).map(|i| (i * i) as f64).sum();
    let s4: f64 = (-m..=m).map(|i| (i * i * i * i) as f64).sum();
    let denom = s0 * s4 - s2 * s2;
    (-m..=m)
        .map(|i| (s4 - s2 * (i * i) as f64) / denom)
        .collect()
}

/// Residual after subtracting a quadratic Savitzky–Golay *smoothing* filter
/// (window `window_samples`, half-width shrinking near the edges of the
/// present sequence so every present sample gets a value -- half-width 0 at
/// the true first/last present sample smooths to the point itself, so its
/// residual there is exactly 0, never a fabricated boundary value).
fn savitzky_golay_residual_by_row(
    present: &[(usize, f64)],
    window_samples: usize,
) -> std::collections::HashMap<usize, f64> {
    let len = present.len();
    let target_half_width = (window_samples / 2).max(1);
    let mut result = std::collections::HashMap::new();
    for i in 0..len {
        let half_width = target_half_width.min(i).min(len - 1 - i);
        let window_start = i - half_width;
        let coefficients = sg_smoothing_coefficients(half_width);
        let smoothed: f64 = coefficients
            .iter()
            .enumerate()
            .map(|(offset, coefficient)| coefficient * present[window_start + offset].1)
            .sum();
        let (row, value) = present[i];
        result.insert(row, value - smoothed);
    }
    result
}

/// Single-level stationary (undecimated) Haar wavelet detail coefficient at
/// scale `window_samples / 2`: the normalized difference between the mean of
/// up to `scale` present samples ending at (and including) position `i` and
/// the mean of up to `scale` present samples immediately after it -- `i`
/// itself is included on the "before" side so a spike exactly at `i` shows up
/// in the coefficient, not just a spike in its neighbors. Only the true last
/// present sample of the whole recording, which has no sample after it at
/// all, has no detail coefficient; every other position -- including the
/// very first present sample, whose "before" window shrinks to just itself --
/// still gets one.
fn haar_wavelet_detail_by_row(
    present: &[(usize, f64)],
    window_samples: usize,
) -> std::collections::HashMap<usize, f64> {
    let len = present.len();
    let scale = (window_samples / 2).max(1);
    let mut result = std::collections::HashMap::new();
    for i in 0..len {
        // Left window includes position `i` itself (so a spike exactly at
        // `i` shows up in the coefficient), shrinking toward just `i` alone
        // near the true start of the recording; right window excludes `i`
        // and requires at least one sample after it, so only the true last
        // present sample of the whole recording has nowhere to compare
        // against.
        let left_lo = i + 1 - scale.min(i + 1);
        let right_hi = (i + 1 + scale).min(len);
        if right_hi <= i + 1 {
            continue;
        }
        let left: &[(usize, f64)] = &present[left_lo..=i];
        let right: &[(usize, f64)] = &present[i + 1..right_hi];
        let left_mean = left.iter().map(|&(_, v)| v).sum::<f64>() / left.len() as f64;
        let right_mean = right.iter().map(|&(_, v)| v).sum::<f64>() / right.len() as f64;
        let (row, _) = present[i];
        result.insert(row, (left_mean - right_mean) / std::f64::consts::SQRT_2);
    }
    result
}

/// Dispatches to the selected `SpikeExtractionMethod`'s pure computation
/// (the four "present-order" methods sharing `compute_present_order_spike_window`);
/// `FirstDerivative` is handled separately by `compute_sg_derivative_window`
/// since it alone needs timestamps for its cadence/time-derivative contract.
fn compute_spike_extraction_window(
    method: SpikeExtractionMethod,
    values: &[Option<f64>],
    start: usize,
    end: usize,
    window_samples: usize,
) -> (Vec<Option<f64>>, bool, Option<String>, Option<f64>) {
    match method {
        SpikeExtractionMethod::FirstDerivative => {
            unreachable!("FirstDerivative is handled by compute_sg_derivative_window")
        }
        SpikeExtractionMethod::RollingMedianResidual => compute_present_order_spike_window(
            values,
            start,
            end,
            window_samples,
            "a rolling-median residual",
            rolling_median_residual_by_row,
        ),
        SpikeExtractionMethod::MorphologicalTopHat => compute_present_order_spike_window(
            values,
            start,
            end,
            window_samples,
            "a morphological top-hat",
            morphological_top_hat_by_row,
        ),
        SpikeExtractionMethod::ButterworthHighPass => compute_present_order_spike_window(
            values,
            start,
            end,
            window_samples,
            "a Butterworth high-pass filter",
            butterworth_high_pass_by_row,
        ),
        SpikeExtractionMethod::SavitzkyGolayResidual => compute_present_order_spike_window(
            values,
            start,
            end,
            window_samples,
            "a Savitzky-Golay residual",
            savitzky_golay_residual_by_row,
        ),
        SpikeExtractionMethod::HaarWaveletDetail => compute_present_order_spike_window(
            values,
            start,
            end,
            window_samples,
            "a Haar wavelet detail",
            haar_wavelet_detail_by_row,
        ),
    }
}

/// Pure, dependency-free symmetric Savitzky–Golay convolution: shared by both
/// `compute_sg_derivative_window` (time mode) and
/// `compute_sample_order_derivative_window` (GC-032 sample-order fallback),
/// which differ only in whether the result is divided by an elapsed time
/// afterward. `present` is `(original_row_index, value)` for a column's own
/// genuine finite samples, in the order they occur (by timestamp for time
/// mode, by row for sample-order mode); the caller decides that ordering.
/// Returns the raw "value units per sample" convolution, keyed by original
/// row index, for every position with a full symmetric window of
/// `half_width` genuine neighbors on each side within `present` itself.
fn convolve_symmetric_sg(
    present: &[(usize, f64)],
    coefficients: &[f64],
    half_width: usize,
) -> std::collections::HashMap<usize, f64> {
    let mut result = std::collections::HashMap::new();
    for present_index in half_width..present.len().saturating_sub(half_width) {
        let window_start = present_index - half_width;
        let mut accumulator = 0.0;
        for (offset, coefficient) in coefficients.iter().enumerate() {
            accumulator += coefficient * present[window_start + offset].1;
        }
        let (row, _) = present[present_index];
        result.insert(row, accumulator);
    }
    result
}

/// Outcome of assessing whether a full timestamp series is regular enough to
/// support a Savitzky–Golay time-derivative claim at all. `median_dt_ns` is
/// the robust per-sample cadence used to convert the per-sample SG
/// coefficient sum into a per-second derivative.
enum CadenceRegularity {
    Regular { median_dt_ns: f64 },
    Irregular(String),
}

/// Robust-median-cadence check over an entire recording's timestamps: fails
/// closed (never guesses a working cadence) on too few rows, any
/// non-strictly-increasing delta, or any delta outside
/// `CADENCE_TOLERANCE_FRACTION` of the median. See `CADENCE_TOLERANCE_FRACTION`
/// for why this rejects rather than resamples.
fn assess_cadence_regularity(timestamps_ns: &[i64]) -> CadenceRegularity {
    if timestamps_ns.len() < MIN_ROWS_FOR_DERIVATIVE {
        return CadenceRegularity::Irregular(format!(
            "fewer than {MIN_ROWS_FOR_DERIVATIVE} rows; a {SG_WINDOW_SIZE}-sample Savitzky–Golay window needs at least that many rows of context"
        ));
    }
    let deltas: Vec<i64> = timestamps_ns
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    if deltas.iter().any(|&delta| delta <= 0) {
        return CadenceRegularity::Irregular(
            "timestamps are not strictly increasing; a time-based derivative requires strictly increasing timestamps".to_string(),
        );
    }

    let mut sorted_deltas = deltas.clone();
    sorted_deltas.sort_unstable();
    let mid = sorted_deltas.len() / 2;
    let median_dt_ns = if sorted_deltas.len().is_multiple_of(2) {
        (sorted_deltas[mid - 1] + sorted_deltas[mid]) as f64 / 2.0
    } else {
        sorted_deltas[mid] as f64
    };

    let lower_bound = median_dt_ns * (1.0 - CADENCE_TOLERANCE_FRACTION);
    let upper_bound = median_dt_ns * (1.0 + CADENCE_TOLERANCE_FRACTION);
    if deltas
        .iter()
        .any(|&delta| (delta as f64) < lower_bound || (delta as f64) > upper_bound)
    {
        return CadenceRegularity::Irregular(format!(
            "timestamp spacing deviates by more than {:.0}% from the median cadence; the stream is too irregular for a fixed-window time derivative",
            CADENCE_TOLERANCE_FRACTION * 100.0
        ));
    }

    CadenceRegularity::Regular { median_dt_ns }
}

/// True when a `compute_sg_derivative_window` unavailable `reason` is a pure
/// timestamp/cadence problem (non-monotonic or out-of-tolerance spacing)
/// rather than the recording simply not having enough rows to fill a full SG
/// window. Only the former is something the "preview by sample order"
/// fallback (GC-032) can ever route around — a too-short recording is short
/// in sample order too, so the fallback would fail identically there and
/// must not be offered for it.
fn is_cadence_only_unavailable_reason(reason: &str) -> bool {
    !reason.starts_with("fewer than")
}

/// Pure, dependency-free Savitzky–Golay first-derivative computation over one
/// full source column, sliced afterward to `[start, end)` — the same bounded
/// response shape `get_raw_recording_window` uses. Reads the *entire* source
/// series (never just the requested window) so rows near the edges of the
/// requested window still get real leading/trailing context instead of a
/// fabricated boundary value. Returns `(derivative_values, available,
/// unavailable_reason, effective_sample_rate_hz)`.
///
/// `raw.csv` is a fused, multi-channel-per-row schema (GC-030): a row belongs
/// to whichever channel's sample triggered it, and every *other* channel is
/// `None` on that row rather than carried forward. Availability and cadence
/// are therefore assessed only over *this column's own* present rows — its
/// own finite samples on its own time series — never the full fused-row
/// timeline, which would mix this channel's cadence with unrelated channels'
/// arrival timing. Rows where the column is absent simply stay `None`,
/// independent of whether the channel's own cadence is regular.
/// Maximum absolute finite value across every recording-wide computed
/// derivative (not just the sliced display window) — the fixed scale
/// `"recording"`-mode normalization needs so a given magnitude keeps the same
/// color while scrolling. `None` when no derivative could be computed anywhere.
fn max_abs_finite(derivative_by_row: &std::collections::HashMap<usize, f64>) -> Option<f64> {
    derivative_by_row
        .values()
        .copied()
        .filter(|value| value.is_finite())
        .map(f64::abs)
        .fold(None, |max, abs| Some(max.map_or(abs, |m: f64| m.max(abs))))
}

/// `(derivative_values, available, unavailable_reason,
/// effective_sample_rate_hz, recording_max_abs_derivative)`.
type SgDerivativeWindow = (
    Vec<Option<f64>>,
    bool,
    Option<String>,
    Option<f64>,
    Option<f64>,
);

fn compute_sg_derivative_window(
    timestamps_ns: &[i64],
    values: &[Option<f64>],
    start: usize,
    end: usize,
) -> SgDerivativeWindow {
    debug_assert_eq!(timestamps_ns.len(), values.len());
    let row_count = values.len();

    // The channel's own genuine samples: (original row index, timestamp,
    // value) for every row where this column is actually present.
    let present: Vec<(usize, i64, f64)> = timestamps_ns
        .iter()
        .zip(values.iter())
        .enumerate()
        .filter_map(|(row, (&timestamp_ns, &value))| {
            value
                .filter(|v| v.is_finite())
                .map(|v| (row, timestamp_ns, v))
        })
        .collect();
    let present_timestamps_ns: Vec<i64> = present.iter().map(|(_, ts, _)| *ts).collect();

    let placeholder_len = end
        .saturating_sub(start)
        .min(row_count.saturating_sub(start));
    let (median_dt_ns, effective_sample_rate_hz) =
        match assess_cadence_regularity(&present_timestamps_ns) {
            CadenceRegularity::Irregular(reason) => {
                return (vec![None; placeholder_len], false, Some(reason), None, None);
            }
            CadenceRegularity::Regular { median_dt_ns } => {
                (median_dt_ns, Some(1_000_000_000.0 / median_dt_ns))
            }
        };
    let dt_seconds = median_dt_ns / 1_000_000_000.0;
    let coefficients = sg_first_derivative_coefficients(SG_HALF_WIDTH);

    // Derivative at each *present-sequence* position, mapped back to the
    // original row it came from; a full symmetric SG window needs
    // SG_HALF_WIDTH genuine neighbors on each side within this channel's own
    // present-sample sequence, not within the raw row index space.
    let present_values: Vec<(usize, f64)> = present
        .iter()
        .map(|&(row, _, value)| (row, value))
        .collect();
    let derivative_by_row = convolve_symmetric_sg(&present_values, &coefficients, SG_HALF_WIDTH);
    let derivative_by_row: std::collections::HashMap<usize, f64> = derivative_by_row
        .into_iter()
        .map(|(row, raw)| (row, raw / dt_seconds))
        .collect();
    let recording_max_abs_derivative = max_abs_finite(&derivative_by_row);

    let derivative_values = (start..end)
        .map(|row| derivative_by_row.get(&row).copied())
        .collect();
    (
        derivative_values,
        true,
        None,
        effective_sample_rate_hz,
        recording_max_abs_derivative,
    )
}

/// GC-032 legacy fallback: the same Savitzky–Golay first-difference filter as
/// `compute_sg_derivative_window`, but run over this column's present finite
/// values in raw row/sample order instead of by timestamp — no cadence
/// regularity check, and no division by an elapsed time, so the result is in
/// "value units per sample", never "per second". This is an explicit,
/// opt-in *visual preview* for recordings whose saved timestamps are too
/// irregular for the time-based derivative; it does not and cannot make the
/// recording timing-valid, and must never be offered to model training,
/// export, or inference. Returns `(derivative_values, available,
/// unavailable_reason)`.
fn compute_sample_order_derivative_window(
    values: &[Option<f64>],
    start: usize,
    end: usize,
) -> (Vec<Option<f64>>, bool, Option<String>, Option<f64>) {
    let row_count = values.len();
    let present: Vec<(usize, f64)> = values
        .iter()
        .enumerate()
        .filter_map(|(row, &value)| value.filter(|v| v.is_finite()).map(|v| (row, v)))
        .collect();

    let placeholder_len = end
        .saturating_sub(start)
        .min(row_count.saturating_sub(start));
    if present.len() < MIN_ROWS_FOR_DERIVATIVE {
        return (
            vec![None; placeholder_len],
            false,
            Some(format!(
                "fewer than {MIN_ROWS_FOR_DERIVATIVE} finite samples in this channel; a {SG_WINDOW_SIZE}-sample Savitzky–Golay window needs at least that many rows of context even in sample order"
            )),
            None,
        );
    }

    let coefficients = sg_first_derivative_coefficients(SG_HALF_WIDTH);
    // No `dt_seconds` division here (contrast `compute_sg_derivative_window`):
    // the coefficients already yield "value units per sample", which is
    // exactly this fallback's unit.
    let derivative_by_row = convolve_symmetric_sg(&present, &coefficients, SG_HALF_WIDTH);
    let recording_max_abs_derivative = max_abs_finite(&derivative_by_row);

    let derivative_values = (start..end)
        .map(|row| derivative_by_row.get(&row).copied())
        .collect();
    (derivative_values, true, None, recording_max_abs_derivative)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DerivativeFilterConfig {
    pub method: String,
    pub polynomial_order: u32,
    pub window_size: usize,
    pub version: String,
}

fn sg_filter_config() -> DerivativeFilterConfig {
    DerivativeFilterConfig {
        method: "savitzky_golay".to_string(),
        polynomial_order: SG_POLYNOMIAL_ORDER,
        window_size: SG_WINDOW_SIZE,
        version: SG_FILTER_VERSION.to_string(),
    }
}

/// `filter_config` for the selected `SpikeExtractionMethod`, generalizing
/// `sg_filter_config`'s shape to all six methods: `method` names the
/// transform, `window_size` is the effective tunable width actually used
/// (in this channel's own present samples; meaningless -- always
/// `SG_WINDOW_SIZE` -- for `FirstDerivative`, whose window is fixed), and
/// `polynomial_order` is only meaningful for the two SG-based methods.
fn spike_extraction_filter_config(
    method: SpikeExtractionMethod,
    effective_window_samples: usize,
) -> DerivativeFilterConfig {
    if method == SpikeExtractionMethod::FirstDerivative {
        return sg_filter_config();
    }
    let polynomial_order = if method == SpikeExtractionMethod::SavitzkyGolayResidual {
        SG_POLYNOMIAL_ORDER
    } else {
        0
    };
    DerivativeFilterConfig {
        method: method.canonical_name().to_string(),
        polynomial_order,
        window_size: effective_window_samples,
        version: "spike_extraction_v1".to_string(),
    }
}

/// A bounded, read-only, **offline-derived** window of one numeric raw.csv
/// column's Savitzky–Golay first time-derivative, aligned row-for-row and
/// timestamp-for-timestamp with `RawRecordingWindow` for the same request.
/// This is calculated fresh from the immutable `raw.csv` on every call; it is
/// never persisted, never written back into any bundle file, and is not a
/// live/Watch/inference signal — see the module-level docs and the M2
/// section of `.hermes/plans/2026-09-22_072210-data-collection-derivative-viewer-milestones.md`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawRecordingDerivativeWindow {
    pub recording_id: String,
    pub column: String,
    pub grid_size: u32,
    pub total_raw_row_count: usize,
    pub start_raw_row: usize,
    pub end_raw_row: usize,
    pub row_indices: Vec<usize>,
    pub timestamps_ns: Vec<i64>,
    /// One entry per `row_indices` entry: `None` where no derivative could be
    /// computed for that specific row (window-edge, missing/nonfinite value
    /// in its local window), regardless of the recording-wide `available` flag.
    pub derivative_values: Vec<Option<f64>>,
    /// False when the *entire recording's* timestamp cadence failed the
    /// regularity check; when false every `derivative_values` entry is `None`
    /// and `unavailable_reason` explains why.
    pub available: bool,
    pub unavailable_reason: Option<String>,
    pub effective_sample_rate_hz: Option<f64>,
    pub filter_config: DerivativeFilterConfig,
    /// `"time"` (default) or `"sample_order"` (GC-032 legacy preview fallback
    /// — see `preview_by_sample_order` on `get_raw_recording_derivative_window`).
    pub mode: String,
    /// `"per_second"` in `"time"` mode, `"per_sample"` in `"sample_order"`
    /// mode. The frontend must render this alongside every value; the two
    /// are not comparable or interchangeable.
    pub units: String,
    /// Only meaningful in `"time"` mode: true when `available` is false
    /// *solely* because of a timestamp/cadence irregularity (not because the
    /// recording has too few rows) — i.e. exactly the case the
    /// `preview_by_sample_order` fallback exists for. Always false in
    /// `"sample_order"` mode.
    pub unavailable_is_cadence_issue: bool,
    /// Maximum absolute finite derivative value over the *entire* selected
    /// recording/channel (not just this sliced display window) — the fixed,
    /// zero-centred scale `"recording"`-mode normalization uses so a given
    /// magnitude keeps the same color while scrolling. `None` when
    /// unavailable or no derivative could be computed anywhere.
    pub recording_max_abs_derivative: Option<f64>,
}

/// Returns the offline Savitzky–Golay first-derivative window matching
/// `get_raw_recording_window`'s exact row/timestamp alignment and bounded
/// N×N response shape for the same recording, channel, grid size, and start
/// row. Never writes any bundle file; `raw.csv` is read fresh and untouched.
/// This is a saved-data analysis view, not a live signal and not a training
/// transformation — see `RawRecordingDerivativeWindow`'s docs.
///
/// `preview_by_sample_order` (GC-032, default `false`/omitted): an explicit,
/// caller-opted-in request for the legacy visual-preview fallback — the same
/// filter run in raw row/sample order instead of by timestamp, with no
/// cadence check and "per sample" (not "per second") units. It never
/// activates on its own; the frontend must only offer it once the
/// time-based derivative has already come back with
/// `unavailable_is_cadence_issue: true`. It is not offered to, and must
/// never be wired into, model training, export, or inference.
///
/// `method` (default `FirstDerivative` when omitted): which of the six
/// selectable spike-extraction transforms to compute. Ignored when
/// `preview_by_sample_order` is set -- that legacy fallback is always the
/// first-derivative filter run in sample order, unaffected by this selector.
/// The other five methods always use their own fixed default tunable width
/// (in this channel's own present samples) -- there is no caller override.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_raw_recording_derivative_window(
    recording_id: String,
    column: String,
    start_raw_row: i64,
    grid_size: u32,
    app: Host,
    preview_by_sample_order: Option<bool>,
    method: Option<SpikeExtractionMethod>,
) -> Result<RawRecordingDerivativeWindow, String> {
    validate_recording_id(&recording_id)?;
    if !RAW_WINDOW_ALLOWED_COLUMNS.contains(&column.as_str()) {
        return Err(format!("unsupported raw column '{column}'"));
    }
    let grid_size_usize = validate_grid_size(grid_size)?;

    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let csv_path = raw_csv_path(&dir);
    let parsed = app
        .state::<RawColumnCache>()
        .get_or_parse(&recording_id, &column, &csv_path)?;
    let (timestamps_ns, all_values) = (&parsed.timestamps_ns, &parsed.values);

    let total_raw_row_count = all_values.len();
    let (resolved_start, resolved_end) =
        resolve_raw_window_bounds(total_raw_row_count, start_raw_row, grid_size_usize)?;

    let window_timestamps = timestamps_ns[resolved_start..resolved_end].to_vec();
    let row_indices: Vec<usize> = (resolved_start..resolved_end).collect();
    let method = method.unwrap_or_default();

    let (
        derivative_values,
        available,
        unavailable_reason,
        effective_sample_rate_hz,
        mode,
        units,
        unavailable_is_cadence_issue,
        recording_max_abs_derivative,
        filter_config,
    ) = if preview_by_sample_order.unwrap_or(false) {
        let (derivative_values, available, unavailable_reason, recording_max_abs_derivative) =
            compute_sample_order_derivative_window(all_values, resolved_start, resolved_end);
        (
            derivative_values,
            available,
            unavailable_reason,
            None,
            "sample_order",
            "per_sample",
            false,
            recording_max_abs_derivative,
            sg_filter_config(),
        )
    } else if method == SpikeExtractionMethod::FirstDerivative {
        let (
            derivative_values,
            available,
            unavailable_reason,
            effective_sample_rate_hz,
            recording_max_abs_derivative,
        ) = compute_sg_derivative_window(timestamps_ns, all_values, resolved_start, resolved_end);
        let unavailable_is_cadence_issue = !available
            && unavailable_reason
                .as_deref()
                .is_some_and(is_cadence_only_unavailable_reason);
        (
            derivative_values,
            available,
            unavailable_reason,
            effective_sample_rate_hz,
            "time",
            method.units(),
            unavailable_is_cadence_issue,
            recording_max_abs_derivative,
            sg_filter_config(),
        )
    } else {
        let effective_window_samples = method.default_window_samples();
        let (derivative_values, available, unavailable_reason, recording_max_abs_derivative) =
            compute_spike_extraction_window(
                method,
                all_values,
                resolved_start,
                resolved_end,
                effective_window_samples,
            );
        (
            derivative_values,
            available,
            unavailable_reason,
            None,
            "sample_order",
            method.units(),
            false,
            recording_max_abs_derivative,
            spike_extraction_filter_config(method, effective_window_samples),
        )
    };

    Ok(RawRecordingDerivativeWindow {
        recording_id,
        column,
        grid_size,
        total_raw_row_count,
        start_raw_row: resolved_start,
        end_raw_row: resolved_end,
        row_indices,
        timestamps_ns: window_timestamps,
        derivative_values,
        available,
        unavailable_reason,
        effective_sample_rate_hz,
        filter_config,
        mode: mode.to_string(),
        units: units.to_string(),
        unavailable_is_cadence_issue,
        recording_max_abs_derivative,
    })
}

/// A gap this many times the recording's own median row-to-row timestamp
/// delta marks the overall recording timing unusable for `RecordingQualitySummary`
/// purposes (see `compute_quality_summary`'s `has_dominant_outlier_gap`) —
/// deliberately far looser than the derivative's `CADENCE_TOLERANCE_FRACTION`,
/// since this only catches a gross, single dominant-gap timing break, not
/// ordinary multi-sensor cadence variation.
const MAX_TIMESTAMP_GAP_MEDIAN_MULTIPLE: f64 = 50.0;

/// A short label interval is flagged as too brief to give the fixed 500 ms
/// model window usable context (see the milestone plan's collection-protocol
/// rationale); this does not reject or alter the interval, only surfaces it.
const SHORT_LABEL_THRESHOLD_MS: f64 = 150.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampStatus {
    /// At least two rows, strictly non-decreasing `timestamp_ns`, usable span.
    Ok,
    /// Non-monotonic order and/or a usable span could not be established;
    /// callers must not treat the effective sample rate as trustworthy.
    Warning,
    /// Fewer than two rows: no basis for a rate or monotonicity claim at all.
    InsufficientData,
}

/// Read-only, derived-only recording/collection quality summary (M1):
/// computed fresh from the immutable `raw.csv` plus `annotations.json` on
/// every call, never persisted and never a basis for rewriting either file.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingQualitySummary {
    pub recording_id: String,
    pub row_count: usize,
    pub time_span_ms: f64,
    pub timestamp_status: TimestampStatus,
    pub non_monotonic_row_count: usize,
    pub effective_sample_rate_hz: Option<f64>,
    /// Per allow-listed channel: count of empty/missing values across every row.
    pub missing_value_counts: BTreeMap<String, usize>,
    /// Channels with zero recorded values anywhere in this recording.
    pub missing_channels: Vec<String>,
    pub interval_count: usize,
    pub labeled_row_count: usize,
    pub unlabeled_row_count: usize,
    pub short_label_interval_ids: Vec<String>,
    pub short_label_threshold_ms: f64,
    /// Human-readable, actionable warnings; empty when nothing is flagged.
    pub warnings: Vec<String>,
}

/// Pure computation behind `get_recording_quality_summary`, kept separate
/// from file IO so it is directly unit-testable against synthetic CSV text.
fn compute_quality_summary(
    recording_id: String,
    raw_csv: &str,
    annotations: &AnnotationsFile,
) -> Result<RecordingQualitySummary, String> {
    // `timestamp_ns` is present in every allow-listed-column parse; reuse the
    // first one purely for the shared timestamp series.
    let (timestamps_ns, _) = parse_raw_csv_column(raw_csv, RAW_WINDOW_ALLOWED_COLUMNS[0])?;
    let row_count = timestamps_ns.len();

    let mut non_monotonic_row_count = 0usize;
    for window in timestamps_ns.windows(2) {
        if window[1] < window[0] {
            non_monotonic_row_count += 1;
        }
    }
    let time_span_ns = match (timestamps_ns.first(), timestamps_ns.last()) {
        (Some(first), Some(last)) => (last - first).max(0),
        _ => 0,
    };
    let time_span_ms = time_span_ns as f64 / 1_000_000.0;

    // A pathologically large gap relative to the recording's own typical
    // (median) row-to-row spacing — e.g. two channels whose timestamps were
    // fused from incomparable clock domains — can still be strictly
    // monotonic with a positive span, yet make the effective sample rate
    // meaningless (GC-030: 4,499 rows / 517,508s / "0.0 Hz effective",
    // reported as "Timing OK"). Flag that case explicitly instead of
    // presenting a misleadingly tiny effective rate as trustworthy.
    let has_dominant_outlier_gap = row_count >= 3 && {
        let mut deltas: Vec<i64> = timestamps_ns
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .collect();
        deltas.sort_unstable();
        let mid = deltas.len() / 2;
        let median_delta_ns = if deltas.len().is_multiple_of(2) {
            (deltas[mid - 1] + deltas[mid]) as f64 / 2.0
        } else {
            deltas[mid] as f64
        };
        let max_delta_ns = *deltas.last().unwrap_or(&0) as f64;
        median_delta_ns > 0.0 && max_delta_ns > median_delta_ns * MAX_TIMESTAMP_GAP_MEDIAN_MULTIPLE
    };

    let timestamp_status = if row_count < 2 {
        TimestampStatus::InsufficientData
    } else if non_monotonic_row_count > 0 || time_span_ns <= 0 || has_dominant_outlier_gap {
        TimestampStatus::Warning
    } else {
        TimestampStatus::Ok
    };

    let effective_sample_rate_hz = if timestamp_status == TimestampStatus::Ok {
        Some((row_count - 1) as f64 / (time_span_ns as f64 / 1_000_000_000.0))
    } else {
        None
    };

    let mut missing_value_counts = BTreeMap::new();
    let mut missing_channels = Vec::new();
    for column in RAW_WINDOW_ALLOWED_COLUMNS {
        let (_, values) = parse_raw_csv_column(raw_csv, column)?;
        let missing = values.iter().filter(|value| value.is_none()).count();
        missing_value_counts.insert(column.to_string(), missing);
        if row_count > 0 && missing == row_count {
            missing_channels.push(column.to_string());
        }
    }

    let labeled_row_count: usize = annotations
        .intervals
        .iter()
        .map(|interval| {
            interval
                .resolved_end
                .raw_row
                .saturating_sub(interval.resolved_start.raw_row)
                + 1
        })
        .sum::<usize>()
        .min(row_count);
    let unlabeled_row_count = row_count.saturating_sub(labeled_row_count);

    let short_label_interval_ids: Vec<String> = annotations
        .intervals
        .iter()
        .filter(|interval| {
            let duration_ms = (interval.resolved_end.source_timestamp_ns
                - interval.resolved_start.source_timestamp_ns) as f64
                / 1_000_000.0;
            duration_ms < SHORT_LABEL_THRESHOLD_MS
        })
        .map(|interval| interval.interval_id.clone())
        .collect();

    let mut warnings = Vec::new();
    match timestamp_status {
        TimestampStatus::Warning if non_monotonic_row_count > 0 => warnings.push(format!(
            "{non_monotonic_row_count} row(s) are out of chronological order; the effective sample rate cannot be trusted."
        )),
        TimestampStatus::Warning if has_dominant_outlier_gap => warnings.push(
            "Timestamps contain a gap far larger than the recording's typical row spacing; the effective sample rate cannot be trusted.".to_string(),
        ),
        TimestampStatus::Warning => warnings.push(
            "Recording has zero observed time span; timestamps cannot establish a sample rate.".to_string(),
        ),
        TimestampStatus::InsufficientData => {
            warnings.push("Fewer than two rows; timestamp quality cannot be assessed.".to_string())
        }
        TimestampStatus::Ok => {}
    }
    if !missing_channels.is_empty() {
        warnings.push(format!(
            "{} channel(s) have no recorded values: {}.",
            missing_channels.len(),
            missing_channels.join(", ")
        ));
    }
    Ok(RecordingQualitySummary {
        recording_id,
        row_count,
        time_span_ms,
        timestamp_status,
        non_monotonic_row_count,
        effective_sample_rate_hz,
        missing_value_counts,
        missing_channels,
        interval_count: annotations.intervals.len(),
        labeled_row_count,
        unlabeled_row_count,
        short_label_interval_ids,
        short_label_threshold_ms: SHORT_LABEL_THRESHOLD_MS,
        warnings,
    })
}

/// Returns a derived-only recording/collection quality summary (M1): row
/// count, timestamp monotonicity/effective sample rate, per-channel missing
/// values, and label coverage/short-label warnings. Never writes any bundle
/// file and never rewrites legacy imports; a bad/mixed timestamp stream is
/// reported via `warnings`, not silently presented as clean.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_recording_quality_summary(
    recording_id: String,
    app: Host,
) -> Result<RecordingQualitySummary, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let (_, annotations) = load_bundle_pair(&dir)?;
    let content = fs::read_to_string(raw_csv_path(&dir)).map_err(|error| {
        format!("failed to read raw.csv for recording '{recording_id}': {error}")
    })?;
    if content.len() > MAX_RAW_CSV_BYTES {
        return Err(format!(
            "raw.csv exceeds the {MAX_RAW_CSV_BYTES}-byte limit (got {} bytes)",
            content.len()
        ));
    }
    compute_quality_summary(recording_id, &content, &annotations)
}

/// Sets one interval's curation status after a bundle has been saved,
/// bumping its revision. `raw.csv` is never touched; only `annotations.json`
/// is rewritten, atomically via a sibling tmp file plus rename.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_interval_curation_status(
    recording_id: String,
    interval_id: String,
    curation_status: CurationStatus,
    app: Host,
) -> Result<AnnotationInterval, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let annotations_path = dir.join(ANNOTATIONS_FILE_NAME);
    let annotations_json =
        fs::read_to_string(&annotations_path).map_err(|error| error.to_string())?;
    let mut annotations: AnnotationsFile =
        serde_json::from_str(&annotations_json).map_err(|error| error.to_string())?;

    let interval = annotations
        .intervals
        .iter_mut()
        .find(|interval| interval.interval_id == interval_id)
        .ok_or_else(|| {
            format!("interval '{interval_id}' not found in recording '{recording_id}'")
        })?;
    interval.curation_status = curation_status;
    interval.revision += 1;
    let updated = interval.clone();

    let updated_json =
        serde_json::to_string_pretty(&annotations).map_err(|error| error.to_string())?;
    let tmp_path = dir.join(format!("{ANNOTATIONS_FILE_NAME}.tmp"));
    fs::write(&tmp_path, updated_json).map_err(|error| error.to_string())?;
    fs::rename(&tmp_path, &annotations_path).map_err(|error| error.to_string())?;

    Ok(updated)
}

/// What the camera saw during a recording, and the watch clock's raw timestamps to line it up with.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraEvidence {
    /// The first camera's landmarks; absent when only the second camera recorded.
    pub hand_landmarks: Option<String>,
    /// The second camera's landmarks, when the recording used two cameras.
    pub hand_landmarks_second: Option<String>,
    pub clock_sync: String,
    /// `timestamp_ns` of every raw row, in order.
    pub raw_timestamps_ns: Vec<i64>,
}

fn raw_timestamps(raw_csv: &str) -> Result<Vec<i64>, String> {
    raw_csv
        .lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.split(',')
                .next()
                .and_then(|field| field.parse::<i64>().ok())
                .ok_or_else(|| "raw.csv has a row without a numeric timestamp".to_string())
        })
        .collect()
}

/// The saved camera evidence of one recording, or `None` when it was recorded without the camera.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_recording_camera_evidence(
    recording_id: String,
    app: Host,
) -> Result<Option<CameraEvidence>, String> {
    validate_recording_id(&recording_id)?;
    camera_evidence_in(&recording_bundles_dir(&app)?.join(&recording_id))
}

/// The camera evidence saved in one recording's folder: `None` only when neither camera's landmarks are there.
fn camera_evidence_in(dir: &Path) -> Result<Option<CameraEvidence>, String> {
    let hand_landmarks = fs::read_to_string(dir.join(HAND_LANDMARKS_FILE_NAME)).ok();
    let hand_landmarks_second = fs::read_to_string(dir.join(HAND_LANDMARKS_SECOND_FILE_NAME)).ok();
    if hand_landmarks.is_none() && hand_landmarks_second.is_none() {
        return Ok(None);
    }
    let clock_sync = fs::read_to_string(dir.join(CLOCK_SYNC_FILE_NAME)).unwrap_or_default();
    let raw = fs::read_to_string(dir.join(RAW_CSV_FILE_NAME)).map_err(|error| error.to_string())?;
    Ok(Some(CameraEvidence {
        hand_landmarks,
        hand_landmarks_second,
        clock_sync,
        raw_timestamps_ns: raw_timestamps(&raw)?,
    }))
}

/// Whether a folder holds the camera's hand landmarks (a recording's, or an exported or imported dataset folder's).
pub(crate) fn has_landmarks(dir: &Path) -> bool {
    dir.join(HAND_LANDMARKS_FILE_NAME).is_file()
        || dir.join(HAND_LANDMARKS_SECOND_FILE_NAME).is_file()
}

/// What a saved Recorder recording says about the Model Lab recording made from it, for the recordings list.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct SourceFacts {
    /// The camera's hand landmarks were saved with it.
    pub camera: bool,
    /// When it started (UTC, RFC 3339).
    pub recorded_at: Option<String>,
    /// How its marks were made: "camera" (every one by the camera), "recorder" (none by the camera: a button, key or
    /// cue) or "mixed". None when it has no marks.
    pub labels_from: Option<&'static str>,
}

/// The [`SourceFacts`] of the recording in `dir`; a recording that cannot be read gives what its files show.
pub(crate) fn source_facts(dir: &Path) -> SourceFacts {
    let camera = has_landmarks(dir);
    let Ok((recording, annotations)) = load_bundle_pair(dir) else {
        return SourceFacts {
            camera,
            ..SourceFacts::default()
        };
    };
    let by_camera = annotations
        .intervals
        .iter()
        .filter(|interval| interval.creation_mechanism == CreationMechanism::CameraProposal)
        .count();
    let labels_from = match (annotations.intervals.len(), by_camera) {
        (0, _) => None,
        (all, camera) if camera == all => Some("camera"),
        (_, 0) => Some("recorder"),
        _ => Some("mixed"),
    };
    SourceFacts {
        camera,
        recorded_at: Some(recording.actual_start.wall_clock_at),
        labels_from,
    }
}

/// The camera files a dataset folder can carry beside its two files (see `model_lab::export_dataset_folder`).
pub(crate) const CAMERA_FILE_NAMES: [&str; 3] = [
    HAND_LANDMARKS_FILE_NAME,
    HAND_LANDMARKS_SECOND_FILE_NAME,
    CLOCK_SYNC_FILE_NAME,
];

/// The camera evidence an exported dataset folder carries (`model_lab::export_dataset_folder`): its landmarks files as a
/// recording keeps them, without the watch-time first column, and its `clock_sync.csv`. `None` when it holds no landmarks.
/// A folder has no `raw.csv`, so `raw_timestamps_ns` is empty.
pub(crate) fn folder_camera_evidence(dir: &Path) -> Option<CameraEvidence> {
    let read = |name: &str| {
        fs::read_to_string(dir.join(name))
            .ok()
            .map(|text| without_watch_time(&text))
    };
    let hand_landmarks = read(HAND_LANDMARKS_FILE_NAME);
    let hand_landmarks_second = read(HAND_LANDMARKS_SECOND_FILE_NAME);
    if hand_landmarks.is_none() && hand_landmarks_second.is_none() {
        return None;
    }
    Some(CameraEvidence {
        hand_landmarks,
        hand_landmarks_second,
        clock_sync: fs::read_to_string(dir.join(CLOCK_SYNC_FILE_NAME)).unwrap_or_default(),
        raw_timestamps_ns: Vec::new(),
    })
}

/// A landmarks file with the column [`landmarks_on_watch_clock`] adds taken off again; one without it is returned as it is.
fn without_watch_time(landmarks: &str) -> String {
    if landmarks
        .lines()
        .next()
        .and_then(|header| header.split(',').next())
        != Some(WATCH_TIME_COLUMN)
    {
        return landmarks.to_string();
    }
    let lines: Vec<&str> = landmarks
        .lines()
        .map(|line| line.split_once(',').map_or(line, |(_, rest)| rest))
        .collect();
    lines.join("\n") + "\n"
}

/// Checks camera-proposed intervals against what the recording already holds, and returns the combined list.
/// Each must be a fresh, unreviewed `camera_proposal`, lie inside the raw rows, and overlap neither an existing
/// interval nor another proposal (the ADR's no-overlap rule); one bad interval refuses the whole batch.
fn merge_proposed_intervals(
    existing: &[AnnotationInterval],
    proposed: &[AnnotationInterval],
    row_count: usize,
) -> Result<Vec<AnnotationInterval>, String> {
    let mut all: Vec<AnnotationInterval> = existing.to_vec();
    for interval in proposed {
        if interval.creation_mechanism != CreationMechanism::CameraProposal
            || interval.curation_status != CurationStatus::Unreviewed
            || interval.revision != 1
        {
            return Err("only new, unreviewed camera proposals can be added this way".into());
        }
        if interval.interval_id.is_empty()
            || all.iter().any(|a| a.interval_id == interval.interval_id)
        {
            return Err("interval ids must be non-empty and unique".into());
        }
        if interval.label_id.trim().is_empty() {
            return Err("a proposed interval needs a label".into());
        }
        let (start, end) = (
            interval.resolved_start.raw_row,
            interval.resolved_end.raw_row,
        );
        if start > end || end >= row_count {
            return Err(format!(
                "a proposed interval ({start}..={end}) lies outside the {row_count} rows"
            ));
        }
        if interval.requested_start_monotonic_ns > interval.requested_end_monotonic_ns {
            return Err("a proposed interval ends before it starts".into());
        }
        if all
            .iter()
            .any(|a| start <= a.resolved_end.raw_row && a.resolved_start.raw_row <= end)
        {
            return Err(format!(
                "a proposed interval (rows {start}..={end}) overlaps one already there"
            ));
        }
        all.push(interval.clone());
    }
    Ok(all)
}

/// Adds camera-proposed intervals to a saved recording (they start unreviewed). `raw.csv` is never touched; only
/// `annotations.json` is rewritten, atomically.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn add_camera_proposed_intervals(
    recording_id: String,
    intervals: Vec<AnnotationInterval>,
    app: Host,
) -> Result<Vec<AnnotationInterval>, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let (recording, annotations) = load_bundle_pair(&dir)?;
    let merged =
        merge_proposed_intervals(&annotations.intervals, &intervals, recording.raw_row_count)?;
    let updated = AnnotationsFile {
        intervals: merged.clone(),
        ..annotations
    };
    let json = serde_json::to_string_pretty(&updated).map_err(|error| error.to_string())?;
    let tmp_path = dir.join(format!("{ANNOTATIONS_FILE_NAME}.tmp"));
    fs::write(&tmp_path, json).map_err(|error| error.to_string())?;
    fs::rename(&tmp_path, dir.join(ANNOTATIONS_FILE_NAME)).map_err(|error| error.to_string())?;
    Ok(merged)
}

/// Which of a recording's intervals become labelled rows when it is added to the training data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IntervalFilter {
    /// Only intervals you approved.
    ApprovedOnly,
    /// Every interval except the ones you excluded (approved and not yet reviewed).
    NotExcluded,
}

/// The rows after `interval`'s end that are still within how long it lasted, when it was saved too short to train on but
/// lasted long enough. An interval is saved as a range of rows, and rows land in a session in bursts, so a 300 ms camera mark
/// can span 180 to 440 ms of rows. Training ignores a hold under [`crate::dataset_files::MIN_HOLD_MS`], which would lose that
/// gesture altogether. The start stands; only the end moves, and an interval long enough to train on is left as it is.
fn restored_rows(interval: &AnnotationInterval, rows: &[&str]) -> std::ops::Range<usize> {
    let (start, end) = (&interval.resolved_start, &interval.resolved_end);
    let saved_ms = end
        .source_timestamp_ns
        .saturating_sub(start.source_timestamp_ns) as f64
        / 1e6;
    let lasted_ms = interval
        .requested_end_monotonic_ns
        .saturating_sub(interval.requested_start_monotonic_ns) as f64
        / 1e6;
    let first = end.raw_row + 1;
    if saved_ms >= crate::dataset_files::MIN_HOLD_MS
        || lasted_ms < crate::dataset_files::MIN_HOLD_MS
    {
        return first..first;
    }
    let until = start.source_timestamp_ns as f64 + lasted_ms * 1e6;
    let stamp = |row: &str| row.split(',').next().and_then(|t| t.parse::<f64>().ok());
    let count = rows[first.min(rows.len())..]
        .iter()
        .take_while(|row| stamp(row).is_some_and(|t| t <= until))
        .count();
    first..first + count
}

/// A Model Lab dataset CSV made from a saved recording: each raw row gets the label of the interval that covers it, and
/// rows no kept interval covers are left unlabelled (Model Lab drops them) or, with `rest_label`, given that label (the
/// background label for "everything else"). An interval saved too short to train on though it lasted long enough is restored
/// to its length (`restored_rows`). Returns the CSV, how many rows carry a label and how many kept intervals there were.
fn dataset_csv_from_bundle(
    raw_csv: &str,
    annotations: &AnnotationsFile,
    filter: IntervalFilter,
    rest_label: Option<&str>,
) -> Result<(String, usize, usize), String> {
    let mut lines = raw_csv.lines().filter(|line| !line.is_empty());
    lines.next().ok_or("raw.csv is empty")?;
    let rows: Vec<&str> = lines.collect();
    let mut labels: Vec<Option<&str>> = vec![None; rows.len()];
    let mut kept = 0;
    let keep = |interval: &&AnnotationInterval| match filter {
        IntervalFilter::ApprovedOnly => interval.curation_status == CurationStatus::Approved,
        IntervalFilter::NotExcluded => interval.curation_status != CurationStatus::Excluded,
    };
    for interval in annotations.intervals.iter().filter(|i| keep(i)) {
        let (start, end) = (
            interval.resolved_start.raw_row,
            interval.resolved_end.raw_row,
        );
        if end >= rows.len() || start > end {
            return Err(format!(
                "interval '{}' points outside the recording's rows",
                interval.interval_id
            ));
        }
        kept += 1;
        for slot in &mut labels[start..=end] {
            *slot = Some(interval.label_id.as_str());
        }
    }
    for interval in annotations.intervals.iter().filter(|i| keep(i)) {
        for row in restored_rows(interval, &rows) {
            labels[row] = Some(interval.label_id.as_str());
        }
    }
    let labelled = labels.iter().flatten().count();
    if labelled == 0 {
        return Err(match filter {
            IntervalFilter::ApprovedOnly => "no approved intervals in this recording; approve some in Recordings first, or include the unreviewed ones".to_string(),
            IntervalFilter::NotExcluded => "this recording has no labelled intervals to train on".to_string(),
        });
    }
    let mut csv = DATASET_CSV_HEADER.join(",");
    for (row, label) in rows.iter().zip(&labels) {
        csv.push('\n');
        csv.push_str(row);
        csv.push(',');
        csv.push_str(label.or(rest_label).unwrap_or(""));
    }
    csv.push('\n');
    Ok((csv, labelled, kept))
}

/// Adds a saved recording to Model Lab's training data, labelled from its intervals, so training reads what the
/// Recorder saved without exporting and importing a file.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn add_recording_to_training_data(
    recording_id: String,
    filter: IntervalFilter,
    rest_label: Option<String>,
    app: Host,
    runtime: crate::host::State<'_, crate::model_lab::ModelLabRuntime>,
) -> Result<crate::model_lab::DatasetSummary, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let (filename, csv) =
        training_csv_of_bundle(&dir, &recording_id, filter, rest_label.as_deref())?;
    crate::model_lab::ingest_dataset(&app, &runtime, filename, csv, Some(recording_id))
}

/// The Model Lab CSV a saved recording becomes, with its session details, and the name it is added under.
fn training_csv_of_bundle(
    dir: &Path,
    recording_id: &str,
    filter: IntervalFilter,
    rest_label: Option<&str>,
) -> Result<(String, String), String> {
    let (recording, annotations) = load_bundle_pair(dir)?;
    let raw = fs::read_to_string(dir.join(RAW_CSV_FILE_NAME)).map_err(|error| error.to_string())?;
    let (csv, _, intervals) = dataset_csv_from_bundle(&raw, &annotations, filter, rest_label)?;
    // The session details go with the rows into Model Lab.
    let mut lines = crate::dataset_files::context_lines(&recording.context);
    lines.push(csv);
    let filename = format!(
        "recorder-{}-{}-intervals.csv",
        &recording_id[..recording_id.len().min(8)],
        intervals
    );
    Ok((filename, lines.join("\n")))
}

/// The annotations without any interval of `label_id`, and how many that removed.
fn without_label(annotations: &AnnotationsFile, label_id: &str) -> (AnnotationsFile, usize) {
    let kept: Vec<AnnotationInterval> = annotations
        .intervals
        .iter()
        .filter(|interval| interval.label_id != label_id)
        .cloned()
        .collect();
    let removed = annotations.intervals.len() - kept.len();
    (
        AnnotationsFile {
            intervals: kept,
            ..annotations.clone()
        },
        removed,
    )
}

/// Removes every interval of a label from a saved recording. Only the marks go: `raw.csv` is never touched, and the
/// rest of `annotations.json` is rewritten atomically. Returns how many intervals were removed.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn remove_label_from_recording(
    recording_id: String,
    label_id: String,
    app: Host,
) -> Result<usize, String> {
    validate_recording_id(&recording_id)?;
    let dir = recording_bundles_dir(&app)?.join(&recording_id);
    let (_, annotations) = load_bundle_pair(&dir)?;
    let (updated, removed) = without_label(&annotations, &label_id);
    if removed == 0 {
        return Ok(0);
    }
    let json = serde_json::to_string_pretty(&updated).map_err(|error| error.to_string())?;
    let tmp_path = dir.join(format!("{ANNOTATIONS_FILE_NAME}.tmp"));
    fs::write(&tmp_path, json).map_err(|error| error.to_string())?;
    fs::rename(&tmp_path, dir.join(ANNOTATIONS_FILE_NAME)).map_err(|error| error.to_string())?;
    Ok(removed)
}

fn write_bundle_files(
    tmp_dir: &std::path::Path,
    raw_csv: &str,
    recording: &RecordingMetadata,
    annotations: &AnnotationsFile,
) -> Result<(), String> {
    write_bundle_with_evidence(tmp_dir, raw_csv, recording, annotations, &BTreeMap::new())
}

fn write_bundle_with_evidence(
    tmp_dir: &std::path::Path,
    raw_csv: &str,
    recording: &RecordingMetadata,
    annotations: &AnnotationsFile,
    extra_files: &BTreeMap<String, String>,
) -> Result<(), String> {
    fs::create_dir_all(tmp_dir).map_err(|error| error.to_string())?;
    fs::write(tmp_dir.join(RAW_CSV_FILE_NAME), raw_csv).map_err(|error| error.to_string())?;
    let recording_json =
        serde_json::to_string_pretty(recording).map_err(|error| error.to_string())?;
    fs::write(tmp_dir.join(RECORDING_METADATA_FILE_NAME), recording_json)
        .map_err(|error| error.to_string())?;
    let annotations_json =
        serde_json::to_string_pretty(annotations).map_err(|error| error.to_string())?;
    fs::write(tmp_dir.join(ANNOTATIONS_FILE_NAME), annotations_json)
        .map_err(|error| error.to_string())?;
    for (name, content) in extra_files {
        // The names were validated against a fixed list, so none can name a path.
        fs::write(tmp_dir.join(name), content).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool, not a test: adds Recorder recordings to the app's Model Lab exactly as "Add to training data" (From the
    /// Recorder) does, with unreviewed intervals counted and the rest left out, each linked to its Recorder recording (so
    /// Model Lab sees its camera and how its labels were made). `APP_DATA` is the app's data folder (on macOS
    /// `~/Library/Application Support/dev.meanotaku.spatial-gesture-control`) and `RECORDING_IDS` the recordings' ids, or
    /// the start of each, separated by commas. Labels must be in the catalogue or standard. The app reads the files afresh.
    #[test]
    #[ignore = "a tool: needs APP_DATA and RECORDING_IDS"]
    fn add_recorder_recordings_into_the_app() {
        let app_data = PathBuf::from(std::env::var("APP_DATA").expect("APP_DATA"));
        let bundles = app_data.join(RECORDING_BUNDLES_DIR_NAME);
        let all: Vec<String> = fs::read_dir(&bundles)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        let labels_file = app_data
            .join(crate::model_lab::MODEL_LAB_DIR_NAME)
            .join("labels.json");
        let known = crate::label_registry::label_ids_at(&labels_file);
        let datasets = app_data
            .join(crate::model_lab::MODEL_LAB_DIR_NAME)
            .join("datasets");
        let lock = std::sync::Mutex::new(());
        for wanted in std::env::var("RECORDING_IDS")
            .expect("RECORDING_IDS")
            .split(',')
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            let found: Vec<&String> = all.iter().filter(|id| id.starts_with(wanted)).collect();
            let [id] = found.as_slice() else {
                println!(
                    "not added: {wanted}: {} recordings start with it",
                    found.len()
                );
                continue;
            };
            let outcome = training_csv_of_bundle(
                &bundles.join(id.as_str()),
                id,
                IntervalFilter::NotExcluded,
                None,
            )
            .and_then(|(filename, csv)| {
                crate::model_lab::ingest_dataset_in(
                    &datasets,
                    |label| known.contains(label) || crate::label_registry::is_standard(label),
                    &lock,
                    filename,
                    csv,
                    Some(id.to_string()),
                )
            });
            match outcome {
                Ok(summary) => println!(
                    "added #{} {} ({}, {} rows)",
                    summary.sequence,
                    summary.original_filename,
                    summary.labels.join(", "),
                    summary.row_count
                ),
                Err(error) => println!("not added: {id}: {error}"),
            }
        }
    }

    /// One-off tool: writes a saved recording out as a dataset folder, as the Recorder exports one (`ppg.csv`, `imu.csv`,
    /// `dataset.json`, `ppg_clock.csv`), every row kept and labelled from its intervals (the excluded ones left out).
    /// `EXPORT_BUNDLE` is the recording's folder, `EXPORT_PARENT` where the dataset folder goes, `EXPORT_NAME` its name.
    #[test]
    #[ignore = "a tool: needs EXPORT_BUNDLE, EXPORT_PARENT and EXPORT_NAME"]
    fn export_a_saved_recording_as_a_dataset_folder() {
        let dir = std::path::PathBuf::from(std::env::var("EXPORT_BUNDLE").expect("EXPORT_BUNDLE"));
        let (recording, annotations) = load_bundle_pair(&dir).unwrap();
        let raw = fs::read_to_string(dir.join(RAW_CSV_FILE_NAME)).unwrap();
        let (csv, labelled, intervals) =
            dataset_csv_from_bundle(&raw, &annotations, IntervalFilter::NotExcluded, None).unwrap();
        let mut lines = crate::dataset_files::context_lines(&recording.context);
        lines.push(csv);
        let pair = crate::dataset_files::split_legacy(&lines.join("\n")).unwrap();
        let clock = fs::read_to_string(dir.join(PPG_CLOCK_FILE_NAME)).ok();
        let written = crate::model_lab::write_dataset_folder(
            std::env::var("EXPORT_PARENT").expect("EXPORT_PARENT"),
            std::env::var("EXPORT_NAME").expect("EXPORT_NAME"),
            pair.ppg_csv,
            pair.imu_csv,
            clock,
            camera_evidence_in(&dir).unwrap().map(|evidence| {
                let mut files = std::collections::BTreeMap::new();
                files.extend(
                    evidence
                        .hand_landmarks
                        .map(|text| (HAND_LANDMARKS_FILE_NAME.to_string(), text)),
                );
                files.extend(
                    evidence
                        .hand_landmarks_second
                        .map(|text| (HAND_LANDMARKS_SECOND_FILE_NAME.to_string(), text)),
                );
                files.insert(CLOCK_SYNC_FILE_NAME.to_string(), evidence.clock_sync);
                files
            }),
        )
        .unwrap();
        println!("wrote {written}: {labelled} labelled rows from {intervals} intervals");
    }
    use uuid::Uuid;

    #[test]
    fn camera_evidence_from_only_the_second_camera_is_still_evidence() {
        let dir =
            std::env::temp_dir().join(format!("recording-bundle-evidence-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(RAW_CSV_FILE_NAME),
            "timestamp_ns,sequence\n100,1\n",
        )
        .unwrap();
        assert!(
            camera_evidence_in(&dir).unwrap().is_none(),
            "no camera at all"
        );
        fs::write(
            dir.join(HAND_LANDMARKS_SECOND_FILE_NAME),
            "frame_index,capture_ms\n",
        )
        .unwrap();
        let evidence = camera_evidence_in(&dir)
            .unwrap()
            .expect("the second camera's landmarks count");
        assert!(evidence.hand_landmarks.is_none() && evidence.hand_landmarks_second.is_some());
        fs::write(
            dir.join(HAND_LANDMARKS_FILE_NAME),
            "frame_index,capture_ms\n",
        )
        .unwrap();
        assert!(
            camera_evidence_in(&dir)
                .unwrap()
                .unwrap()
                .hand_landmarks
                .is_some()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn sample_metadata(id: &str) -> RecordingMetadata {
        RecordingMetadata {
            format_version: 1,
            recording_id: id.to_string(),
            requested_start_at: "2026-09-16T10:00:00Z".to_string(),
            actual_start: MonotonicWallClock {
                monotonic_ns: 42_000_000_000,
                wall_clock_at: "2026-09-16T10:00:01Z".to_string(),
            },
            actual_end: MonotonicWallClock {
                monotonic_ns: 52_000_000_000,
                wall_clock_at: "2026-09-16T10:00:11Z".to_string(),
            },
            requested_duration_ms: None,
            actual_duration_ms: 10_000,
            stop_reason: StopReason::ManualStop,
            sources: vec![RecordingSource {
                source_id: "watch".to_string(),
                configuration: serde_json::json!({ "imu_rate_hz": 100 }),
            }],
            raw_row_count: 2,
            raw_source_row_counts: BTreeMap::from([("watch".to_string(), 2)]),
            context: BTreeMap::new(),
            watch_power: None,
        }
    }

    fn sample_annotations(id: &str) -> AnnotationsFile {
        AnnotationsFile {
            format_version: 1,
            recording_id: id.to_string(),
            intervals: vec![AnnotationInterval {
                interval_id: Uuid::new_v4().to_string(),
                label_id: "pinch_start".to_string(),
                requested_start_monotonic_ns: 42_000_000_000,
                requested_end_monotonic_ns: 52_000_000_000,
                resolved_start: ResolvedBoundary {
                    raw_row: 0,
                    source_timestamp_ns: 7_000_000_000,
                },
                resolved_end: ResolvedBoundary {
                    raw_row: 1,
                    source_timestamp_ns: 17_000_000_000,
                },
                resolution_rule_version: 1,
                creation_mechanism: CreationMechanism::QuickCapture,
                curation_status: CurationStatus::Unreviewed,
                created_at: "2026-09-16T10:00:11Z".to_string(),
                revision: 1,
            }],
        }
    }

    fn valid_raw_csv(rows: usize) -> String {
        let mut lines = vec![RAW_CSV_HEADER.join(",")];
        for row in 0..rows {
            let mut fields = vec![(1_000 * (row as i64 + 1)).to_string(), row.to_string()];
            fields.extend(std::iter::repeat_n(String::new(), RAW_CSV_HEADER.len() - 2));
            lines.push(fields.join(","));
        }
        lines.join("\n")
    }

    /// D-M3-2: `save_recording_bundle` used to persist whatever the webview
    /// sent -- counts, interval rows and all -- into the file the module calls
    /// immutable evidence.
    #[test]
    fn validate_save_request_accepts_a_consistent_request() {
        let id = Uuid::new_v4().to_string();
        validate_save_request(
            &valid_raw_csv(2),
            &sample_metadata(&id),
            &sample_annotations(&id),
        )
        .expect("a consistent request must be accepted");
    }

    #[test]
    fn validate_save_request_rejects_a_wrong_header_or_malformed_row() {
        let id = Uuid::new_v4().to_string();
        let (meta, ann) = (sample_metadata(&id), sample_annotations(&id));
        assert!(validate_save_request("a,b,c\n1,2,3", &meta, &ann).is_err());
        let bad_row = valid_raw_csv(2).replace("2000,1", "2000,x");
        assert!(validate_save_request(&bad_row, &meta, &ann).is_err());
    }

    #[test]
    fn validate_save_request_rejects_row_count_mismatches() {
        let id = Uuid::new_v4().to_string();
        let ann = sample_annotations(&id);
        // sample_metadata declares 2 rows.
        assert!(validate_save_request(&valid_raw_csv(3), &sample_metadata(&id), &ann).is_err());
        let mut meta = sample_metadata(&id);
        meta.raw_source_row_counts = BTreeMap::from([("watch".to_string(), 5)]);
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());
        let mut meta = sample_metadata(&id);
        meta.raw_source_row_counts = BTreeMap::from([("ghost".to_string(), 2)]);
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());
    }

    #[test]
    fn validate_save_request_rejects_intervals_outside_the_rows() {
        let id = Uuid::new_v4().to_string();
        let meta = sample_metadata(&id);
        let mut ann = sample_annotations(&id);
        ann.intervals[0].resolved_end.raw_row = 2; // only rows 0..=1 exist
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());

        let mut ann = sample_annotations(&id);
        ann.intervals[0].resolved_start.raw_row = 1;
        ann.intervals[0].resolved_end.raw_row = 0;
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());
    }

    #[test]
    fn validate_save_request_rejects_empty_labels_duplicate_ids_and_bad_versions() {
        let id = Uuid::new_v4().to_string();
        let meta = sample_metadata(&id);
        let mut ann = sample_annotations(&id);
        ann.intervals[0].label_id = "  ".to_string();
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());

        let mut ann = sample_annotations(&id);
        let duplicate = ann.intervals[0].clone();
        ann.intervals.push(duplicate);
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());

        let mut ann = sample_annotations(&id);
        ann.format_version = 2;
        assert!(validate_save_request(&valid_raw_csv(2), &meta, &ann).is_err());
    }

    #[test]
    fn validate_save_request_accepts_a_capture_with_no_intervals() {
        let id = Uuid::new_v4().to_string();
        let mut ann = sample_annotations(&id);
        ann.intervals.clear();
        validate_save_request(&valid_raw_csv(2), &sample_metadata(&id), &ann)
            .expect("an unannotated capture is still evidence worth saving");
    }

    #[test]
    fn validate_recording_id_rejects_path_traversal() {
        assert!(validate_recording_id("../../etc/passwd").is_err());
        assert!(validate_recording_id("../secret").is_err());
        assert!(validate_recording_id("/etc/passwd").is_err());
        assert!(validate_recording_id("a/b").is_err());
        assert!(validate_recording_id("").is_err());
        assert!(validate_recording_id(&Uuid::new_v4().to_string()).is_ok());
    }

    #[test]
    fn the_recordings_list_says_which_have_the_camera_when_each_was_recorded_and_how_its_labels_were_made()
     {
        let root = std::env::temp_dir().join(format!("recording-facts-{}", Uuid::new_v4()));
        let (bundles, datasets) = (root.join("recording"), root.join("datasets"));
        let id = Uuid::new_v4().to_string();
        let mut annotations = sample_annotations(&id);
        write_bundle_files(
            &bundles.join(&id),
            "timestamp_ns\n1\n",
            &sample_metadata(&id),
            &annotations,
        )
        .unwrap();
        let facts = source_facts(&bundles.join(&id));
        assert_eq!(
            facts,
            SourceFacts {
                camera: false,
                recorded_at: Some("2026-09-16T10:00:01Z".into()),
                labels_from: Some("recorder")
            }
        );
        annotations.intervals[0].creation_mechanism = CreationMechanism::CameraProposal;
        let json = serde_json::to_string(&annotations).unwrap();
        fs::write(bundles.join(&id).join(ANNOTATIONS_FILE_NAME), &json).unwrap();
        fs::write(
            bundles.join(&id).join(HAND_LANDMARKS_FILE_NAME),
            hand_landmarks_header(),
        )
        .unwrap();
        assert_eq!(source_facts(&bundles.join(&id)).labels_from, Some("camera"));
        assert!(source_facts(&bundles.join(&id)).camera);
        let mut second = annotations.intervals[0].clone();
        second.creation_mechanism = CreationMechanism::GuidedCue;
        annotations.intervals.push(second);
        fs::write(
            bundles.join(&id).join(ANNOTATIONS_FILE_NAME),
            serde_json::to_string(&annotations).unwrap(),
        )
        .unwrap();
        assert_eq!(source_facts(&bundles.join(&id)).labels_from, Some("mixed"));
        fs::write(bundles.join(&id).join(ANNOTATIONS_FILE_NAME), &json).unwrap();

        // a: added from the recording; b: a new version of a; c: an imported folder that kept the landmarks; d: says itself
        // how its labels were made; e: nothing known.
        let entry = |key: &str, extra: &str| {
            format!(
                r#"{{"id":"{key}","originalFilename":"{key}","importedAt":"","label":"pinch","rowCount":1{extra}}}"#
            )
        };
        let mut list: Vec<crate::model_lab::DatasetSummary> = serde_json::from_str(&format!(
            "[{},{},{},{},{}]",
            entry("a", &format!(r#","sourceRecordingId":"{id}""#)),
            entry("b", r#","derivedFrom":"a""#),
            entry("c", ""),
            entry(
                "d",
                &format!(r#","sourceRecordingId":"{id}","labelsFrom":"motion""#)
            ),
            entry("e", r#","camera":true,"recordedAt":"stale""#),
        ))
        .unwrap();
        fs::create_dir_all(datasets.join("c")).unwrap();
        fs::write(
            datasets.join("c").join(HAND_LANDMARKS_FILE_NAME),
            hand_landmarks_header(),
        )
        .unwrap();
        crate::model_lab::describe(&mut list, &datasets, &bundles);
        let seen: Vec<(bool, Option<&str>, Option<&str>)> = list
            .iter()
            .map(|d| (d.camera, d.recorded_at.as_deref(), d.labels_from.as_deref()))
            .collect();
        let at = Some("2026-09-16T10:00:01Z");
        assert_eq!(
            seen,
            [
                (true, at, Some("camera")),
                (true, at, None),
                (true, None, None),
                (true, at, Some("motion")),
                (false, None, None)
            ]
        );
        let stored = serde_json::to_string(&list[4]).unwrap();
        assert!(
            !stored.contains("camera") && !stored.contains("recordedAt"),
            "worked out, never read back: {stored}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_bundle_files_creates_all_three_files() {
        let id = Uuid::new_v4().to_string();
        let tmp_dir = std::env::temp_dir().join(format!("recording-bundle-test-{id}"));
        write_bundle_files(
            &tmp_dir,
            "timestamp_ns\n1\n",
            &sample_metadata(&id),
            &sample_annotations(&id),
        )
        .expect("writing a fresh bundle must succeed");
        assert!(tmp_dir.join(RAW_CSV_FILE_NAME).exists());
        assert!(tmp_dir.join(RECORDING_METADATA_FILE_NAME).exists());
        assert!(tmp_dir.join(ANNOTATIONS_FILE_NAME).exists());
        let recording_json =
            fs::read_to_string(tmp_dir.join(RECORDING_METADATA_FILE_NAME)).unwrap();
        let parsed: RecordingMetadata = serde_json::from_str(&recording_json).unwrap();
        assert_eq!(parsed.recording_id, id);
        assert_eq!(parsed.stop_reason, StopReason::ManualStop);
        fs::remove_dir_all(&tmp_dir).ok();
    }

    fn proposal(id: &str, start: usize, end: usize) -> AnnotationInterval {
        AnnotationInterval {
            interval_id: id.to_string(),
            label_id: "pinch".to_string(),
            requested_start_monotonic_ns: start as i64 * 1000,
            requested_end_monotonic_ns: end as i64 * 1000,
            resolved_start: ResolvedBoundary {
                raw_row: start,
                source_timestamp_ns: start as i64 * 1000,
            },
            resolved_end: ResolvedBoundary {
                raw_row: end,
                source_timestamp_ns: end as i64 * 1000,
            },
            resolution_rule_version: 1,
            creation_mechanism: CreationMechanism::CameraProposal,
            curation_status: CurationStatus::Unreviewed,
            created_at: "2026-10-09T10:00:00Z".to_string(),
            revision: 1,
        }
    }

    #[test]
    fn camera_proposals_are_merged_only_when_valid_and_not_overlapping() {
        let existing = vec![proposal("a", 10, 20)];
        let merged = merge_proposed_intervals(
            &existing,
            &[proposal("b", 21, 30), proposal("c", 40, 50)],
            100,
        )
        .unwrap();
        assert_eq!(merged.len(), 3);
        // Touching an existing interval's last row overlaps it.
        assert!(
            merge_proposed_intervals(&existing, &[proposal("b", 20, 30)], 100)
                .unwrap_err()
                .contains("overlaps")
        );
        // Two proposals may not overlap each other either.
        assert!(
            merge_proposed_intervals(&[], &[proposal("b", 1, 5), proposal("c", 5, 9)], 100)
                .is_err()
        );
        assert!(
            merge_proposed_intervals(&existing, &[proposal("b", 90, 100)], 100)
                .unwrap_err()
                .contains("outside")
        );
        assert!(
            merge_proposed_intervals(&existing, &[proposal("a", 40, 50)], 100)
                .unwrap_err()
                .contains("unique")
        );
        let mut approved = proposal("b", 40, 50);
        approved.curation_status = CurationStatus::Approved;
        assert!(merge_proposed_intervals(&existing, &[approved], 100).is_err());
        let mut manual = proposal("b", 40, 50);
        manual.creation_mechanism = CreationMechanism::TimelineEdit;
        assert!(merge_proposed_intervals(&existing, &[manual], 100).is_err());
        let mut unlabeled = proposal("b", 40, 50);
        unlabeled.label_id = " ".into();
        assert!(merge_proposed_intervals(&existing, &[unlabeled], 100).is_err());
    }

    #[test]
    fn a_mark_saved_too_short_to_train_on_gets_back_the_length_it_lasted() {
        // Rows every 20 ms. A 300 ms mark saved as rows 5 to 13 (160 ms), then a hold straight after it, then a mark saved as
        // 240 ms, long enough to leave alone.
        let raw = format!(
            "{}\n{}",
            RAW_CSV_HEADER.join(","),
            (0..50)
                .map(|i| format!("{}{}", i * 20_000_000, ",0".repeat(15)))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mark = |label: &str, from: usize, to: usize, lasted_ms: i64| {
            let mut interval = proposal(label, from, to);
            interval.label_id = label.into();
            interval.resolved_start.source_timestamp_ns = from as i64 * 20_000_000;
            interval.resolved_end.source_timestamp_ns = to as i64 * 20_000_000;
            interval.requested_start_monotonic_ns = 1_000_000_000;
            interval.requested_end_monotonic_ns = 1_000_000_000 + lasted_ms * 1_000_000;
            interval
        };
        let annotations = AnnotationsFile {
            format_version: 1,
            recording_id: "r".into(),
            intervals: vec![
                mark("pinch_in", 5, 13, 300),
                mark("pinch_hold", 14, 30, 340),
                mark("pinch_out", 31, 43, 300),
                mark("tap", 45, 47, 60),
            ],
        };
        let (csv, ..) =
            dataset_csv_from_bundle(&raw, &annotations, IntervalFilter::NotExcluded, None).unwrap();
        let labels: Vec<&str> = csv
            .lines()
            .skip(1)
            .map(|line| line.rsplit(',').next().unwrap())
            .collect();
        let count = |label: &str| labels.iter().filter(|l| **l == label).count();
        // Back to 300 ms (rows 5 to 20), over the start of the hold; the hold and pinch out, long enough, keep their rows.
        assert_eq!(labels[5..=20], ["pinch_in"; 16]);
        assert_eq!(labels[21], "pinch_hold");
        assert_eq!((count("pinch_hold"), count("pinch_out")), (10, 13));
        // A mark that really was short stays short: training is right to ignore it.
        assert_eq!(count("tap"), 3);
    }

    #[test]
    fn a_recording_becomes_a_dataset_labelled_from_its_intervals() {
        let raw = format!(
            "{}\n{}",
            RAW_CSV_HEADER.join(","),
            (0..6)
                .map(|i| format!("{}{}", i * 10, ",0".repeat(15)))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut approved = proposal("a", 1, 2);
        approved.curation_status = CurationStatus::Approved;
        approved.label_id = "pinch".into();
        let unreviewed = proposal("b", 4, 4);
        let mut excluded = proposal("c", 5, 5);
        excluded.curation_status = CurationStatus::Excluded;
        let annotations = AnnotationsFile {
            format_version: 1,
            recording_id: "r".into(),
            intervals: vec![approved, unreviewed, excluded],
        };

        let (csv, labelled, kept) =
            dataset_csv_from_bundle(&raw, &annotations, IntervalFilter::NotExcluded, None).unwrap();
        assert_eq!((labelled, kept), (3, 2));
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], DATASET_CSV_HEADER.join(","));
        assert_eq!(lines.len(), 7);
        assert!(
            lines[1].ends_with(",") && lines[2].ends_with(",pinch") && lines[3].ends_with(",pinch")
        );
        assert!(lines[4].ends_with(",") && lines[5].ends_with(",pinch") && lines[6].ends_with(","));
        assert!(
            lines
                .iter()
                .skip(1)
                .all(|line| line.split(',').count() == DATASET_CSV_HEADER.len())
        );

        let (_, labelled, kept) =
            dataset_csv_from_bundle(&raw, &annotations, IntervalFilter::ApprovedOnly, None)
                .unwrap();
        assert_eq!((labelled, kept), (2, 1));
        let (with_rest, ..) = dataset_csv_from_bundle(
            &raw,
            &annotations,
            IntervalFilter::ApprovedOnly,
            Some("idle"),
        )
        .unwrap();
        let rest: Vec<&str> = with_rest
            .lines()
            .skip(1)
            .map(|l| l.rsplit(',').next().unwrap())
            .collect();
        assert_eq!(rest, ["idle", "pinch", "pinch", "idle", "idle", "idle"]);
        let none = AnnotationsFile {
            intervals: vec![],
            ..annotations
        };
        assert!(
            dataset_csv_from_bundle(&raw, &none, IntervalFilter::ApprovedOnly, Some("idle"))
                .unwrap_err()
                .contains("no approved")
        );
    }

    #[test]
    fn an_interval_past_the_rows_is_refused() {
        let raw = format!("{}\n{}", RAW_CSV_HEADER.join(","), "0,0");
        let annotations = AnnotationsFile {
            format_version: 1,
            recording_id: "r".into(),
            intervals: vec![proposal("a", 0, 5)],
        };
        assert!(
            dataset_csv_from_bundle(&raw, &annotations, IntervalFilter::NotExcluded, None)
                .unwrap_err()
                .contains("outside")
        );
    }

    #[test]
    fn removing_a_label_drops_only_its_intervals() {
        let mut keep = proposal("keep", 20, 30);
        keep.label_id = "fist".into();
        let annotations = AnnotationsFile {
            format_version: 1,
            recording_id: "r".into(),
            intervals: vec![proposal("a", 1, 5), keep, proposal("b", 40, 50)],
        };
        let (updated, removed) = without_label(&annotations, "pinch");
        assert_eq!(removed, 2);
        assert_eq!(updated.intervals.len(), 1);
        assert_eq!(updated.intervals[0].label_id, "fist");
        assert_eq!(without_label(&annotations, "nothing").1, 0);
    }

    #[test]
    fn raw_timestamps_are_read_from_the_first_column() {
        assert_eq!(
            raw_timestamps("timestamp_ns,sequence\n100,1\n250,2\n").unwrap(),
            vec![100, 250]
        );
        assert!(raw_timestamps("timestamp_ns\nabc,1\n").is_err());
    }

    /// One-off tool: adds saved Recorder recordings to Model Lab in the app's own data folder, exactly as Add on Model Lab's
    /// "From the Recorder" card does with its defaults (every interval not excluded, nothing between them labelled), so each
    /// keeps its link to the recording and its camera. `APP_DATA` is the app's data folder (on macOS
    /// `~/Library/Application Support/dev.meanotaku.spatial-gesture-control`) and `RECORDING_IDS` the recordings, separated
    /// by commas. The app reads the files afresh on each action.
    #[test]
    #[ignore = "a tool: needs APP_DATA and RECORDING_IDS"]
    fn add_recorder_recordings_to_the_app() {
        let app_data = PathBuf::from(std::env::var("APP_DATA").expect("APP_DATA"));
        let model_lab = app_data.join(crate::model_lab::MODEL_LAB_DIR_NAME);
        let known = crate::label_registry::label_ids_at(&model_lab.join("labels.json"));
        let lock = std::sync::Mutex::new(());
        for id in std::env::var("RECORDING_IDS")
            .expect("RECORDING_IDS")
            .split(',')
            .map(str::trim)
        {
            validate_recording_id(id).unwrap();
            let outcome = training_csv_of_bundle(
                &app_data.join(RECORDING_BUNDLES_DIR_NAME).join(id),
                id,
                IntervalFilter::NotExcluded,
                None,
            )
            .and_then(|(filename, csv)| {
                crate::model_lab::ingest_dataset_in(
                    &model_lab.join("datasets"),
                    |label| known.contains(label),
                    &lock,
                    filename,
                    csv,
                    Some(id.to_string()),
                )
            });
            match outcome {
                Ok(added) => println!(
                    "added {id} as #{} {} ({} rows, {:?})",
                    added.sequence, added.original_filename, added.row_count, added.labels
                ),
                Err(error) => println!("not added {id}: {error}"),
            }
        }
    }

    #[test]
    fn a_recording_keeps_the_vibrations_sent_during_it() {
        let raw = "timestamp_ns,sequence\n1000,1\n5000,2\n3000,3\n";
        let asked = std::cell::Cell::new((0, 0));
        let csv = haptics_csv(raw, |from, to| {
            asked.set((from, to));
            vec![watch_bridge::HapticRecord {
                desktop_ns: 1,
                watch_ns: Some(2000),
                duration_ms: 20,
                source: "knob".into(),
            }]
        })
        .unwrap();
        assert_eq!(
            asked.get(),
            (1000, 5000),
            "from its first sample to its last"
        );
        assert_eq!(csv, "timestamp_ns,duration_ms,source\n2000,20,knob\n");
        assert_eq!(
            haptics_csv(raw, |_, _| Vec::new()),
            None,
            "no file when nothing vibrated"
        );
        assert_eq!(haptics_csv("timestamp_ns\n", |_, _| unreachable!()), None);
    }

    #[test]
    fn recording_bundles_dir_name_matches_adr() {
        assert_eq!(RECORDING_BUNDLES_DIR_NAME, "recording");
    }

    #[test]
    fn summarize_bundle_counts_labels_and_curation_statuses() {
        let id = Uuid::new_v4().to_string();
        let mut annotations = sample_annotations(&id);
        annotations.intervals.push(AnnotationInterval {
            interval_id: Uuid::new_v4().to_string(),
            label_id: "idle".to_string(),
            requested_start_monotonic_ns: 0,
            requested_end_monotonic_ns: 1,
            resolved_start: ResolvedBoundary {
                raw_row: 0,
                source_timestamp_ns: 0,
            },
            resolved_end: ResolvedBoundary {
                raw_row: 0,
                source_timestamp_ns: 0,
            },
            resolution_rule_version: 1,
            creation_mechanism: CreationMechanism::TimelineEdit,
            curation_status: CurationStatus::Excluded,
            created_at: "2026-09-16T10:00:11Z".to_string(),
            revision: 1,
        });
        let summary = summarize_bundle(&sample_metadata(&id), &annotations);
        assert_eq!(summary.interval_count, 2);
        assert_eq!(
            summary.label_ids,
            vec!["idle".to_string(), "pinch_start".to_string()]
        );
        assert_eq!(summary.unreviewed_count, 1);
        assert_eq!(summary.excluded_count, 1);
        assert_eq!(summary.approved_count, 0);
    }

    fn write_temp_bundle(id: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("recording-bundle-curation-test-{id}"));
        write_bundle_files(
            &dir,
            "timestamp_ns\n1\n",
            &sample_metadata(id),
            &sample_annotations(id),
        )
        .expect("writing a fresh bundle must succeed");
        dir
    }

    #[test]
    fn list_recording_bundles_skips_unparsable_tmp_directories() {
        let id = Uuid::new_v4().to_string();
        let dir = write_temp_bundle(&id);
        let tmp_dir = dir.parent().unwrap().join(format!("{id}.tmp"));
        fs::create_dir_all(&tmp_dir).unwrap();

        let (recording, annotations) = load_bundle_pair(&dir).expect("bundle must parse");
        assert_eq!(recording.recording_id, id);
        assert_eq!(annotations.intervals.len(), 1);
        assert!(load_bundle_pair(&tmp_dir).is_err());

        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&tmp_dir).ok();
    }

    #[test]
    fn interval_curation_update_bumps_revision_and_persists() {
        let id = Uuid::new_v4().to_string();
        let dir = write_temp_bundle(&id);
        let annotations_path = dir.join(ANNOTATIONS_FILE_NAME);

        let mut annotations: AnnotationsFile =
            serde_json::from_str(&fs::read_to_string(&annotations_path).unwrap()).unwrap();
        let interval_id = annotations.intervals[0].interval_id.clone();
        let interval = annotations
            .intervals
            .iter_mut()
            .find(|i| i.interval_id == interval_id)
            .unwrap();
        interval.curation_status = CurationStatus::Approved;
        interval.revision += 1;
        let expected_revision = interval.revision;
        fs::write(
            &annotations_path,
            serde_json::to_string_pretty(&annotations).unwrap(),
        )
        .unwrap();

        let reloaded: AnnotationsFile =
            serde_json::from_str(&fs::read_to_string(&annotations_path).unwrap()).unwrap();
        let reloaded_interval = reloaded
            .intervals
            .iter()
            .find(|i| i.interval_id == interval_id)
            .unwrap();
        assert_eq!(reloaded_interval.curation_status, CurationStatus::Approved);
        assert_eq!(reloaded_interval.revision, expected_revision);

        fs::remove_dir_all(&dir).ok();
    }

    fn raw_csv_with_rows(rows: &[(i64, &str)]) -> String {
        let mut lines = vec![RAW_CSV_HEADER.join(",")];
        for (timestamp_ns, ppg_green) in rows {
            let mut fields = vec![
                timestamp_ns.to_string(),
                "0".to_string(),
                ppg_green.to_string(),
            ];
            fields.extend(std::iter::repeat_n(
                "".to_string(),
                RAW_CSV_HEADER.len() - fields.len(),
            ));
            lines.push(fields.join(","));
        }
        lines.join("\n")
    }

    #[test]
    fn parse_raw_csv_column_preserves_nulls_and_rejects_bad_header() {
        let csv = raw_csv_with_rows(&[(1, "1.5"), (2, ""), (3, "3.5")]);
        let (timestamps, values) =
            parse_raw_csv_column(&csv, "ppg_green").expect("valid csv must parse");
        assert_eq!(timestamps, vec![1, 2, 3]);
        assert_eq!(values, vec![Some(1.5), None, Some(3.5)]);

        assert!(parse_raw_csv_column("not,a,header", "ppg_green").is_err());
        // "sequence" is a real `RAW_CSV_HEADER` column (metadata columns are
        // rejected by the allow-list one layer up, in the command handlers,
        // not by this low-level parser) -- use a column absent from the
        // header entirely to exercise the "unsupported raw column" error.
        assert!(parse_raw_csv_column(&csv, "not_a_real_column").is_err());
    }

    #[test]
    fn parse_raw_csv_column_rejects_malformed_rows() {
        let header = RAW_CSV_HEADER.join(",");
        let short_row = format!("{header}\n1,0,1.5");
        assert!(parse_raw_csv_column(&short_row, "ppg_green").is_err());

        let mut fields = vec!["1".to_string(), "0".to_string(), "not_a_number".to_string()];
        fields.extend(std::iter::repeat_n(
            "".to_string(),
            RAW_CSV_HEADER.len() - fields.len(),
        ));
        let non_numeric_value = format!("{header}\n{}", fields.join(","));
        assert!(parse_raw_csv_column(&non_numeric_value, "ppg_green").is_err());
    }

    #[test]
    fn resolve_raw_window_bounds_rejects_negative_and_unaligned_starts() {
        assert!(resolve_raw_window_bounds(10_000, -1, 64).is_err());
        assert!(resolve_raw_window_bounds(10_000, 1, 64).is_err());
        assert!(resolve_raw_window_bounds(10_000, 63, 64).is_err());
        assert!(resolve_raw_window_bounds(10_000, 64, 64).is_ok());
    }

    fn empty_annotations(id: &str) -> AnnotationsFile {
        AnnotationsFile {
            format_version: 1,
            recording_id: id.to_string(),
            intervals: vec![],
        }
    }

    fn interval(
        raw_row_start: usize,
        raw_row_end: usize,
        start_ns: i64,
        end_ns: i64,
    ) -> AnnotationInterval {
        AnnotationInterval {
            interval_id: Uuid::new_v4().to_string(),
            label_id: "pinch".to_string(),
            requested_start_monotonic_ns: start_ns,
            requested_end_monotonic_ns: end_ns,
            resolved_start: ResolvedBoundary {
                raw_row: raw_row_start,
                source_timestamp_ns: start_ns,
            },
            resolved_end: ResolvedBoundary {
                raw_row: raw_row_end,
                source_timestamp_ns: end_ns,
            },
            resolution_rule_version: 1,
            creation_mechanism: CreationMechanism::TimelineEdit,
            curation_status: CurationStatus::Unreviewed,
            created_at: "2026-09-22T00:00:00Z".to_string(),
            revision: 1,
        }
    }

    // `raw_csv_with_rows` deliberately only ever populates `ppg_green`
    // (every other allow-listed channel is left blank, see
    // `quality_summary_reports_fully_missing_channels` below), so it can
    // never exercise a genuinely warning-free summary. This instead
    // populates every allow-listed channel, for a clean-timestamps case
    // that must report zero warnings of any kind.
    fn raw_csv_with_every_channel_populated(rows: &[i64]) -> String {
        let mut lines = vec![RAW_CSV_HEADER.join(",")];
        for timestamp_ns in rows {
            let mut fields = vec![timestamp_ns.to_string(), "0".to_string()];
            fields.extend(std::iter::repeat_n(
                "1.0".to_string(),
                RAW_CSV_HEADER.len() - fields.len(),
            ));
            lines.push(fields.join(","));
        }
        lines.join("\n")
    }

    #[test]
    fn quality_summary_reports_ok_for_uniform_monotonic_timestamps() {
        // 11 rows at exactly 20ms spacing => 50Hz effective rate.
        let rows: Vec<i64> = (0..11).map(|i| i * 20_000_000).collect();
        let csv = raw_csv_with_every_channel_populated(&rows);
        let id = Uuid::new_v4().to_string();
        let summary = compute_quality_summary(id.clone(), &csv, &empty_annotations(&id)).unwrap();
        assert_eq!(summary.row_count, 11);
        assert_eq!(summary.timestamp_status, TimestampStatus::Ok);
        assert_eq!(summary.non_monotonic_row_count, 0);
        assert!((summary.effective_sample_rate_hz.unwrap() - 50.0).abs() < 1e-6);
        assert!(summary.warnings.is_empty());
    }

    #[test]
    fn quality_summary_flags_non_monotonic_timestamps_as_warning() {
        let csv = raw_csv_with_rows(&[
            (0, "1.0"),
            (20_000_000, "1.0"),
            (10_000_000, "1.0"),
            (40_000_000, "1.0"),
        ]);
        let id = Uuid::new_v4().to_string();
        let summary = compute_quality_summary(id.clone(), &csv, &empty_annotations(&id)).unwrap();
        assert_eq!(summary.timestamp_status, TimestampStatus::Warning);
        assert_eq!(summary.non_monotonic_row_count, 1);
        assert!(summary.effective_sample_rate_hz.is_none());
        assert!(
            summary
                .warnings
                .iter()
                .any(|warning| warning.contains("out of chronological order"))
        );
    }

    #[test]
    fn quality_summary_reports_insufficient_data_for_short_streams() {
        let csv = raw_csv_with_rows(&[(0, "1.0")]);
        let id = Uuid::new_v4().to_string();
        let summary = compute_quality_summary(id.clone(), &csv, &empty_annotations(&id)).unwrap();
        assert_eq!(summary.timestamp_status, TimestampStatus::InsufficientData);
        assert!(summary.effective_sample_rate_hz.is_none());
    }

    #[test]
    fn quality_summary_reports_fully_missing_channels() {
        // `raw_csv_with_rows` only ever populates ppg_green; every other
        // allow-listed channel is entirely empty in this fixture.
        let csv = raw_csv_with_rows(&[(0, "1.0"), (20_000_000, "2.0")]);
        let id = Uuid::new_v4().to_string();
        let summary = compute_quality_summary(id.clone(), &csv, &empty_annotations(&id)).unwrap();
        assert!(!summary.missing_channels.contains(&"ppg_green".to_string()));
        assert!(summary.missing_channels.contains(&"accel_x".to_string()));
        assert_eq!(summary.missing_value_counts["accel_x"], 2);
        assert!(
            summary
                .warnings
                .iter()
                .any(|warning| warning.contains("no recorded values"))
        );
    }

    /// GC-030 repro: a mixed/incomparable-clock-domain bug (fixed upstream in
    /// the desktop ingest layer) could still produce a strictly monotonic,
    /// positive-span raw.csv dominated by one huge outlier gap — e.g. 11 rows
    /// at a normal ~20ms cadence, then one absurd jump. That must never
    /// present as "Timing OK" with a misleadingly tiny effective rate.
    #[test]
    fn quality_summary_flags_a_dominant_outlier_gap_as_warning_even_when_monotonic() {
        let mut rows: Vec<(i64, &str)> = (0..11).map(|i| (i * 20_000_000, "1.0")).collect();
        rows.push((517_508_300_000_000, "1.0")); // ~517,508s later: the GC-030 symptom
        let csv = raw_csv_with_rows(&rows);
        let id = Uuid::new_v4().to_string();
        let summary = compute_quality_summary(id.clone(), &csv, &empty_annotations(&id)).unwrap();

        assert_eq!(
            summary.non_monotonic_row_count, 0,
            "rows are still strictly increasing"
        );
        assert_eq!(summary.timestamp_status, TimestampStatus::Warning);
        assert!(
            summary.effective_sample_rate_hz.is_none(),
            "a misleading near-zero rate must not be reported"
        );
        assert!(
            summary
                .warnings
                .iter()
                .any(|warning| warning.contains("typical row spacing"))
        );
    }

    /// Old bundles saved before GC-030 densely populate every column on every
    /// row (carry-forward). The new per-channel-present derivative/cadence
    /// logic must produce the exact same result for that shape as before —
    /// legacy bundles are never rewritten and their analysis must not regress.
    #[test]
    fn legacy_densely_populated_bundle_derivative_is_unaffected_by_the_per_channel_fix() {
        let timestamps_ns = uniform_timestamps(21, 20_000_000);
        let values: Vec<Option<f64>> = (0..21).map(|i| Some(i as f64 * 0.5)).collect(); // every row populated
        let (derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 21);
        assert!(available, "reason: {reason:?}");
        assert!((rate.unwrap() - 50.0).abs() < 1e-6);
        for value in derivative
            .iter()
            .take(21 - SG_HALF_WIDTH)
            .skip(SG_HALF_WIDTH)
        {
            assert!((value.unwrap() - 25.0).abs() < 1e-9); // d/dt(0.5*i) at 50Hz = 0.5*50
        }
    }

    #[test]
    fn quality_summary_flags_short_labeled_intervals_and_counts_coverage() {
        let rows: Vec<(i64, &str)> = (0..10).map(|i| (i * 20_000_000, "1.0")).collect();
        let csv = raw_csv_with_rows(&rows);
        let id = Uuid::new_v4().to_string();
        let mut annotations = empty_annotations(&id);
        // Rows 0..=1 spanning 20ms: well under the 150ms short-label threshold.
        annotations.intervals.push(interval(0, 1, 0, 20_000_000));
        let summary = compute_quality_summary(id.clone(), &csv, &annotations).unwrap();
        assert_eq!(summary.interval_count, 1);
        assert_eq!(summary.labeled_row_count, 2);
        assert_eq!(summary.unlabeled_row_count, 8);
        assert_eq!(summary.short_label_interval_ids.len(), 1);
    }

    #[test]
    fn resolve_raw_window_bounds_clamps_deterministically_to_final_window() {
        // 10_000 rows: last full-window start is the largest multiple of 64
        // such that start + 4096 <= 10_000, i.e. floor(5904 / 64) * 64 = 5888.
        let (start, end) = resolve_raw_window_bounds(10_000, 5888, 64).unwrap();
        assert_eq!((start, end), (5888, 9984));

        // Requesting far past the end clamps to that same final window.
        let (start, end) = resolve_raw_window_bounds(10_000, 1_000_000, 64).unwrap();
        assert_eq!((start, end), (5888, 9984));

        // Re-requesting the already-clamped final start is idempotent.
        let (start, end) = resolve_raw_window_bounds(10_000, start as i64, 64).unwrap();
        assert_eq!((start, end), (5888, 9984));
    }

    #[test]
    fn resolve_raw_window_bounds_handles_short_recordings() {
        assert_eq!(resolve_raw_window_bounds(0, 0, 64).unwrap(), (0, 0));
        assert_eq!(resolve_raw_window_bounds(100, 0, 64).unwrap(), (0, 100));
        // Any aligned start beyond a short recording clamps back to 0.
        assert_eq!(resolve_raw_window_bounds(100, 64, 64).unwrap(), (0, 100));
    }

    #[test]
    fn resolve_raw_window_bounds_scales_hop_and_window_with_grid_size() {
        // 8x8: hop 8, max 64 values.
        assert!(resolve_raw_window_bounds(1_000, 4, 8).is_err());
        let (start, end) = resolve_raw_window_bounds(1_000, 936, 8).unwrap();
        assert_eq!((start, end), (936, 1_000));

        // 16x16: hop 16, max 256 values.
        let (start, end) = resolve_raw_window_bounds(1_000, 1_000_000, 16).unwrap();
        assert_eq!(end - start, 256);
        assert_eq!(start % 16, 0);
    }

    #[test]
    fn validate_grid_size_allows_only_the_listed_sizes() {
        for size in RAW_GRID_SIZES {
            assert!(validate_grid_size(size).is_ok());
        }
        assert!(validate_grid_size(2).is_err());
        assert!(validate_grid_size(6).is_err());
        assert!(validate_grid_size(50).is_err());
        assert!(validate_grid_size(128).is_err());
        assert!(RAW_GRID_SIZES.contains(&DEFAULT_RAW_GRID_SIZE));
        let max_grid_size = RAW_GRID_SIZES.iter().max().copied().unwrap();
        assert_eq!(
            (max_grid_size * max_grid_size) as usize,
            RAW_WINDOW_MAX_VALUES
        );
    }

    #[test]
    fn validate_raw_csv_full_accepts_valid_csv_and_reports_row_count_and_timestamps() {
        let csv = raw_csv_with_rows(&[(10, "1.5"), (20, ""), (30, "3.5")]);
        let (row_count, first, last) = validate_raw_csv_full(&csv).expect("valid csv must parse");
        assert_eq!((row_count, first, last), (3, 10, 30));
    }

    #[test]
    fn validate_raw_csv_full_rejects_bad_header_wrong_field_count_and_non_numeric_fields() {
        assert!(validate_raw_csv_full("not,a,header").is_err());
        assert!(validate_raw_csv_full(&RAW_CSV_HEADER.join(",")).is_err()); // header only, no rows

        let header = RAW_CSV_HEADER.join(",");
        let short_row = format!("{header}\n1,0,1.5");
        assert!(validate_raw_csv_full(&short_row).is_err());

        let mut fields = vec!["1".to_string(), "not_a_number".to_string()];
        fields.extend(std::iter::repeat_n(
            "".to_string(),
            RAW_CSV_HEADER.len() - fields.len(),
        ));
        let non_numeric = format!("{header}\n{}", fields.join(","));
        assert!(validate_raw_csv_full(&non_numeric).is_err());
    }

    fn legacy_row(timestamp_ns: i64, ppg_green: &str, label: &str) -> String {
        let mut fields = vec![
            timestamp_ns.to_string(),
            "0".to_string(),
            ppg_green.to_string(),
        ];
        fields.extend(std::iter::repeat_n(
            "".to_string(),
            DATASET_CSV_HEADER.len() - 1 - fields.len(),
        ));
        fields.push(label.to_string());
        fields.join(",")
    }

    #[test]
    fn convert_legacy_dataset_csv_strips_metadata_and_label_preserving_row_order() {
        let legacy = format!(
            "# gesture-dataset-export\n# label: pinch\n{}\n{}\n{}\n",
            DATASET_CSV_HEADER.join(","),
            legacy_row(1, "1.5", "pinch"),
            legacy_row(2, "", "idle"),
        );
        let (converted, runs) = convert_legacy_dataset_csv(&legacy)
            .expect("legacy header must be recognized")
            .expect("well-formed legacy csv must convert");
        let (_, values) = parse_raw_csv_column(&converted, "ppg_green")
            .expect("converted csv must be valid raw.csv");
        assert_eq!(values, vec![Some(1.5), None]);
        assert_eq!(converted.lines().count(), 3);
        // "idle" is a distinct, non-blank label from "pinch", so -- like any
        // other label change (see
        // `convert_legacy_dataset_csv_groups_labels_into_maximal_contiguous_runs`)
        // -- it starts its own run rather than extending or erasing the prior one.
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].label, "pinch");
        assert_eq!((runs[0].start_row, runs[0].end_row), (0, 0));
        assert_eq!(runs[1].label, "idle");
        assert_eq!((runs[1].start_row, runs[1].end_row), (1, 1));
    }

    #[test]
    fn convert_legacy_dataset_csv_accepts_empty_label_but_rejects_wrong_column_count() {
        let header = DATASET_CSV_HEADER.join(",");
        // Exactly the shape Timeline Capture's own export produces for unlabeled rows
        // (`telemetryStore.ts::generateDatasetCsv`): raw inspection never uses labels.
        let empty_label = format!("{header}\n{}\n", legacy_row(1, "1.5", ""));
        let (converted, runs) = convert_legacy_dataset_csv(&empty_label)
            .expect("legacy header must be recognized")
            .expect("an empty per-row label must not be rejected");
        assert!(validate_raw_csv_full(&converted).is_ok());
        assert!(
            runs.is_empty(),
            "an all-blank label column must derive no intervals"
        );

        let wrong_columns = format!("{header}\n1,0,1.5\n");
        assert!(convert_legacy_dataset_csv(&wrong_columns).unwrap().is_err());
    }

    #[test]
    fn convert_legacy_dataset_csv_groups_labels_into_maximal_contiguous_runs() {
        let header = DATASET_CSV_HEADER.join(",");
        let legacy = format!(
            "{header}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            legacy_row(1, "1.0", "pinch"), // row 0: pinch run starts
            legacy_row(2, "1.1", "pinch"), // row 1: adjacent identical label, same run
            legacy_row(3, "1.2", ""),      // row 2: blank label ends the pinch run
            legacy_row(4, "1.3", "wave"),  // row 3: different label starts a new run
            legacy_row(5, "1.4", "pinch"), // row 4: same text as first run, but not adjacent
            legacy_row(6, "1.5", "pinch"), // row 5: adjacent identical label, same run
        );
        let (_, runs) = convert_legacy_dataset_csv(&legacy)
            .expect("legacy header must be recognized")
            .expect("well-formed legacy csv must convert");

        assert_eq!(runs.len(), 3);

        assert_eq!(runs[0].label, "pinch");
        assert_eq!((runs[0].start_row, runs[0].end_row), (0, 1));
        assert_eq!(
            (runs[0].start_timestamp_ns, runs[0].end_timestamp_ns),
            (1, 2)
        );

        assert_eq!(runs[1].label, "wave");
        assert_eq!((runs[1].start_row, runs[1].end_row), (3, 3));
        assert_eq!(
            (runs[1].start_timestamp_ns, runs[1].end_timestamp_ns),
            (4, 4)
        );

        assert_eq!(runs[2].label, "pinch");
        assert_eq!((runs[2].start_row, runs[2].end_row), (4, 5));
        assert_eq!(
            (runs[2].start_timestamp_ns, runs[2].end_timestamp_ns),
            (5, 6)
        );
    }

    #[test]
    fn convert_legacy_dataset_csv_trims_label_whitespace_without_other_normalization() {
        let header = DATASET_CSV_HEADER.join(",");
        let legacy = format!(
            "{header}\n{}\n{}\n",
            legacy_row(1, "1.0", "  Pinch  "),
            legacy_row(2, "1.1", "   ")
        );
        let (_, runs) = convert_legacy_dataset_csv(&legacy)
            .expect("legacy header must be recognized")
            .expect("well-formed legacy csv must convert");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, "Pinch"); // boundary-trimmed; case/identity otherwise untouched
    }

    #[test]
    fn convert_legacy_dataset_csv_run_timestamps_survive_into_a_valid_raw_csv() {
        let header = DATASET_CSV_HEADER.join(",");
        let legacy = format!(
            "{header}\n{}\n{}\n{}\n",
            legacy_row(1_000_000_000, "1.0", "pinch"),
            legacy_row(2_000_000_000, "1.1", "pinch"),
            legacy_row(3_000_000_000, "1.2", ""),
        );
        let (converted, runs) = convert_legacy_dataset_csv(&legacy)
            .expect("legacy header must be recognized")
            .expect("well-formed legacy csv must convert");
        assert!(validate_raw_csv_full(&converted).is_ok());
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, "pinch");
        assert_eq!((runs[0].start_row, runs[0].end_row), (0, 1));
        assert_eq!(
            (runs[0].start_timestamp_ns, runs[0].end_timestamp_ns),
            (1_000_000_000, 2_000_000_000)
        );
    }

    #[test]
    fn convert_legacy_dataset_csv_ignores_non_legacy_documents() {
        assert!(convert_legacy_dataset_csv(&RAW_CSV_HEADER.join(",")).is_none());
        assert!(convert_legacy_dataset_csv("not,a,header").is_none());
    }

    #[test]
    fn a_dataset_folder_merges_into_a_valid_recording_with_its_labels_as_annotations() {
        let dir = std::env::temp_dir().join(format!("recording-bundle-folder-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("ppg.csv"),
            "timestamp_ns,sequence,ppg_green,ppg_red,ppg_ir,contact_quality,label\n100,1,10,11,12,0.9,pinch\n300,3,13,14,15,0.9,\n",
        )
        .unwrap();
        fs::write(
            dir.join("imu.csv"),
            "timestamp_ns,sequence,accel_x,accel_y,accel_z,gyro_x,gyro_y,gyro_z,quat_w,quat_x,quat_y,quat_z,label\n200,2,0.1,0.2,0.3,0.4,0.5,0.6,1,0,0,0,pinch\n",
        )
        .unwrap();
        let merged = merge_dataset_folder(&dir).unwrap();
        let (raw, runs) = convert_legacy_dataset_csv(&merged).unwrap().unwrap();
        let (rows, first, last) = validate_raw_csv_full(&raw).unwrap();
        assert_eq!((rows, first, last), (3, 100, 300));
        assert_eq!(runs.len(), 1);
        assert_eq!(
            (
                runs[0].label.as_str(),
                runs[0].start_timestamp_ns,
                runs[0].end_timestamp_ns
            ),
            ("pinch", 100, 200)
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_without_both_files_is_refused_in_words() {
        let dir = std::env::temp_dir().join(format!("recording-bundle-folder-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let error = merge_dataset_folder(&dir).unwrap_err();
        assert!(error.contains("ppg.csv"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn import_recording_from_raw_csv_uses_stable_source_identity() {
        assert_eq!(IMPORTED_SOURCE_ID, "timeline_capture_csv_import");
    }

    fn imported_metadata(id: &str) -> RecordingMetadata {
        let mut metadata = sample_metadata(id);
        metadata.sources = vec![RecordingSource {
            source_id: IMPORTED_SOURCE_ID.to_string(),
            configuration: serde_json::json!({}),
        }];
        metadata.raw_source_row_counts = BTreeMap::from([(IMPORTED_SOURCE_ID.to_string(), 2)]);
        metadata
    }

    #[test]
    fn is_imported_only_matches_the_exact_imported_source_shape() {
        let id = Uuid::new_v4().to_string();
        assert!(is_imported_only(&imported_metadata(&id)));
        assert!(!is_imported_only(&sample_metadata(&id))); // manually-saved: "watch" source

        let mut mixed = imported_metadata(&id);
        mixed.sources.push(RecordingSource {
            source_id: "watch".to_string(),
            configuration: serde_json::json!({}),
        });
        assert!(!is_imported_only(&mixed));
    }

    #[test]
    fn delete_recording_bundle_removes_an_imported_recording() {
        let id = Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(format!("recording-bundle-delete-imported-{id}"));
        write_bundle_files(
            &dir,
            "timestamp_ns\n1\n",
            &imported_metadata(&id),
            &empty_annotations(&id),
        )
        .expect("writing a fresh bundle must succeed");
        assert!(dir.exists());

        let (recording, _annotations) = load_bundle_pair(&dir).expect("bundle must parse");
        assert!(is_imported_only(&recording));

        // Mirrors `delete_recording_bundle`'s own load-then-remove sequence;
        // `Host` (needed to resolve `recording_bundles_dir`) is unavailable in
        // this crate's unit tests, matching every other command in this module.
        fs::remove_dir_all(&dir).expect("delete must succeed for an imported bundle");
        assert!(!dir.exists());
    }

    #[test]
    fn delete_recording_bundle_removes_a_manually_saved_bundle() {
        // sample_metadata: "watch" source, not imported — must now be just as deletable.
        let id = Uuid::new_v4().to_string();
        let dir = write_temp_bundle(&id);
        assert!(dir.exists());

        let (recording, _annotations) = load_bundle_pair(&dir).expect("bundle must parse");
        assert!(
            !is_imported_only(&recording),
            "this bundle is manually-saved, not imported"
        );

        fs::remove_dir_all(&dir).expect("delete must succeed for a manually-saved bundle too");
        assert!(!dir.exists());
    }

    #[test]
    fn delete_recording_bundle_removes_only_the_selected_bundle() {
        let target_id = Uuid::new_v4().to_string();
        let sibling_id = Uuid::new_v4().to_string();
        let target_dir = write_temp_bundle(&target_id);
        let sibling_dir = std::env::temp_dir().join(format!("recording-bundle-{sibling_id}"));
        write_bundle_files(
            &sibling_dir,
            "timestamp_ns\n1\n",
            &sample_metadata(&sibling_id),
            &empty_annotations(&sibling_id),
        )
        .expect("writing the sibling bundle must succeed");
        assert!(target_dir.exists());
        assert!(sibling_dir.exists());

        load_bundle_pair(&target_dir).expect("target bundle must parse before deletion");
        fs::remove_dir_all(&target_dir).expect("deleting the target bundle must succeed");

        assert!(!target_dir.exists());
        assert!(
            sibling_dir.exists(),
            "a sibling bundle must be untouched by deleting another one"
        );
        fs::remove_dir_all(&sibling_dir).ok();
    }

    #[test]
    fn delete_recording_bundle_id_validation_rejects_path_traversal() {
        assert!(validate_recording_id("../../etc/passwd").is_err());
        assert!(validate_recording_id("../secret").is_err());
        assert!(validate_recording_id("a/b").is_err());
        assert!(validate_recording_id("").is_err());
    }

    #[test]
    fn delete_recording_bundle_rejects_an_id_with_no_matching_bundle_on_disk() {
        // `load_bundle_pair` is what `delete_recording_bundle` calls to confirm the id
        // resolves to a real bundle before ever calling `remove_dir_all`.
        let missing_dir =
            std::env::temp_dir().join(format!("recording-bundle-missing-{}", Uuid::new_v4()));
        assert!(load_bundle_pair(&missing_dir).is_err());
    }

    #[test]
    fn get_raw_recording_window_allow_list_matches_header_minus_metadata_columns() {
        for column in RAW_WINDOW_ALLOWED_COLUMNS {
            assert!(RAW_CSV_HEADER.contains(&column));
        }
        assert!(!RAW_WINDOW_ALLOWED_COLUMNS.contains(&"timestamp_ns"));
        assert!(!RAW_WINDOW_ALLOWED_COLUMNS.contains(&"sequence"));
    }

    // --- M1 (compact sample-order viewer): compute_compact_observation_window ---

    fn compact_window(
        timestamps_ns: &[i64],
        values: &[Option<f64>],
        start_sample_index: i64,
        grid_size: usize,
    ) -> Result<CompactObservationWindow, String> {
        compact_window_with_method(
            timestamps_ns,
            values,
            start_sample_index,
            grid_size,
            SpikeExtractionMethod::FirstDerivative,
        )
    }

    fn compact_window_with_method(
        timestamps_ns: &[i64],
        values: &[Option<f64>],
        start_sample_index: i64,
        grid_size: usize,
        method: SpikeExtractionMethod,
    ) -> Result<CompactObservationWindow, String> {
        compute_compact_observation_window(
            "rec-a".to_string(),
            "ppg_green".to_string(),
            grid_size as u32,
            start_sample_index,
            timestamps_ns,
            values,
            method,
        )
    }

    #[test]
    fn compact_window_returns_only_finite_values_consecutively_with_source_provenance() {
        // Interleaved sparse field: only raw rows 3 and 10 carry a value.
        let mut timestamps_ns = vec![0i64; 11];
        let mut values = vec![None; 11];
        for (row, timestamp_ns) in timestamps_ns.iter_mut().enumerate() {
            *timestamp_ns = row as i64 * 1_000_000;
        }
        values[3] = Some(1.5);
        values[10] = Some(9.5);

        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(window.total_observed_sample_count, 2);
        assert_eq!(window.source_raw_row_indices, vec![3, 10]);
        assert_eq!(window.timestamps_ns, vec![3_000_000, 10_000_000]);
        assert_eq!(window.values, vec![1.5, 9.5]);
        assert!(window.values.iter().all(|value| value.is_finite()));
        assert_eq!(window.preceding_timestamp_ns, None);
        assert_eq!(window.recording_min, Some(1.5));
        assert_eq!(window.recording_max, Some(9.5));
    }

    #[test]
    fn compact_window_all_null_channel_is_empty_not_an_error() {
        let timestamps_ns = vec![0, 1_000_000, 2_000_000];
        let values = vec![None, None, None];
        let window =
            compact_window(&timestamps_ns, &values, 0, 4).expect("empty channel is not an error");
        assert_eq!(window.total_observed_sample_count, 0);
        assert!(window.values.is_empty());
        assert!(window.source_raw_row_indices.is_empty());
        assert_eq!(window.recording_min, None);
        assert_eq!(window.recording_max, None);
    }

    #[test]
    fn compact_window_short_recording_returns_fewer_than_a_full_frame() {
        let timestamps_ns = vec![0, 1_000_000];
        let values = vec![Some(1.0), Some(2.0)];
        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(window.total_observed_sample_count, 2);
        assert_eq!(window.values.len(), 2);
        assert_eq!(window.end_sample_index, 2);
    }

    #[test]
    fn compact_window_constant_values_report_equal_min_and_max() {
        let timestamps_ns = vec![0, 1_000_000, 2_000_000];
        let values = vec![Some(4.0), Some(4.0), Some(4.0)];
        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(window.recording_min, Some(4.0));
        assert_eq!(window.recording_max, Some(4.0));
    }

    #[test]
    fn compact_window_rejects_unaligned_or_negative_start() {
        let timestamps_ns = vec![0; 20];
        let values: Vec<Option<f64>> = (0..20).map(|i| Some(i as f64)).collect();
        assert!(compact_window(&timestamps_ns, &values, -1, 4).is_err());
        assert!(compact_window(&timestamps_ns, &values, 1, 4).is_err());
    }

    #[test]
    fn compact_window_clamps_oversized_start_to_final_reachable_frame() {
        let timestamps_ns: Vec<i64> = (0..20).map(|i| i * 1_000_000).collect();
        let values: Vec<Option<f64>> = (0..20).map(|i| Some(i as f64)).collect();
        // 20 observed samples, grid_size 4 -> max_values 16; last valid start is 4.
        let window = compact_window(&timestamps_ns, &values, 1_000, 4)
            .expect("oversized start is clamped, not rejected");
        assert_eq!(window.start_sample_index, 4);
        assert_eq!(window.end_sample_index, 20);
    }

    #[test]
    fn compact_window_second_frame_reports_preceding_timestamp_for_gap_calculation() {
        // 20 observed samples, grid_size 4 (max_values 16) -> a real second
        // frame exists at start 4, distinct from the single-frame case above.
        let timestamps_ns: Vec<i64> = (0..20).map(|i| i * 1_000_000).collect();
        let values: Vec<Option<f64>> = (0..20).map(|i| Some(i as f64)).collect();
        let window = compact_window(&timestamps_ns, &values, 4, 4).expect("valid second frame");
        assert_eq!(window.start_sample_index, 4);
        assert_eq!(window.preceding_timestamp_ns, Some(3_000_000));
    }

    #[test]
    fn compact_window_never_fabricates_a_value_for_a_malformed_or_absent_source_field() {
        // The observed-values slice never contains a null: every entry
        // returned traces back to a genuinely present, finite source field.
        let timestamps_ns = vec![0, 1_000_000, 2_000_000, 3_000_000];
        let values = vec![Some(1.0), None, Some(f64::NAN), Some(2.0)];
        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(window.source_raw_row_indices, vec![0, 3]);
        assert_eq!(window.values, vec![1.0, 2.0]);
    }

    #[test]
    fn compact_window_recording_max_abs_transform_is_stable_across_frames() {
        // Observed sample sequence: 1, 5, 2, 20 -> adjacent diffs |4|, |3|, |18| -> max 18.
        let timestamps_ns: Vec<i64> = (0..4).map(|i| i * 1_000_000).collect();
        let values = vec![Some(1.0), Some(5.0), Some(2.0), Some(20.0)];
        let first_frame = compact_window(&timestamps_ns, &values, 0, 2).expect("valid first frame");
        let second_frame =
            compact_window(&timestamps_ns, &values, 2, 2).expect("valid second frame");
        assert_eq!(first_frame.recording_max_abs_transform, Some(18.0));
        assert_eq!(
            first_frame.recording_max_abs_transform,
            second_frame.recording_max_abs_transform,
        );
    }

    #[test]
    fn compact_window_recording_max_abs_transform_none_for_zero_or_one_sample() {
        let empty = compact_window(&[], &[], 0, 4).expect("empty channel is not an error");
        assert_eq!(empty.recording_max_abs_transform, None);
        assert!(!empty.transform_available);

        let single = compact_window(&[0], &[Some(1.0)], 0, 4)
            .expect("single-sample channel is not an error");
        assert_eq!(single.recording_max_abs_transform, None);
        assert!(!single.transform_available);
    }

    #[test]
    fn compact_window_recording_max_abs_transform_ignores_non_finite_diffs() {
        // f64::MAX - (-f64::MAX) overflows to +inf, which must not become "the"
        // scale; the second (finite) diff's magnitude must win instead.
        let timestamps_ns = vec![0, 1_000_000, 2_000_000];
        let values = vec![Some(-f64::MAX), Some(f64::MAX), Some(1.0)];
        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(window.recording_max_abs_transform, Some(f64::MAX));
    }

    #[test]
    fn compact_window_first_derivative_transform_values_are_per_sample_adjacent_diffs() {
        let timestamps_ns: Vec<i64> = (0..4).map(|i| i * 1_000_000).collect();
        let values = vec![Some(1.0), Some(5.0), Some(2.0), Some(20.0)];
        let window = compact_window(&timestamps_ns, &values, 0, 4).expect("valid window");
        assert_eq!(
            window.transform_values,
            vec![None, Some(4.0), Some(-3.0), Some(18.0)]
        );
        assert!(window.transform_available);
    }

    #[test]
    fn compact_window_method_selection_changes_the_third_imager_transform() {
        // Same underlying data, different `SpikeExtractionMethod` selections must
        // produce different `transform_values` — this is the GC-036 selector's
        // whole point for the observed-samples viewer, not just the raw-row one.
        let timestamps_ns: Vec<i64> = (0..12).map(|i| i * 1_000_000).collect();
        let values: Vec<Option<f64>> =
            vec![1.0, 5.0, 2.0, 20.0, 3.0, 4.0, 1.0, 9.0, 2.0, 6.0, 3.0, 8.0]
                .into_iter()
                .map(Some)
                .collect();

        let first_derivative = compact_window_with_method(
            &timestamps_ns,
            &values,
            0,
            4,
            SpikeExtractionMethod::FirstDerivative,
        )
        .expect("valid window");
        let rolling_median = compact_window_with_method(
            &timestamps_ns,
            &values,
            0,
            4,
            SpikeExtractionMethod::RollingMedianResidual,
        )
        .expect("valid window");
        let haar = compact_window_with_method(
            &timestamps_ns,
            &values,
            0,
            4,
            SpikeExtractionMethod::HaarWaveletDetail,
        )
        .expect("valid window");

        assert_ne!(
            first_derivative.transform_values,
            rolling_median.transform_values
        );
        assert_ne!(first_derivative.transform_values, haar.transform_values);
        assert_ne!(rolling_median.transform_values, haar.transform_values);
        assert_ne!(
            first_derivative.recording_max_abs_transform,
            rolling_median.recording_max_abs_transform
        );
    }

    #[test]
    fn compact_window_scrolling_never_shows_a_fixed_window_local_edge_marker() {
        // 20 observed samples, grid_size 4 (max_values 16): a real second frame
        // exists at start 4. Pixel 0 of that *later* window must resolve to a
        // real adjacent difference against the last sample of the previous
        // window, not a fixed "no predecessor loaded" `None` — only the true
        // first present sample of the whole recording (frame 0, pixel 0) has no
        // predecessor at all.
        let timestamps_ns: Vec<i64> = (0..20).map(|i| i * 1_000_000).collect();
        let values: Vec<Option<f64>> = (0..20).map(|i| Some(i as f64)).collect();

        let first_frame = compact_window(&timestamps_ns, &values, 0, 4).expect("valid first frame");
        assert_eq!(first_frame.transform_values[0], None);

        let second_frame =
            compact_window(&timestamps_ns, &values, 4, 4).expect("valid second frame");
        assert_eq!(second_frame.transform_values[0], Some(1.0));
    }

    // --- M2: Savitzky–Golay derivative helper ---

    fn uniform_timestamps(row_count: usize, dt_ns: i64) -> Vec<i64> {
        (0..row_count as i64).map(|i| i * dt_ns).collect()
    }

    #[test]
    fn sg_coefficients_are_antisymmetric_and_sum_to_zero() {
        let coefficients = sg_first_derivative_coefficients(SG_HALF_WIDTH);
        assert_eq!(coefficients.len(), SG_WINDOW_SIZE);
        assert!((coefficients.iter().sum::<f64>()).abs() < 1e-12);
        for offset in 0..=SG_HALF_WIDTH {
            assert!(
                (coefficients[SG_HALF_WIDTH + offset] + coefficients[SG_HALF_WIDTH - offset]).abs()
                    < 1e-12
            );
        }
        // c_i = i / sum(j^2), sum(j^2) for j in -5..=5 (excluding 0) = 110.
        assert!((coefficients[SG_HALF_WIDTH + 1] - (1.0 / 110.0)).abs() < 1e-12);
    }

    /// GC-036: `convolve_symmetric_sg` is the pure convolution extracted out
    /// of both `compute_sg_derivative_window` (time mode) and
    /// `compute_sample_order_derivative_window` (sample-order fallback) so
    /// the two no longer duplicate the same windowed-accumulation loop. This
    /// pins its output against the known linear-signal closed form directly
    /// (slope * dt_seconds per sample, `dt_seconds = 1` here), independent of
    /// either caller, and checks the exact edge rows a `SG_HALF_WIDTH = 5`
    /// window can and cannot cover — the same behavior the pre-extraction
    /// inlined loops produced.
    #[test]
    fn convolve_symmetric_sg_matches_known_linear_slope_and_respects_window_edges() {
        let present: Vec<(usize, f64)> = (0..16).map(|row| (row, 2.0 * row as f64 + 7.0)).collect();
        let coefficients = sg_first_derivative_coefficients(SG_HALF_WIDTH);
        let result = convolve_symmetric_sg(&present, &coefficients, SG_HALF_WIDTH);

        // Only rows with a full SG_HALF_WIDTH of genuine neighbors on both
        // sides (here, 5..=10 out of 16 present samples) get a value.
        assert_eq!(result.len(), present.len() - 2 * SG_HALF_WIDTH);
        for row in SG_HALF_WIDTH..(present.len() - SG_HALF_WIDTH) {
            assert!(
                (result[&row] - 2.0).abs() < 1e-9,
                "row {row}: expected slope 2.0, got {:?}",
                result.get(&row)
            );
        }
        for row in [0usize, 1, 2, 3, 4, 11, 12, 13, 14, 15] {
            assert!(
                !result.contains_key(&row),
                "row {row} should have no full window"
            );
        }
    }

    #[test]
    fn constant_signal_has_zero_derivative_everywhere_available() {
        let timestamps_ns = uniform_timestamps(20, 20_000_000); // 50Hz
        let values: Vec<Option<f64>> = vec![Some(3.0); 20];
        let (derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 20);
        assert!(available);
        assert!(reason.is_none());
        assert!((rate.unwrap() - 50.0).abs() < 1e-6);
        for (row, value) in derivative.iter().enumerate() {
            if (SG_HALF_WIDTH..20 - SG_HALF_WIDTH).contains(&row) {
                assert!(
                    (value.unwrap()).abs() < 1e-9,
                    "row {row} expected ~0, got {value:?}"
                );
            } else {
                assert!(
                    value.is_none(),
                    "boundary row {row} must have no derivative"
                );
            }
        }
    }

    #[test]
    fn linear_signal_derivative_matches_known_slope_and_aligns_by_row() {
        // y = 2.0 * t_seconds, uniform 50Hz (dt = 20ms) => dy/dt = 2.0 everywhere interior.
        let dt_ns = 20_000_000i64;
        let timestamps_ns = uniform_timestamps(21, dt_ns);
        let values: Vec<Option<f64>> = timestamps_ns
            .iter()
            .map(|&t| Some(2.0 * (t as f64 / 1_000_000_000.0)))
            .collect();
        let (derivative, available, _reason, _rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 21);
        assert!(available);
        for (row, value) in derivative
            .iter()
            .enumerate()
            .take(21 - SG_HALF_WIDTH)
            .skip(SG_HALF_WIDTH)
        {
            let value = value.expect("interior row must have a derivative");
            assert!(
                (value - 2.0).abs() < 1e-9,
                "row {row}: expected slope 2.0, got {value}"
            );
        }
        // Requesting a sub-window [8,13) still aligns 1:1 with rows 8..13 of the full series.
        let (sub_derivative, _, _, _, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 8, 13);
        assert_eq!(sub_derivative.len(), 5);
        for value in &sub_derivative {
            assert!((value.unwrap() - 2.0).abs() < 1e-9);
        }
    }

    /// GC-030: `raw.csv` is a fused, multi-channel-per-row schema — a row
    /// where this column is `None` belongs to a *different* channel's
    /// trigger, never a carried-forward value. That row must never affect
    /// this channel's own cadence or derivative, no matter how the other
    /// channel's rows are timed, and it must itself always have no
    /// derivative.
    #[test]
    fn other_channel_rows_never_affect_this_channels_cadence_or_derivative() {
        // Even rows: this channel's own genuine samples on a uniform 50Hz
        // grid. Odd rows: a different channel's rows, `None` for this
        // column, each with an arbitrary offset timestamp of its own.
        let mut timestamps_ns = Vec::new();
        let mut values = Vec::new();
        for i in 0..21i64 {
            timestamps_ns.push(i * 20_000_000);
            values.push(Some(i as f64));
            timestamps_ns.push(i * 20_000_000 + 7_000_000);
            values.push(None);
        }
        let row_count = timestamps_ns.len();

        let (derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, row_count);
        assert!(available, "reason: {reason:?}");
        assert!((rate.unwrap() - 50.0).abs() < 1e-6);

        for (row, value) in values.iter().enumerate() {
            if value.is_none() {
                assert!(
                    derivative[row].is_none(),
                    "other-channel row {row} must have no derivative"
                );
            }
        }
        // Interior rows of this channel's own present-sample sequence still
        // get a real derivative, purely from this channel's own neighbors.
        for i in SG_HALF_WIDTH..(21 - SG_HALF_WIDTH) {
            let row = 2 * i;
            assert!(
                derivative[row].is_some(),
                "row {row} should have a derivative"
            );
        }
    }

    #[test]
    fn nonfinite_value_is_excluded_from_cadence_like_an_absent_row() {
        // 21 genuine, uniformly-spaced own-channel samples, plus one extra
        // row (another channel's) whose value for this column is NaN rather
        // than a clean empty field — it must be excluded exactly like an
        // absent row, never propagated as a real sample or allowed to break
        // this channel's own regular cadence.
        let mut timestamps_ns = uniform_timestamps(21, 20_000_000);
        let mut values: Vec<Option<f64>> = (0..21).map(|i| Some(i as f64)).collect();
        timestamps_ns.insert(1, 10_000_000);
        values.insert(1, Some(f64::NAN));
        let row_count = timestamps_ns.len();

        let (derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, row_count);
        assert!(available, "reason: {reason:?}");
        assert!((rate.unwrap() - 50.0).abs() < 1e-6);
        assert!(
            derivative[1].is_none(),
            "nonfinite row must have no derivative"
        );
    }

    #[test]
    fn short_input_is_unavailable_with_reason() {
        let timestamps_ns = uniform_timestamps(5, 20_000_000); // fewer than SG_WINDOW_SIZE
        let values: Vec<Option<f64>> = vec![Some(1.0); 5];
        let (derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 5);
        assert!(!available);
        assert!(derivative.iter().all(Option::is_none));
        assert!(rate.is_none());
        assert!(reason.unwrap().contains("fewer than"));
    }

    #[test]
    fn non_monotonic_timestamps_are_unavailable() {
        let mut timestamps_ns = uniform_timestamps(15, 20_000_000);
        timestamps_ns[7] = timestamps_ns[6]; // duplicate/non-increasing
        let values: Vec<Option<f64>> = vec![Some(1.0); 15];
        let (derivative, available, reason, _rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 15);
        assert!(!available);
        assert!(derivative.iter().all(Option::is_none));
        assert!(reason.unwrap().contains("strictly increasing"));
    }

    #[test]
    fn irregular_mixed_cadence_is_unavailable() {
        // Mostly 20ms deltas but one wildly different delta far outside tolerance.
        let mut timestamps_ns = uniform_timestamps(15, 20_000_000);
        for t in timestamps_ns.iter_mut().skip(8) {
            *t += 500_000_000; // a huge jump partway through
        }
        let values: Vec<Option<f64>> = vec![Some(1.0); 15];
        let (derivative, available, reason, _rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 15);
        assert!(!available);
        assert!(derivative.iter().all(Option::is_none));
        assert!(reason.unwrap().contains("irregular"));
    }

    #[test]
    fn ordinary_uniform_50hz_stream_is_accepted() {
        let timestamps_ns = uniform_timestamps(50, 20_000_000);
        let values: Vec<Option<f64>> = (0..50).map(|i| Some(i as f64 * 0.1)).collect();
        let (_derivative, available, reason, rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 50);
        assert!(available);
        assert!(reason.is_none());
        assert!((rate.unwrap() - 50.0).abs() < 1e-6);
    }

    #[test]
    fn recording_bounds_edge_rows_get_context_from_outside_the_requested_subwindow() {
        // 30-row recording; request the trailing sub-window [20,30). Row 20 is
        // not a boundary of the *recording* (rows 15..25 all exist), so it must
        // still get a real derivative even though it's the first row requested.
        let timestamps_ns = uniform_timestamps(30, 20_000_000);
        let values: Vec<Option<f64>> = timestamps_ns
            .iter()
            .map(|&t| Some(3.0 * (t as f64 / 1_000_000_000.0)))
            .collect();
        let (derivative, available, _reason, _rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 20, 30);
        assert!(available);
        assert_eq!(derivative.len(), 10);
        // row 20 (index 0 of this sub-slice) has full context from rows 15..25.
        assert!((derivative[0].unwrap() - 3.0).abs() < 1e-9);
        // row 29 (index 9, the last row of the whole recording) is a true boundary.
        assert!(derivative[9].is_none());
    }

    #[test]
    fn deterministic_repeat_calls_produce_identical_output() {
        let timestamps_ns = uniform_timestamps(25, 20_000_000);
        let values: Vec<Option<f64>> = (0..25).map(|i| Some((i as f64).sin())).collect();
        let first = compute_sg_derivative_window(&timestamps_ns, &values, 0, 25);
        let second = compute_sg_derivative_window(&timestamps_ns, &values, 0, 25);
        assert_eq!(first.0, second.0);
        assert_eq!(first.1, second.1);
        assert_eq!(first.3, second.3);
    }

    // --- GC-032: "preview by sample order" legacy fallback ---

    #[test]
    fn is_cadence_only_unavailable_reason_distinguishes_row_count_from_timing() {
        assert!(!is_cadence_only_unavailable_reason(
            "fewer than 11 rows; a 11-sample Savitzky–Golay window needs at least that many rows of context"
        ));
        assert!(is_cadence_only_unavailable_reason(
            "timestamps are not strictly increasing; a time-based derivative requires strictly increasing timestamps"
        ));
        assert!(is_cadence_only_unavailable_reason(
            "timestamp spacing deviates by more than 25% from the median cadence; the stream is too irregular for a fixed-window time derivative"
        ));
    }

    #[test]
    fn sample_order_derivative_matches_time_derivative_units_scaled_by_dt_for_uniform_cadence() {
        // Uniform 50Hz, slope 2.0/s => per-sample slope is 2.0 * 0.02s = 0.04/sample.
        let dt_ns = 20_000_000i64;
        let timestamps_ns = uniform_timestamps(21, dt_ns);
        let values: Vec<Option<f64>> = timestamps_ns
            .iter()
            .map(|&t| Some(2.0 * (t as f64 / 1_000_000_000.0)))
            .collect();
        let (sample_order, available, reason, _) =
            compute_sample_order_derivative_window(&values, 0, 21);
        assert!(available, "reason: {reason:?}");
        for (row, value) in sample_order
            .iter()
            .enumerate()
            .take(21 - SG_HALF_WIDTH)
            .skip(SG_HALF_WIDTH)
        {
            let value = value.expect("interior row must have a derivative");
            assert!(
                (value - 0.04).abs() < 1e-9,
                "row {row}: expected 0.04/sample, got {value}"
            );
        }
    }

    #[test]
    fn sample_order_derivative_ignores_wildly_irregular_timestamps() {
        // Same irregular timestamps that make the time-based derivative
        // unavailable; the sample-order fallback ignores timestamps entirely
        // and still produces a result purely from row order.
        let mut timestamps_ns = uniform_timestamps(15, 20_000_000);
        for t in timestamps_ns.iter_mut().skip(8) {
            *t += 500_000_000;
        }
        let values: Vec<Option<f64>> = (0..15).map(|i| Some(i as f64)).collect();

        let (_time_derivative, time_available, time_reason, _rate, _) =
            compute_sg_derivative_window(&timestamps_ns, &values, 0, 15);
        assert!(!time_available);
        assert!(is_cadence_only_unavailable_reason(&time_reason.unwrap()));

        let (sample_order, available, reason, _) =
            compute_sample_order_derivative_window(&values, 0, 15);
        assert!(available, "reason: {reason:?}");
        for (row, value) in sample_order
            .iter()
            .enumerate()
            .take(15 - SG_HALF_WIDTH)
            .skip(SG_HALF_WIDTH)
        {
            assert!(
                (value.unwrap() - 1.0).abs() < 1e-9,
                "row {row}: unit-slope-per-sample expected, got {value:?}"
            );
        }
    }

    #[test]
    fn sample_order_derivative_skips_gaps_and_nonfinite_values_like_time_mode() {
        let mut values: Vec<Option<f64>> = (0..21).map(|i| Some(i as f64)).collect();
        values[10] = None; // a gap (another channel's row)
        values.insert(1, Some(f64::NAN)); // an explicit non-finite reading, shifting the gap above to index 11
        let row_count = values.len();

        let (derivative, available, reason, _) =
            compute_sample_order_derivative_window(&values, 0, row_count);
        assert!(available, "reason: {reason:?}");
        assert!(derivative[11].is_none(), "gap row must have no derivative");
        assert!(
            derivative[1].is_none(),
            "nonfinite row must have no derivative"
        );
    }

    #[test]
    fn sample_order_derivative_too_few_finite_samples_is_unavailable_with_reason() {
        let values: Vec<Option<f64>> = vec![Some(1.0); 5]; // fewer than SG_WINDOW_SIZE
        let (derivative, available, reason, _) =
            compute_sample_order_derivative_window(&values, 0, 5);
        assert!(!available);
        assert!(derivative.iter().all(Option::is_none));
        let reason = reason.unwrap();
        assert!(reason.contains("fewer than"));
        assert!(!is_cadence_only_unavailable_reason(&reason));
    }

    #[test]
    fn get_raw_recording_derivative_window_request_validation_is_shared_across_modes() {
        // The `preview_by_sample_order` opt-in must not bypass the existing
        // recording-id/column/grid-size request validation that runs before
        // either derivative path is ever reached.
        assert!(validate_recording_id("../escape").is_err());
        assert!(!RAW_WINDOW_ALLOWED_COLUMNS.contains(&"timestamp_ns"));
        assert!(validate_grid_size(0).is_err());
    }

    // --- GC-spike-transforms: six selectable spike-extraction methods ---

    /// 40 present samples: a slow linear drift (`0.1 * i`) with one isolated
    /// spike injected at `spike_index` -- every spike method below must make
    /// that point stand out far more than the drift baseline does anywhere
    /// else in the recording.
    fn drift_with_spike_values(spike_index: usize, spike_height: f64) -> Vec<Option<f64>> {
        (0..40)
            .map(|i| {
                let drift = 0.1 * i as f64;
                Some(if i == spike_index {
                    drift + spike_height
                } else {
                    drift
                })
            })
            .collect()
    }

    #[test]
    fn rolling_median_residual_highlights_an_isolated_spike_over_drift() {
        let values = drift_with_spike_values(20, 10.0);
        let (residual, available, reason, max_abs) = compute_present_order_spike_window(
            &values,
            0,
            40,
            9,
            "test",
            rolling_median_residual_by_row,
        );
        assert!(available, "reason: {reason:?}");
        let spike = residual[20].expect("spike row must have a residual");
        let baseline = residual[10].expect("drift-only row must have a residual");
        assert!(spike.abs() > 5.0, "spike residual too small: {spike}");
        assert!(
            baseline.abs() < 1.0,
            "drift-only residual should stay small: {baseline}"
        );
        assert!((max_abs.unwrap() - spike.abs()).abs() < 1e-9);
    }

    #[test]
    fn morphological_top_hat_highlights_an_isolated_spike_over_drift() {
        let values = drift_with_spike_values(20, 10.0);
        let (top_hat, available, reason, max_abs) = compute_present_order_spike_window(
            &values,
            0,
            40,
            9,
            "test",
            morphological_top_hat_by_row,
        );
        assert!(available, "reason: {reason:?}");
        let spike = top_hat[20].expect("spike row must have a top-hat value");
        let baseline = top_hat[10].expect("drift-only row must have a top-hat value");
        assert!(spike.abs() > 5.0, "spike top-hat too small: {spike}");
        assert!(
            baseline.abs() < 1e-9,
            "drift-only top-hat should be ~0: {baseline}"
        );
        assert!((max_abs.unwrap() - spike.abs()).abs() < 1e-9);
    }

    #[test]
    fn butterworth_high_pass_highlights_an_isolated_spike_over_drift() {
        let values = drift_with_spike_values(20, 10.0);
        let (filtered, available, reason, _max_abs) = compute_present_order_spike_window(
            &values,
            0,
            40,
            20,
            "test",
            butterworth_high_pass_by_row,
        );
        assert!(available, "reason: {reason:?}");
        let spike = filtered[20].expect("spike row must have a filtered value");
        let baseline = filtered[35].expect("late drift-only row must have a filtered value");
        assert!(
            spike.abs() > baseline.abs() * 3.0,
            "spike ({spike}) should dominate drift ({baseline})"
        );
    }

    #[test]
    fn savitzky_golay_residual_highlights_an_isolated_spike_over_drift() {
        let values = drift_with_spike_values(20, 10.0);
        let (residual, available, reason, max_abs) = compute_present_order_spike_window(
            &values,
            0,
            40,
            11,
            "test",
            savitzky_golay_residual_by_row,
        );
        assert!(available, "reason: {reason:?}");
        let spike = residual[20].expect("spike row must have a residual");
        let baseline = residual[10].expect("drift-only row must have a residual");
        assert!(spike.abs() > 5.0, "spike residual too small: {spike}");
        assert!(
            baseline.abs() < 1e-6,
            "drift-only residual should be ~0: {baseline}"
        );
        assert!((max_abs.unwrap() - spike.abs()).abs() < 1e-9);
        // True recording edges (present index 0 and 39) still get a value --
        // half-width 0 smooths to the point itself, so the residual is
        // exactly 0 there, never a fabricated boundary value.
        assert!((residual[0].unwrap()).abs() < 1e-9);
        assert!((residual[39].unwrap()).abs() < 1e-9);
    }

    #[test]
    fn haar_wavelet_detail_highlights_an_isolated_spike_over_drift() {
        let values = drift_with_spike_values(20, 10.0);
        let (detail, available, reason, max_abs) = compute_present_order_spike_window(
            &values,
            0,
            40,
            8,
            "test",
            haar_wavelet_detail_by_row,
        );
        assert!(available, "reason: {reason:?}");
        let spike = detail[20].expect("spike row must have a detail coefficient");
        let baseline = detail[10].expect("drift-only row must have a detail coefficient");
        assert!(
            spike.abs() > baseline.abs() * 3.0,
            "spike ({spike}) should dominate drift ({baseline})"
        );
        // `max_abs` is the recording-wide max over every computed detail
        // coefficient -- not necessarily the value exactly at the labeled
        // spike row: this asymmetric (before-excludes/after-includes-self)
        // window combined with a monotonic drift makes the row just *before*
        // an isolated spike swing slightly further than the spike row itself.
        let true_peak = detail
            .iter()
            .flatten()
            .fold(0.0_f64, |max, value| max.max(value.abs()));
        assert!((max_abs.unwrap() - true_peak).abs() < 1e-9);
        // Only the true last present sample of the whole recording (nothing
        // after it to compare against) lacks a detail coefficient; the first
        // present sample's "before" window shrinks to just itself instead.
        assert!(detail[0].is_some());
        assert!(detail[39].is_none());
    }

    #[test]
    fn present_order_spike_methods_are_unavailable_with_fewer_than_two_present_samples() {
        let values: Vec<Option<f64>> = vec![Some(1.0)];
        for transform in [
            rolling_median_residual_by_row
                as fn(&[(usize, f64)], usize) -> std::collections::HashMap<usize, f64>,
            morphological_top_hat_by_row,
            butterworth_high_pass_by_row,
            savitzky_golay_residual_by_row,
            haar_wavelet_detail_by_row,
        ] {
            let (values_out, available, reason, max_abs) =
                compute_present_order_spike_window(&values, 0, 1, 9, "test", transform);
            assert!(!available);
            assert!(values_out.iter().all(Option::is_none));
            assert!(max_abs.is_none());
            assert!(reason.unwrap().contains("fewer than 2"));
        }
    }

    /// The whole-recording-then-slice contract: computing the transform over
    /// the entire recording and slicing to a sub-window must produce exactly
    /// the same values (and the same whole-recording max-abs scale) as
    /// requesting that sub-window directly -- so scrolling never re-derives a
    /// different answer for rows it has already shown, and never resets the
    /// normalization scale either.
    #[test]
    fn window_slice_matches_the_corresponding_slice_of_the_whole_recording_transform() {
        type SpikeTransformFn = fn(&[(usize, f64)], usize) -> std::collections::HashMap<usize, f64>;

        let values = drift_with_spike_values(20, 10.0);
        let methods: [(&str, SpikeTransformFn, usize); 5] = [
            ("rolling_median_residual", rolling_median_residual_by_row, 9),
            ("morphological_top_hat", morphological_top_hat_by_row, 9),
            ("butterworth_high_pass", butterworth_high_pass_by_row, 20),
            (
                "savitzky_golay_residual",
                savitzky_golay_residual_by_row,
                11,
            ),
            ("haar_wavelet_detail", haar_wavelet_detail_by_row, 8),
        ];
        for (name, transform, window) in methods {
            let (whole, whole_available, _, whole_max_abs) =
                compute_present_order_spike_window(&values, 0, 40, window, "test", transform);
            let (sub, sub_available, _, sub_max_abs) =
                compute_present_order_spike_window(&values, 15, 25, window, "test", transform);
            assert!(whole_available && sub_available, "method {name}");
            for row in 15..25 {
                assert_eq!(
                    whole[row],
                    sub[row - 15],
                    "method {name}, row {row}: window slice must match the whole-recording transform"
                );
            }
            // The whole-recording max-abs scale is identical regardless of
            // which sub-window was requested -- it is always computed over
            // the entire recording before slicing.
            assert_eq!(whole_max_abs, sub_max_abs, "method {name}");
        }
    }

    #[test]
    fn spike_extraction_method_defaults_to_first_derivative_and_units_are_method_specific() {
        assert_eq!(
            SpikeExtractionMethod::default(),
            SpikeExtractionMethod::FirstDerivative
        );
        assert_eq!(SpikeExtractionMethod::FirstDerivative.units(), "per_second");
        for method in [
            SpikeExtractionMethod::RollingMedianResidual,
            SpikeExtractionMethod::MorphologicalTopHat,
            SpikeExtractionMethod::ButterworthHighPass,
            SpikeExtractionMethod::SavitzkyGolayResidual,
            SpikeExtractionMethod::HaarWaveletDetail,
        ] {
            assert_eq!(method.units(), "value_units");
        }
    }

    fn landmark_row(fields: usize) -> String {
        vec!["0"; fields + 1].join(",")
    }

    #[test]
    fn the_landmark_header_is_pinned_so_the_webview_and_this_side_cannot_drift() {
        let header = hand_landmarks_header();
        assert_eq!(header.matches(',').count() + 1, 6 + 2 * 21 * 3);
        assert!(header.starts_with(
            "frame_index,capture_ms,hand_index,hand_count,model_handedness,score,ix0,iy0,iz0,ix1,"
        ));
        assert!(header.ends_with(",wx20,wy20,wz20"));
        assert_eq!(&header[header.find("wx0").unwrap()..][..11], "wx0,wy0,wz0");
    }

    #[test]
    fn exported_landmarks_get_each_frame_on_the_watch_clock_from_the_fastest_clock_pair() {
        let header = hand_landmarks_header();
        let frame =
            |capture: &str| format!("7,{capture}{}", ",".repeat(header.matches(',').count() - 1));
        let landmarks = format!("{header}\n{}\n{}", frame("1000.000"), frame("1033.500"));
        // Arrival minus watch time: 1010 - 5000 = -3990 ms and 2030 - 6000 = -3970 ms. The first travelled faster.
        let sync = format!("{CLOCK_SYNC_HEADER}\n5000000000,1010.000\n6000000000,2030.000\n");
        let out = landmarks_on_watch_clock(HAND_LANDMARKS_FILE_NAME, &landmarks, &sync).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], format!("{WATCH_TIME_COLUMN},{header}"));
        assert!(lines[1].starts_with("4990000000,7,1000.000,"));
        assert!(lines[2].starts_with("5023500000,7,1033.500,"));
        assert_eq!(lines.len(), 3);
        // Without a clock pair the time is left empty rather than guessed; the rest of the row is kept as it was.
        let none = landmarks_on_watch_clock(
            HAND_LANDMARKS_SECOND_FILE_NAME,
            &landmarks,
            CLOCK_SYNC_HEADER,
        )
        .unwrap();
        assert!(none.lines().nth(1).unwrap().starts_with(",7,1000.000,"));
        // Only landmark files, and only well-formed ones.
        assert!(landmarks_on_watch_clock(CLOCK_SYNC_FILE_NAME, &landmarks, &sync).is_err());
        assert!(
            landmarks_on_watch_clock(HAND_LANDMARKS_FILE_NAME, "frame,time\n1,2", &sync).is_err()
        );
        assert!(
            landmarks_on_watch_clock(HAND_LANDMARKS_FILE_NAME, &landmarks, "watch,arrival\n1,2")
                .is_err()
        );
    }

    #[test]
    fn optional_evidence_files_must_be_known_well_formed_and_not_oversized() {
        let header = hand_landmarks_header();
        let fields = header.matches(',').count();
        let good = format!(
            "{header}\n{}\n{}\n",
            landmark_row(fields),
            landmark_row(fields)
        );
        assert_eq!(validate_extra_file(HAND_LANDMARKS_FILE_NAME, &good), Ok(()));
        // The second camera's file has the same format, and is held to it just as strictly.
        assert_eq!(
            validate_extra_file(HAND_LANDMARKS_SECOND_FILE_NAME, &good),
            Ok(())
        );
        assert!(validate_extra_file(HAND_LANDMARKS_SECOND_FILE_NAME, "frame,time\n1,2\n").is_err());
        assert!(validate_extra_file("hand_landmarks_3.csv", &good).is_err());
        assert_eq!(
            validate_extra_file(
                CLOCK_SYNC_FILE_NAME,
                "watch_timestamp_ns,browser_arrival_ms\n1,2\n3,4\n"
            ),
            Ok(())
        );

        // Not a name a bundle may hold: a path, a script, raw.csv itself.
        for bad in [
            "../evil.csv",
            "raw.csv",
            "video.mp4",
            "hand_landmarks.csv/../x",
            "",
        ] {
            assert!(
                validate_extra_file(bad, &good)
                    .unwrap_err()
                    .contains("not a file"),
                "{bad}"
            );
        }
        assert!(
            validate_extra_file(HAND_LANDMARKS_FILE_NAME, "")
                .unwrap_err()
                .contains("empty")
        );
        assert!(
            validate_extra_file(HAND_LANDMARKS_FILE_NAME, "frame,time\n1,2\n")
                .unwrap_err()
                .contains("header")
        );
        let short = format!("{header}\n1,2,3\n");
        assert!(
            validate_extra_file(HAND_LANDMARKS_FILE_NAME, &short)
                .unwrap_err()
                .contains("row 1")
        );
        assert!(
            validate_extra_file(
                CLOCK_SYNC_FILE_NAME,
                "watch_timestamp_ns,browser_arrival_ms\n1,2,3\n"
            )
            .unwrap_err()
            .contains("row 1")
        );
        let huge = format!(
            "{CLOCK_SYNC_HEADER}\n{}",
            "1,2\n".repeat(MAX_EXTRA_FILE_BYTES / 4 + 1)
        );
        assert!(
            validate_extra_file(CLOCK_SYNC_FILE_NAME, &huge)
                .unwrap_err()
                .contains("limit")
        );
    }

    #[test]
    fn evidence_files_are_written_with_the_bundle_and_nothing_else_is() {
        let id = Uuid::new_v4().to_string();
        let tmp_dir = std::env::temp_dir().join(format!("recording-bundle-extra-{id}"));
        let extras: BTreeMap<String, String> = [(
            CLOCK_SYNC_FILE_NAME.to_string(),
            format!("{CLOCK_SYNC_HEADER}\n1,2\n"),
        )]
        .into();
        write_bundle_with_evidence(
            &tmp_dir,
            "timestamp_ns\n1\n",
            &sample_metadata(&id),
            &sample_annotations(&id),
            &extras,
        )
        .unwrap();
        assert!(tmp_dir.join(CLOCK_SYNC_FILE_NAME).exists());
        assert!(!tmp_dir.join(HAND_LANDMARKS_FILE_NAME).exists());
        fs::remove_dir_all(&tmp_dir).ok();
    }
}

/// Timing probes for the raw-CSV viewer path, not run by default:
///
///     cargo test --release -p spatial-gesture-desktop --lib perf_probes -- --ignored --nocapture
///
/// They print the cost of parsing a realistic 200,000-row (~15 MB) recording and of a cached
/// request, so a change to the parser or the cache can be compared against
/// `docs/performance.md`.
#[cfg(test)]
mod perf_probes {
    use super::*;
    use std::time::Instant;

    fn synthetic_csv(rows: usize) -> String {
        let mut out = String::with_capacity(rows * 110);
        out.push_str(&RAW_CSV_HEADER.join(","));
        out.push('\n');
        for row in 0..rows {
            let t = 1_000_000_000i64 + row as i64 * 20_000_000;
            let f = row as f64 * 0.001;
            if row % 2 == 0 {
                // orientation row
                out.push_str(&format!(
                    "{t},{row},,,,{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.5},{:.5},{:.5},{:.5},\n",
                    f.sin(),
                    f.cos(),
                    9.8,
                    f.sin() * 0.1,
                    f.cos() * 0.1,
                    0.0,
                    0.99,
                    0.01,
                    0.02,
                    0.03
                ));
            } else {
                out.push_str(&format!(
                    "{t},{row},{},{},{},,,,,,,,,,,0\n",
                    812000 + row % 100,
                    512000 + row % 50,
                    312000 + row % 30
                ));
            }
        }
        out
    }

    #[test]
    #[ignore]
    fn parse_cost() {
        let csv = synthetic_csv(200_000);
        println!("PERF parse csv_bytes={}", csv.len());
        for column in ["ppg_green", "accel_x", "quat_w"] {
            let iters = 20;
            let start = Instant::now();
            let mut sink = 0usize;
            for _ in 0..iters {
                let (ts, values) = parse_raw_csv_column(&csv, column).unwrap();
                sink += ts.len() + values.len();
            }
            let per_ms = start.elapsed().as_secs_f64() * 1000.0 / iters as f64;
            println!("PERF parse column={column}: {per_ms:.1} ms/call sink={sink}");
        }
        let start = Instant::now();
        let iters = 20;
        for _ in 0..iters {
            let _ = validate_raw_csv_full(&csv).unwrap();
        }
        println!(
            "PARSE validate_raw_csv_full: {:.1} ms/call",
            start.elapsed().as_secs_f64() * 1000.0 / iters as f64
        );
    }
    #[test]
    #[ignore]
    fn cache_cold_vs_warm() {
        let csv = synthetic_csv(200_000);
        let dir = std::env::temp_dir().join(format!("bench-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("raw.csv");
        fs::write(&path, &csv).unwrap();
        let iters = 10;
        let start = Instant::now();
        for _ in 0..iters {
            let cache = RawColumnCache::default();
            let _ = cache.get_or_parse("r", "accel_x", &path).unwrap();
        }
        println!(
            "CACHE cold (stat+read+parse): {:.1} ms/frame",
            start.elapsed().as_secs_f64() * 1000.0 / iters as f64
        );
        let cache = RawColumnCache::default();
        cache.get_or_parse("r", "accel_x", &path).unwrap();
        let iters = 2000;
        let start = Instant::now();
        let mut sink = 0usize;
        for _ in 0..iters {
            sink += cache
                .get_or_parse("r", "accel_x", &path)
                .unwrap()
                .values
                .len();
        }
        println!(
            "CACHE warm (hit): {:.1} us/frame sink={sink}",
            start.elapsed().as_secs_f64() * 1e6 / iters as f64
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

/// The CSV parsers were rewritten to avoid a `Vec` allocation per row. These tests keep the
/// previous implementations verbatim as references and require identical results, errors
/// included, over valid and malformed documents.
#[cfg(test)]
mod parse_equivalence_tests {
    use super::*;

    fn reference_parse_raw_csv_column(
        content: &str,
        column: &str,
    ) -> Result<(Vec<i64>, Vec<Option<f64>>), String> {
        let mut lines = content.lines();
        let header = lines.next().ok_or_else(|| "raw.csv is empty".to_string())?;
        let expected_header = RAW_CSV_HEADER.join(",");
        if header != expected_header {
            return Err(format!(
                "malformed raw.csv: expected header '{expected_header}', got '{header}'"
            ));
        }
        let column_index = RAW_CSV_HEADER
            .iter()
            .position(|candidate| *candidate == column)
            .ok_or_else(|| format!("unsupported raw column '{column}'"))?;
        let mut timestamps_ns = Vec::new();
        let mut values = Vec::new();
        for (offset, line) in lines.enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row_number = offset + 2;
            let fields: Vec<&str> = line.split(',').collect();
            if fields.len() != RAW_CSV_HEADER.len() {
                return Err(format!(
                    "malformed raw.csv: row {row_number} has {} fields, expected {}",
                    fields.len(),
                    RAW_CSV_HEADER.len()
                ));
            }
            let timestamp_ns: i64 = fields[0].trim().parse().map_err(|_| {
                format!("malformed raw.csv: row {row_number} has a non-numeric timestamp_ns")
            })?;
            let raw_value = fields[column_index].trim();
            let value = if raw_value.is_empty() {
                None
            } else {
                Some(raw_value.parse::<f64>().map_err(|_| {
                    format!("malformed raw.csv: row {row_number} column '{column}' is not numeric")
                })?)
            };
            timestamps_ns.push(timestamp_ns);
            values.push(value);
        }
        Ok((timestamps_ns, values))
    }

    fn reference_validate_raw_csv_full(content: &str) -> Result<(usize, i64, i64), String> {
        let mut lines = content.lines();
        let header = lines.next().ok_or_else(|| "raw.csv is empty".to_string())?;
        let expected_header = RAW_CSV_HEADER.join(",");
        if header != expected_header {
            return Err(format!(
                "malformed raw.csv: expected header '{expected_header}', got '{header}'"
            ));
        }
        let mut row_count = 0usize;
        let mut first: Option<i64> = None;
        let mut last: Option<i64> = None;
        for (offset, line) in lines.enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let row_number = offset + 2;
            let fields: Vec<&str> = line.split(',').collect();
            if fields.len() != RAW_CSV_HEADER.len() {
                return Err(format!(
                    "malformed raw.csv: row {row_number} has {} fields, expected {}",
                    fields.len(),
                    RAW_CSV_HEADER.len()
                ));
            }
            let timestamp_ns: i64 = fields[0].trim().parse().map_err(|_| {
                format!("malformed raw.csv: row {row_number} has a non-numeric timestamp_ns")
            })?;
            for (column_index, column_name) in RAW_CSV_HEADER.iter().enumerate().skip(1) {
                let raw_value = fields[column_index].trim();
                if !raw_value.is_empty() {
                    raw_value.parse::<f64>().map_err(|_| {
                        format!(
                            "malformed raw.csv: row {row_number} column '{column_name}' is not numeric"
                        )
                    })?;
                }
            }
            row_count += 1;
            first.get_or_insert(timestamp_ns);
            last = Some(timestamp_ns);
        }
        if row_count == 0 {
            return Err("raw CSV must contain at least one data row".to_string());
        }
        Ok((row_count, first.unwrap(), last.unwrap()))
    }

    /// `NaN != NaN`, so compare parsed floats by bit pattern (which also distinguishes -0.0).
    fn comparable(
        result: Result<(Vec<i64>, Vec<Option<f64>>), String>,
    ) -> Result<(Vec<i64>, Vec<Option<u64>>), String> {
        result.map(|(timestamps, values)| {
            (
                timestamps,
                values
                    .into_iter()
                    .map(|value| value.map(f64::to_bits))
                    .collect(),
            )
        })
    }

    fn header() -> String {
        RAW_CSV_HEADER.join(",")
    }

    fn row(timestamp: &str, fill: &str) -> String {
        let mut fields = vec![timestamp.to_string(), "1".to_string()];
        fields.extend(std::iter::repeat_n(
            fill.to_string(),
            RAW_CSV_HEADER.len() - 2,
        ));
        fields.join(",")
    }

    fn corpus() -> Vec<String> {
        let mut docs = vec![
            String::new(),
            header(),
            format!("{}\n", header()),
            format!("{}\n{}", header(), row("100", "1.5")),
            format!("{}\n{}\n{}\n", header(), row("100", "1.5"), row("200", "")),
            // blank lines in the middle count towards the reported row number
            format!(
                "{}\n\n{}\n   \n{}\n",
                header(),
                row("1", "0.5"),
                row("x", "0.5")
            ),
            // CRLF line endings
            format!("{}\r\n{}\r\n{}\r\n", header(), row("5", "2"), row("6", "3")),
            // wrong header
            format!("timestamp_ns,wrong\n{}", row("1", "1")),
            // too few / too many fields
            format!("{}\n1,2,3\n", header()),
            format!("{}\n{},extra\n", header(), row("1", "1")),
            // non-numeric timestamp, negative and large timestamps, whitespace around fields
            format!("{}\n{}\n", header(), row("abc", "1")),
            format!("{}\n{}\n", header(), row("-5", "1")),
            format!("{}\n{}\n", header(), row("9223372036854775807", "1")),
            format!("{}\n{}\n", header(), row(" 42 ", " 1.25 ")),
            // non-numeric value in some column, NaN/inf spellings Rust accepts or rejects
            format!("{}\n{}\n", header(), row("1", "nope")),
            format!("{}\n{}\n", header(), row("1", "NaN")),
            format!("{}\n{}\n", header(), row("1", "inf")),
            format!("{}\n{}\n", header(), row("1", "1e3")),
        ];
        // A bad value in each individual column, and a bad row after several good ones.
        for column in 1..RAW_CSV_HEADER.len() {
            let mut fields = vec!["10".to_string(); RAW_CSV_HEADER.len()];
            fields[column] = "bad".to_string();
            docs.push(format!(
                "{}\n{}\n{}\n",
                header(),
                row("1", "1"),
                fields.join(",")
            ));
        }
        docs
    }

    #[test]
    fn parse_raw_csv_column_matches_the_reference_on_every_document_and_column() {
        let mut compared = 0;
        for document in corpus() {
            for column in RAW_CSV_HEADER {
                assert_eq!(
                    comparable(parse_raw_csv_column(&document, column)),
                    comparable(reference_parse_raw_csv_column(&document, column)),
                    "column '{column}' of document {document:?}"
                );
                compared += 1;
            }
            assert_eq!(
                comparable(parse_raw_csv_column(&document, "not_a_column")),
                comparable(reference_parse_raw_csv_column(&document, "not_a_column")),
            );
        }
        assert!(compared > 300);
    }

    #[test]
    fn validate_raw_csv_full_matches_the_reference_on_every_document() {
        for document in corpus() {
            assert_eq!(
                validate_raw_csv_full(&document),
                reference_validate_raw_csv_full(&document),
                "document {document:?}"
            );
        }
    }
}

#[cfg(test)]
mod raw_column_cache_tests {
    use super::*;

    struct TempCsv(PathBuf);

    impl TempCsv {
        fn new(rows: &[&str]) -> Self {
            let dir = std::env::temp_dir().join(format!("raw-column-cache-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("raw.csv");
            let mut text = RAW_CSV_HEADER.join(",");
            text.push('\n');
            for row in rows {
                text.push_str(row);
                text.push('\n');
            }
            fs::write(&path, text).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempCsv {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent() {
                let _ = fs::remove_dir_all(dir);
            }
        }
    }

    /// 16 fields: timestamp, sequence, then 14 channels all set to `value`.
    fn row(timestamp: i64, value: &str) -> String {
        let mut fields = vec![timestamp.to_string(), "1".into()];
        fields.extend(std::iter::repeat_n(value.to_string(), 14));
        fields.join(",")
    }

    #[test]
    fn a_second_request_for_the_same_column_reuses_the_parsed_data() {
        let csv = TempCsv::new(&[&row(1, "1.5"), &row(2, "2.5")]);
        let cache = RawColumnCache::default();

        let first = cache.get_or_parse("rec", "accel_x", csv.path()).unwrap();
        let second = cache.get_or_parse("rec", "accel_x", csv.path()).unwrap();

        assert!(Arc::ptr_eq(&first, &second), "a hit must not re-parse");
        assert_eq!(first.timestamps_ns, vec![1, 2]);
        assert_eq!(first.values, vec![Some(1.5), Some(2.5)]);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn different_columns_and_recordings_are_cached_separately() {
        let csv = TempCsv::new(&[&row(1, "1.5")]);
        let cache = RawColumnCache::default();
        let a = cache.get_or_parse("rec", "accel_x", csv.path()).unwrap();
        let b = cache.get_or_parse("rec", "gyro_x", csv.path()).unwrap();
        let c = cache.get_or_parse("other", "accel_x", csv.path()).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(cache.len(), 3);
    }

    #[test]
    fn a_changed_file_is_re_read_never_served_stale() {
        let csv = TempCsv::new(&[&row(1, "1.5")]);
        let cache = RawColumnCache::default();
        let before = cache.get_or_parse("rec", "accel_x", csv.path()).unwrap();
        assert_eq!(before.values, vec![Some(1.5)]);

        // Same recording id, different content (and size).
        let mut text = fs::read_to_string(csv.path()).unwrap();
        text.push_str(&format!("{}\n", row(2, "9.5")));
        fs::write(csv.path(), text).unwrap();

        let after = cache.get_or_parse("rec", "accel_x", csv.path()).unwrap();
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(after.values, vec![Some(1.5), Some(9.5)]);
        assert_eq!(
            cache.len(),
            1,
            "the stale entry is replaced, not kept alongside"
        );
    }

    #[test]
    fn the_least_recently_used_entry_is_evicted_at_capacity() {
        let csv = TempCsv::new(&[&row(1, "1.5")]);
        let cache = RawColumnCache::default();
        let columns = ["ppg_green", "ppg_red", "ppg_ir", "accel_x", "accel_y"];
        let first = cache.get_or_parse("rec", columns[0], csv.path()).unwrap();
        for column in &columns[1..RAW_COLUMN_CACHE_CAPACITY] {
            cache.get_or_parse("rec", column, csv.path()).unwrap();
        }
        // Touch the first entry so the second is now the least recently used.
        let touched = cache.get_or_parse("rec", columns[0], csv.path()).unwrap();
        assert!(Arc::ptr_eq(&first, &touched));
        cache
            .get_or_parse("rec", columns[RAW_COLUMN_CACHE_CAPACITY], csv.path())
            .unwrap();

        assert_eq!(cache.len(), RAW_COLUMN_CACHE_CAPACITY);
        let still_cached = cache.get_or_parse("rec", columns[0], csv.path()).unwrap();
        assert!(
            Arc::ptr_eq(&first, &still_cached),
            "the recently used entry survives"
        );
    }

    #[test]
    fn deleting_a_recording_drops_its_entries_only() {
        let csv = TempCsv::new(&[&row(1, "1.5")]);
        let cache = RawColumnCache::default();
        cache.get_or_parse("gone", "accel_x", csv.path()).unwrap();
        cache.get_or_parse("gone", "gyro_x", csv.path()).unwrap();
        cache.get_or_parse("kept", "accel_x", csv.path()).unwrap();

        cache.invalidate_recording("gone");

        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn errors_are_reported_as_before_and_are_not_cached() {
        let cache = RawColumnCache::default();
        let missing = cache
            .get_or_parse("rec", "accel_x", Path::new("/nonexistent/raw.csv"))
            .unwrap_err();
        assert!(
            missing.contains("failed to read raw.csv for recording 'rec'"),
            "{missing}"
        );

        let malformed = TempCsv::new(&["1,2,3"]);
        let error = cache
            .get_or_parse("rec", "accel_x", malformed.path())
            .unwrap_err();
        assert!(error.contains("row 2 has 3 fields"), "{error}");
        assert_eq!(cache.len(), 0);
    }
}
