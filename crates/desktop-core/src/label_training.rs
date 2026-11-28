//! Trains a label's PPG + IMU pinch-start model from recordings you imported.
//!
//! Everything that has to be recorded and cannot change afterwards is decided here, in Rust, and sealed in the model
//! registry before anything runs (see `label_inference::begin_run`): which recordings train and which test, and what each
//! label means. The model itself is fixed: it reads the pulse sensor through the multi-scale z-score derivatives and the
//! motion sensors through window summaries (`label_inference::pinch_start_contract`), is an ExtraTrees ensemble, and
//! detects on the top of its score's climb (the peak trigger). The trainer (`tools/label-trainer`, run with
//! `uv`) is only told what to do, trains, tests on the recordings held out for it, and writes a bundle. The bundle then goes
//! through the same validation as an imported one and is recorded as a Draft that came from this run: a deployable one,
//! or, when it did not pass the checks for going live, a monitor-only one, which can run but never act. Nothing is
//! approved or activated by training.
//!
//! Training is a development workflow: it needs `uv` on the PATH and a repository checkout. Running a model needs
//! neither.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::host::{Host, State};
use chrono::{SecondsFormat, Utc};
use label_inference::{
    RecordingInfo, RunPlan, begin_run, cnn_contract_100, cnn_v2_contract, complete_run, fail_run,
    monitor_only_run, pinch_start_contract, plan_split_sessions_among, stage_bundle,
    trainer_backend,
};
use model_lab_core::{
    ArtifactRef, ExampleRole, InputContract, LabelId, LabelMapping, QualityRules, RecordingId,
    RunId, TrainerConfig,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tracing::warn;
use uuid::Uuid;

use crate::dataset_files;
use crate::label_runtime::LabelRuntimeHost;
use crate::model_lab::{
    DatasetSummary, MODEL_LAB_DIR_NAME, dataset_csv_path, dataset_sha, datasets_dir, load_index,
};

pub const LABEL_TRAINING_EVENT: &str = "label-training-event";
const RUNS_DIR: &str = "training-runs";
const TRAINER_PROJECT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/label-trainer");
const SPEC_VERSION: u32 = 1;
/// How far the labels may be moved in time, in milliseconds either way (the trainer's `MAX_LABEL_OFFSET_MS`).
const MAX_LABEL_OFFSET_MS: i32 = 1500;
/// The model the app trains unless asked for another (the trainer's `BACKEND`): trees on PPG and motion summaries.
pub(crate) const BACKEND: &str = "ppg-onset-trees";
/// The CNN on the last second of motion and pulse (the trainer's `CNN_BACKEND`). Training it needs PyTorch, which the
/// trainer's `cnn` extra installs.
pub(crate) const CNN_BACKEND: &str = "ppg-imu-cnn";
/// The v2 CNN (the trainer's `CNN_V2_BACKEND`): one branch per sensor, the accelerometer's jerk envelope, noise-overlay
/// training and a peak gate (docs/research/artifacts/pinch-cnn-v2-2026-11). A model type of its own beside the CNN: the
/// CNN and its versions are unchanged. Needs PyTorch too.
pub(crate) const CNN_V2_BACKEND: &str = "ppg-imu-cnn-v2";
/// The v3 CNN (the trainer's `CNN_V3_BACKEND`): many gestures in one network, from your recordings and other people's,
/// which may have no pulse (docs/architecture/cnn-v3-design.md). A model type of its own: v1 and v2 are unchanged.
pub(crate) const CNN_V3_BACKEND: &str = "ppg-imu-cnn-v3";
/// The trees' seed (the research's).
const SEED: u32 = 17;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainRequest {
    /// The label to train a model for.
    pub label: String,
    pub dataset_ids: Vec<String>,
    /// Labels in those recordings that count as "not the target".
    pub negatives: Vec<String>,
    /// Labels in those recordings to leave out entirely.
    pub excludes: Vec<String>,
    /// Also retrain on less data and on all but one recording, to see how far the score can be trusted. Slower.
    #[serde(default)]
    pub research: bool,
    /// Moves the labels later in time by this many milliseconds (earlier when negative), for when the camera marked a hold
    /// a little before or after the signal showed it. From -1500 to 1500; absent or 0 leaves them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_offset_ms: Option<i32>,
    /// Which model to train: [`BACKEND`] (absent) or [`CNN_BACKEND`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Train again with the moments the model fired by mistake on its training recordings (everyday noise teaches most).
    #[serde(default)]
    pub hard_negatives: bool,
    /// A training plan for the CNN: it trains through these in order. Absent or empty trains on everything at once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageRequest>,
    /// A trained v2 CNN (its model version id) to continue training from instead of starting from scratch. The
    /// recordings it trained on can then only train, never test, and it is replayed on the new model's test to compare.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_from: Option<String>,
    /// CNN v2 only: the other gestures one network learns with `label` (a multi-gesture model). Each gets its own model,
    /// all reading the one network, split alike and trained in one run of the trainer. Empty: `label` alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gestures: Vec<String>,
    /// CNN v2 only: the rate its grid reads the motion and pulse at, one of [`V2_RATES`]. Absent: [`MOTION_HZ`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_hz: Option<u32>,
    /// CNN v3 only: labels that train as one of its gestures, by that gesture (`snap_fingers: [ow_snap]`): one gesture from
    /// two sources. The trainer reads them as the gesture.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge: BTreeMap<String, Vec<String>>,
}

/// At most this many gestures in one multi-gesture model (the trainer's `MAX_GESTURES`).
pub const MAX_GESTURES: usize = 6;
/// At most this many in one v3 CNN (the trainer's `cnn_v3.MAX_GESTURES`).
pub const MAX_GESTURES_V3: usize = 64;

/// A v2 CNN to continue training from, as the trainer is told of it (`startFrom`).
#[derive(Debug, Clone, PartialEq)]
struct StartPoint {
    version_id: String,
    name: String,
    /// Its model file.
    model: PathBuf,
    /// The cut-off and gate it runs at now, to replay it as it runs.
    threshold: f64,
    gate_min_jerk: Option<f64>,
    /// The recordings it trained on (its manifest's `provenance.trainRecordings`).
    trained_on: Vec<String>,
    /// The rate it reads at (its manifest's `preprocessing.motionHz`): the model continuing from it must read the same.
    motion_hz: u32,
}

/// A model a run can continue from, for the Train panel's choice.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StartPointView {
    pub version_id: String,
    pub name: String,
    pub created_at: String,
    /// The recordings it trained on that are still in Model Lab: chosen again, it keeps what it learnt from them.
    pub trained_on: Vec<String>,
    /// How many of the recordings it trained on are no longer in Model Lab.
    pub missing: usize,
    /// The rate it reads at: a model continuing from it trains at the same.
    pub motion_hz: u32,
}

/// The model version `version_id` as a model to continue from: a v2 CNN for `target` whose manifest says what it
/// trained on and whose model file is the one registered. `lab` is the model-lab directory.
fn start_point(
    registry: &model_lab_core::Registry,
    lab: &Path,
    version_id: &str,
    target: &str,
) -> Result<StartPoint, String> {
    let version = registry
        .versions
        .values()
        .find(|v| v.id.as_str() == version_id)
        .ok_or_else(|| format!("there is no model '{version_id}' to continue from"))?;
    let name = version
        .name
        .clone()
        .unwrap_or_else(|| version.id.to_string());
    if version.label.as_str() != target {
        return Err(format!(
            "{name} detects '{}', not '{target}', so a {target} model cannot continue from it",
            version.label
        ));
    }
    let dir = lab.join(&version.artifact_dir);
    let manifest: serde_json::Value = fs::read(dir.join("manifest.json"))
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .map_err(|e| format!("{name}'s manifest could not be read: {e}"))?;
    if manifest["provenance"]["backend"].as_str() != Some(CNN_V2_BACKEND)
        || manifest["model"]["format"].as_str() != Some("cnn-branches")
    {
        return Err(format!(
            "{name} is not a v2 CNN: only a v2 CNN can be trained on from where it is"
        ));
    }
    let file = manifest["model"]["file"]
        .as_str()
        .filter(|f| !f.is_empty() && !f.contains('/') && !f.contains('\\') && *f != "..")
        .ok_or_else(|| format!("{name}'s manifest names no model file"))?;
    let model = dir.join(file);
    let sha = sha256_of_file(&model).map_err(|e| format!("{name}'s model file: {e}"))?;
    if version
        .model_sha256
        .as_deref()
        .is_some_and(|registered| registered != sha)
    {
        return Err(format!(
            "{name}'s model file is not the one registered, so it is not continued from"
        ));
    }
    let trained_on: Vec<String> = manifest["provenance"]["trainRecordings"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if trained_on.is_empty() {
        return Err(format!(
            "{name} does not say which recordings it trained on, so the new model could be tested on them: train it from scratch"
        ));
    }
    Ok(StartPoint {
        version_id: version.id.to_string(),
        name,
        model,
        threshold: version.thresholds.activation,
        gate_min_jerk: manifest["preprocessing"]["gate"]["minJerk"].as_f64(),
        trained_on,
        motion_hz: manifest["preprocessing"]["motionHz"]
            .as_u64()
            .map_or(MOTION_HZ, |hz| hz as u32),
    })
}

/// The models a `target` model can continue from, newest first: its v2 CNNs that pass [`start_point`].
fn start_points(
    registry: &model_lab_core::Registry,
    lab: &Path,
    target: &str,
    datasets: &[DatasetSummary],
) -> Vec<StartPointView> {
    let mut views: Vec<StartPointView> = registry
        .versions
        .values()
        .filter(|v| v.label.as_str() == target)
        .filter_map(|v| {
            let point = start_point(registry, lab, v.id.as_str(), target).ok()?;
            let (here, gone): (Vec<String>, Vec<String>) = point
                .trained_on
                .iter()
                .cloned()
                .partition(|id| datasets.iter().any(|d| &d.id == id));
            Some(StartPointView {
                version_id: point.version_id,
                name: point.name,
                created_at: v.created_at.clone(),
                trained_on: here,
                missing: gone.len(),
                motion_hz: point.motion_hz,
            })
        })
        .collect();
    views.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    views
}

/// The v2 CNNs a model for `label` can continue training from (`TrainRequest::start_from`).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn list_training_start_points(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    label: String,
) -> Result<Vec<StartPointView>, String> {
    let lab = model_lab_dir(&app)?;
    let index = load_index(&app);
    host.with_store(|store| {
        Ok(start_points(
            store.registry(),
            &lab,
            &label,
            &index.datasets,
        ))
    })
}

/// One step of a training plan: the recordings it trains on, whether it also rehearses the earlier stages' recordings,
/// and how many passes it makes (the trainer's default when absent).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StageRequest {
    pub name: String,
    pub dataset_ids: Vec<String>,
    #[serde(default = "rehearse_by_default")]
    pub rehearse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epochs: Option<u32>,
}

fn rehearse_by_default() -> bool {
    true
}

/// A training plan's limits (the trainer's `MAX_STAGES`, `MAX_STAGE_EPOCHS`).
pub const MAX_STAGES: usize = 8;
pub const MAX_STAGE_EPOCHS: u32 = 50;
const MAX_STAGE_NAME: usize = 60;

/// Checks a request's training plan: the CNN only, at most [`MAX_STAGES`], each stage named, with recordings the request
/// chose and a sensible number of passes, and every chosen recording in some stage.
fn check_stages(request: &TrainRequest, backend: &str) -> Result<Vec<StageRequest>, String> {
    if request.stages.is_empty() {
        return Ok(Vec::new());
    }
    if backend != CNN_BACKEND {
        return Err("only the CNN can train in stages; choose the CNN, or remove the plan".into());
    }
    if request.stages.len() > MAX_STAGES {
        return Err(format!("a training plan has at most {MAX_STAGES} stages"));
    }
    let chosen: BTreeSet<&String> = request.dataset_ids.iter().collect();
    let mut staged = BTreeSet::new();
    let mut stages = Vec::new();
    for (number, stage) in request.stages.iter().enumerate().map(|(i, s)| (i + 1, s)) {
        let name = stage.name.trim();
        let name = if name.is_empty() {
            format!("Stage {number}")
        } else {
            name.chars().take(MAX_STAGE_NAME).collect()
        };
        if stage.dataset_ids.is_empty() {
            return Err(format!(
                "stage {number} ({name}) has no recordings: add some, or remove the stage"
            ));
        }
        if let Some(outside) = stage.dataset_ids.iter().find(|id| !chosen.contains(id)) {
            return Err(format!(
                "stage {number} ({name}) names '{outside}', which is not among the chosen recordings"
            ));
        }
        if let Some(epochs) = stage.epochs
            && !(1..=MAX_STAGE_EPOCHS).contains(&epochs)
        {
            return Err(format!(
                "stage {number} ({name}) must train for 1 to {MAX_STAGE_EPOCHS} passes"
            ));
        }
        staged.extend(stage.dataset_ids.iter());
        let mut ids = Vec::new();
        for id in &stage.dataset_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        stages.push(StageRequest {
            name,
            dataset_ids: ids,
            rehearse: stage.rehearse,
            epochs: stage.epochs,
        });
    }
    if let Some(missing) = chosen.iter().find(|id| !staged.contains(*id)) {
        return Err(format!(
            "'{missing}' is chosen but in no stage: put it in one, or leave it out"
        ));
    }
    Ok(stages)
}

