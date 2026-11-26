//! The Labelling page's backend: opens a recording (a Model Lab recording, a dataset folder or a single dataset CSV) for
//! labelling by hand, saves the labels as a new version of it in Model Lab, and exports it.
//!
//! The page owns the manual labels while you work, as intervals of time over the whole recording; they are applied here to
//! every row of both files that falls inside one (`manual_label`, see `dataset_files::effective_label`). The source is not
//! changed by export or saving a version. Saving to original explicitly updates its manual labels in place.
//!
//! Times cross to the page as milliseconds after the recording's first sample, which a JavaScript number holds exactly
//! enough; the watch's nanosecond timestamps would not fit.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::dataset_files::{self, NO_LABEL, Pair};
use crate::export_copies;
use crate::model_lab::{self, DatasetSummary, ModelLabRuntime};

/// The largest file opened for labelling: a long session at the watch's rates is well under this.
const MAX_SOURCE_BYTES: u64 = 200 * 1024 * 1024;

/// What to label: a recording in Model Lab, or a dataset folder or CSV file on disk.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LabellingSource {
    Dataset { id: String },
    File { path: String },
}

/// A span of the recording labelled by hand, in milliseconds after its first sample. `label` is a label id, [`NO_LABEL`]
/// ("nothing here"), or empty to take a hand label away (the row then trains on its `label` again).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ManualInterval {
    pub start_ms: f64,
    pub end_ms: f64,
    pub label: String,
}

/// One column of one sensor's file: a value per row, `None` where it was blank.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabellingColumn {
    pub name: String,
    pub values: Vec<Option<f64>>,
}

/// One sensor's rows: when each was taken (milliseconds after the recording's first sample) and its columns.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabellingStream {
    pub times_ms: Vec<f64>,
    pub columns: Vec<LabellingColumn>,
}

/// A recording opened for labelling.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabellingRecording {
    pub name: String,
    pub source: LabellingSource,
    pub duration_ms: f64,
    /// The first sample's timestamp (watch clock, ns), the zero of every time here. A string: JavaScript cannot hold it exactly.
    pub origin_ns: String,
    pub ppg: LabellingStream,
    pub imu: LabellingStream,
    /// The spans of each `label` (from the recorder or the camera), over both files in time order.
    pub label_intervals: Vec<ManualInterval>,
    /// The spans of each manual label already in the files.
    pub manual_intervals: Vec<ManualInterval>,
    /// How the session was recorded, from the files' `# context.` lines.
    pub context: std::collections::BTreeMap<String, String>,
}

/// Where an export goes: a new folder of two files in `parent` (named `name`, numbered if taken), or one CSV file at `path`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExportTarget {
    Folder { parent: String, name: String },
    Csv { path: String },
}

fn read_limited(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|_| format!("{} does not exist", path.display()))?;
    if meta.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "{} is over the {} MB a recording opened for labelling may be",
            path.display(),
            MAX_SOURCE_BYTES / 1024 / 1024
        ));
    }
    fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))
}

/// A folder's two files, or a single dataset CSV, as a validated pair (no label required).
pub(crate) fn pair_at(path: &Path) -> Result<Pair, String> {
    if path.is_dir() {
        dataset_files::parse_pair_with(
            &read_limited(&path.join(dataset_files::PPG_FILE))?,
            &read_limited(&path.join(dataset_files::IMU_FILE))?,
            false,
        )
    } else {
        dataset_files::split_legacy_with(&read_limited(path)?, false)
    }
}

/// The source's files and the name it is shown and saved under.
fn load(app: &AppHandle, source: &LabellingSource) -> Result<(Pair, String), String> {
    match source {
        LabellingSource::Dataset { id } => {
            let index = model_lab::load_index(app);
            let summary = index
                .datasets
                .iter()
                .find(|d| &d.id == id)
                .ok_or("that recording is no longer in Datasets")?;
            let dir = model_lab::datasets_dir(app)?;
            let pair = pair_at(&model_lab::dataset_csv_path(&dir, id))?;
            Ok((pair, summary.original_filename.clone()))
        }
        LabellingSource::File { path } => {
            let path = PathBuf::from(path);
            let name = path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("recording")
                .to_string();
            Ok((pair_at(&path)?, name))
        }
    }
}

/// The first sample of either file, the time every other is measured from.
pub(crate) fn origin_of(ppg: &dataset_files::Rows, imu: &dataset_files::Rows) -> i128 {
    ppg.rows
        .iter()
        .chain(&imu.rows)
        .map(|row| row.stamp)
        .min()
        .unwrap_or(0)
}

pub(crate) fn ms_after(stamp: i128, origin: i128) -> f64 {
    (stamp - origin) as f64 / 1e6
}