/// The plan as the trainer reads it: each stage's recordings less those held out for evaluation, and the stages left
/// with none dropped (the evaluation recordings are never trained on).
fn spec_stages(stages: &[StageRequest], train: &BTreeSet<String>) -> Vec<serde_json::Value> {
    stages
        .iter()
        .filter_map(|stage| {
            let recordings: Vec<&String> = stage.dataset_ids.iter().filter(|id| train.contains(*id)).collect();
            (!recordings.is_empty()).then(|| {
                let mut value = serde_json::json!({ "name": stage.name, "recordings": recordings, "rehearse": stage.rehearse });
                if let Some(epochs) = stage.epochs {
                    value["epochs"] = serde_json::json!(epochs);
                }
                value
            })
        })
        .collect()
}

/// The rate of the grid the models this app trains read the motion (and, for the CNN, the pulse) on: the watch's full
/// rate. The trainer is told it, its manifest says it, and the runtime reads the same (`preprocessing.motionHz`).
pub const MOTION_HZ: u32 = 100;
/// The rates a v2 CNN can be trained at (the trainer's `cnn_input.V2_RATES`): the same 1 s seen and 10 s scaled
/// against, at a quarter, half or all of the watch's motion rate. 25 Hz is the pulse's own rate.
pub const V2_RATES: [u32; 3] = [25, 50, 100];

/// The rate a request trains at: [`MOTION_HZ`] unless a v2 CNN names one of [`V2_RATES`].
fn check_motion_hz(request: &TrainRequest, backend: &str) -> Result<u32, String> {
    match request.motion_hz {
        None => Ok(MOTION_HZ),
        Some(hz) if hz == MOTION_HZ => Ok(hz),
        Some(_) if backend != CNN_V2_BACKEND => {
            Err("only a v2 CNN can be trained at another rate: choose CNN v2".into())
        }
        Some(hz) if V2_RATES.contains(&hz) => Ok(hz),
        Some(hz) => Err(format!("a v2 CNN trains at 25, 50 or 100 Hz, not {hz} Hz")),
    }
}

/// Every trainer backend this app trains with. The start-up purge in `label_runtime` keeps the runs and models whose inputs
/// are what one of these reads, so a backend added to `method_named` without being listed here would have its models
/// deleted at the next start (the CNN v2's were, until it was listed; a test there checks every entry).
pub(crate) const TRAINED_BACKENDS: [&str; 4] =
    [BACKEND, CNN_BACKEND, CNN_V2_BACKEND, CNN_V3_BACKEND];

/// What a model trained with `backend` reads, or None for a backend this app does not train with.
pub(crate) fn trained_contract(backend: &str) -> Option<InputContract> {
    method_named(Some(backend))
        .ok()
        .map(|(_, contract)| contract)
}

/// Every input contract a model trained with `backend` can have: one per rate it trains at ([`V2_RATES`] for the v2
/// CNN). The start-up purge keeps all of them, or a model trained at another rate would be set aside at the next start.
pub(crate) fn trained_contracts(backend: &str) -> Vec<InputContract> {
    if backend == CNN_V2_BACKEND {
        V2_RATES
            .iter()
            .map(|&hz| label_inference::cnn_v2_contract_at(hz))
            .collect()
    } else {
        trained_contract(backend).into_iter().collect()
    }
}

/// The trainer backend a request asks for, and what its model reads.
fn method_of(request: &TrainRequest) -> Result<(&'static str, InputContract), String> {
    method_named(request.method.as_deref())
}

/// The trainer backend named (the trees when none is), and what its model reads.
fn method_named(method: Option<&str>) -> Result<(&'static str, InputContract), String> {
    match method {
        // The trees' motion features keep their names at 100 Hz, so their contract is the same.
        None | Some(BACKEND) => Ok((BACKEND, pinch_start_contract())),
        Some(CNN_BACKEND) => Ok((CNN_BACKEND, cnn_contract_100())),
        Some(CNN_V2_BACKEND) => Ok((CNN_V2_BACKEND, cnn_v2_contract())),
        Some(CNN_V3_BACKEND) => Ok((CNN_V3_BACKEND, label_inference::cnn_v3_contract())),
        Some(other) => Err(format!("there is no training method '{other}'")),
    }
}

/// A request checked against the recordings it names.
#[derive(Debug)]
struct Checked {
    target: LabelId,
    mapping: LabelMapping,
    /// The trainer backend.
    backend: &'static str,
    input: InputContract,
    recordings: Vec<RecordingInfo>,
    research: bool,
    hard_negatives: bool,
    /// The training plan, checked (`check_stages`); empty trains on everything at once.
    stages: Vec<StageRequest>,
    label_offset_ms: i32,
    /// How each recording's labels were timed, for the trainer to judge on the trusted ones (`label_timing_of`).
    label_timing: BTreeMap<String, &'static str>,
    /// Recordings that hold one session (they share watch samples, as misses saved seconds apart do), set by set, each in
    /// the order its samples begin: a set stays on one side of the split. Filled by `recordings_for`.
    sessions: Vec<Vec<RecordingId>>,
    /// For a recording whose start is also in an earlier one of its session: the watch time (ns) up to which that earlier
    /// one already has its moments. The trainer takes its decisions only after it, so no moment counts twice; the earlier
    /// samples are still there as history.
    decide_from_ns: BTreeMap<String, i64>,
    /// The model this run continues from (`TrainRequest::start_from`), set by `recordings_for`.
    start_from: Option<StartPoint>,
    /// Recordings that may train but never test: those the model continued from trained on.
    train_only: Vec<RecordingId>,
    /// A multi-gesture model's gestures, `target` first; empty for one gesture.
    gestures: Vec<LabelId>,
    /// The rate the model reads at (`check_motion_hz`).
    motion_hz: u32,
    /// The label columns each recording trains from, in order, by its group (`group_settings`), set by `recordings_for`.
    /// A recording not listed trains as runs did before groups had a setting: hand label, then recorded.
    label_columns: BTreeMap<String, Vec<String>>,
    /// CNN v3: the labels that train as each gesture (`check_merge`).
    merge: BTreeMap<String, Vec<String>>,
}

impl Checked {
    /// The gestures the split must give both sides: a multi-gesture model's, or the target alone.
    fn split_targets(&self) -> Vec<LabelId> {
        if self.gestures.is_empty() {
            vec![self.target.clone()]
        } else {
            self.gestures.clone()
        }
    }
}

fn label_id(raw: &str) -> Result<LabelId, String> {
    LabelId::new(raw).map_err(|e| e.to_string())
}

/// Checks the request and turns it into the sealed decisions. `sha_of` reads a recording's SHA-256.
fn check_request(
    request: &TrainRequest,
    datasets: &[DatasetSummary],
    sha_of: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Checked, String> {
    let target = label_id(&request.label)?;
    if crate::label_registry::is_standard(&request.label) {
        return Err(format!(
            "'{}' is a standard label, there to show a model what is not a gesture: choose a gesture to train",
            request.label
        ));
    }
    let negatives: Vec<LabelId> = request
        .negatives
        .iter()
        .map(|l| label_id(l))
        .collect::<Result<_, _>>()?;
    let excludes: Vec<LabelId> = request
        .excludes
        .iter()
        .map(|l| label_id(l))
        .collect::<Result<_, _>>()?;
    let mut entries: BTreeMap<LabelId, ExampleRole> = BTreeMap::new();
    entries.insert(target.clone(), ExampleRole::Positive);
    for (labels, role) in [
        (&negatives, ExampleRole::Negative),
        (&excludes, ExampleRole::Exclude),
    ] {
        for label in labels {
            if entries.insert(label.clone(), role).is_some() {
                return Err(format!(
                    "'{label}' is given more than one role (it is the target, a negative or excluded)"
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut recordings = Vec::new();
    for id in &request.dataset_ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let dataset = datasets
            .iter()
            .find(|d| &d.id == id)
            .ok_or_else(|| format!("there is no recording with id '{id}'"))?;
        if dataset.sealed {
            return Err(format!(
                "'{}' is sealed for the final test, so it cannot be trained on. Leave it out, or unseal it in Model Lab (it then stops being an untouched test)",
                dataset.original_filename
            ));
        }
        recordings.push(RecordingInfo {
            id: RecordingId::new(id.clone()).map_err(|e| e.to_string())?,
            sha256: sha_of(id)?,
            labels: dataset
                .effective_labels()
                .iter()
                .map(|l| label_id(l))
                .collect::<Result<_, _>>()?,
        });
    }
    // Two copies of the same data could land one in training and one in the test, which then measures nothing.
    let chosen: Vec<&DatasetSummary> = seen
        .iter()
        .filter_map(|id| datasets.iter().find(|d| &d.id == id))
        .collect();
    for (i, a) in chosen.iter().enumerate() {
        if let Some(b) = chosen[i + 1..]
            .iter()
            .find(|b| a.content_sha.is_some() && b.content_sha == a.content_sha)
        {
            return Err(format!(
                "'{}' and '{}' hold the same data: leave one out (or delete it in Model Lab), or one could be trained on and the other tested on",
                a.original_filename, b.original_filename
            ));
        }
    }
    if recordings.is_empty() {
        return Err("choose at least one recording".into());
    }
    // A stretch left out on the Labelling page is never trained on, whatever the request says of it.
    let left_out = label_id(dataset_files::LEFT_OUT_LABEL)?;
    if recordings.iter().any(|r| r.labels.contains(&left_out)) {
        match entries.get(&left_out) {
            None | Some(ExampleRole::Exclude) => {
                entries.insert(left_out, ExampleRole::Exclude);
            }
            Some(_) => {
                return Err(format!(
                    "'{}' marks stretches left out, so it can only be excluded",
                    dataset_files::LEFT_OUT_LABEL
                ));
            }
        }
    }
    // The standard labels are not the gesture for every model: something else, unless the request leaves them out.
    for (standard, ..) in crate::label_registry::STANDARD_LABELS {
        let id = label_id(standard)?;
        if recordings.iter().any(|r| r.labels.contains(&id)) {
            entries.entry(id).or_insert(ExampleRole::Negative);
        }
    }
    let label_offset_ms = request.label_offset_ms.unwrap_or(0);
    if label_offset_ms.abs() > MAX_LABEL_OFFSET_MS {
        return Err(format!(
            "the label offset must be from -{MAX_LABEL_OFFSET_MS} to {MAX_LABEL_OFFSET_MS} milliseconds, got {label_offset_ms}"
        ));
    }
    let (backend, mut input) = method_of(request)?;
    let stages = check_stages(request, backend)?;
    let gestures = check_gestures(request, backend, &target, &mut entries)?;
    let motion_hz = check_motion_hz(request, backend)?;
    if backend == CNN_V2_BACKEND {
        // What it reads at its rate: the trained bundle is checked against this.
        input = label_inference::cnn_v2_contract_at(motion_hz);
    }
    let label_timing = label_timing_of(&recordings_ids(&recordings), datasets, &target.to_string());
    Ok(Checked {
        target,
        mapping: LabelMapping { entries },
        backend,
        input,
        recordings,
        research: request.research,
        hard_negatives: request.hard_negatives,
        stages,
        label_offset_ms,
        label_timing,
        sessions: Vec::new(),
        decide_from_ns: BTreeMap::new(),
        start_from: None,
        train_only: Vec::new(),
        gestures,
        motion_hz,
        label_columns: BTreeMap::new(),
        merge: request.merge.clone(),
    })
}

/// A multi-gesture request's gestures, checked: CNN v2 only, trained from scratch at once, 2 to [`MAX_GESTURES`]
/// different gestures that are not standard labels, the target first. Each other gesture is "something else" in the
/// target's mapping (each gesture's run then has its own gesture positive). Empty for one gesture.
fn check_gestures(
    request: &TrainRequest,
    backend: &str,
    target: &LabelId,
    entries: &mut BTreeMap<LabelId, ExampleRole>,
) -> Result<Vec<LabelId>, String> {
    if backend == CNN_V3_BACKEND && request.gestures.is_empty() {
        return Err(
            "CNN v3 learns two or more gestures in one model: tick the others it learns".into(),
        );
    }
    if request.gestures.is_empty() {
        if !request.merge.is_empty() {
            return Err("only CNN v3 merges labels into one gesture".into());
        }
        return Ok(Vec::new());
    }
    if backend != CNN_V2_BACKEND && backend != CNN_V3_BACKEND {
        return Err(
            "only CNN v2 and v3 can learn several gestures in one model: choose one of them".into(),
        );
    }
    if request.start_from.is_some() || !request.stages.is_empty() {
        return Err(
            "a multi-gesture model trains from scratch, on everything at once: leave Start from and stages off".into(),
        );
    }
    let mut gestures = vec![target.clone()];
    for raw in &request.gestures {
        let gesture = label_id(raw)?;
        if crate::label_registry::is_standard(raw) {
            return Err(format!(
                "'{raw}' is a standard label, not a gesture to learn"
            ));
        }
        if gestures.contains(&gesture) {
            return Err(format!("'{raw}' is named twice among the gestures"));
        }
        match entries.get(&gesture) {
            Some(ExampleRole::Exclude) => {
                return Err(format!(
                    "'{raw}' is left out, so it cannot also be learnt: give it a role of something else"
                ));
            }
            _ => {
                entries.insert(gesture.clone(), ExampleRole::Negative);
            }
        }
        gestures.push(gesture);
    }
    let most = if backend == CNN_V3_BACKEND {
        MAX_GESTURES_V3
    } else {
        MAX_GESTURES
    };
    if gestures.len() > most {
        return Err(format!("this model learns at most {most} gestures"));
    }
    check_merge(request, backend, &gestures, entries)?;
    Ok(gestures)
}

/// A v3 request's merged labels, checked: each by one of its gestures, none a gesture or merged twice, none left out. Each
/// is "something else" in the mapping, so the recordings holding it can be chosen; the trainer reads it as its gesture.
fn check_merge(
    request: &TrainRequest,
    backend: &str,
    gestures: &[LabelId],
    entries: &mut BTreeMap<LabelId, ExampleRole>,
) -> Result<(), String> {
    if request.merge.is_empty() {
        return Ok(());
    }
    if backend != CNN_V3_BACKEND {
        return Err("only CNN v3 merges labels into one gesture: choose CNN v3".into());
    }
    let mut merged = std::collections::BTreeSet::new();
    for (gesture, labels) in &request.merge {
        let gesture = label_id(gesture)?;
        if !gestures.contains(&gesture) {
            return Err(format!(
                "'{gesture}' is not one of the gestures, so nothing can merge into it"
            ));
        }
        for raw in labels {
            let label = label_id(raw)?;
            if gestures.contains(&label) {
                return Err(format!(
                    "'{raw}' is a gesture of its own, so it cannot also merge into '{gesture}'"
                ));
            }
            if !merged.insert(label.clone()) {
                return Err(format!("'{raw}' is merged into two gestures"));
            }
            if entries.get(&label) == Some(&ExampleRole::Exclude) {
                return Err(format!(
                    "'{raw}' is left out, so it cannot merge into '{gesture}'"
                ));
            }
            entries.insert(label, ExampleRole::Negative);
        }
    }
    Ok(())
}

fn recordings_ids(recordings: &[RecordingInfo]) -> Vec<String> {
    recordings.iter().map(|r| r.id.to_string()).collect()
}

/// "camera" for a recording whose labels the camera marked, "estimated" for one whose labels were estimated from motion,
/// "noGesture" for one with no `target` in it (everyday noise); a recording that says none of these is left out (the trainer
/// counts it as unknown). See `detector_events::timing_of`.
fn label_timing_of(
    ids: &[String],
    datasets: &[DatasetSummary],
    target: &str,
) -> BTreeMap<String, &'static str> {
    ids.iter()
        .filter_map(|id| {
            let dataset = datasets.iter().find(|d| &d.id == id)?;
            match crate::detector_events::timing_of(dataset, target) {
                "unknown" => None,
                timing => Some((id.clone(), timing)),
            }
        })
        .collect()
}

/// Whether new models train only on moments the hand was still before, as the `steadyStartsOnly` setting asks.
fn steady_starts(app: &Host) -> bool {
    app.try_state::<crate::settings::SettingsRuntime>()
        .and_then(|settings| settings.get().ok())
        .is_some_and(|settings| settings.steady_starts_only)
}

/// The spec the trainer reads. Everything in it was decided (and, for the split, sealed) before the trainer started.
fn build_spec(
    checked: &Checked,
    split: &model_lab_core::Split,
    paths: &BTreeMap<String, PathBuf>,
) -> serde_json::Value {
    let ids = |list: &[RecordingId]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
    let labels_with = |role: ExampleRole| {
        checked
            .mapping
            .entries
            .iter()
            .filter(|(_, r)| **r == role)
            .map(|(l, _)| l.to_string())
            .collect::<Vec<_>>()
    };
    serde_json::json!({
        "version": SPEC_VERSION,
        "target": checked.target.to_string(),
        "negatives": labels_with(ExampleRole::Negative),
        "excludes": labels_with(ExampleRole::Exclude),
        "recordings": paths,
        "train": ids(&split.train),
        "evaluation": ids(&split.evaluation),
        "sources": checked.input.sources,
        "backend": checked.backend,
        "seed": SEED,
        "research": checked.research,
        "hardNegatives": checked.hard_negatives,
        "labelOffsetMs": checked.label_offset_ms,
        "labelTiming": checked.label_timing,
        "motionHz": checked.motion_hz,
        // The label columns each recording trains from, in order (`group_settings`), kept with the run.
        "labelColumns": checked.label_columns,
        // Recordings of one session, by the session's first recording, and where each starts deciding (`session_plan`).
        "sessions": checked.sessions.iter().flat_map(|set| set.iter().map(move |id| (id.to_string(), set[0].to_string()))).collect::<BTreeMap<_, _>>(),
        "decideFromNs": checked.decide_from_ns,
        // Train and test only on moments the runtime's steadiness gate would let a gesture start at (`steadiness.py`),
        // when the setting asks for the gate (`steady_starts_only`, set by the caller).
        "steadyStarts": false,
        "stages": spec_stages(&checked.stages, &ids(&split.train).into_iter().collect()),
        "gestures": (!checked.gestures.is_empty()).then(|| checked.gestures.iter().map(ToString::to_string).collect::<Vec<_>>()),
        // CNN v3: labels that train as one of its gestures (`check_merge`).
        "merge": (!checked.merge.is_empty()).then_some(&checked.merge),
        "startFrom": checked.start_from.as_ref().map(|point| serde_json::json!({
            "model": point.model,
            "name": point.name,
            "threshold": point.threshold,
            "gateMinJerk": point.gate_min_jerk,
        })),
    })
}

fn sha256_of_file(path: &Path) -> Result<String, String> {
    fs::read(path)
        .map(|bytes| model_lab_core::sha256_hex(&bytes))
        .map_err(|e| format!("could not read {}: {e}", path.display()))
}

/// Only what a person needs to see about a plan before training.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub train: Vec<String>,
    pub evaluation: Vec<String>,
    /// Why this cannot be trained, in words; `None` when it can.
    pub problem: Option<String>,
    /// How many inputs the model reads (always the PPG pinch-start features).
    pub inputs: usize,
    /// The training plan as it will run: per stage, the recordings it trains on and those held out for evaluation.
    #[serde(default)]
    pub stages: Vec<StagePlanView>,
    /// The chosen recordings that hold one session (they share watch samples), set by set: each set stays on one side and
    /// each moment counts once (`session_plan`).
    #[serde(default)]
    pub sessions: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagePlanView {
    pub name: String,
    pub train: Vec<String>,
    /// The stage's recordings held out for evaluation, which it will not train on.
    pub held_out: Vec<String>,
}

// `Finished` is the big one only where `serde_json::Value` is an ordered map (the `preserve_order` feature, which the
// GPUI app's dependencies turn on). A few of these are sent per training run, so the size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum TrainingEvent {
    Started {
        run_id: String,
        label: String,
        backend: String,
    },
    Log {
        run_id: String,
        message: String,
    },
    Finished {
        run_id: String,
        label: String,
        /// `deployable`, `monitorOnly` (trained, but it may only run in Monitor), `failed` or `cancelled`.
        outcome: String,
        message: String,
        version_id: Option<String>,
        metrics: Option<serde_json::Value>,
        /// A multi-gesture model's: how each gesture's model came out, the target's first. Empty for one gesture.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        gestures: Vec<GestureOutcome>,
        /// A multi-gesture model's confusion matrices (the trainer's `confusion`).
        #[serde(skip_serializing_if = "Option::is_none")]
        confusion: Option<serde_json::Value>,
    },
}

/// How one gesture's model of a multi-gesture run came out.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GestureOutcome {
    label: String,
    /// `deployable`, `monitorOnly` or `failed`.
    outcome: String,
    message: String,
    version_id: Option<String>,
}

/// One gesture's run of a training job: its run, its label, and where the trainer wrote its files in the job's folder
/// (`""` for a one-gesture model, `"gestures/<label>/"` for one of a multi-gesture model's).
#[derive(Debug, Clone)]
struct GestureRun {
    run_id: RunId,
    target: LabelId,
    from: String,
    /// A multi-gesture model's gestures, `target` first: one model is published with an output for each. Empty for one.
    outputs: Vec<LabelId>,
}

fn emit(app: &Host, event: &TrainingEvent) {
    if let Err(error) = app.emit(LABEL_TRAINING_EVENT, event) {
        warn!(%error, "failed to emit a training event");
    }
}

struct ActiveJob {
    run_id: String,
    label: String,
    /// When it started (UTC, RFC 3339), so a view opened later can say how long it has run.
    started_at: String,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Default)]
pub struct LabelTrainingRuntime {
    active: Mutex<Option<ActiveJob>>,
    /// How the last run ended, so a view opened afterwards can show it.
    last: Mutex<Option<TrainingEvent>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainingStatusView {
    pub running: Option<RunningView>,
    pub last: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningView {
    pub run_id: String,
    pub label: String,
    pub started_at: String,
}

pub(crate) fn runs_dir(app: &Host) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|base| base.join(MODEL_LAB_DIR_NAME).join(RUNS_DIR))
        .map_err(|e| e.to_string())
}

fn model_lab_dir(app: &Host) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|base| base.join(MODEL_LAB_DIR_NAME))
        .map_err(|e| e.to_string())
}