/// The columns of a file that hold values: every one but the timestamp, the sequence and the two labels.
fn stream(rows: &dataset_files::Rows, header: &[&str], origin: i128) -> LabellingStream {
    let values = 2..header.len() - 2;
    let mut columns: Vec<LabellingColumn> = header[values.clone()]
        .iter()
        .map(|name| LabellingColumn {
            name: (*name).to_string(),
            values: Vec::with_capacity(rows.rows.len()),
        })
        .collect();
    for row in &rows.rows {
        let fields: Vec<&str> = row.line.split(',').collect();
        for (column, field) in columns.iter_mut().zip(&fields[values.clone()]) {
            column
                .values
                .push(field.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
        }
    }
    LabellingStream {
        times_ms: rows
            .rows
            .iter()
            .map(|row| ms_after(row.stamp, origin))
            .collect(),
        columns,
    }
}

/// The spans of one kind of label over both files in time order: a span runs while consecutive rows carry the same
/// non-empty label, from the first such row to the last.
fn spans(
    ppg: &dataset_files::Rows,
    imu: &dataset_files::Rows,
    origin: i128,
    which: impl Fn(&dataset_files::Row) -> &str,
) -> Vec<ManualInterval> {
    let mut rows: Vec<&dataset_files::Row> = ppg.rows.iter().chain(&imu.rows).collect();
    rows.sort_by_key(|row| row.stamp);
    let mut out: Vec<ManualInterval> = Vec::new();
    let mut open: Option<ManualInterval> = None;
    for row in rows {
        let label = which(row);
        let at = ms_after(row.stamp, origin);
        match &mut open {
            Some(span) if span.label == label => span.end_ms = at,
            _ => {
                out.extend(open.take());
                if !label.is_empty() {
                    open = Some(ManualInterval {
                        start_ms: at,
                        end_ms: at,
                        label: label.to_string(),
                    });
                }
            }
        }
    }
    out.extend(open);
    out
}

/// The recording as the page shows it.
fn view(pair: &Pair, name: String, source: LabellingSource) -> Result<LabellingRecording, String> {
    let ppg = dataset_files::read_ppg(&pair.ppg_csv)?;
    let imu = dataset_files::read_imu(&pair.imu_csv)?;
    let origin = origin_of(&ppg, &imu);
    let end = ppg
        .rows
        .iter()
        .chain(&imu.rows)
        .map(|row| row.stamp)
        .max()
        .unwrap_or(origin);
    Ok(LabellingRecording {
        name,
        source,
        duration_ms: ms_after(end, origin),
        origin_ns: origin.to_string(),
        ppg: stream(&ppg, &dataset_files::PPG_HEADER, origin),
        imu: stream(&imu, &dataset_files::IMU_HEADER, origin),
        label_intervals: spans(&ppg, &imu, origin, |row| row.label.as_str()),
        manual_intervals: spans(&ppg, &imu, origin, |row| row.manual.as_str()),
        context: pair.context.clone(),
    })
}

/// The manual label of a row at `at_ms`: that of the last interval covering it, or none.
fn manual_at(intervals: &[ManualInterval], at_ms: f64) -> &str {
    intervals
        .iter()
        .rev()
        .find(|span| span.start_ms <= at_ms && at_ms <= span.end_ms)
        .map_or("", |span| span.label.as_str())
}

/// The pair with its manual labels replaced by `intervals` (later ones over earlier ones), every other cell as it was.
fn with_manual(pair: &Pair, intervals: &[ManualInterval]) -> Result<(String, String), String> {
    for span in intervals {
        let label = span.label.as_str();
        let plain = label.is_empty()
            || label == NO_LABEL
            || label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !plain
            || !(span.start_ms.is_finite() && span.end_ms.is_finite())
            || span.end_ms < span.start_ms
        {
            return Err(format!(
                "the span '{label}' from {} to {} ms is not one that can be saved",
                span.start_ms, span.end_ms
            ));
        }
    }
    let ppg = dataset_files::read_ppg(&pair.ppg_csv)?;
    let imu = dataset_files::read_imu(&pair.imu_csv)?;
    let origin = origin_of(&ppg, &imu);
    let rewrite = |rows: &dataset_files::Rows, header: String| {
        let mut out: Vec<String> = rows.comments.iter().map(ToString::to_string).collect();
        out.push(header);
        for row in &rows.rows {
            // Every column but the last (the manual label) is kept as it was.
            let kept = &row.line[..row.line.rfind(',').unwrap_or(row.line.len())];
            out.push(format!(
                "{kept},{}",
                manual_at(intervals, ms_after(row.stamp, origin))
            ));
        }
        out.join("\n") + "\n"
    };
    Ok((
        rewrite(&ppg, dataset_files::ppg_header()),
        rewrite(&imu, dataset_files::imu_header()),
    ))
}

/// Opens a recording for labelling. Nothing is required of its labels: a recording with none is what this page is for.
#[tauri::command]
pub fn open_labelling_recording(
    source: LabellingSource,
    app: AppHandle,
) -> Result<LabellingRecording, String> {
    let (pair, name) = load(&app, &source)?;
    view(&pair, name, source)
}

/// [`open_labelling_recording`] in the background (never on the app's main thread, which froze the window while a long
/// recording was read), packed as binary (`pack_recording`): a long recording was 36 MB of JSON for the page to parse.
#[tauri::command]
pub async fn open_labelling_recording_packed(
    source: LabellingSource,
    app: AppHandle,
) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (pair, name) = load(&app, &source)?;
        view(&pair, name, source).map(|recording| tauri::ipc::Response::new(pack_recording(&recording)))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A recording as bytes for the page (`labellingApi.unpackRecording` reads it back):
/// - a little-endian u32, the length of a JSON header; the header (the recording without its two streams' numbers, and
///   for each stream its row count and column names); zero bytes up to a multiple of 8;
/// - for each stream, `ppg` then `imu`: its times (f64 each, ms), then each column's values (f32 each, NaN for a blank
///   cell), then zero bytes up to a multiple of 8.
///
/// The times keep full precision; the values fit in f32 exactly enough for the watch's (PPG counts under 2^24 and motion
/// to 6-7 digits), at a quarter of the size of their text.
pub fn pack_recording(recording: &LabellingRecording) -> Vec<u8> {
    let shape = |s: &LabellingStream| {
        serde_json::json!({
            "rows": s.times_ms.len(),
            "columns": s.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        })
    };
    let header = serde_json::json!({
        "name": recording.name,
        "source": recording.source,
        "durationMs": recording.duration_ms,
        "originNs": recording.origin_ns,
        "ppg": shape(&recording.ppg),
        "imu": shape(&recording.imu),
        "labelIntervals": recording.label_intervals,
        "manualIntervals": recording.manual_intervals,
        "context": recording.context,
    })
    .to_string();
    let pad = |out: &mut Vec<u8>| out.resize(out.len().div_ceil(8) * 8, 0);
    let mut out = Vec::with_capacity(
        header.len() + 16 + [&recording.ppg, &recording.imu].iter().map(|s| s.times_ms.len() * (8 + 4 * s.columns.len()) + 8).sum::<usize>(),
    );
    out.extend((header.len() as u32).to_le_bytes());
    out.extend(header.as_bytes());
    pad(&mut out);
    for stream in [&recording.ppg, &recording.imu] {
        for t in &stream.times_ms {
            out.extend(t.to_le_bytes());
        }
        for column in &stream.columns {
            for v in &column.values {
                out.extend(v.map_or(f32::NAN, |v| v as f32).to_le_bytes());
            }
        }
        pad(&mut out);
    }
    out
}

/// Saves the recording with these manual labels as a new recording in Model Lab, named after the source, which stays as it
/// was. Its labels must be in the catalogue and at least one row must train on one, as for any recording added to Model Lab.
/// The camera's hand landmarks saved inside a recording folder opened for labelling (an exported folder, or a Model Lab
/// recording kept as one), for a recording no Recorder recording is linked to. None when the folder holds none, or the
/// recording is a single file.
#[tauri::command]
pub fn labelling_camera_evidence(
    source: LabellingSource,
    app: AppHandle,
) -> Result<Option<crate::recording_bundle::CameraEvidence>, String> {
    let dir = match &source {
        LabellingSource::Dataset { id } => {
            if !model_lab::load_index(&app)
                .datasets
                .iter()
                .any(|d| &d.id == id)
            {
                return Err("that recording is no longer in Datasets".into());
            }
            model_lab::dataset_csv_path(&model_lab::datasets_dir(&app)?, id)
        }
        LabellingSource::File { path } => PathBuf::from(path),
    };
    Ok(dir
        .is_dir()
        .then(|| crate::recording_bundle::folder_camera_evidence(&dir))
        .flatten())
}

/// One watch vibration in a recording (from its `haptics.csv`), for Labelling's timeline.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabellingHaptic {
    /// On the watch clock, like the recording's samples; a string, as it is too large to be exact in JavaScript.
    pub timestamp_ns: String,
    pub duration_ms: u32,
    pub source: String,
}

/// Reads a `haptics.csv` (see `recording_bundle::HAPTICS_HEADER`); rows that do not parse are skipped.
pub(crate) fn parse_haptics(csv: &str) -> Vec<LabellingHaptic> {
    csv.lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split(',');
            let ts = parts.next()?.trim().parse::<i64>().ok()?;
            let duration_ms = parts.next()?.trim().parse::<u32>().ok()?;
            let source = parts.next().unwrap_or("other").trim().to_string();
            Some(LabellingHaptic {
                timestamp_ns: ts.to_string(),
                duration_ms,
                source,
            })
        })
        .collect()
}

/// The watch vibrations sent during a recording opened for labelling: from the Recorder recording it came from, or a
/// `haptics.csv` in the folder itself. Empty when there were none, or nothing says.
#[tauri::command]
pub fn labelling_haptics(
    source: LabellingSource,
    app: AppHandle,
) -> Result<Vec<LabellingHaptic>, String> {
    let file = crate::recording_bundle::HAPTICS_FILE_NAME;
    let mut places: Vec<PathBuf> = Vec::new();
    match &source {
        LabellingSource::Dataset { id } => {
            let index = model_lab::load_index(&app);
            let dataset = index
                .datasets
                .iter()
                .find(|d| &d.id == id)
                .ok_or("that recording is no longer in Datasets")?;
            if let Some(recording) = &dataset.source_recording_id {
                places.push(
                    crate::recording_bundle::recording_bundles_dir(&app)?
                        .join(recording)
                        .join(file),
                );
            }
            places
                .push(model_lab::dataset_csv_path(&model_lab::datasets_dir(&app)?, id).join(file));
        }
        LabellingSource::File { path } => {
            let path = PathBuf::from(path);
            places.push(if path.is_dir() {
                path.join(file)
            } else {
                path.with_file_name(file)
            });
        }
    }
    Ok(places
        .iter()
        .find_map(|place| fs::read_to_string(place).ok())
        .map(|csv| parse_haptics(&csv))
        .unwrap_or_default())
}

/// Writes manual labels back to the opened dataset without creating another dataset.
#[tauri::command]
pub fn save_labelling_original(
    source: LabellingSource,
    intervals: Vec<ManualInterval>,
    app: AppHandle,
    runtime: State<'_, ModelLabRuntime>,
) -> Result<(), String> {
    let _guard = runtime
        .lock
        .lock()
        .map_err(|_| "model lab lock was poisoned")?;
    let (pair, _) = load(&app, &source)?;
    let (ppg, imu) = with_manual(&pair, &intervals)?;
    let labelled = dataset_files::parse_pair_with(&ppg, &imu, false)?;
    let mut index = model_lab::load_index(&app);
    let path = match &source {
        LabellingSource::Dataset { id } => {
            let summary = index
                .datasets
                .iter_mut()
                .find(|d| &d.id == id)
                .ok_or("that recording is no longer in Datasets")?;
            summary.labels = labelled.labels.clone();
            summary.label = labelled.labels.join(", ");
            summary.content_sha = Some(dataset_files::rows_sha(&ppg, &imu));
            summary.quality = Some(dataset_files::quality_of(&labelled)?);
            summary.review = None;
            model_lab::dataset_csv_path(&model_lab::datasets_dir(&app)?, id)
        }
        LabellingSource::File { path } => PathBuf::from(path),
    };
    let originals = replace_manual_files(&path, &labelled)?;
    if matches!(source, LabellingSource::Dataset { .. })
        && let Err(error) = model_lab::write_index_atomic(&app, &index)
    {
        restore_manual_files(&originals)?;
        return Err(error);
    }
    Ok(())
}