fn recordings_for(app: &Host, request: &TrainRequest) -> Result<Checked, String> {
    let mut index = load_index(app);
    let dir = datasets_dir(app)?;
    // How each recording's labels were made is worked out from its Recorder recording, as the list shows it.
    if let Ok(bundles) = crate::recording_bundle::recording_bundles_dir(app) {
        crate::model_lab::describe(&mut index.datasets, &dir, &bundles);
    }
    let mut checked = check_request(request, &index.datasets, &|id| {
        dataset_sha(&dataset_csv_path(&dir, id))
    })?;
    let stamps = checked
        .recordings
        .iter()
        .map(|r| {
            Ok((
                r.id.to_string(),
                session_stamps(&dataset_csv_path(&dir, r.id.as_str()))?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Recordings that hold one session train together instead of being refused: they stay on one side of the split,
    // and each moment is decided in only one of them.
    let (sessions, decide_from_ns) = session_plan(&stamps);
    checked.sessions = sessions
        .into_iter()
        .map(|set| {
            set.into_iter()
                .map(RecordingId::new)
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    checked.decide_from_ns = decide_from_ns;
    let groups = crate::group_settings::load(app)?;
    checked.label_columns = label_columns_of(&checked.recordings, &index.datasets, &groups);
    if let Some(version) = &request.start_from {
        if checked.backend != CNN_V2_BACKEND {
            return Err("only a v2 CNN can continue from a trained model: choose CNN v2".into());
        }
        if !checked.stages.is_empty() {
            return Err(
                "a model continued from another trains on everything at once: remove the plan"
                    .into(),
            );
        }
        let lab = model_lab_dir(app)?;
        let host = app.state::<LabelRuntimeHost>();
        let target = checked.target.to_string();
        let point =
            host.with_store(|store| start_point(store.registry(), &lab, version, &target))?;
        if point.motion_hz != checked.motion_hz {
            return Err(format!(
                "{} reads at {} Hz: train at {} Hz to continue from it",
                point.name, point.motion_hz, point.motion_hz
            ));
        }
        checked.train_only = continued_train_only(&checked.recordings, &point);
        checked.start_from = Some(point);
    }
    Ok(checked)
}

/// The label columns each chosen recording trains from, by its group.
fn label_columns_of(
    recordings: &[RecordingInfo],
    datasets: &[DatasetSummary],
    groups: &crate::group_settings::GroupSettings,
) -> BTreeMap<String, Vec<String>> {
    recordings
        .iter()
        .map(|r| {
            let group = datasets
                .iter()
                .find(|d| d.id == r.id.as_str())
                .and_then(|d| d.group.as_deref());
            (r.id.to_string(), groups.columns_for(group))
        })
        .collect()
}

/// The label columns of the run's recordings by group, for the training history, when any differs from what every run
/// used before groups had a setting (hand label, then recorded). None when none does, so older runs do not read as changed.
fn label_columns_param(
    checked: &Checked,
    datasets: &[DatasetSummary],
) -> Option<serde_json::Value> {
    let legacy: Vec<String> = crate::group_settings::HAND_THEN_RECORDED
        .iter()
        .map(ToString::to_string)
        .collect();
    if checked.label_columns.values().all(|c| *c == legacy) {
        return None;
    }
    let mut by_group: BTreeMap<String, &Vec<String>> = BTreeMap::new();
    for (id, columns) in &checked.label_columns {
        let group = datasets
            .iter()
            .find(|d| &d.id == id)
            .and_then(|d| d.group.clone())
            .unwrap_or_default();
        by_group.insert(group, columns);
    }
    Some(serde_json::json!(by_group))
}

/// The chosen recordings that the model continued from trained on: they may only train, so the new model and the old one
/// are both tested on recordings neither saw.
fn continued_train_only(recordings: &[RecordingInfo], point: &StartPoint) -> Vec<RecordingId> {
    recordings
        .iter()
        .filter(|r| point.trained_on.iter().any(|id| id == r.id.as_str()))
        .map(|r| r.id.clone())
        .collect()
}

/// Each set of recordings that hold one session, its members in the order their samples begin, and for each member after
/// the first, the latest sample of the members before it: the trainer decides only after that, so a moment two of them
/// share is counted once. A member wholly inside the ones before it decides nothing.
fn session_plan(recordings: &[(String, Vec<i64>)]) -> (Vec<Vec<String>>, BTreeMap<String, i64>) {
    let span = |id: &str| {
        recordings
            .iter()
            .find(|(rid, _)| rid == id)
            .and_then(|(_, stamps)| Some((*stamps.iter().min()?, *stamps.iter().max()?)))
    };
    let mut sets = session_sets(recordings);
    let mut decide_from = BTreeMap::new();
    for set in &mut sets {
        set.sort_by_key(|id| span(id).map_or(i64::MAX, |(first, _)| first));
        let mut covered: Option<i64> = None;
        for id in set.iter() {
            let Some((_, last)) = span(id) else { continue };
            if let Some(until) = covered {
                decide_from.insert(id.clone(), until);
            }
            covered = Some(covered.map_or(last, |until| until.max(last)));
        }
    }
    (sets, decide_from)
}

/// Reads every recording's identity and timestamps once, in the background, so the first training plan after the app
/// starts is as quick as the next ones (`dataset_sha` and `session_stamps` remember them while the files are unchanged).
pub(crate) fn warm_caches(app: &Host) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("warm-training-caches".into())
        .spawn(move || {
            let Ok(dir) = datasets_dir(&app) else { return };
            for dataset in load_index(&app).datasets {
                let path = dataset_csv_path(&dir, &dataset.id);
                let _ = dataset_sha(&path);
                let _ = session_stamps(&path);
            }
        });
    if let Err(error) = spawned {
        warn!(%error, "could not start reading the recordings ahead of training");
    }
}

/// What a file was when something was worked out from it: its size and when it was last changed. A cached answer is
/// used only while the file is still the same.
fn file_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

type StampCache =
    Mutex<BTreeMap<PathBuf, ((u64, std::time::SystemTime), std::sync::Arc<Vec<i64>>)>>;
static SESSION_STAMPS: std::sync::LazyLock<StampCache> = std::sync::LazyLock::new(Default::default);

/// [`read_session_stamps`], remembered while the file is unchanged: planning a run reads every chosen recording's
/// stamps, and with a hundred recordings that took seconds each time a choice changed.
fn session_stamps(path: &Path) -> Result<Vec<i64>, String> {
    let file = if path.is_dir() {
        path.join(dataset_files::IMU_FILE)
    } else {
        path.to_path_buf()
    };
    let stamp = file_stamp(&file);
    if let (Some(stamp), Ok(cache)) = (stamp, SESSION_STAMPS.lock())
        && let Some((was, stamps)) = cache.get(&file)
        && *was == stamp
    {
        return Ok(stamps.as_ref().clone());
    }
    let stamps = read_session_stamps(path)?;
    if let (Some(stamp), Ok(mut cache)) = (stamp, SESSION_STAMPS.lock()) {
        cache.insert(file, (stamp, std::sync::Arc::new(stamps.clone())));
    }
    Ok(stamps)
}

/// The watch timestamps of a recording's motion rows (every row, for a single-file recording).
fn read_session_stamps(path: &Path) -> Result<Vec<i64>, String> {
    let file = if path.is_dir() {
        path.join(dataset_files::IMU_FILE)
    } else {
        path.to_path_buf()
    };
    let text =
        fs::read_to_string(&file).map_err(|e| format!("could not read {}: {e}", file.display()))?;
    Ok(text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split(',').next()?.trim().parse().ok())
        .collect())
}

/// Every two recordings that hold one session, by position: at least half of the shorter one's timestamps are also the
/// other's. Two copies of a session labelled differently are different files, so the duplicate check passes them; two
/// sessions never share exact timestamps, even when the watch clock restarted between them.
fn same_session_pairs(recordings: &[(String, Vec<i64>)]) -> Vec<(usize, usize)> {
    // Two recordings whose times do not overlap share no timestamp, so only overlapping ones are compared stamp by stamp
    // (each one's set made once, when first needed): with a hundred recordings, most pairs never overlap.
    let spans: Vec<Option<(i64, i64)>> = recordings
        .iter()
        .map(|(_, stamps)| Some((*stamps.iter().min()?, *stamps.iter().max()?)))
        .collect();
    let overlap = |i: usize, j: usize| match (spans[i], spans[j]) {
        (Some((a0, a1)), Some((b0, b1))) => a0 <= b1 && b0 <= a1,
        _ => false,
    };
    let mut made: Vec<Option<std::collections::HashSet<i64>>> = vec![None; recordings.len()];
    let mut pairs = Vec::new();
    for i in 0..recordings.len() {
        for j in i + 1..recordings.len() {
            if !overlap(i, j) {
                continue;
            }
            for k in [i, j] {
                if made[k].is_none() {
                    made[k] = Some(recordings[k].1.iter().copied().collect());
                }
            }
            let (a, b) = (
                made[i].as_ref().expect("made"),
                made[j].as_ref().expect("made"),
            );
            let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
            if !small.is_empty()
                && small.iter().filter(|t| big.contains(t)).count() * 2 >= small.len()
            {
                pairs.push((i, j));
            }
        }
    }
    pairs
}

/// The first two recordings, by name, that hold one session.
#[cfg(test)]
fn same_session(recordings: &[(String, Vec<i64>)]) -> Option<(&str, &str)> {
    same_session_pairs(recordings)
        .first()
        .map(|&(i, j)| (recordings[i].0.as_str(), recordings[j].0.as_str()))
}

/// The recordings that hold one session, set by set, each set in the order given; only sets of two or more. A recording
/// sharing a session with either of two others puts all three in one set.
fn session_sets(recordings: &[(String, Vec<i64>)]) -> Vec<Vec<String>> {
    let mut set_of: Vec<usize> = (0..recordings.len()).collect();
    for (i, j) in same_session_pairs(recordings) {
        let (from, to) = (set_of[j], set_of[i]);
        for set in &mut set_of {
            if *set == from {
                *set = to;
            }
        }
    }
    let mut sets = BTreeMap::<usize, Vec<String>>::new();
    for (i, (id, _)) in recordings.iter().enumerate() {
        sets.entry(set_of[i]).or_default().push(id.clone());
    }
    sets.into_values().filter(|set| set.len() > 1).collect()
}

/// The recordings in Model Lab that hold one session, by the check training refuses them with, whether or not their labels
/// agree. It reads every recording's motion rows, so it runs when asked. A recording that cannot be read is left out.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn find_same_session_recordings(app: Host) -> Result<SameSessionSets, String> {
    crate::runtime::spawn_blocking(move || {
        let dir = datasets_dir(&app)?;
        let stamps: Vec<(String, Vec<i64>)> = load_index(&app)
            .datasets
            .iter()
            .filter_map(|d| match session_stamps(&dataset_csv_path(&dir, &d.id)) {
                Ok(stamps) => Some((d.id.clone(), stamps)),
                Err(error) => {
                    warn!(%error, "could not read a recording while looking for copies");
                    None
                }
            })
            .collect();
        Ok(split_copies(&stamps, session_sets(&stamps)))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Recordings that hold one session, sorted by what they are: copies of one recording (worth keeping only one of), and
/// windows that overlap, like misses saved seconds apart, which each hold moments of their own and train together.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SameSessionSets {
    pub copies: Vec<Vec<String>>,
    pub overlaps: Vec<Vec<String>>,
}

/// The share of a recording's samples another must hold for the two to be copies, not overlapping windows. Below one, as
/// an export may lose a few rows at each end.
const COPY_SHARE: f64 = 0.95;

/// Each set as copies when one of its recordings holds nearly all of every other's samples, else as overlapping windows.
fn split_copies(recordings: &[(String, Vec<i64>)], sets: Vec<Vec<String>>) -> SameSessionSets {
    let stamps_of = |id: &str| {
        recordings
            .iter()
            .find(|(rid, _)| rid == id)
            .map(|(_, stamps)| {
                stamps
                    .iter()
                    .copied()
                    .collect::<std::collections::HashSet<i64>>()
            })
            .unwrap_or_default()
    };
    let mut out = SameSessionSets::default();
    for set in sets {
        let members: Vec<_> = set.iter().map(|id| stamps_of(id)).collect();
        let holds_all = |big: usize| {
            members.iter().enumerate().all(|(i, small)| {
                i == big
                    || small.is_empty()
                    || small.iter().filter(|t| members[big].contains(t)).count() as f64
                        >= COPY_SHARE * small.len() as f64
            })
        };
        if (0..members.len()).any(holds_all) {
            out.copies.push(set);
        } else {
            out.overlaps.push(set);
        }
    }
    out
}

/// The trainer, with PyTorch installed for the CNN.
fn trainer_command(backend: &str) -> Command {
    let mut command = Command::new("uv");
    command.args(["run", "--project", TRAINER_PROJECT_DIR]);
    if backend == CNN_BACKEND || backend == CNN_V2_BACKEND || backend == CNN_V3_BACKEND {
        command.args(["--extra", "cnn"]);
    }
    command.arg("label-classifier-train");
    in_own_group(&mut command);
    command
}

/// Puts what `command` starts in a process group of its own: `uv` starts the trainer as a child of its own, so stopping
/// `uv` alone (as `kill_on_drop` and `Child::start_kill` do) left the trainer running after a cancel. `stop_trainer`
/// stops the whole group.
fn in_own_group(command: &mut Command) {
    #[cfg(unix)]
    command.process_group(0);
}

/// Stops the trainer `child` started (`trainer_command`): its whole process group, `uv` and the Python trainer under it.
async fn stop_trainer(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: killpg only sends a signal; the group is the one `trainer_command` made for this child.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// How well the recordings separate the gesture's starts from the rest when the labels are moved to each of a range of
/// offsets.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OffsetScore {
    pub offset_ms: i32,
    /// ROC AUC over every recording judged by a model that never saw it; absent when it could not be worked out.
    pub auc: Option<f64>,
    pub windows: u32,
    pub positives: u32,
}

/// The trainer's last line of output about a timing check, as the scores or the reason it could not be done.
pub fn offsets_from(line: Option<&str>) -> Result<Vec<OffsetScore>, String> {
    let parsed: serde_json::Value = line
        .and_then(|l| serde_json::from_str(l).ok())
        .ok_or("the trainer gave no answer")?;
    if parsed.get("outcome").and_then(serde_json::Value::as_str) != Some("ok") {
        return Err(parsed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("the trainer could not check the timing")
            .to_string());
    }
    let scores = parsed
        .get("scores")
        .and_then(serde_json::Value::as_array)
        .ok_or("the trainer gave no scores")?;
    scores
        .iter()
        .map(|s| {
            Ok(OffsetScore {
                offset_ms: s["offsetMs"].as_i64().ok_or("a score has no offset")? as i32,
                auc: s["auc"].as_f64(),
                windows: s["windows"].as_u64().unwrap_or(0) as u32,
                positives: s["positives"].as_u64().unwrap_or(0) as u32,
            })
        })
        .collect()
}

/// The labels a run may map: the catalogue's, and `left_out`, which the Labelling page gives a stretch it leaves out and
/// which is never in the catalogue (recordings are imported with it on the same terms).
fn labels_known_to_training(catalogue: BTreeSet<String>) -> BTreeSet<LabelId> {
    catalogue
        .iter()
        .map(String::as_str)
        .chain([dataset_files::LEFT_OUT_LABEL])
        .filter_map(|l| LabelId::new(l).ok())
        .collect()
}

/// Tries moving the labels to a range of offsets and says how well the chosen recordings separate the gesture's starts from
/// the rest at each, judged on recordings left out. Nothing is recorded or trained.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn suggest_label_offset(
    app: Host,
    request: TrainRequest,
) -> Result<Vec<OffsetScore>, String> {
    let checked = recordings_for(&app, &request)?;
    let split = plan_split_sessions_among(
        &checked.recordings,
        &checked.mapping,
        &checked.split_targets(),
        &checked.train_only,
        &checked.sessions,
    )
    .map_err(|e| e.to_string())?;
    if !Path::new(TRAINER_PROJECT_DIR)
        .join("pyproject.toml")
        .is_file()
    {
        return Err("the trainer was not found, so the timing cannot be checked here".into());
    }
    let data = datasets_dir(&app)?;
    let paths: BTreeMap<String, PathBuf> = checked
        .recordings
        .iter()
        .map(|r| (r.id.to_string(), dataset_csv_path(&data, r.id.as_str())))
        .collect();
    let mut spec = build_spec(&checked, &split, &paths);
    spec["labelOffsetMs"] = serde_json::json!(0);
    // The timing check always uses quick trees, whichever model will be trained.
    spec["backend"] = serde_json::json!(BACKEND);
    spec["steadyStarts"] = serde_json::json!(steady_starts(&app));
    let work = runs_dir(&app)?.join(format!(".timing-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let spec_path = work.join("spec.json");
    let done = async {
        fs::write(&spec_path, serde_json::to_vec(&spec).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let output = trainer_command(BACKEND)
            .arg("--suggest-offset")
            .arg("--spec")
            .arg(&spec_path)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| format!("could not start the trainer: {e}. It needs uv (https://docs.astral.sh/uv/) on the PATH"))?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        offsets_from(text.lines().rev().find(|l| !l.trim().is_empty()))
    }
    .await;
    let _ = fs::remove_dir_all(&work);
    done
}

/// Says how a request would be split, or why it cannot be, without recording or starting anything.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn plan_label_training(app: Host, request: TrainRequest) -> Result<PlanView, String> {
    crate::runtime::spawn_blocking(move || plan_label_training_blocking(&app, &request))
        .await
        .map_err(|e| e.to_string())
}

fn plan_label_training_blocking(app: &Host, request: &TrainRequest) -> PlanView {
    let inputs = method_of(request)
        .map_or(pinch_start_contract().features.len(), |(_, contract)| {
            contract.features.len()
        });
    let result = recordings_for(app, request).and_then(|checked| {
        plan_split_sessions_among(
            &checked.recordings,
            &checked.mapping,
            &checked.split_targets(),
            &checked.train_only,
            &checked.sessions,
        )
        .map(|split| (checked, split))
        .map_err(|e| e.to_string())
    });
    match result {
        Ok((checked, split)) => {
            let train: Vec<String> = split.train.iter().map(ToString::to_string).collect();
            let stages = stage_plans(&checked.stages, &train);
            let problem = stages
                .iter()
                .position(|stage| stage.train.is_empty())
                .map(|i| format!("every recording in stage {} ({}) is held out for evaluation, so it would train on nothing: add more recordings to it", i + 1, stages[i].name));
            PlanView {
                evaluation: split.evaluation.iter().map(ToString::to_string).collect(),
                train,
                problem,
                inputs,
                stages,
                sessions: checked
                    .sessions
                    .iter()
                    .map(|set| set.iter().map(ToString::to_string).collect())
                    .collect(),
            }
        }
        Err(problem) => PlanView {
            train: Vec::new(),
            evaluation: Vec::new(),
            problem: Some(problem),
            inputs,
            stages: Vec::new(),
            sessions: Vec::new(),
        },
    }
}

/// Each stage's recordings split into those it trains on and those held out for evaluation.
fn stage_plans(stages: &[StageRequest], train: &[String]) -> Vec<StagePlanView> {
    stages
        .iter()
        .map(|stage| {
            let (train, held_out) = stage
                .dataset_ids
                .iter()
                .cloned()
                .partition(|id| train.contains(id));
            StagePlanView {
                name: stage.name.clone(),
                train,
                held_out,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainerEnvironment {
    pub available: bool,
    pub detail: String,
}

/// Whether training can run here. Using a model never needs this.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn check_label_trainer() -> TrainerEnvironment {
    if !Path::new(TRAINER_PROJECT_DIR)
        .join("pyproject.toml")
        .is_file()
    {
        return TrainerEnvironment {
            available: false,
            detail: "The trainer project is missing from this checkout (tools/label-trainer)."
                .into(),
        };
    }
    match Command::new("uv").arg("--version").output().await {
        Ok(output) if output.status.success() => TrainerEnvironment {
            available: true,
            detail: String::from_utf8_lossy(&output.stdout).trim().to_string(),
        },
        _ => TrainerEnvironment {
            available: false,
            detail: "Training needs uv (https://docs.astral.sh/uv/) on the PATH. Models you import or have trained already run without it.".into(),
        },
    }
}

fn spawn_forwarder<R>(app: Host, run_id: String, pipe: R)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    crate::runtime::spawn(async move {
        let mut lines = BufReader::new(pipe).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            emit(
                &app,
                &TrainingEvent::Log {
                    run_id: run_id.clone(),
                    message: line,
                },
            );
        }
    });
}

/// Starts training. Records the sealed plan first (so a run that cannot be started leaves no trace), then runs the
/// trainer in the background and reports through `label-training-event`. One run at a time.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn start_label_training(
    app: Host,
    runtime: State<'_, LabelTrainingRuntime>,
    host: State<'_, LabelRuntimeHost>,
    request: TrainRequest,
) -> Result<String, String> {
    {
        let active = runtime
            .active
            .lock()
            .map_err(|_| "training state is unavailable")?;
        if active.is_some() {
            return Err("a model is already being trained".into());
        }
    }
    let checked = recordings_for(&app, &request)?;
    let label_columns = label_columns_param(&checked, &load_index(&app).datasets);
    let known = labels_known_to_training(crate::label_registry::catalogue_ids(&app));
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let unique = Uuid::new_v4().simple().to_string()[..10].to_string();
    let plan = RunPlan {
        target: checked.target.clone(),
        mapping: checked.mapping.clone(),
        input: checked.input.clone(),
        quality: QualityRules::default(),
        trainer: TrainerConfig {
            backend: trainer_backend(checked.backend).ok_or("unknown training method")?,
            // What else shaped the run, so the training history can say what changed from one run to the next.
            params: BTreeMap::from_iter([
                (
                    "method".to_string(),
                    serde_json::Value::String(checked.backend.into()),
                ),
                (
                    "labelOffsetMs".to_string(),
                    serde_json::Value::from(checked.label_offset_ms),
                ),
                (
                    "research".to_string(),
                    serde_json::Value::Bool(checked.research),
                ),
                (
                    "hardNegatives".to_string(),
                    serde_json::Value::Bool(checked.hard_negatives),
                ),
            ])
            // Only a planned run says so, so runs before plans existed do not all read as changed.
            .into_iter()
            .chain((!checked.stages.is_empty()).then(|| {
                (
                    "stages".to_string(),
                    serde_json::to_value(&checked.stages).unwrap_or_default(),
                )
            }))
            .chain(label_columns.map(|columns| ("labelColumns".to_string(), columns)))
            .chain(
                (!checked.merge.is_empty())
                    .then(|| ("merge".to_string(), serde_json::json!(checked.merge))),
            )
            .chain(checked.start_from.as_ref().map(|point| {
                (
                    "startFrom".to_string(),
                    serde_json::Value::String(point.version_id.clone()),
                )
            }))
            .chain((!checked.gestures.is_empty()).then(|| {
                (
                    "gestures".to_string(),
                    serde_json::json!(
                        checked
                            .gestures
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                    ),
                )
            }))
            .collect(),
        },
        recordings: checked.recordings.clone(),
        train_only: checked.train_only.clone(),
        sessions: checked.sessions.clone(),
        split_among: checked.gestures.clone(),
        unique,
    };
    let begun =
        host.with_store(|store| begin_run(store, &plan, &known, &now).map_err(|e| e.to_string()))?;
    // One run, one model: a multi-gesture model is published once, with an output for each of its gestures.
    let runs = vec![GestureRun {
        run_id: begun.run_id.clone(),
        target: checked.target.clone(),
        from: if checked.gestures.is_empty() {
            String::new()
        } else {
            format!("gestures/{}/", checked.target)
        },
        outputs: checked.gestures.clone(),
    }];
    LabelRuntimeHost::announce_models_changed(&app);
    let run_id = begun.run_id.to_string();

    // From here a failure must be recorded against the run, not just returned.
    let setup = (|| -> Result<(PathBuf, PathBuf), String> {
        let out = runs_dir(&app)?.join(&run_id);
        fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let dir = datasets_dir(&app)?;
        let paths: BTreeMap<String, PathBuf> = checked
            .recordings
            .iter()
            .map(|r| (r.id.to_string(), dataset_csv_path(&dir, r.id.as_str())))
            .collect();
        let mut spec = build_spec(&checked, &begun.split, &paths);
        spec["steadyStarts"] = serde_json::json!(steady_starts(&app));
        // Kept so this model can be trained again from the same recordings and roles.
        fs::write(
            out.join("request.json"),
            serde_json::to_vec_pretty(&request).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let spec_path = out.join("spec.json");
        fs::write(
            &spec_path,
            serde_json::to_vec_pretty(&spec).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok((out, spec_path))
    })();
    let (out, spec_path) = match setup {
        Ok(paths) => paths,
        Err(message) => {
            for run in &runs {
                record_failure(&app, &run.run_id, &message);
            }
            return Err(message);
        }
    };

    let mut command = trainer_command(checked.backend);
    command
        .arg("--spec")
        .arg(&spec_path)
        .arg("--out")
        .arg(&out)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let message = format!(
                "could not start the trainer: {error}. Training needs uv (https://docs.astral.sh/uv/) on the PATH"
            );
            for run in &runs {
                record_failure(&app, &run.run_id, &message);
            }
            return Err(message);
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
    if let Ok(mut active) = runtime.active.lock() {
        *active = Some(ActiveJob {
            run_id: run_id.clone(),
            label: checked.target.to_string(),
            started_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            cancel: Some(cancel_tx),
        });
    }
    emit(
        &app,
        &TrainingEvent::Started {
            run_id: run_id.clone(),
            label: checked.target.to_string(),
            backend: checked.backend.into(),
        },
    );
    if let Some(pipe) = stdout {
        spawn_forwarder(app.clone(), run_id.clone(), pipe);
    }
    if let Some(pipe) = stderr {
        spawn_forwarder(app.clone(), run_id.clone(), pipe);
    }

    let task_app = app.clone();
    let features = checked.input.features.clone();
    let task_runs = runs;
    crate::runtime::spawn(async move {
        let outcome = tokio::select! {
            status = child.wait() => match status {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(format!("the trainer stopped with {status}")),
                Err(error) => Err(format!("could not wait for the trainer: {error}")),
            },
            _ = cancel_rx => {
                stop_trainer(&mut child).await;
                Err("cancelled".to_string())
            }
        };
        let event = finish(&task_app, &task_runs, &features, &out, outcome);
        if let Some(runtime) = task_app.try_state::<LabelTrainingRuntime>() {
            if let Ok(mut active) = runtime.active.lock() {
                *active = None;
            }
            if let Ok(mut last) = runtime.last.lock() {
                *last = Some(event.clone());
            }
        }
        emit(&task_app, &event);
        LabelRuntimeHost::announce_models_changed(&task_app);
    });
    Ok(run_id)
}

fn record_failure(app: &Host, run_id: &RunId, message: &str) {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let host = app.state::<LabelRuntimeHost>();
    if let Err(error) =
        host.with_store(|store| fail_run(store, run_id, message, &now).map_err(|e| e.to_string()))
    {
        warn!(%error, "could not record a failed training run");
    }
    LabelRuntimeHost::announce_models_changed(app);
}

/// Reads what the trainer wrote and records the end of each run (one, or one for each gesture of a multi-gesture model,
/// the target's first). Whatever happened, every run is left finished.
fn finish(
    app: &Host,
    runs: &[GestureRun],
    expected_features: &[String],
    out: &Path,
    exit: Result<(), String>,
) -> TrainingEvent {
    let first = &runs[0];
    let id = first.run_id.to_string();
    let label = first.target.to_string();
    let failed = |outcome: &str, message: String| {
        for run in runs {
            record_failure(app, &run.run_id, &message);
        }
        TrainingEvent::Finished {
            run_id: id.clone(),
            label: label.clone(),
            outcome: outcome.into(),
            message,
            version_id: None,
            metrics: None,
            gestures: Vec::new(),
            confusion: None,
        }
    };
    if let Err(message) = &exit
        && message == "cancelled"
    {
        return failed("cancelled", "You cancelled the training.".into());
    }
    let result: serde_json::Value = match fs::read(out.join("result.json"))
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
    {
        Ok(result) => result,
        Err(_) => {
            return failed(
                "failed",
                exit.err()
                    .unwrap_or_else(|| "the trainer left no result".into()),
            );
        }
    };
    if !matches!(
        result["outcome"].as_str(),
        Some("deployable" | "evaluationOnly")
    ) {
        let message = result["message"]
            .as_str()
            .unwrap_or("the trainer gave no reason")
            .to_string();
        return failed("failed", message);
    }
    let multi = !first.outputs.is_empty();
    let mut outcomes = Vec::new();
    for run in runs {
        // One model: for a multi-gesture one, it may go live only if every gesture passed the checks.
        let failing: Vec<String> = run
            .outputs
            .iter()
            .filter_map(|g| {
                let own = &result["gestures"][g.as_str()];
                (own["outcome"].as_str() != Some("deployable")).then(|| {
                    format!(
                        "{g}: {}",
                        own["message"]
                            .as_str()
                            .unwrap_or("it did not pass the checks for going live")
                    )
                })
            })
            .collect();
        let deployable = if multi {
            failing.is_empty()
        } else {
            result["outcome"].as_str() == Some("deployable")
        };
        let message = if multi {
            failing.join("; ")
        } else {
            result["message"].as_str().unwrap_or_default().to_string()
        };
        let published = (|| {
            let outputs = if multi {
                model_outputs(out, &run.outputs, &result)?
            } else {
                Vec::new()
            };
            publish_run(
                app,
                run,
                &first.run_id,
                expected_features,
                out,
                deployable,
                &message,
                outputs,
            )
        })();
        if let Err(problem) = &published {
            record_failure(app, &run.run_id, problem);
        }
        let labels = if multi {
            run.outputs.clone()
        } else {
            vec![run.target.clone()]
        };
        for label in labels {
            let own = if multi {
                &result["gestures"][label.as_str()]
            } else {
                &result
            };
            outcomes.push(GestureOutcome {
                label: label.to_string(),
                outcome: match (&published, own["outcome"].as_str()) {
                    (Ok(_), Some("deployable")) => "deployable",
                    (Ok(_), _) => "monitorOnly",
                    (Err(_), _) => "failed",
                }
                .into(),
                message: published
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| own["message"].as_str().unwrap_or_default().to_string()),
                version_id: published.as_ref().ok().cloned(),
            });
        }
    }
    let first_outcome = outcomes[0].clone();
    TrainingEvent::Finished {
        run_id: id,
        label,
        outcome: first_outcome.outcome,
        message: first_outcome.message,
        version_id: first_outcome.version_id,
        metrics: Some(result["metrics"].clone()),
        gestures: if multi { outcomes } else { Vec::new() },
        confusion: multi.then(|| result["confusion"].clone()),
    }
}

/// Publishes one run's model from the trainer's files (`run.from` in `out`) and records the run finished. A gesture of a
/// multi-gesture model gets its evaluation, parity and inspection copied to its own run's folder, where Inspect looks.
#[allow(clippy::too_many_arguments)]
fn publish_run(
    app: &Host,
    run: &GestureRun,
    job: &RunId,
    expected_features: &[String],
    out: &Path,
    deployable: bool,
    message: &str,
    outputs: Vec<model_lab_core::ModelOutput>,
) -> Result<String, String> {
    let lab = model_lab_dir(app)?;
    let from = out.join(&run.from);
    let staged = stage_bundle(&from.join("bundle"), &lab).map_err(|e| e.to_string())?;
    if staged.label() != &run.target {
        return Err("the trainer wrote a model for a different label".into());
    }
    if staged.manifest.input.features != expected_features {
        return Err("the trainer used a different set of features than was planned".into());
    }
    let run_dir = runs_dir(app)?.join(run.run_id.to_string());
    if !run.from.is_empty() {
        fs::create_dir_all(&run_dir).map_err(|e| e.to_string())?;
        for file in ["evaluation.json", "parity.json", "inspection.json"] {
            if from.join(file).is_file() {
                fs::copy(from.join(file), run_dir.join(file)).map_err(|e| e.to_string())?;
            }
        }
    }
    let bundle_dir = format!("{RUNS_DIR}/{job}/{}bundle", run.from);
    let mut artifacts = vec![ArtifactRef {
        kind: "model".into(),
        path: format!("{bundle_dir}/{}", staged.manifest.model.file),
        sha256: staged.model_sha256.clone(),
    }];
    if let Ok(hash) = sha256_of_file(&from.join("bundle/manifest.json")) {
        artifacts.push(ArtifactRef {
            kind: "manifest".into(),
            path: format!("{bundle_dir}/manifest.json"),
            sha256: hash,
        });
    }
    for (kind, file) in [
        ("evaluation", "evaluation.json"),
        ("parity", "parity.json"),
        ("inspection", "inspection.json"),
    ] {
        if let Ok(hash) = sha256_of_file(&run_dir.join(file)) {
            artifacts.push(ArtifactRef {
                kind: kind.into(),
                path: format!("{RUNS_DIR}/{}/{file}", run.run_id),
                sha256: hash,
            });
        }
    }
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let host = app.state::<LabelRuntimeHost>();
    let outcome = host.with_store(|store| {
        let outcome = if deployable {
            complete_run(store, staged, &lab, &run.run_id, artifacts, &now)
        } else {
            monitor_only_run(store, staged, &lab, &run.run_id, message, artifacts, &now)
        }
        .map_err(|e| e.to_string())?;
        if !outputs.is_empty() {
            store
                .mutate(|r| r.set_outputs(&outcome.version_id, outputs))
                .map_err(|e| e.to_string())?;
        }
        Ok(outcome)
    })?;
    Ok(outcome.version_id.to_string())
}

/// A multi-gesture model's outputs, from the trainer's files for each gesture (`gestures/<label>/`): the network output its
/// bundle reads, the thresholds its manifest sets, and how it did on the held-out recordings at them.
fn model_outputs(
    out: &Path,
    gestures: &[LabelId],
    result: &serde_json::Value,
) -> Result<Vec<model_lab_core::ModelOutput>, String> {
    gestures
        .iter()
        .map(|gesture| {
            let manifest: serde_json::Value = fs::read(
                out.join("gestures")
                    .join(gesture.as_str())
                    .join("bundle/manifest.json"),
            )
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
            .map_err(|e| format!("the trainer's model of '{gesture}' could not be read: {e}"))?;
            let index = manifest["output"]["positiveIndex"]
                .as_u64()
                .ok_or_else(|| format!("the trainer's model of '{gesture}' names no output"))?
                as usize;
            let t = &manifest["thresholds"];
            let defaults = model_lab_core::Thresholds::default();
            let thresholds = model_lab_core::Thresholds {
                activation: t["activation"].as_f64().unwrap_or(defaults.activation),
                release: t["release"].as_f64().unwrap_or(defaults.release),
                cooldown_ms: t["cooldownMs"]
                    .as_u64()
                    .map_or(defaults.cooldown_ms, |v| v as u32),
                trigger: serde_json::from_value(t["trigger"].clone()).unwrap_or(defaults.trigger),
                ..defaults
            };
            let events = &result["gestures"][gesture.as_str()]["metrics"]["events"];
            let figures = events
                .is_object()
                .then(|| model_lab_core::ThresholdFigures {
                    recall: events["gestureRecall"].as_f64(),
                    false_activations_per_hour: events["falseActivationsPerHour"].as_f64(),
                    recordings: events["recordings"].as_u64().unwrap_or(0) as usize,
                });
            Ok(model_lab_core::ModelOutput {
                label: gesture.clone(),
                index,
                thresholds,
                figures,
            })
        })
        .collect()
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn cancel_label_training(runtime: State<'_, LabelTrainingRuntime>) -> Result<(), String> {
    let mut active = runtime
        .active
        .lock()
        .map_err(|_| "training state is unavailable")?;
    match active.as_mut().and_then(|job| job.cancel.take()) {
        Some(cancel) => {
            let _ = cancel.send(());
            Ok(())
        }
        None => Err("no model is being trained".into()),
    }
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_label_training_status(runtime: State<'_, LabelTrainingRuntime>) -> TrainingStatusView {
    let running = runtime.active.lock().ok().and_then(|active| {
        active.as_ref().map(|job| RunningView {
            run_id: job.run_id.clone(),
            label: job.label.clone(),
            started_at: job.started_at.clone(),
        })
    });
    let last = runtime.last.lock().ok().and_then(|last| {
        last.as_ref()
            .and_then(|event| serde_json::to_value(event).ok())
    });
    TrainingStatusView { running, last }
}

#[cfg(test)]
mod tests {
    use super::*;
    use label_inference::plan_split_sessions;
    use model_lab_core::StreamSource;

    fn dataset(id: &str, labels: &[&str]) -> DatasetSummary {
        DatasetSummary {
            id: id.into(),
            original_filename: format!("{id}.csv"),
            imported_at: "2026-10-01".into(),
            label: labels.join(", "),
            labels: labels.iter().map(ToString::to_string).collect(),
            row_count: 100,
            sequence: 0,
            two_files: false,
            gaps: None,
            source_recording_id: None,
            derived_from: None,
            context: Default::default(),
            sealed: false,
            content_sha: None,
            quality: None,
            review: None,
            group: None,
            labels_from: None,
            name: None,
            viewer_session_id: None,
            camera: false,
            recorded_at: None,
        }
    }

    fn request() -> TrainRequest {
        TrainRequest {
            label: "pinch".into(),
            dataset_ids: ["s1", "s2", "s3", "i1", "i2", "i3"]
                .map(String::from)
                .to_vec(),
            negatives: vec!["fist".into()],
            excludes: vec![],
            research: false,
            label_offset_ms: None,
            method: None,
            hard_negatives: false,
            stages: vec![],
            start_from: None,
            gestures: vec![],
            motion_hz: None,
            merge: BTreeMap::new(),
        }
    }

    #[test]
    fn a_v2_cnn_trains_at_25_50_or_100_hz_and_reads_that_rate_s_inputs() {
        let mut r = request();
        r.method = Some(CNN_V2_BACKEND.into());
        let checked = check_request(&r, &datasets(), &sha).unwrap();
        assert_eq!(checked.motion_hz, 100);
        assert_eq!(checked.input.features.len(), 1000);
        for (hz, inputs) in [(25, 250), (50, 500), (100, 1000)] {
            r.motion_hz = Some(hz);
            let checked = check_request(&r, &datasets(), &sha).unwrap();
            assert_eq!(checked.motion_hz, hz);
            assert_eq!(checked.input, label_inference::cnn_v2_contract_at(hz));
            assert_eq!(checked.input.features.len(), inputs);
            let split = plan_split_sessions(
                &checked.recordings,
                &checked.mapping,
                &checked.target,
                &[],
                &checked.sessions,
            )
            .unwrap();
            assert_eq!(
                build_spec(&checked, &split, &BTreeMap::new())["motionHz"],
                hz
            );
        }
        r.motion_hz = Some(75);
        let odd = check_request(&r, &datasets(), &sha).err().unwrap();
        assert!(odd.contains("25, 50 or 100 Hz, not 75 Hz"), "{odd}");
        // The trees and the first CNN keep the watch's rate.
        r.motion_hz = Some(25);
        r.method = Some(CNN_BACKEND.into());
        let other = check_request(&r, &datasets(), &sha).err().unwrap();
        assert!(other.contains("only a v2 CNN"), "{other}");
        r.method = None;
        assert!(check_request(&r, &datasets(), &sha).is_err());
        r.motion_hz = Some(100);
        assert!(check_request(&r, &datasets(), &sha).is_ok());
    }

    fn stage(name: &str, ids: &[&str]) -> StageRequest {
        StageRequest {
            name: name.into(),
            dataset_ids: ids.iter().map(|id| id.to_string()).collect(),
            rehearse: true,
            epochs: None,
        }
    }

    #[test]
    fn the_v2_cnn_is_a_method_of_its_own() {
        let mut r = request();
        r.method = Some(CNN_V2_BACKEND.into());
        let (backend, input) = method_of(&r).unwrap();
        assert_eq!(backend, CNN_V2_BACKEND);
        assert_eq!(
            input.features.len(),
            1000,
            "nine channels and the jerk envelope, 100 ticks each"
        );
        assert_eq!(input.features.last().unwrap(), "cnn_accel_jerk_env_t99");
        // The first CNN is unchanged beside it.
        r.method = Some(CNN_BACKEND.into());
        assert_eq!(method_of(&r).unwrap().1.features.len(), 900);
        assert_eq!(
            trainer_backend(CNN_V2_BACKEND),
            Some(model_lab_core::TrainerBackend::PyTorch)
        );
        // It trains on everything at once: no training plan.
        r.method = Some(CNN_V2_BACKEND.into());
        r.stages = vec![stage("A", &["s1"])];
        assert!(check_stages(&r, CNN_V2_BACKEND).is_err());
    }

    #[test]
    fn a_training_plan_is_checked_for_the_cnn() {
        let mut r = request();
        r.method = Some(CNN_BACKEND.into());
        r.stages = vec![
            stage(" Pinches ", &["s1", "s2", "s3"]),
            stage("", &["i1", "i2", "i3", "i1"]),
        ];
        let stages = check_stages(&r, CNN_BACKEND).unwrap();
        assert_eq!(stages[0].name, "Pinches");
        assert_eq!(stages[1].name, "Stage 2", "an unnamed stage is numbered");
        assert_eq!(
            stages[1].dataset_ids,
            ["i1", "i2", "i3"],
            "a recording twice in a stage counts once"
        );
        assert!(
            check_stages(&request(), BACKEND).unwrap().is_empty(),
            "no plan, nothing to check"
        );

        let refused = |stages: Vec<StageRequest>, backend: &str| {
            let mut r = request();
            r.stages = stages;
            check_stages(&r, backend).unwrap_err()
        };
        let all = &["s1", "s2", "s3", "i1", "i2", "i3"];
        assert!(refused(vec![stage("A", all)], BACKEND).contains("only the CNN"));
        assert!(
            refused(vec![stage("A", &["s1", "s2", "s3"])], CNN_BACKEND).contains("in no stage")
        );
        assert!(
            refused(vec![stage("A", &["zz"]), stage("B", all)], CNN_BACKEND)
                .contains("not among the chosen")
        );
        assert!(
            refused(vec![stage("A", &[]), stage("B", all)], CNN_BACKEND)
                .contains("has no recordings")
        );
        let mut long = stage("A", all);
        long.epochs = Some(51);
        assert!(refused(vec![long], CNN_BACKEND).contains("1 to 50 passes"));
        assert!(refused(vec![stage("A", all); 9], CNN_BACKEND).contains("at most 8"));
    }

    #[test]
    fn the_trainer_gets_each_stage_without_its_held_out_recordings() {
        let mut quick = stage("Noise", &["i1", "i2"]);
        quick.rehearse = false;
        quick.epochs = Some(4);
        let stages = vec![
            stage("Pinches", &["s1", "s2"]),
            quick,
            stage("Held only", &["s3"]),
        ];
        let train: BTreeSet<String> = ["s1", "i1", "i2"].map(String::from).into();
        assert_eq!(
            serde_json::Value::Array(spec_stages(&stages, &train)),
            serde_json::json!([
                {"name": "Pinches", "recordings": ["s1"], "rehearse": true},
                {"name": "Noise", "recordings": ["i1", "i2"], "rehearse": false, "epochs": 4},
            ])
        );
        let plans = stage_plans(&stages, &["s1".into(), "i1".into(), "i2".into()]);
        assert_eq!(plans[0].train, ["s1"]);
        assert_eq!(plans[0].held_out, ["s2"]);
        assert!(plans[2].train.is_empty());
    }

    fn datasets() -> Vec<DatasetSummary> {
        ["s1", "s2", "s3"]
            .iter()
            .map(|id| dataset(id, &["pinch"]))
            .chain(["i1", "i2", "i3"].iter().map(|id| dataset(id, &["fist"])))
            .collect()
    }

    fn sha(id: &str) -> Result<String, String> {
        Ok(model_lab_core::sha256_hex(id.as_bytes()))
    }

    #[test]
    fn a_request_becomes_explicit_roles_and_the_pulse_models_fixed_contract() {
        let checked = check_request(&request(), &datasets(), &sha).unwrap();
        assert_eq!(
            checked.mapping.entries[&LabelId::new("pinch").unwrap()],
            ExampleRole::Positive
        );
        assert_eq!(
            checked.mapping.entries[&LabelId::new("fist").unwrap()],
            ExampleRole::Negative
        );
        assert_eq!(checked.input, pinch_start_contract());
        assert_eq!(
            checked.input.sources,
            [StreamSource::WatchPpg, StreamSource::WatchOrientation]
        );
        assert_eq!(checked.recordings.len(), 6);
    }

    #[test]
    fn it_refuses_what_cannot_be_trained_and_says_why() {
        let data = datasets();
        let refuse = |change: &dyn Fn(&mut TrainRequest)| {
            let mut r = request();
            change(&mut r);
            check_request(&r, &data, &sha).unwrap_err()
        };
        assert!(refuse(&|r| r.label = "Bad Label".into()).contains("label id"));
        assert!(refuse(&|r| r.negatives.push("pinch".into())).contains("more than one role"));
        assert!(refuse(&|r| r.dataset_ids.push("nope".into())).contains("no recording"));
        assert!(refuse(&|r| r.dataset_ids.clear()).contains("at least one recording"));
        assert!(refuse(&|r| r.label_offset_ms = Some(1501)).contains("label offset"));
        let unreadable = check_request(&request(), &data, &|_| Err("gone".into())).unwrap_err();
        assert_eq!(unreadable, "gone");
    }

    #[test]
    fn a_sealed_recording_is_never_trained_on() {
        let mut data = datasets();
        data[0].sealed = true;
        let refused = check_request(&request(), &data, &sha).unwrap_err();
        assert!(refused.contains("sealed for the final test"), "{refused}");
    }

    #[test]
    fn two_recordings_with_the_same_data_are_not_trained_on_together() {
        let mut data = datasets();
        data[0].content_sha = Some("same".into());
        data[1].content_sha = Some("same".into());
        let refused = check_request(&request(), &data, &sha).unwrap_err();
        assert!(refused.contains("hold the same data"), "{refused}");
    }

    #[test]
    fn two_copies_of_one_session_are_refused_but_two_sessions_on_a_restarted_clock_are_not() {
        let session = |from: i64, n: i64| (0..n).map(|k| from + k * 20_000_123).collect::<Vec<_>>();
        let named = |list: &[(&str, Vec<i64>)]| {
            list.iter()
                .map(|(n, s)| (n.to_string(), s.clone()))
                .collect::<Vec<_>>()
        };
        let a = session(1_725_454_345_507_365, 3000);
        // A copy that lost a few rows at each end, as an export with other labels may.
        let copy = a[40..2900].to_vec();
        let other = session(2_025_806_369_310_949, 3000);
        assert_eq!(
            same_session(&named(&[
                ("a.csv", a.clone()),
                ("other.csv", other.clone()),
                ("copy.csv", copy)
            ])),
            Some(("a.csv", "copy.csv"))
        );
        // After a restart the clock covers the same span again, but no sample falls on the same nanosecond.
        let restarted = (0..3000)
            .map(|k| 1_725_454_345_507_365 + 7_919 + k * 19_998_877)
            .collect::<Vec<_>>();
        assert_eq!(
            same_session(&named(&[
                ("a.csv", a),
                ("restarted.csv", restarted),
                ("other.csv", other),
                ("empty.csv", vec![])
            ])),
            None
        );
    }

    #[test]
    fn copies_are_told_from_overlapping_windows() {
        let window = |end_s: i64| {
            ((end_s - 45) * 50..end_s * 50)
                .map(|k| k * 20_000_000)
                .collect::<Vec<_>>()
        };
        let a = window(100);
        let recordings = vec![
            ("a".to_string(), a.clone()),
            ("copy".to_string(), a[40..2200].to_vec()),
            ("m1".to_string(), window(300)),
            ("m2".to_string(), window(310)),
        ];
        let found = split_copies(&recordings, session_sets(&recordings));
        assert_eq!(found.copies, vec![vec!["a".to_string(), "copy".into()]]);
        assert_eq!(found.overlaps, vec![vec!["m1".to_string(), "m2".into()]]);
    }

    #[test]
    fn misses_saved_seconds_apart_train_together_each_moment_decided_once() {
        // Three 45 s windows marked 10 s apart, as the miss recorder saves them, and one unrelated recording.
        let window = |end_s: i64| {
            ((end_s - 45) * 50..end_s * 50)
                .map(|k| k * 20_000_000)
                .collect::<Vec<_>>()
        };
        let recordings = vec![
            ("m3".to_string(), window(120)),
            ("m1".to_string(), window(100)),
            (
                "other".to_string(),
                (0..2000)
                    .map(|k| 9_000_000_000_000 + k * 19_998_877)
                    .collect(),
            ),
            ("m2".to_string(), window(110)),
        ];
        let (sets, decide_from) = session_plan(&recordings);
        assert_eq!(sets, vec![vec!["m1".to_string(), "m2".into(), "m3".into()]]);
        let last = |id: &str| {
            *recordings
                .iter()
                .find(|(r, _)| r == id)
                .unwrap()
                .1
                .iter()
                .max()
                .unwrap()
        };
        assert_eq!(decide_from.get("m1"), None);
        assert_eq!(decide_from.get("m2"), Some(&last("m1")));
        assert_eq!(decide_from.get("m3"), Some(&last("m2")));
        assert_eq!(decide_from.get("other"), None);
    }

    #[test]
    fn recordings_sharing_a_session_are_gathered_into_one_set() {
        let stamps = |from: i64, to: i64| (from..to).map(|k| k * 19_998_877).collect::<Vec<_>>();
        let recordings: Vec<(String, Vec<i64>)> = [
            ("a", stamps(0, 100)),
            ("other", stamps(1_000, 1_100)),
            ("relabelled a", stamps(0, 100)),
            ("end of a", stamps(40, 100)),
            ("copy of other", stamps(1_000, 1_100)),
            ("alone", stamps(5_000, 5_100)),
            ("empty", vec![]),
        ]
        .into_iter()
        .map(|(name, stamps)| (name.to_string(), stamps))
        .collect();
        assert_eq!(
            session_sets(&recordings),
            [
                vec!["a", "relabelled a", "end of a"],
                vec!["other", "copy of other"]
            ]
        );
        assert!(session_sets(&recordings[5..]).is_empty());
    }

    #[test]
    fn session_stamps_reads_the_motion_rows_of_a_folder_and_every_row_of_a_single_file() {
        let dir = std::env::temp_dir().join(format!("session-stamps-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(dataset_files::IMU_FILE),
            "# label: \ntimestamp_ns,sequence\n100,1\n120,1\n",
        )
        .unwrap();
        assert_eq!(session_stamps(&dir).unwrap(), vec![100, 120]);
        let single = dir.join("legacy.csv");
        fs::write(&single, "timestamp_ns,label\n5,a\n6,\n").unwrap();
        assert_eq!(session_stamps(&single).unwrap(), vec![5, 6]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_run_may_map_left_out_though_the_catalogue_never_has_it() {
        let known = labels_known_to_training(BTreeSet::from(["pinch_in".to_string()]));
        assert!(known.contains(&LabelId::new("pinch_in").unwrap()));
        assert!(known.contains(&LabelId::new(dataset_files::LEFT_OUT_LABEL).unwrap()));
    }

    #[test]
    fn stretches_left_out_are_always_excluded() {
        let mut data = datasets();
        data[0].labels.push(dataset_files::LEFT_OUT_LABEL.into());
        let checked = check_request(&request(), &data, &sha).unwrap();
        assert_eq!(
            checked.mapping.entries[&LabelId::new("left_out").unwrap()],
            ExampleRole::Exclude
        );
        let mut r = request();
        r.negatives.push("left_out".into());
        assert!(
            check_request(&r, &data, &sha)
                .unwrap_err()
                .contains("can only be excluded")
        );
        // With none left out, nothing is added.
        assert!(
            !check_request(&request(), &datasets(), &sha)
                .unwrap()
                .mapping
                .entries
                .contains_key(&LabelId::new("left_out").unwrap())
        );
    }

    #[test]
    fn a_recording_listed_twice_counts_once() {
        let mut r = request();
        r.dataset_ids.push("s1".into());
        assert_eq!(
            check_request(&r, &datasets(), &sha)
                .unwrap()
                .recordings
                .len(),
            6
        );
    }

    #[test]
    fn the_spec_carries_the_sealed_split_roles_and_the_one_backend_for_the_trainer() {
        let mut r = request();
        r.label_offset_ms = Some(-250);
        r.research = true;
        let checked = check_request(&r, &datasets(), &sha).unwrap();
        let split = plan_split_sessions(
            &checked.recordings,
            &checked.mapping,
            &checked.target,
            &[],
            &checked.sessions,
        )
        .unwrap();
        let paths: BTreeMap<String, PathBuf> = checked
            .recordings
            .iter()
            .map(|r| {
                (
                    r.id.to_string(),
                    PathBuf::from(format!("/data/{}.csv", r.id)),
                )
            })
            .collect();
        let spec = build_spec(&checked, &split, &paths);
        assert_eq!(spec["version"], 1);
        assert_eq!(spec["target"], "pinch");
        assert_eq!(spec["negatives"], serde_json::json!(["fist"]));
        assert_eq!(
            spec["steadyStarts"],
            serde_json::json!(false),
            "the caller sets it from the setting"
        );
        assert_eq!(
            spec["sources"],
            serde_json::json!(["watchPpg", "watchOrientation"])
        );
        assert_eq!(spec["backend"], BACKEND);
        assert_eq!(
            (spec["labelOffsetMs"].as_i64(), spec["research"].as_bool()),
            (Some(-250), Some(true))
        );
        assert_eq!(spec["hardNegatives"], serde_json::json!(false));
        let listed = |key: &str| spec[key].as_array().unwrap().len();
        assert_eq!(listed("train") + listed("evaluation"), 6);
        assert_eq!(spec["recordings"]["s1"], "/data/s1.csv");
        assert_eq!(
            spec["labelTiming"],
            serde_json::json!({"i1": "noGesture", "i2": "noGesture", "i3": "noGesture"}),
            "only the recordings with no pinch say anything: none says how its labels were made"
        );
    }

    #[test]
    fn each_recording_trains_from_its_group_s_label_columns_and_the_history_says_so_only_when_that_changed()
     {
        let mut list = datasets();
        list[0].group = Some("Manual Verified".into());
        list[1].group = Some("openwatch".into());
        let mut checked = check_request(&request(), &list, &sha).unwrap();
        assert!(
            label_columns_param(&checked, &list).is_none(),
            "no columns chosen reads as before"
        );
        let groups = crate::group_settings::GroupSettings::default();
        checked.label_columns = label_columns_of(&checked.recordings, &list, &groups);
        let columns = |id: &str| checked.label_columns[id].clone();
        assert_eq!(columns(&list[0].id), vec!["manual_label", "label"]);
        assert_eq!(columns(&list[1].id), vec!["label"]);
        assert_eq!(columns(&list[2].id), vec!["label"], "in no group: recorded");
        let split = plan_split_sessions(
            &checked.recordings,
            &checked.mapping,
            &checked.target,
            &[],
            &checked.sessions,
        )
        .unwrap();
        let spec = build_spec(&checked, &split, &BTreeMap::new());
        assert_eq!(
            spec["labelColumns"][&list[1].id],
            serde_json::json!(["label"])
        );
        let history = label_columns_param(&checked, &list).unwrap();
        assert_eq!(
            history["Manual Verified"],
            serde_json::json!(["manual_label", "label"])
        );
        assert_eq!(history["openwatch"], serde_json::json!(["label"]));
        assert_eq!(history[""], serde_json::json!(["label"]));
    }

    #[test]
    fn the_standard_labels_are_not_the_gesture_without_being_asked_and_cannot_be_trained() {
        let mut list = datasets();
        list.push(dataset("n1", &["everyday_noise", "still", "supported"]));
        let mut r = request();
        r.dataset_ids.push("n1".into());
        let checked = check_request(&r, &list, &sha).unwrap();
        for standard in ["everyday_noise", "still", "supported"] {
            assert_eq!(
                checked.mapping.entries[&LabelId::new(standard).unwrap()],
                ExampleRole::Negative
            );
        }
        // Left out when asked.
        r.excludes = vec!["still".into()];
        assert_eq!(
            check_request(&r, &list, &sha).unwrap().mapping.entries
                [&LabelId::new("still").unwrap()],
            ExampleRole::Exclude
        );
        r.label = "everyday_noise".into();
        assert!(
            check_request(&r, &list, &sha)
                .unwrap_err()
                .contains("standard label")
        );
    }

    #[test]
    fn the_trainer_is_told_which_recordings_the_camera_timed_and_which_were_estimated() {
        let mut list = datasets();
        list[0].labels_from = Some("camera".into());
        list[1].labels_from = Some("motion".into());
        list[2].labels_from = Some("recorder".into());
        let ids: Vec<String> = list.iter().map(|d| d.id.clone()).collect();
        let timing = label_timing_of(&ids, &list, "pinch");
        // The fist recordings hold no pinch: everyday noise as far as a pinch model goes.
        assert_eq!(
            timing,
            BTreeMap::from([
                (list[0].id.clone(), "camera"),
                (list[1].id.clone(), "estimated"),
                (list[3].id.clone(), "noGesture"),
                (list[4].id.clone(), "noGesture"),
                (list[5].id.clone(), "noGesture")
            ])
        );
        let checked = check_request(&request(), &list, &sha).unwrap();
        assert!(
            checked
                .label_timing
                .values()
                .all(|t| ["camera", "estimated", "noGesture"].contains(t))
        );
    }

    #[test]
    fn a_request_for_the_cnn_reads_the_cnn_s_inputs_and_tells_the_trainer() {
        let mut r = request();
        r.method = Some(CNN_BACKEND.into());
        let checked = check_request(&r, &datasets(), &sha).unwrap();
        assert_eq!(checked.backend, CNN_BACKEND);
        // The 100 Hz CNN: 9 channels of 100 ticks, and the trainer is told the rate.
        assert_eq!(checked.input, cnn_contract_100());
        assert_eq!(checked.input.features.len(), 900);
        let split = plan_split_sessions(
            &checked.recordings,
            &checked.mapping,
            &checked.target,
            &[],
            &checked.sessions,
        )
        .unwrap();
        let spec = build_spec(&checked, &split, &BTreeMap::new());
        assert_eq!(spec["backend"], CNN_BACKEND);
        assert_eq!(spec["motionHz"], MOTION_HZ);
        assert_eq!(
            trainer_backend(CNN_BACKEND),
            Some(model_lab_core::TrainerBackend::PyTorch)
        );
        let args: Vec<String> = trainer_command(CNN_BACKEND)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["--extra", "cnn"]), "{args:?}");
        assert!(
            !trainer_command(BACKEND)
                .as_std()
                .get_args()
                .any(|a| a == "--extra")
        );
        r.method = Some("svm".into());
        assert!(
            check_request(&r, &datasets(), &sha)
                .unwrap_err()
                .contains("no training method 'svm'")
        );
    }

    #[test]
    fn the_trainers_timing_scores_become_the_numbers_shown_and_a_refusal_becomes_its_reason() {
        let line = r#"{"outcome":"ok","scores":[{"offsetMs":0,"auc":0.8,"windows":900,"positives":500},{"offsetMs":250,"auc":null,"windows":0,"positives":0}]}"#;
        let scores = offsets_from(Some(line)).unwrap();
        assert_eq!(
            (scores[0].offset_ms, scores[0].auc, scores[0].windows),
            (0, Some(0.8), 900)
        );
        assert_eq!(scores[1].auc, None);
        let refused = offsets_from(Some(
            r#"{"outcome":"refused","message":"too few recordings"}"#,
        ))
        .unwrap_err();
        assert_eq!(refused, "too few recordings");
        assert!(offsets_from(None).is_err() && offsets_from(Some("not json")).is_err());
    }

    /// A registry with one model, `pinch_in-v2`, saved under `lab` with this manifest and model file.
    fn lab_with(lab: &Path, manifest: serde_json::Value, model: &[u8]) -> model_lab_core::Registry {
        let dir = lab.join("label-models/pinch_in-v2");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("model.cnn"), model).unwrap();
        fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let mut registry = model_lab_core::Registry::default();
        let mut version = model_lab_core::ModelVersion::new(
            model_lab_core::ModelVersionId::new("pinch_in-v2").unwrap(),
            model_lab_core::ProjectId::new("p-pinch_in").unwrap(),
            label_id("pinch_in").unwrap(),
            model_lab_core::ModelOrigin::Imported,
            true,
            Some(model_lab_core::sha256_hex(model)),
            "label-models/pinch_in-v2".into(),
            cnn_v2_contract(),
            model_lab_core::Thresholds::default(),
            QualityRules::default(),
            "2026-11-15T10:00:00Z",
        )
        .unwrap();
        version.name = Some("Pinch v2".into());
        version.thresholds.activation = 0.99;
        registry.versions.insert(version.id.clone(), version);
        registry
    }

    fn v2_manifest(trained_on: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "model": {"file": "model.cnn", "format": "cnn-branches"},
            "preprocessing": {"gate": {"windowMs": 600, "minJerk": 160.5}},
            "provenance": {"backend": CNN_V2_BACKEND, "trainRecordings": trained_on},
        })
    }

    #[test]
    fn a_v2_model_is_continued_from_as_it_runs_and_says_what_it_trained_on() {
        let lab = tempfile::tempdir().unwrap();
        let registry = lab_with(lab.path(), v2_manifest(&["a", "b", "gone"]), b"{}");
        let point = start_point(&registry, lab.path(), "pinch_in-v2", "pinch_in").unwrap();
        assert_eq!(point.name, "Pinch v2");
        assert_eq!(point.threshold, 0.99);
        assert_eq!(point.gate_min_jerk, Some(160.5));
        assert!(point.model.ends_with("label-models/pinch_in-v2/model.cnn"));
        // What it trained on may only train again; the new recordings split as usual.
        let recordings: Vec<RecordingInfo> = ["a", "new"]
            .iter()
            .map(|id| RecordingInfo {
                id: RecordingId::new(*id).unwrap(),
                sha256: "0".repeat(64),
                labels: BTreeSet::new(),
            })
            .collect();
        assert_eq!(
            continued_train_only(&recordings, &point),
            vec![RecordingId::new("a").unwrap()]
        );
        let shown = start_points(
            &registry,
            lab.path(),
            "pinch_in",
            &[dataset("a", &["pinch_in"]), dataset("b", &["pinch_in"])],
        );
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].trained_on, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(shown[0].missing, 1);
        assert!(start_points(&registry, lab.path(), "pinch_out", &[]).is_empty());
    }

    #[test]
    fn only_an_intact_v2_model_that_says_what_it_trained_on_is_continued_from() {
        let lab = tempfile::tempdir().unwrap();
        let mut first = v2_manifest(&["a"]);
        first["provenance"]["backend"] = serde_json::json!(CNN_BACKEND);
        let registry = lab_with(lab.path(), first, b"{}");
        assert!(
            start_point(&registry, lab.path(), "pinch_in-v2", "pinch_in")
                .unwrap_err()
                .contains("not a v2 CNN")
        );
        let registry = lab_with(lab.path(), v2_manifest(&[]), b"{}");
        assert!(
            start_point(&registry, lab.path(), "pinch_in-v2", "pinch_in")
                .unwrap_err()
                .contains("does not say which recordings")
        );
        let registry = lab_with(lab.path(), v2_manifest(&["a"]), b"{}");
        assert!(
            start_point(&registry, lab.path(), "pinch_in-v2", "pinch_out")
                .unwrap_err()
                .contains("detects 'pinch_in'")
        );
        assert!(start_point(&registry, lab.path(), "missing", "pinch_in").is_err());
        fs::write(
            lab.path().join("label-models/pinch_in-v2/model.cnn"),
            b"changed",
        )
        .unwrap();
        assert!(
            start_point(&registry, lab.path(), "pinch_in-v2", "pinch_in")
                .unwrap_err()
                .contains("not the one registered")
        );
    }

    #[test]
    fn a_multi_gesture_request_is_cnn_v2_from_scratch_with_each_gesture_its_own_positive() {
        let data: Vec<DatasetSummary> = ["s1", "s2", "s3"]
            .iter()
            .map(|id| dataset(id, &["pinch"]))
            .chain(["i1", "i2", "i3"].iter().map(|id| dataset(id, &["fist"])))
            .collect();
        let mut r = request();
        r.method = Some(CNN_V2_BACKEND.into());
        r.negatives = vec![];
        r.gestures = vec!["fist".into()];
        let checked = check_request(&r, &data, &sha).unwrap();
        assert_eq!(
            checked.gestures,
            vec![label_id("pinch").unwrap(), label_id("fist").unwrap()]
        );
        assert_eq!(checked.split_targets(), checked.gestures);
        assert_eq!(
            checked.mapping.entries[&label_id("fist").unwrap()],
            ExampleRole::Negative
        );
        let spec = build_spec(
            &checked,
            &model_lab_core::Split {
                train: vec![],
                evaluation: vec![],
            },
            &BTreeMap::new(),
        );
        assert_eq!(spec["gestures"], serde_json::json!(["pinch", "fist"]));
        // One gesture: no list.
        assert!(
            check_request(&request(), &datasets(), &sha)
                .unwrap()
                .gestures
                .is_empty()
        );

        let refused = |edit: fn(&mut TrainRequest)| {
            let mut bad = r.clone();
            edit(&mut bad);
            check_request(&bad, &data, &sha).unwrap_err()
        };
        assert!(refused(|r| r.method = Some(CNN_BACKEND.into())).contains("only CNN v2"));
        assert!(refused(|r| r.gestures = vec!["pinch".into()]).contains("named twice"));
        assert!(refused(|r| r.gestures = vec!["everyday_noise".into()]).contains("standard label"));
        assert!(refused(|r| r.start_from = Some("x".into())).contains("from scratch"));
        assert!(refused(|r| r.excludes = vec!["fist".into()]).contains("left out"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_the_trainer_stops_what_its_launcher_started_too() {
        // A launcher like `uv`: it starts a long child of its own and waits for it.
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!(
            "sleep 60 & echo $! > '{}'; wait",
            pid_file.display()
        ));
        in_own_group(&mut command);
        let mut child = command.spawn().unwrap();
        let mut grandchild = None;
        for _ in 0..100 {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|t| t.trim().parse::<i32>().ok())
            {
                grandchild = Some(pid);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let grandchild = grandchild.expect("the launcher started its child");
        stop_trainer(&mut child).await;
        let mut gone = false;
        for _ in 0..100 {
            // SAFETY: signal 0 only asks whether the process is there.
            if unsafe { libc::kill(grandchild, 0) } != 0 {
                gone = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(gone, "the launcher's child must stop with it");
    }

    #[test]
    fn a_v3_request_learns_many_gestures_and_merges_labels_into_one() {
        let data: Vec<DatasetSummary> = ["s1", "s2", "s3"]
            .iter()
            .map(|id| dataset(id, &["pinch"]))
            .chain(
                ["i1", "i2", "i3"]
                    .iter()
                    .map(|id| dataset(id, &["fist", "ow_pinch"])),
            )
            .collect();
        let mut r = request();
        r.method = Some(CNN_V3_BACKEND.into());
        r.negatives = vec![];
        r.gestures = vec!["fist".into()];
        r.merge = BTreeMap::from([("pinch".to_string(), vec!["ow_pinch".to_string()])]);
        let checked = check_request(&r, &data, &sha).unwrap();
        assert_eq!(checked.backend, CNN_V3_BACKEND);
        assert_eq!(checked.input, label_inference::cnn_v3_contract());
        assert_eq!(checked.input.features.len(), 11 * 150);
        assert_eq!(
            checked.mapping.entries[&label_id("ow_pinch").unwrap()],
            ExampleRole::Negative,
            "a merged label needs no role of its own"
        );
        let spec = build_spec(
            &checked,
            &model_lab_core::Split {
                train: vec![],
                evaluation: vec![],
            },
            &BTreeMap::new(),
        );
        assert_eq!(spec["backend"], CNN_V3_BACKEND);
        assert_eq!(spec["merge"], serde_json::json!({"pinch": ["ow_pinch"]}));
        assert!(
            TRAINED_BACKENDS.contains(&CNN_V3_BACKEND),
            "or the start-up purge deletes its models"
        );
        assert!(
            trainer_backend(CNN_V3_BACKEND).is_some(),
            "or no run of it can begin"
        );
        assert_eq!(
            trained_contract(CNN_V3_BACKEND),
            Some(label_inference::cnn_v3_contract())
        );

        let refused = |edit: fn(&mut TrainRequest)| {
            let mut bad = r.clone();
            edit(&mut bad);
            check_request(&bad, &data, &sha).unwrap_err()
        };
        assert!(refused(|r| r.gestures.clear()).contains("two or more"));
        assert!(
            refused(|r| {
                r.merge = BTreeMap::from([("tap".to_string(), vec!["ow_pinch".to_string()])]);
            })
            .contains("not one of the gestures")
        );
        assert!(
            refused(|r| {
                r.merge = BTreeMap::from([("pinch".to_string(), vec!["fist".to_string()])]);
            })
            .contains("gesture of its own")
        );
        assert!(refused(|r| r.excludes = vec!["ow_pinch".into()]).contains("left out"));
        assert!(refused(|r| r.method = Some(CNN_V2_BACKEND.into())).contains("only CNN v3 merges"));
        assert!(refused(|r| r.motion_hz = Some(50)).contains("rate"));
        // Up to 64 gestures; v2 stays at 6.
        let mut many = r.clone();
        many.merge.clear();
        many.gestures = (0..10).map(|i| format!("g{i}")).collect();
        assert!(check_request(&many, &data, &sha).is_ok());
        many.method = Some(CNN_V2_BACKEND.into());
        assert!(
            check_request(&many, &data, &sha)
                .unwrap_err()
                .contains("at most 6")
        );
    }

    #[test]
    fn a_multi_gesture_model_takes_each_output_and_its_thresholds_from_the_trainer() {
        let out = tempfile::tempdir().unwrap();
        for (gesture, index, activation) in [("pinch_in", 1, 0.9), ("pinch_out", 2, 0.97)] {
            let dir = out.path().join("gestures").join(gesture).join("bundle");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("manifest.json"),
                serde_json::json!({"output": {"positiveIndex": index}, "thresholds": {"activation": activation, "release": 0.8, "cooldownMs": 1500, "trigger": "peak"}}).to_string(),
            )
            .unwrap();
        }
        let result = serde_json::json!({"gestures": {
            "pinch_in": {"metrics": {"events": {"gestureRecall": 0.8, "falseActivationsPerHour": 2.0, "recordings": 5}}},
            "pinch_out": {"metrics": {}},
        }});
        let outputs = model_outputs(
            out.path(),
            &[
                label_id("pinch_in").unwrap(),
                label_id("pinch_out").unwrap(),
            ],
            &result,
        )
        .unwrap();
        assert_eq!(
            outputs
                .iter()
                .map(|o| (o.label.as_str(), o.index, o.thresholds.activation))
                .collect::<Vec<_>>(),
            [("pinch_in", 1, 0.9), ("pinch_out", 2, 0.97)]
        );
        assert_eq!(outputs[0].thresholds.trigger, model_lab_core::Trigger::Peak);
        assert_eq!(outputs[0].figures.as_ref().unwrap().recall, Some(0.8));
        assert!(outputs[1].figures.is_none());
        assert!(model_outputs(out.path(), &[label_id("fist").unwrap()], &result).is_err());
    }
}