fn restore_manual_files(files: &[(PathBuf, Vec<u8>)]) -> Result<(), String> {
    for (path, bytes) in files {
        fs::write(path, bytes).map_err(|e| format!("could not restore {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Stage every changed file before replacing any; roll back a failed replacement. Other evidence stays untouched.
fn replace_manual_files(path: &Path, pair: &Pair) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let mut files = if path.is_dir() {
        vec![
            (
                path.join(dataset_files::PPG_FILE),
                pair.ppg_csv.clone().into_bytes(),
            ),
            (
                path.join(dataset_files::IMU_FILE),
                pair.imu_csv.clone().into_bytes(),
            ),
        ]
    } else {
        vec![(
            path.to_path_buf(),
            dataset_files::merge_to_single(&pair.ppg_csv, &pair.imu_csv)?.into_bytes(),
        )]
    };
    let meta_path = path.join(dataset_files::META_FILE);
    if path.is_dir() && meta_path.exists() {
        let mut meta: dataset_files::Meta =
            serde_json::from_str(&read_limited(&meta_path)?).map_err(|e| e.to_string())?;
        meta.labels = pair.labels.clone();
        meta.original_sha256 = None;
        files.push((
            meta_path,
            serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?,
        ));
    }
    let originals = files
        .iter()
        .map(|(p, _)| {
            fs::read(p)
                .map(|bytes| (p.clone(), bytes))
                .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut staged = Vec::new();
    let result = (|| -> Result<(), String> {
        for (target, bytes) in &files {
            let temporary = target.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            staged.push((temporary.clone(), target.clone()));
            fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
        }
        for (temporary, target) in &staged {
            fs::rename(temporary, target).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    for (temporary, _) in &staged {
        let _ = fs::remove_file(temporary);
    }
    if let Err(error) = result {
        restore_manual_files(&originals)?;
        return Err(error);
    }
    Ok(originals)
}

#[tauri::command]
pub fn save_labelling_version(
    source: LabellingSource,
    intervals: Vec<ManualInterval>,
    app: AppHandle,
    runtime: State<'_, ModelLabRuntime>,
) -> Result<DatasetSummary, String> {
    let (pair, name) = load(&app, &source)?;
    let (ppg_csv, imu_csv) = with_manual(&pair, &intervals)?;
    let labelled = dataset_files::parse_pair(&ppg_csv, &imu_csv)?;
    let derived_from = match &source {
        LabellingSource::Dataset { id } => Some(id.clone()),
        LabellingSource::File { .. } => None,
    };
    let filename = format!("{name} (labelled)");
    // A named recording's new version is named after it, with the next version number.
    let new_name = derived_from
        .as_deref()
        .and_then(|parent| model_lab::version_name(&model_lab::load_index(&app).datasets, parent));
    let mut made =
        model_lab::store_pair(&app, &runtime, filename, labelled, None, None, derived_from)?;
    if new_name.is_some() {
        model_lab::name_dataset(&app, &runtime, &made.id, new_name.clone())?;
        made.name = new_name;
    }
    Ok(made)
}

/// Locate evidence through saved versions, oldest first so the opened source wins.
fn export_evidence_dirs(app: &AppHandle, source: &LabellingSource) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    match source {
        LabellingSource::File { path } => {
            let path = PathBuf::from(path);
            if path.is_dir() {
                dirs.push(path);
            } else {
                // A CSV exported here keeps its evidence in a companion folder.
                let companion = path.with_file_name(format!(
                    "{}-files",
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("recording")
                ));
                if companion.is_dir() {
                    dirs.push(companion);
                }
            }
        }
        LabellingSource::Dataset { id } => {
            let index = model_lab::load_index(app);
            let datasets = model_lab::datasets_dir(app)?;
            let mut seen = std::collections::BTreeSet::new();
            let mut at = Some(id.clone());
            while let Some(id) = at.filter(|id| seen.insert(id.clone())) {
                let summary = index
                    .datasets
                    .iter()
                    .find(|d| d.id == id)
                    .ok_or("source dataset is no longer available")?;
                let path = model_lab::dataset_csv_path(&datasets, &id);
                if path.is_dir() {
                    dirs.push(path);
                }
                if let Some(recording) = &summary.source_recording_id {
                    if recording.is_empty()
                        || !recording
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-')
                    {
                        return Err("invalid source recording id".into());
                    }
                    dirs.push(crate::recording_bundle::recording_bundles_dir(app)?.join(recording));
                    break;
                }
                at = summary.derived_from.clone();
            }
            dirs.reverse();
        }
    }
    Ok(dirs)
}

fn copy_export_evidence(
    dirs: &[PathBuf],
    target: &Path,
    intervals: &[ManualInterval],
) -> Result<(), String> {
    // Keep the source evidence byte for byte, including its clock domain. Never remap already exported landmarks.
    for dir in dirs {
        for name in [
            "raw.csv",
            "recording.json",
            "annotations.json",
            "hand_landmarks.csv",
            "hand_landmarks_2.csv",
            "clock_sync.csv",
            "ppg_clock.csv",
        ] {
            let source = dir.join(name);
            if source.exists() {
                fs::copy(&source, target.join(name))
                    .map_err(|e| format!("could not export {}: {e}", source.display()))?;
            }
        }
        let metadata = dir.join(dataset_files::META_FILE);
        if metadata.exists() {
            fs::copy(&metadata, target.join("source_dataset.json")).map_err(|e| e.to_string())?;
        }
    }
    // The original annotations remain evidence; the current hand edits have their own explicit intervals too.
    fs::write(
        target.join("manual_labels.json"),
        serde_json::to_vec_pretty(intervals).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// Exports the labelled streams and all available recording evidence. CSV exports include a companion folder.
#[tauri::command]
pub fn export_labelling_recording(
    source: LabellingSource,
    intervals: Vec<ManualInterval>,
    target: ExportTarget,
    existing: Option<export_copies::ExistingCopies>,
    app: AppHandle,
) -> Result<export_copies::ExportOutcome, String> {
    let (pair, _) = load(&app, &source)?;
    let (ppg_csv, imu_csv) = with_manual(&pair, &intervals)?;
    let evidence = export_evidence_dirs(&app, &source)?;
    let (parent, requested_name, requested_csv) = match target {
        ExportTarget::Folder { parent, name } => (PathBuf::from(parent), name, None),
        ExportTarget::Csv { path } => {
            let requested = PathBuf::from(path);
            let parent = requested
                .parent()
                .ok_or("the export has no parent folder")?
                .to_path_buf();
            let stem = requested
                .file_stem()
                .and_then(|n| n.to_str())
                .ok_or("invalid CSV filename")?
                .to_string();
            (parent, stem, Some(requested))
        }
    };
    if !parent.is_dir() {
        return Err("choose an existing export folder".into());
    }
    // Earlier exports of this recording in the folder are replaced, unless one may hold newer hand labels: then ask.
    let source_path = match &source {
        LabellingSource::File { path } => Some(PathBuf::from(path)),
        LabellingSource::Dataset { .. } => None,
    };
    let replacing = match export_copies::plan(
        &parent,
        &ppg_csv,
        &imu_csv,
        source_path.as_deref(),
        existing.unwrap_or_default(),
    )? {
        Ok(copies) => copies,
        Err(copies) => {
            return Ok(export_copies::ExportOutcome {
                needs_choice: copies,
                ..Default::default()
            });
        }
    };
    // The names this export takes: the ones asked for, or numbered when another folder holds them. A copy about to be
    // replaced does not count as holding its name.
    let names = |free: &dyn Fn(&Path) -> bool| -> (String, Option<PathBuf>) {
        match &requested_csv {
            None => {
                let mut name = requested_name.clone();
                let mut number = 2;
                while !free(&parent.join(&name)) {
                    name = format!("{requested_name}-{number}");
                    number += 1;
                }
                (name, None)
            }
            Some(requested) => {
                let stem = &requested_name;
                let mut path = requested.clone();
                let mut name = format!("{stem}-files");
                let mut number = 2;
                while !free(&path) || !free(&parent.join(&name)) {
                    path = parent.join(format!("{stem}-{number}.csv"));
                    name = format!("{stem}-{number}-files");
                    number += 1;
                }
                (name, Some(path))
            }
        }
    };
    let (name, _) = names(&|p: &Path| export_copies::is_free(p, &replacing));
    // A private staging folder keeps failed evidence copies from leaving an incomplete export.
    let staging = parent.join(format!(".{}.exporting", uuid::Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    let result = (|| -> Result<export_copies::ExportOutcome, String> {
        let folder = PathBuf::from(model_lab::write_dataset_folder(
            staging.display().to_string(),
            name.clone(),
            ppg_csv.clone(),
            imu_csv.clone(),
            None,
            None,
        )?);
        copy_export_evidence(&evidence, &folder, &intervals)?;
        let temporary = staging.join("recording.csv");
        if requested_csv.is_some() {
            let single = dataset_files::merge_to_single(&ppg_csv, &imu_csv)?;
            fs::write(&temporary, single).map_err(|e| e.to_string())?;
        }
        // Only now, with the new copy complete, do the old ones go; then the names are taken again as they now are.
        let (replaced, warning) = export_copies::trash_copies(&replacing);
        let (name, csv_path) = names(&|p: &Path| !p.exists());
        let destination = parent.join(&name);
        fs::rename(&folder, &destination).map_err(|e| e.to_string())?;
        let written = if let Some(path) = &csv_path {
            if let Err(e) = fs::rename(&temporary, path) {
                let _ = fs::remove_dir_all(&destination);
                return Err(e.to_string());
            }
            format!(
                "{} (supporting files: {})",
                path.display(),
                destination.display()
            )
        } else {
            destination.display().to_string()
        };
        Ok(export_copies::ExportOutcome {
            written: Some(written),
            replaced,
            needs_choice: Vec::new(),
            warning,
        })
    })();
    let _ = fs::remove_dir_all(staging);
    result
}

/// One active model run over the recording as the app runs it live: its score at each decision and its detections, in
/// milliseconds after the recording's first sample.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelReplay {
    pub label: String,
    pub version: String,
    /// The score a detection starts at (its activation threshold).
    pub threshold: f64,
    pub times_ms: Vec<f64>,
    pub scores: Vec<f64>,
    pub detections: Vec<ManualInterval>,
    /// Why some stretches were not scored (a gap in the data, a stream that stopped), if any were; at most a few.
    pub rejections: Vec<String>,
    /// Where detections would start at other thresholds: these scores through the same detection rule, from `SWEEP_FROM`
    /// to `SWEEP_TO` and then each of `SWEEP_FINE`. Close to a run at that threshold, but not exact where a stretch was not scored.
    pub sweep: Vec<SweepPoint>,
    /// When its detections catch a start (from its kind and decision delay), as the trainer and the desktop count them.
    pub catch_window: crate::sealed_test::CatchWindow,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SweepPoint {
    pub threshold: f64,
    pub rises_ms: Vec<f64>,
}

const SWEEP_FROM: f64 = 0.30;
const SWEEP_TO: f64 = 0.95;
const SWEEP_STEP: f64 = 0.05;
/// Past `SWEEP_TO`, in hundredths: the CNN's thresholds sit up here, where a hundredth changes a lot.
const SWEEP_FINE: [f64; 4] = [0.96, 0.97, 0.98, 0.99];

/// Where detections start when `scores` (at `times_ms`) go through the detection rule of `thresholds` with the activation
/// threshold at `activation` (and the release as far below it as before).
pub(crate) fn rises_at(
    times_ms: &[f64],
    scores: &[f64],
    thresholds: &model_lab_core::Thresholds,
    activation: f64,
) -> Vec<f64> {
    let gap = (thresholds.activation - thresholds.release).max(0.0);
    let moved = model_lab_core::Thresholds {
        activation,
        release: (activation - gap).max(0.0),
        ..*thresholds
    };
    let mut detector = label_inference::TemporalDetector::new(moved);
    times_ms
        .iter()
        .zip(scores)
        .filter(|(t, s)| detector.observe(**s, (**t * 1_000_000.0).max(0.0) as u64))
        .map(|(t, _)| *t)
        .collect()
}

fn sweep_of(
    times_ms: &[f64],
    scores: &[f64],
    thresholds: &model_lab_core::Thresholds,
) -> Vec<SweepPoint> {
    let steps = ((SWEEP_TO - SWEEP_FROM) / SWEEP_STEP).round() as usize;
    (0..=steps)
        .map(|i| (SWEEP_FROM + i as f64 * SWEEP_STEP) * 100.0)
        .map(|pct| pct.round() / 100.0)
        .chain(SWEEP_FINE)
        .map(|threshold| SweepPoint {
            threshold,
            rises_ms: rises_at(times_ms, scores, thresholds, threshold),
        })
        .collect()
}

/// The rows of a pair as the watch sends them, in the order they arrive: each pulse sample in a batch of its own sent the
/// moment it was taken, each motion sample 60 ms after it was taken (the streams are sent separately). The recording's
/// timestamps are all on the watch's clock, so a batch's send time is its sample's own.
/// While it lives, macOS treats the app's work as something the user is waiting on: no App Nap. An app not in front is
/// otherwise napped, its threads held to the slow cores, and a replay in parts that took 18 s took over two minutes.
struct UserWaiting {
    #[cfg(target_os = "macos")]
    activity: Option<(objc2::rc::Retained<objc2_foundation::NSProcessInfo>, ActivityToken)>,
}

#[cfg(target_os = "macos")]
type ActivityToken = objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>;

impl UserWaiting {
    fn begin(reason: &str) -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
            let info = NSProcessInfo::processInfo();
            let token = info.beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                &NSString::from_str(reason),
            );
            Self { activity: Some((info, token)) }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = reason;
            Self {}
        }
    }
}

impl Drop for UserWaiting {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((info, token)) = self.activity.take() {
            // SAFETY: the token is the one `beginActivityWithOptions:reason:` gave, ended once.
            unsafe { info.endActivity(&token) };
        }
    }
}

/// A recording's rows, in the order they would reach the app live (`arrivals`: when, pulse first on a tie, which row).
struct Replayable<'a> {
    ppg: dataset_files::Rows<'a>,
    imu: dataset_files::Rows<'a>,
    origin: i128,
    arrivals: Vec<(i128, u8, usize)>,
}

fn replayable(pair: &Pair) -> Result<Replayable<'_>, String> {
    let ppg = dataset_files::read_ppg(&pair.ppg_csv)?;
    let imu = dataset_files::read_imu(&pair.imu_csv)?;
    let origin = origin_of(&ppg, &imu);
    // (arrival, pulse first on a tie, index)
    let mut arrivals: Vec<(i128, u8, usize)> = ppg
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.stamp + 5_000_000, 0, i))
        .collect();
    arrivals.extend(
        imu.rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.stamp + 60_000_000, 1, i)),
    );
    arrivals.sort();
    Ok(Replayable { ppg, imu, origin, arrivals })
}

/// The active models run over the recording as the app runs them live, in one pass from the first row to the last. The
/// reference [`replay_in_parts`] must equal.
pub(crate) fn replay(
    pair: &Pair,
    models: Vec<label_inference::LoadedModel>,
) -> Result<Vec<ModelReplay>, String> {
    let recording = replayable(pair)?;
    let n = recording.arrivals.len();
    let (results, thresholds) = replay_part(&recording, models, 0, 0, n);
    Ok(with_sweeps(results, &thresholds))
}

/// How long before its own rows a part of [`replay_in_parts`] starts replaying, to have the history, the clock estimate
/// and the detection state the one pass has there: more than any model reads (11 s for the CNNs before v3).
const PART_WARM_UP_NS: i128 = 30_000_000_000;
/// A part is at least this long; a shorter recording is replayed in one pass.
const PART_AT_LEAST_NS: i128 = 60_000_000_000;

/// [`replay`] split into parts replayed at the same time, one thread each (as many as the computer has cores, at most 8):
/// a v3 model is millions of multiply-adds a decision, and a long recording took a minute in one pass. Each part keeps
/// what came of its own rows, after replaying the [`PART_WARM_UP_NS`] before them (whose results it drops), and goes on
/// past its last row only until the detections it started have ended. Joined in order, the parts give what one pass
/// gives. `load` gives each part models of its own (a multi-gesture model's outputs share a cache, which parts must not).
pub(crate) fn replay_in_parts(
    pair: &Pair,
    load: &(dyn Fn() -> Result<Vec<label_inference::LoadedModel>, String> + Sync),
) -> Result<Vec<ModelReplay>, String> {
    replay_in_parts_of(pair, load, PART_AT_LEAST_NS, 8, PART_WARM_UP_NS)
}

/// [`replay_in_parts`] with parts at least `at_least_ns` long, at most `most` of them, each warmed up for `warm_up_ns`.
fn replay_in_parts_of(
    pair: &Pair,
    load: &(dyn Fn() -> Result<Vec<label_inference::LoadedModel>, String> + Sync),
    at_least_ns: i128,
    most: usize,
    warm_up_ns: i128,
) -> Result<Vec<ModelReplay>, String> {
    let recording = replayable(pair)?;
    let n = recording.arrivals.len();
    let span = match (recording.arrivals.first(), recording.arrivals.last()) {
        (Some(first), Some(last)) => last.0 - first.0,
        _ => 0,
    };
    let cores = std::thread::available_parallelism().map_or(1, |c| c.get()).min(most);
    let parts = (cores as i128).min(span / at_least_ns).max(1) as usize;
    if parts == 1 {
        let (results, thresholds) = replay_part(&recording, load()?, 0, 0, n);
        return Ok(with_sweeps(results, &thresholds));
    }
    let bounds: Vec<usize> = (0..=parts).map(|k| k * n / parts).collect();
    let models: Vec<Vec<label_inference::LoadedModel>> = (0..parts).map(|_| load()).collect::<Result<_, _>>()?;
    let done: Vec<(Vec<ModelReplay>, Vec<model_lab_core::Thresholds>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = models
            .into_iter()
            .enumerate()
            .map(|(k, models)| {
                let recording = &recording;
                let (own_from, own_to) = (bounds[k], bounds[k + 1]);
                let warm_from = if own_from == 0 {
                    0
                } else {
                    let at = recording.arrivals[own_from].0 - warm_up_ns;
                    recording.arrivals.partition_point(|a| a.0 < at)
                };
                scope.spawn(move || {
                    // Work the user is waiting on: without this, macOS can keep a thread started here on its slow cores.
                    #[cfg(target_os = "macos")]
                    unsafe {
                        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
                    }
                    replay_part(recording, models, warm_from, own_from, own_to)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("a replay part panicked")).collect()
    });
    let thresholds = done[0].1.clone();
    let mut parts = done.into_iter().map(|(results, _)| results);
    let mut joined = parts.next().unwrap_or_default();
    for part in parts {
        for (all, more) in joined.iter_mut().zip(part) {
            all.times_ms.extend(more.times_ms);
            all.scores.extend(more.scores);
            all.detections.extend(more.detections);
            for reason in more.rejections {
                if all.rejections.len() < 5 && !all.rejections.contains(&reason) {
                    all.rejections.push(reason);
                }
            }
        }
    }
    Ok(with_sweeps(joined, &thresholds))
}

fn with_sweeps(mut results: Vec<ModelReplay>, thresholds: &[model_lab_core::Thresholds]) -> Vec<ModelReplay> {
    for (result, thresholds) in results.iter_mut().zip(thresholds) {
        result.sweep = sweep_of(&result.times_ms, &result.scores, thresholds);
    }
    results
}

/// Replays `recording.arrivals[from..]` and keeps what came of `own_from..own_to` (scores, detection starts, reasons a
/// stretch was not scored); past `own_to` it goes on only until the detections started in its own rows have ended. Every
/// result but its sweep, and each model's thresholds.
fn replay_part(
    recording: &Replayable<'_>,
    models: Vec<label_inference::LoadedModel>,
    from: usize,
    own_from: usize,
    own_to: usize,
) -> (Vec<ModelReplay>, Vec<model_lab_core::Thresholds>) {
    use label_inference::{DetectionEvent, LabelRuntime, RuntimeMode};
    use spatial_protocol::{WatchOrientationSample, WatchPpgBatchSample};

    let Replayable { ppg, imu, origin, arrivals } = recording;
    let origin = *origin;
    let ms = |stamp: i128| ms_after(stamp, origin);
    let field = |line: &str, i: usize| {
        line.split(',')
            .nth(i)
            .and_then(|v| v.trim().parse::<f64>().ok())
    };
    let mut results: Vec<ModelReplay> = models
        .iter()
        .map(|model| ModelReplay {
            label: model.label.to_string(),
            version: model.version_id.to_string(),
            threshold: model.thresholds.activation,
            times_ms: Vec::new(),
            scores: Vec::new(),
            detections: Vec::new(),
            rejections: Vec::new(),
            sweep: Vec::new(),
            catch_window: crate::sealed_test::CatchWindow::for_model(
                model.kind,
                model.decision_delay_ms,
            ),
        })
        .collect();
    let thresholds: Vec<model_lab_core::Thresholds> =
        models.iter().map(|model| model.thresholds).collect();
    let mut runtime = LabelRuntime::default();
    runtime.set_models(models);
    runtime.set_mode(RuntimeMode::Monitor);
    let base: i128 = 10_000_000_000 - origin;
    // Detections started in this part's own rows and not yet ended.
    let mut open: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    // Each label's latest decision, own or not: a detection still on at the end lasts to it.
    let mut last_decision: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    let mut previous_motion: Option<u64> = None;
    let mut previous_pulse: Option<u64> = None;
    for (position, &(arrival, kind, index)) in arrivals.iter().enumerate().skip(from) {
        if position >= own_to && open.is_empty() {
            break;
        }
        let own = (own_from..own_to).contains(&position);
        let received = u64::try_from(arrival + base).unwrap_or(0);
        let output = if kind == 0 {
            let row = &ppg.rows[index];
            let Ok(stamp) = u64::try_from(row.stamp) else {
                continue;
            };
            if previous_pulse.is_some_and(|p| stamp <= p) {
                continue; // a repeated timestamp, which the watch never sends live
            }
            previous_pulse = Some(stamp);
            let value = |i| field(&row.line, i).unwrap_or(0.0) as i32;
            let status = field(&row.line, 5).unwrap_or(0.0) as i32;
            runtime.observe_ppg(
                &WatchPpgBatchSample {
                    device_id: "recording".into(),
                    sequence: index as u64,
                    timestamp_ns: stamp,
                    sample_count: 1,
                    timestamps_ns: vec![stamp],
                    green: vec![value(2)],
                    green_status: vec![status],
                    red: vec![value(3)],
                    red_status: vec![status],
                    ir: vec![value(4)],
                    ir_status: vec![status],
                },
                received,
            )
        } else {
            let row = &imu.rows[index];
            let Ok(stamp) = u64::try_from(row.stamp) else {
                continue;
            };
            if previous_motion.is_some_and(|p| stamp <= p) {
                continue;
            }
            previous_motion = Some(stamp);
            let three = |from: usize| -> Option<[f64; 3]> {
                Some([
                    field(&row.line, from)?,
                    field(&row.line, from + 1)?,
                    field(&row.line, from + 2)?,
                ])
            };
            let quaternion = [8, 9, 10, 11].map(|i| field(&row.line, i).unwrap_or(0.0));
            runtime.observe_orientation(
                &WatchOrientationSample {
                    device_id: "recording".into(),
                    sequence: index as u64,
                    timestamp_ns: stamp,
                    quaternion,
                    accelerometer: three(2),
                    gyroscope: three(5),
                },
                received,
            )
        };
        for score in &output.scores {
            let at = ms(i128::from(score.timestamp_ns));
            last_decision.insert(score.label.to_string(), at);
            if own
                && let Some(result) = results.iter_mut().find(|r| r.label == score.label.as_str())
            {
                result.times_ms.push(at);
                result.scores.push(score.confidence);
            }
        }
        for event in &output.events {
            match event {
                DetectionEvent::Rising {
                    label,
                    timestamp_ns,
                    ..
                } => {
                    if own {
                        open.insert(label.to_string(), ms(i128::from(*timestamp_ns)));
                    }
                }
                DetectionEvent::Falling {
                    label,
                    timestamp_ns,
                    ..
                } => {
                    if let (Some(start), Some(result)) = (
                        open.remove(label.as_str()),
                        results.iter_mut().find(|r| r.label == label.as_str()),
                    ) {
                        result.detections.push(ManualInterval {
                            start_ms: start,
                            end_ms: ms(i128::from(*timestamp_ns)).max(start),
                            label: label.to_string(),
                        });
                    }
                }
                DetectionEvent::Active { .. } => {}
            }
        }
        if own {
            for rejection in &output.rejections {
                if let Some(result) = results
                    .iter_mut()
                    .find(|r| r.label == rejection.label.as_str())
                    && result.rejections.len() < 5
                {
                    let text = rejection.reason.to_string();
                    if !result.rejections.contains(&text) {
                        result.rejections.push(text);
                    }
                }
            }
        }
    }
    // A detection still on at the end lasts to the last decision.
    for (label, start) in open {
        if let Some(result) = results.iter_mut().find(|r| r.label == label) {
            let end = last_decision.get(&label).copied().unwrap_or(start);
            result.detections.push(ManualInterval {
                start_ms: start,
                end_ms: end,
                label,
            });
        }
    }
    (results, thresholds)
}

/// Runs every active model over the recording, as the app runs it live (in Monitor: nothing acts on it), to show where it
/// fires and where it does not. Read-only: nothing about the models or the recording changes.
#[tauri::command]
pub async fn labelling_model_replay(
    source: LabellingSource,
    app: AppHandle,
) -> Result<Vec<ModelReplay>, String> {
    use tauri::Manager;
    let (pair, _) = load(&app, &source)?;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(model_lab::MODEL_LAB_DIR_NAME);
    tauri::async_runtime::spawn_blocking(move || {
        let registry = model_lab_core::load_registry_file(&dir.join("registry-v2.json"))
            .map_err(|e| e.to_string())?
            .ok_or("there is no model registry yet: train or import a model first")?;
        let (models, failures) = label_inference::load_active_models(&registry, &dir);
        if models.is_empty() {
            return Err(match failures.first() {
                Some(failure) => format!(
                    "the active model for '{}' could not be loaded: {}",
                    failure.label, failure.detail
                ),
                None => {
                    "no model is active: activate one under Label models in Model Lab".to_string()
                }
            });
        }
        // The same recording replayed by the same models at the same cut-offs gives the same result: remembered, so running
        // them again is instant (a long recording took a minute).
        let key = format!(
            "{}|{}",
            dataset_files::pair_sha(&pair.ppg_csv, &pair.imu_csv),
            models
                .iter()
                .map(|m| format!("{}:{}:{:?}", m.version_id, m.model_sha256, m.thresholds))
                .collect::<Vec<_>>()
                .join(",")
        );
        if let Ok(cache) = REPLAYS.lock()
            && let Some((_, done)) = cache.iter().find(|(k, _)| *k == key)
        {
            return Ok(done.as_ref().clone());
        }
        let _waiting = UserWaiting::begin("Replaying a recording through its models");
        let done = replay_in_parts(&pair, &|| {
            let (models, _) = label_inference::load_active_models(&registry, &dir);
            Ok(models)
        })?;
        if let Ok(mut cache) = REPLAYS.lock() {
            cache.retain(|(k, _)| *k != key);
            cache.push((key, std::sync::Arc::new(done.clone())));
            let over = cache.len().saturating_sub(REPLAYS_KEPT);
            cache.drain(..over);
        }
        Ok(done)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The last few replays (`labelling_model_replay`), by recording content and models: about 10 MB each for a long one.
const REPLAYS_KEPT: usize = 3;
type ReplayCache = std::sync::Mutex<Vec<(String, std::sync::Arc<Vec<ModelReplay>>)>>;
static REPLAYS: std::sync::LazyLock<ReplayCache> = std::sync::LazyLock::new(Default::default);

#[cfg(test)]
mod tests {
    #[test]
    fn a_packed_recording_holds_its_header_then_each_stream_s_times_and_values() {
        let column = |name: &str, values: Vec<Option<f64>>| super::LabellingColumn { name: name.into(), values };
        let recording = super::LabellingRecording {
            name: "r".into(),
            source: super::LabellingSource::Dataset { id: "d".into() },
            duration_ms: 20.0,
            origin_ns: "1000".into(),
            ppg: super::LabellingStream { times_ms: vec![0.0, 40.5], columns: vec![column("ppg_green", vec![Some(2_224_000.0), None])] },
            imu: super::LabellingStream { times_ms: vec![1.25], columns: vec![column("accel_x", vec![Some(0.018_093_1)]), column("gyro_x", vec![None])] },
            label_intervals: vec![],
            manual_intervals: vec![],
            context: Default::default(),
        };
        let bytes = super::pack_recording(&recording);
        let length = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        let header: serde_json::Value = serde_json::from_slice(&bytes[4..4 + length]).unwrap();
        assert_eq!(header["ppg"], serde_json::json!({"rows": 2, "columns": ["ppg_green"]}));
        assert_eq!(header["imu"]["columns"], serde_json::json!(["accel_x", "gyro_x"]));
        let mut at = (4 + length).div_ceil(8) * 8;
        let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let f32_at = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!((f64_at(at), f64_at(at + 8)), (0.0, 40.5));
        at += 16;
        assert_eq!(f32_at(at), 2_224_000.0);
        assert!(f32_at(at + 4).is_nan(), "a blank cell");
        at = (at + 8).div_ceil(8) * 8;
        assert_eq!(f64_at(at), 1.25);
        assert!((f64::from(f32_at(at + 8)) - 0.018_093_1).abs() < 1e-8);
        assert!(f32_at(at + 12).is_nan());
        assert_eq!(bytes.len(), (at + 16).div_ceil(8) * 8);
    }

    #[test]
    fn haptics_csv_rows_are_read_and_bad_ones_skipped() {
        let found = super::parse_haptics(
            "timestamp_ns,duration_ms,source\n123456789012345,20,knob\nnot,a,row\n9,40,ready\n",
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].timestamp_ns, "123456789012345");
        assert_eq!(
            (found[1].duration_ms, found[1].source.as_str()),
            (40, "ready")
        );
    }

    #[test]
    fn a_sweep_runs_the_scores_through_the_same_detection_rule_at_each_threshold() {
        let thresholds = model_lab_core::Thresholds {
            activation: 0.6,
            release: 0.5,
            debounce_ms: 0,
            cooldown_ms: 0,
            trigger: model_lab_core::Trigger::Peak,
        };
        // Two bumps: up to 0.7 (peaking at 40 ms) and up to 0.9 (peaking at 140 ms).
        let times = [
            0.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0, 140.0, 160.0, 180.0,
        ];
        let scores = [0.1, 0.5, 0.7, 0.4, 0.1, 0.3, 0.8, 0.9, 0.6, 0.1];
        // The peak trigger fires on the first fall after reaching the threshold.
        assert_eq!(rises_at(&times, &scores, &thresholds, 0.6), [60.0, 160.0]);
        assert_eq!(rises_at(&times, &scores, &thresholds, 0.85), [160.0]);
        assert!(rises_at(&times, &scores, &thresholds, 0.95).is_empty());
        let sweep = sweep_of(&times, &scores, &thresholds);
        assert_eq!(sweep.first().map(|p| p.threshold), Some(0.3));
        assert_eq!(sweep.last().map(|p| p.threshold), Some(0.99));
        assert_eq!(
            sweep.len(),
            18,
            "0.30 to 0.95 by 0.05, then 0.96 to 0.99 by 0.01"
        );
        assert!(sweep.windows(2).all(|w| w[0].threshold < w[1].threshold));
    }

    use super::*;

    fn pair() -> Pair {
        // Pulse at 0, 40, 80 ms; motion at 20, 60 ms. The recorder labelled 40-80 ms pinch; 80 ms carries a manual fist.
        dataset_files::parse_pair_with(
            &format!(
                "{}\n1000000000,1,1,2,3,0,,\n1040000000,2,1,2,3,0,pinch,\n1080000000,3,1,2,3,0,pinch,fist\n",
                dataset_files::ppg_header()
            ),
            &format!(
                "{}\n1020000000,4,0.1,0.2,0.3,0,0,0,1,0,0,0,,\n1060000000,5,0.1,,0.3,0,0,0,1,0,0,0,pinch,\n",
                dataset_files::imu_header()
            ),
            false,
        )
        .unwrap()
    }

    #[test]
    fn full_export_keeps_original_evidence_and_current_manual_labels() {
        let root = std::env::temp_dir().join(format!("full-export-{}", uuid::Uuid::new_v4()));
        let original = root.join("original");
        let current = root.join("current");
        let output = root.join("output");
        for dir in [&original, &current, &output] {
            fs::create_dir_all(dir).unwrap();
        }
        let names = [
            "raw.csv",
            "recording.json",
            "annotations.json",
            "hand_landmarks.csv",
            "hand_landmarks_2.csv",
            "clock_sync.csv",
            "ppg_clock.csv",
        ];
        for name in names {
            fs::write(original.join(name), format!("original {name}")).unwrap();
        }
        fs::write(
            current.join("hand_landmarks.csv"),
            "already aligned landmarks",
        )
        .unwrap();
        fs::write(current.join("dataset.json"), "source metadata").unwrap();
        fs::write(output.join("ppg.csv"), "labelled pulse").unwrap();
        fs::write(output.join("dataset.json"), "updated export metadata").unwrap();
        let intervals = vec![ManualInterval {
            start_ms: 0.0,
            end_ms: 40.0,
            label: "pinch".into(),
        }];
        copy_export_evidence(&[original, current], &output, &intervals).unwrap();
        for name in names {
            let expected = if name == "hand_landmarks.csv" {
                "already aligned landmarks".to_string()
            } else {
                format!("original {name}")
            };
            assert_eq!(fs::read_to_string(output.join(name)).unwrap(), expected);
        }
        assert_eq!(
            fs::read_to_string(output.join("ppg.csv")).unwrap(),
            "labelled pulse"
        );
        assert_eq!(
            fs::read_to_string(output.join("dataset.json")).unwrap(),
            "updated export metadata"
        );
        assert_eq!(
            fs::read_to_string(output.join("source_dataset.json")).unwrap(),
            "source metadata"
        );
        let labels: Vec<ManualInterval> =
            serde_json::from_str(&fs::read_to_string(output.join("manual_labels.json")).unwrap())
                .unwrap();
        assert_eq!(labels, intervals);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn saving_original_updates_both_streams_preserves_evidence_and_can_restore() {
        let dir = std::env::temp_dir().join(format!("manual-save-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let original = pair();
        fs::write(dir.join(dataset_files::PPG_FILE), &original.ppg_csv).unwrap();
        fs::write(dir.join(dataset_files::IMU_FILE), &original.imu_csv).unwrap();
        fs::write(dir.join("hand_landmarks.csv"), "camera evidence").unwrap();
        let (ppg, imu) = with_manual(
            &original,
            &[ManualInterval {
                start_ms: 0.0,
                end_ms: 80.0,
                label: "fist".into(),
            }],
        )
        .unwrap();
        let labelled = dataset_files::parse_pair_with(&ppg, &imu, false).unwrap();
        let backup = replace_manual_files(&dir, &labelled).unwrap();
        let reopened = pair_at(&dir).unwrap();
        assert_eq!(reopened.ppg_csv, ppg);
        assert_eq!(reopened.imu_csv, imu);
        assert_eq!(
            fs::read_to_string(dir.join("hand_landmarks.csv")).unwrap(),
            "camera evidence"
        );
        restore_manual_files(&backup).unwrap();
        assert_eq!(pair_at(&dir).unwrap().ppg_csv, original.ppg_csv);
        // Single CSV sources are updated in place too.
        let single = dir.join("session.csv");
        fs::write(
            &single,
            dataset_files::merge_to_single(&original.ppg_csv, &original.imu_csv).unwrap(),
        )
        .unwrap();
        replace_manual_files(&single, &labelled).unwrap();
        assert_eq!(pair_at(&single).unwrap().ppg_csv, ppg);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_recording_is_shown_as_columns_over_time_with_its_label_and_manual_spans() {
        let shown = view(
            &pair(),
            "session".into(),
            LabellingSource::File { path: "x".into() },
        )
        .unwrap();
        assert_eq!(shown.duration_ms, 80.0);
        assert_eq!(shown.ppg.times_ms, [0.0, 40.0, 80.0]);
        assert_eq!(shown.imu.times_ms, [20.0, 60.0]);
        let names: Vec<&str> = shown.imu.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names[..3], ["accel_x", "accel_y", "accel_z"]);
        assert_eq!(names.len(), 10, "no timestamp, sequence or labels");
        assert_eq!(
            shown.imu.columns[1].values,
            [Some(0.2), None],
            "a blank cell stays blank"
        );
        assert_eq!(
            shown.label_intervals,
            [ManualInterval {
                start_ms: 40.0,
                end_ms: 80.0,
                label: "pinch".into()
            }]
        );
        assert_eq!(
            shown.manual_intervals,
            [ManualInterval {
                start_ms: 80.0,
                end_ms: 80.0,
                label: "fist".into()
            }]
        );
    }

    #[test]
    fn manual_spans_label_every_row_of_both_files_inside_them_and_change_nothing_else() {
        let span = |start_ms: f64, end_ms: f64, label: &str| ManualInterval {
            start_ms,
            end_ms,
            label: label.into(),
        };
        // fist over 10-50 ms, then "nothing here" over 50-70 ms; the later span wins where they meet.
        let (ppg, imu) = with_manual(
            &pair(),
            &[span(10.0, 50.0, "fist"), span(50.0, 70.0, NO_LABEL)],
        )
        .unwrap();
        let manual = |text: &str| -> Vec<String> {
            text.lines()
                .skip(1)
                .map(|l| l.rsplit(',').next().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            manual(&ppg),
            ["", "fist", ""],
            "the hand label the file had at 80 ms is replaced by the spans"
        );
        assert_eq!(manual(&imu), ["fist", "-"]);
        assert!(ppg.contains("\n1040000000,2,1,2,3,0,pinch,fist\n"));
        let saved = dataset_files::parse_pair(&ppg, &imu).unwrap();
        assert_eq!(
            saved.labels,
            ["fist", "pinch"],
            "the 80 ms row trains on its pinch again"
        );
        // A span that is not a label, or runs backwards, is refused.
        assert!(with_manual(&pair(), &[span(0.0, 10.0, "a,b")]).is_err());
        assert!(with_manual(&pair(), &[span(10.0, 0.0, "fist")]).is_err());
    }

    /// A one-off check on a real recording: `LABELLING_E2E_SOURCE` (a Model Lab recording folder, a dataset folder or CSV).
    #[test]
    #[ignore = "one-off: set LABELLING_E2E_SOURCE"]
    fn a_real_recording_opens_takes_hand_labels_and_round_trips() {
        let path = PathBuf::from(std::env::var("LABELLING_E2E_SOURCE").unwrap());
        let pair = pair_at(&path).unwrap();
        let shown = view(
            &pair,
            "real".into(),
            LabellingSource::File {
                path: path.display().to_string(),
            },
        )
        .unwrap();
        let (ppg_rows, imu_rows) = (shown.ppg.times_ms.len(), shown.imu.times_ms.len());
        println!(
            "{ppg_rows} pulse and {imu_rows} motion rows over {:.1} s; {} recorded spans, {} hand spans",
            shown.duration_ms / 1000.0,
            shown.label_intervals.len(),
            shown.manual_intervals.len()
        );
        // Label the middle tenth "fist" and the first second "nothing here".
        let middle = shown.duration_ms / 2.0;
        let spans = [
            ManualInterval {
                start_ms: 0.0,
                end_ms: 1000.0,
                label: NO_LABEL.into(),
            },
            ManualInterval {
                start_ms: middle,
                end_ms: middle + shown.duration_ms / 10.0,
                label: "fist".into(),
            },
        ];
        let (ppg, imu) = with_manual(&pair, &spans).unwrap();
        let labelled = dataset_files::parse_pair_with(&ppg, &imu, false).unwrap();
        assert_eq!(
            (labelled.ppg_rows, labelled.imu_rows),
            (ppg_rows, imu_rows),
            "no row lost or added"
        );
        let reopened = view(
            &labelled,
            "again".into(),
            LabellingSource::File {
                path: String::new(),
            },
        )
        .unwrap();
        assert_eq!(
            reopened.manual_intervals.len(),
            2,
            "{:?}",
            reopened.manual_intervals
        );
        assert_eq!(
            reopened.label_intervals, shown.label_intervals,
            "the recorded labels are untouched"
        );
        let single = dataset_files::merge_to_single(&ppg, &imu).unwrap();
        let back = dataset_files::split_legacy_with(&single, false).unwrap();
        // The rows come back exactly; of the `#` lines only `# label:` is kept, as for any single file read back.
        let rows = |text: &str| {
            text.lines()
                .filter(|l| !l.starts_with('#'))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (rows(&back.ppg_csv), rows(&back.imu_csv)),
            (rows(&ppg), rows(&imu)),
            "the one-file export splits back into the same rows"
        );
        println!(
            "hand spans after a round trip: {:?}",
            reopened.manual_intervals
        );
    }

    /// A one-off check with real models: `LABELLING_E2E_BUNDLE` (a trained bundle) or `LABELLING_E2E_MODEL_LAB` (the app's
    /// model-lab folder, for its active models), and `LABELLING_E2E_SOURCE` (a recording).
    #[test]
    #[ignore = "one-off: set LABELLING_E2E_BUNDLE (or LABELLING_E2E_MODEL_LAB) and LABELLING_E2E_SOURCE"]
    fn the_active_models_replay_a_real_recording() {
        let models = if let Ok(bundle) = std::env::var("LABELLING_E2E_BUNDLE") {
            // A bundle the trainer made, approved here as the registry would.
            use model_lab_core::{
                LifecycleState, ModelOrigin, ModelVersion, ModelVersionId, ProjectId,
            };
            let bundle =
                label_inference::validate_bundle(std::path::Path::new(&bundle), None).unwrap();
            let mut version = ModelVersion::new(
                ModelVersionId::new("e2e-v1").unwrap(),
                ProjectId::new("p-e2e").unwrap(),
                bundle.manifest.target_label.clone(),
                ModelOrigin::Imported,
                true,
                Some(bundle.model_sha256.clone()),
                "models/e2e".into(),
                bundle.manifest.input_contract(),
                bundle.manifest.threshold_config(),
                bundle.manifest.quality,
                "2026-10-24T00:00:00Z",
            )
            .unwrap();
            version.state = LifecycleState::Active;
            vec![label_inference::LoadedModel::load(bundle, &version).unwrap()]
        } else {
            let dir = PathBuf::from(std::env::var("LABELLING_E2E_MODEL_LAB").unwrap());
            let registry = model_lab_core::load_registry_file(&dir.join("registry-v2.json"))
                .unwrap()
                .unwrap();
            let (models, failures) = label_inference::load_active_models(&registry, &dir);
            assert!(failures.is_empty(), "{failures:?}");
            models
        };
        assert!(!models.is_empty(), "no active model");
        let pair = pair_at(&PathBuf::from(
            std::env::var("LABELLING_E2E_SOURCE").unwrap(),
        ))
        .unwrap();
        let started = std::time::Instant::now();
        for model in replay(&pair, models).unwrap() {
            println!(
                "{} ({}): {} decisions, highest score {:.2}, threshold {}, {} detections at {:?} ms; rejections {:?}; {:.1} s",
                model.label,
                model.version,
                model.scores.len(),
                model.scores.iter().copied().fold(0.0, f64::max),
                model.threshold,
                model.detections.len(),
                model
                    .detections
                    .iter()
                    .map(|d| d.start_ms.round())
                    .collect::<Vec<_>>(),
                model.rejections,
                started.elapsed().as_secs_f64()
            );
            assert!(model.scores.len() > 1000);
        }
    }

    /// The pulse + motion trees fixture on its test trace, replayed in 3 s parts each warmed up for 12 s (more than its 5.6 s
    /// history): the same as one pass, scores, detections and all.
    #[test]
    fn a_replay_in_parts_is_the_one_pass_replay() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../crates/label-inference/tests/fixtures/ppg_imu_onset_100hz_bundle");
        let expected: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("expected.json")).unwrap()).unwrap();
        let mut ppg = dataset_files::ppg_header();
        for (i, r) in expected["samples"].as_array().unwrap().iter().enumerate() {
            ppg += &format!("\n{},{},{},{},{},0,,", r[0].as_u64().unwrap(), i, r[1], r[2], r[3]);
        }
        let mut imu = dataset_files::imu_header();
        for (i, r) in expected["motion"].as_array().unwrap().iter().enumerate() {
            imu += &format!("\n{},{},{},{},{},{},{},{},1,0,0,0,,", r[0].as_u64().unwrap(), i, r[1], r[2], r[3], r[4], r[5], r[6]);
        }
        let pair = dataset_files::parse_pair_with(&format!("{ppg}\n"), &format!("{imu}\n"), false).unwrap();
        let load = || {
            use model_lab_core::{LifecycleState, ModelOrigin, ModelVersion, ModelVersionId, ProjectId};
            let bundle = label_inference::validate_bundle(&dir, None).map_err(|e| e.to_string())?;
            let mut version = ModelVersion::new(
                ModelVersionId::new("trees-fixture").unwrap(),
                ProjectId::new("p").unwrap(),
                bundle.manifest.target_label.clone(),
                ModelOrigin::Imported,
                true,
                Some(bundle.model_sha256.clone()),
                "models/fixture".into(),
                bundle.manifest.input_contract(),
                bundle.manifest.threshold_config(),
                bundle.manifest.quality,
                "2026-11-26T00:00:00Z",
            )
            .unwrap();
            version.thresholds.activation = 0.5;
            version.thresholds.release = 0.4;
            version.state = LifecycleState::Active;
            Ok(vec![label_inference::LoadedModel::load(bundle, &version).unwrap()])
        };
        let one = replay(&pair, load().unwrap()).unwrap();
        assert!(one[0].times_ms.len() > 250 && !one[0].detections.is_empty(), "the trace has decisions and detections: {} decisions, {} detections, top {:?}, rejections {:?}", one[0].times_ms.len(), one[0].detections.len(), one[0].scores.iter().copied().fold(0.0, f64::max), one[0].rejections);
        let parts = replay_in_parts_of(&pair, &load, 3_000_000_000, 8, 12_000_000_000).unwrap();
        assert_eq!(one, parts);
    }

    /// The parallel replay against the one pass on real recordings with the app's active models: `LABELLING_E2E_MODEL_LAB`
    /// (the app's model-lab folder) and `LABELLING_E2E_SOURCES` (recording folders, separated by `;`). They must be equal.
    #[test]
    #[ignore = "one-off: set LABELLING_E2E_MODEL_LAB and LABELLING_E2E_SOURCES"]
    fn the_parts_replay_exactly_what_one_pass_does() {
        let dir = PathBuf::from(std::env::var("LABELLING_E2E_MODEL_LAB").unwrap());
        let registry = model_lab_core::load_registry_file(&dir.join("registry-v2.json")).unwrap().unwrap();
        let load = || {
            let (models, failures) = label_inference::load_active_models(&registry, &dir);
            assert!(failures.is_empty(), "{failures:?}");
            Ok(models)
        };
        for source in std::env::var("LABELLING_E2E_SOURCES").unwrap().split(';') {
            let pair = pair_at(&PathBuf::from(source)).unwrap();
            let started = std::time::Instant::now();
            let one = replay(&pair, load().unwrap()).unwrap();
            let one_s = started.elapsed().as_secs_f64();
            let started = std::time::Instant::now();
            let parts = replay_in_parts(&pair, &load).unwrap();
            let parts_s = started.elapsed().as_secs_f64();
            // Many short parts too: more boundaries for a detection or a gap to fall across.
            assert_eq!(one, replay_in_parts_of(&pair, &load, 20_000_000_000, 64, PART_WARM_UP_NS).unwrap(), "{source} in 20 s parts");
            for (a, b) in one.iter().zip(&parts) {
                assert_eq!(a.times_ms.len(), b.times_ms.len(), "{}: decisions", a.label);
                assert_eq!(a.detections, b.detections, "{}: detections", a.label);
                assert_eq!(a.rejections, b.rejections, "{}: rejections", a.label);
            }
            assert_eq!(one, parts, "{source}");
            println!(
                "{source}: one pass {one_s:.1} s, in parts {parts_s:.1} s; {} decisions, {} detections",
                one[0].times_ms.len(),
                one.iter().map(|m| m.detections.len()).sum::<usize>()
            );
        }
    }

    #[test]
    fn an_export_as_one_file_holds_both_labels_and_splits_back_into_the_same_files() {
        let span = ManualInterval {
            start_ms: 0.0,
            end_ms: 30.0,
            label: "fist".into(),
        };
        let (ppg, imu) = with_manual(&pair(), &[span]).unwrap();
        let single = dataset_files::merge_to_single(&ppg, &imu).unwrap();
        assert!(
            single
                .lines()
                .next()
                .unwrap()
                .ends_with("contact_quality,label,manual_label")
        );
        let back = dataset_files::split_legacy(&single).unwrap();
        assert_eq!((back.ppg_csv, back.imu_csv), (ppg, imu));
    }
}
