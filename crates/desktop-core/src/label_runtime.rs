//! Runs the per-label models in this process (see `crates/label-inference`), fed by the same watch events as the rest
//! of the app.
//!
//! This is the host: it opens the per-label registry, loads whichever models are active, feeds telemetry in, ticks a
//! timer so a stalled stream is noticed, and reports what the runtime decides. It decides nothing itself. Detections
//! are held here for the recipe engine to read; nothing in this module performs an action.
//!
//! The runtime stays **Off** until the registry says otherwise, and any failure to open or load leaves it Off or leaves
//! that label without a model: it fails closed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::host::{Host, State};
use chrono::{SecondsFormat, Utc};
use label_inference::{
    ClearReason, Conflict, DetectionEvent, LabelRuntime, ModelLoadFailure, RuntimeMode,
    RuntimeOutput, clean_staging, load_active_models, publish_staged, stage_bundle,
};
use model_lab_core::{
    FileStore, LabelId, LifecycleState, ModelVersionId, RegistryStore, open_registry,
};
use serde::Serialize;
use spatial_protocol::{WatchOrientationSample, WatchPpgBatchSample};
use tracing::{error, info, warn};

use crate::automation::AutomationRuntime;
use crate::model_lab::MODEL_LAB_DIR_NAME;

pub const LABEL_DETECTIONS_EVENT: &str = "label-detections";
/// What a model being compared beside the active ones detects (see [`ShadowSlot`]). Only ever shown, never acted on.
pub const LABEL_SHADOW_EVENT: &str = "label-shadow-detections";
/// Sent when the set of registered models changes (an import).
pub const LABEL_MODELS_EVENT: &str = "label-models-changed";
/// Sent when the hand goes from still to moving or back (see [`HandSteadinessView`]).
pub const HAND_STEADINESS_EVENT: &str = "hand-steadiness";
/// Whether each running model can catch a gesture now (`label_inference::readiness`): sent when a state changes or its
/// countdown moves, never on every sample.
pub const LABEL_READINESS_EVENT: &str = "label-readiness";

/// One running model's readiness, for the UI: `state` is `ready`, `moving`, `settling`, `waiting`, `stale`, `warmingUp`,
/// `gap` or `offWrist`, and `readyInMs` how long until ready when that is known (the UI counts it down itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessView {
    pub label: String,
    pub state: String,
    pub ready_in_ms: Option<u64>,
}

/// A wait for readiness shorter than this ends without a buzz: only a wait the user noticed is worth one.
const READY_BUZZ_AFTER_NS: u64 = 1_500_000_000;
/// At most one ready buzz this often.
const READY_BUZZ_GAP_NS: u64 = 3_000_000_000;
/// The ready buzz: short, unlike a guided session's cues.
pub const READY_BUZZ_MS: u32 = 40;
/// A countdown that moved less than this is not sent again.
const READINESS_RESEND_NS: u64 = 150_000_000;

/// What was last sent to the UI about readiness, and when a wait began, to send only changes and buzz once a wait ends.
#[derive(Debug, Default)]
struct ReadinessTracker {
    shown: Vec<ReadinessView>,
    /// When each shown model's countdown ends, on the host's clock.
    deadlines: Vec<Option<u64>>,
    /// Since when not every model has been ready.
    waiting_since: Option<u64>,
    last_buzz: Option<u64>,
}

impl ReadinessTracker {
    /// Takes the readiness now; says whether to send it, and whether to buzz (every model ready again after a wait long
    /// enough to notice, and no buzz just before).
    fn update(&mut self, views: Vec<ReadinessView>, now_ns: u64) -> (bool, bool) {
        let deadlines: Vec<Option<u64>> = views
            .iter()
            .map(|v| v.ready_in_ms.map(|ms| now_ns + ms * 1_000_000))
            .collect();
        let moved = views.len() != self.shown.len()
            || views
                .iter()
                .zip(&self.shown)
                .any(|(a, b)| a.label != b.label || a.state != b.state)
            || deadlines
                .iter()
                .zip(&self.deadlines)
                .any(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.abs_diff(*b) > READINESS_RESEND_NS,
                    (a, b) => a.is_some() != b.is_some(),
                });
        let ready = views.iter().all(|v| v.state == "ready");
        let mut buzz = false;
        if ready {
            if let Some(since) = self.waiting_since.take() {
                buzz = !views.is_empty()
                    && now_ns.saturating_sub(since) >= READY_BUZZ_AFTER_NS
                    && self
                        .last_buzz
                        .is_none_or(|at| now_ns.saturating_sub(at) >= READY_BUZZ_GAP_NS);
                if buzz {
                    self.last_buzz = Some(now_ns);
                }
            }
        } else if self.waiting_since.is_none() {
            self.waiting_since = Some(now_ns);
        }
        if moved {
            self.shown = views;
            self.deadlines = deadlines;
        }
        (moved, buzz)
    }
}
const TICK_INTERVAL: Duration = Duration::from_millis(100);

/// Whether the hand is still right now, from the last second of the watch's motion (`label_inference::steadiness`). A
/// gesture may only start when it was still just before; this is for showing it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HandSteadinessView {
    /// `still`, `moving`, `unknown` (not enough motion to tell, as when the watch is not streaming), or `offWrist`.
    pub state: String,
    pub accel_spread: Option<f64>,
    pub turning: Option<f64>,
    pub tilt_change_deg: Option<f64>,
    /// Settings → Still hand is on, so a moving hand really does hold a gesture back. Off, this is only a measure.
    pub gate_on: bool,
}

impl From<label_inference::steadiness::Verdict> for HandSteadinessView {
    fn from(verdict: label_inference::steadiness::Verdict) -> Self {
        use label_inference::steadiness::Verdict;
        let (state, measures) = match verdict {
            Verdict::Steady(m) => ("still", Some(m)),
            Verdict::Moving(m) => ("moving", Some(m)),
            Verdict::Unknown => ("unknown", None),
        };
        Self {
            state: state.into(),
            accel_spread: measures.map(|m| m.accel_spread),
            turning: measures.map(|m| m.turning),
            tilt_change_deg: measures.map(|m| m.tilt_change_deg),
            gate_on: false,
        }
    }
}

/// Labels that are two moments of one gesture and can never both be acted on at once: if both models fire together,
/// both are held off rather than one being guessed (the Recorder's camera marks them, `pinchEdgeMarker.ts`).
const EXCLUSIVE_LABELS: &[&[&str]] = &[&["pinch_in", "pinch_out"]];

fn exclusivity_groups() -> Vec<label_inference::ExclusivityGroup> {
    EXCLUSIVE_LABELS
        .iter()
        .map(|labels| label_inference::ExclusivityGroup {
            labels: labels
                .iter()
                .filter_map(|label| LabelId::new(*label).ok())
                .collect(),
        })
        .collect()
}

/// A runtime that, with `steady_starts`, only lets a gesture start when the hand was still before it.
fn runtime_with_gate(steady_starts: bool) -> LabelRuntime {
    let mut runtime = LabelRuntime::default();
    runtime.set_steadiness_gate(steady_starts);
    runtime.set_exclusivity(exclusivity_groups());
    runtime
}

/// What the UI and the recipe engine are told when detections change.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectionReport {
    pub events: Vec<DetectionEventView>,
    pub conflicts: Vec<Vec<String>>,
    pub rejections: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DetectionEventView {
    Rising {
        label: String,
        confidence: f64,
        timestamp_ns: u64,
    },
    Active {
        label: String,
        confidence: f64,
        timestamp_ns: u64,
    },
    Falling {
        label: String,
        timestamp_ns: u64,
        reason: String,
    },
}

impl From<&DetectionEvent> for DetectionEventView {
    fn from(event: &DetectionEvent) -> Self {
        match event {
            DetectionEvent::Rising {
                label,
                confidence,
                timestamp_ns,
            } => Self::Rising {
                label: label.to_string(),
                confidence: *confidence,
                timestamp_ns: *timestamp_ns,
            },
            DetectionEvent::Active {
                label,
                confidence,
                timestamp_ns,
            } => Self::Active {
                label: label.to_string(),
                confidence: *confidence,
                timestamp_ns: *timestamp_ns,
            },
            DetectionEvent::Falling {
                label,
                timestamp_ns,
                reason,
            } => Self::Falling {
                label: label.to_string(),
                timestamp_ns: *timestamp_ns,
                reason: match reason {
                    ClearReason::ScoreBelowRelease => "scoreBelowRelease".to_string(),
                    ClearReason::Conflict => "conflict".to_string(),
                    ClearReason::Rejected(why) => format!("rejected: {why}"),
                    ClearReason::ModelChanged => "modelChanged".to_string(),
                    ClearReason::Runtime(why) => format!("runtime: {why}"),
                },
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantinedView {
    pub id: String,
    pub diagnostic: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadFailureView {
    pub label: String,
    pub version: String,
    pub detail: String,
}

impl From<&ModelLoadFailure> for LoadFailureView {
    fn from(failure: &ModelLoadFailure) -> Self {
        Self {
            label: failure.label.to_string(),
            version: failure.version.to_string(),
            detail: failure.detail.clone(),
        }
    }
}

/// Whether the bundle in `dir` is a kind of model this app runs (the PPG + IMU or the PPG-only pinch-start trees, or the
/// CNN), in its kind's file format, from its manifest alone.
fn is_current_bundle(dir: &Path) -> bool {
    std::fs::read(dir.join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|m| {
            m["preprocessing"]["kind"]
                .as_str()
                .and_then(label_inference::ModelKind::from_preprocessing)
                .is_some_and(|kind| m["model"]["format"] == kind.model_format())
        })
}

/// The files of the stores that belonged to the old kinds of model (network designs, fine-tune plans).
const OLD_STORE_FILES: [&str; 2] = ["network-designs.json", "fine-tune-plans.json"];

/// The inputs of every model this app can still run: whatever its trainer backends make (see
/// `label_training::TRAINED_BACKENDS`), and the older kinds it still loads. A run or model reading anything else is old.
fn kept_contracts() -> Vec<model_lab_core::InputContract> {
    let mut contracts: Vec<_> = crate::label_training::TRAINED_BACKENDS
        .iter()
        .flat_map(|backend| crate::label_training::trained_contracts(backend))
        .collect();
    contracts.extend([
        label_inference::pinch_start_contract(),
        label_inference::ppg_onset_contract(),
        // The CNN at its first 25 Hz grid, which the runtime still loads.
        label_inference::cnn_contract(),
        label_inference::cnn_contract_100(),
    ]);
    contracts
}

/// Where the start-up purge puts what it takes out, under the model lab. Nothing it takes out is deleted: a model it
/// should have kept (as the CNN v2 was not, before it was listed) can be moved back and the app restarted.
const SET_ASIDE_DIR: &str = "set-aside";

/// Moves `path`, which must be inside the model lab `dir`, to the same place under `set-aside/<stamp>/`. Never deletes:
/// whatever cannot be moved stays where it is. Whether it was moved.
fn set_aside(dir: &Path, path: &Path, stamp: &str) -> bool {
    let Ok(relative) = path.strip_prefix(dir) else {
        return false;
    };
    let target = dir.join(SET_ASIDE_DIR).join(stamp).join(relative);
    target
        .parent()
        .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok())
        && std::fs::rename(path, &target).is_ok()
}

/// Takes every model this app can no longer run, with the training runs that made them, out of the registry, and moves
/// their files under `set-aside/<time>/` with a record of the registry entries (never deleting them): a version whose bundle
/// is not a kind this app loads, a run sealed with inputs no kind here reads, the legacy quarantined models. The old
/// network-design and fine-tune stores are removed. Recordings and labels are never touched. Does nothing when there is
/// nothing old, so it runs at every start.
fn purge_old_models(store: &mut RegistryStore<FileStore>, dir: &Path) -> Result<(), String> {
    let contracts = kept_contracts();
    let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let purged = store
        .mutate(|registry| {
            Ok(registry.purge(
                |version| {
                    label_inference::removable_model_dir(dir, version)
                        .is_some_and(|path| is_current_bundle(&path))
                },
                |_, snapshot| snapshot.is_some_and(|s| contracts.contains(&s.input)),
            ))
        })
        .map_err(|e| e.to_string())?;
    // The registry entries taken out are kept beside their files, so a model can be put back by hand.
    if !purged.versions.is_empty() || !purged.runs.is_empty() {
        let record = serde_json::json!({
            "why": "set aside at start: their inputs are not a kind this app runs",
            "versions": purged.versions,
            "runs": purged.runs,
        });
        let file = dir
            .join(SET_ASIDE_DIR)
            .join(&stamp)
            .join("registry-entries.json");
        if let Some(parent) = file.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(
                &file,
                serde_json::to_vec_pretty(&record).unwrap_or_default(),
            );
        }
    }
    for version in &purged.versions {
        if let Some(path) = label_inference::removable_model_dir(dir, version) {
            set_aside(dir, &path, &stamp);
        }
    }
    for run in &purged.runs {
        set_aside(dir, &dir.join("training-runs").join(run.as_str()), &stamp);
    }
    // Run folders the registry no longer lists (their records were deleted before) whose spec names another backend.
    let mut leftovers = 0;
    let runs_dir = dir.join("training-runs");
    if let Ok(entries) = std::fs::read_dir(&runs_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let listed = model_lab_core::RunId::new(name.clone())
                .is_ok_and(|id| store.registry().runs.contains_key(&id));
            if listed || !entry.path().is_dir() {
                continue;
            }
            let backend = std::fs::read(entry.path().join("spec.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .and_then(|spec| spec["backend"].as_str().map(str::to_string));
            if backend
                .is_some_and(|b| !crate::label_training::TRAINED_BACKENDS.contains(&b.as_str()))
            {
                set_aside(dir, &entry.path(), &stamp);
                leftovers += 1;
            }
        }
    }
    for legacy in &purged.quarantined {
        let plain = !legacy.id.is_empty()
            && legacy
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if plain {
            set_aside(dir, &dir.join(&legacy.id), &stamp);
        }
    }
    let mut stores = 0;
    for file in OLD_STORE_FILES {
        if std::fs::remove_file(dir.join(file)).is_ok() {
            stores += 1;
        }
    }
    if !purged.is_empty() || stores > 0 || leftovers > 0 {
        info!(
            models = purged.versions.len(),
            runs = purged.runs.len(),
            leftover_runs = leftovers,
            snapshots = purged.snapshots.len(),
            legacy = purged.quarantined.len(),
            stores,
            set_aside = %dir.join(SET_ASIDE_DIR).join(&stamp).display(),
            "set aside the models this app can no longer run"
        );
    }
    Ok(())
}

/// One registered model, for the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelModelView {
    pub id: String,
    pub label: String,
    /// The name the user gave it, if any; the UI shows it in place of the id.
    pub name: Option<String>,
    pub state: LifecycleState,
    pub deployable: bool,
    /// It did not pass the checks for going live: it can be activated, but it only ever reports.
    pub monitor_only: bool,
    /// When the user let this monitor-only model act in Live anyway; `None` while it only reports.
    pub live_override: Option<String>,
    pub imported: bool,
    pub model_sha256: Option<String>,
    pub created_at: String,
    /// This model is the label's active one.
    pub active: bool,
    /// The score a detection starts at.
    pub activation: f64,
    /// The score a detection ends at.
    pub release: f64,
    /// Each change of its thresholds since it was made, oldest first.
    pub threshold_changes: Vec<model_lab_core::ThresholdChange>,
    /// How it did on its held-out recordings, from its manifest; `None` when the manifest says nothing.
    pub evaluation: Option<ModelEvaluationView>,
    /// For one gesture's model of a multi-gesture network: every gesture the network learnt (its manifest's
    /// `provenance.gestures`), each with a model of its own. Empty for a model of one gesture.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gestures: Vec<String>,
    /// For a multi-gesture model (one model, an output per gesture): each output, its own first. Empty for one gesture.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<ModelOutputView>,
}

/// One output of a multi-gesture model: its gesture, the thresholds it runs at, whether it is that gesture's active
/// model, and how it did at those thresholds.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelOutputView {
    pub label: String,
    pub activation: f64,
    pub release: f64,
    pub active: bool,
    pub evaluation: Option<ModelEvaluationView>,
}

/// A model's held-out results as its bundle's manifest records them (`provenance.evaluation*`).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModelEvaluationView {
    /// The share of gesture starts it caught, 0 to 1.
    pub recall: Option<f64>,
    pub false_activations_per_hour: Option<f64>,
    /// The threshold they were measured at: the one training chose, or the one set later and measured as it was set.
    pub at_threshold: Option<f64>,
    /// Where they come from: `training` (its manifest, at the threshold training chose) or `thresholdCard` (played
    /// through its test recordings at the threshold it runs at, when that was set).
    pub measured: &'static str,
}

impl ModelEvaluationView {
    /// From a manifest's JSON; `None` when it has neither figure.
    fn from_manifest(manifest: &serde_json::Value) -> Option<Self> {
        let provenance = manifest.get("provenance")?;
        let figure = |key: &str| provenance.get(key).and_then(serde_json::Value::as_f64);
        let view = Self {
            recall: figure("evaluationGestureRecall"),
            false_activations_per_hour: figure("evaluationFalseActivationsPerHour"),
            at_threshold: manifest
                .get("thresholds")
                .and_then(|t| t.get("activation"))
                .and_then(serde_json::Value::as_f64),
            measured: "training",
        };
        (view.recall.is_some() || view.false_activations_per_hour.is_some()).then_some(view)
    }

    /// The figures to show for a model running at `thresholds`: those measured when its threshold was last set, if that
    /// is the one it runs at, else its manifest's (`from_manifest`), which say the threshold they are at.
    fn for_version(
        version: &model_lab_core::ModelVersion,
        manifest: Option<&serde_json::Value>,
    ) -> Option<Self> {
        let latest = version.threshold_changes.last().and_then(|change| {
            let figures = change.figures.as_ref()?;
            ((change.to_activation - version.thresholds.activation).abs() < 1e-9).then_some(Self {
                recall: figures.recall,
                false_activations_per_hour: figures.false_activations_per_hour,
                at_threshold: Some(change.to_activation),
                measured: "thresholdCard",
            })
        });
        latest.or_else(|| manifest.and_then(Self::from_manifest))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedModelView {
    pub id: String,
    pub label: String,
    pub model_sha256: String,
    pub project_created: bool,
}

/// A snapshot of the runtime for the UI.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelRuntimeStatus {
    pub mode: String,
    pub loaded_labels: Vec<String>,
    pub load_failures: Vec<LoadFailureView>,
    pub quarantined: Vec<QuarantinedView>,
    /// Set when the registry could not be opened; the runtime is then Off.
    pub registry_error: Option<String>,
    /// Labels detected right now that are cleared to act (Live only).
    pub active_detections: Vec<String>,
    pub last_scores: BTreeMap<String, f64>,
    /// Models being given inputs far outside what they were trained on, so their answers mean little.
    pub input_warnings: Vec<InputWarningView>,
}

/// One model whose live inputs are unlike its training ones (see `label_inference::InputWarning`).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InputWarningView {
    pub label: String,
    pub model_id: String,
    /// The share of the last few seconds' windows that were unfamiliar, from 0 to 1.
    pub unfamiliar_share: f64,
    /// The inputs furthest outside their training range, most first.
    pub worst: Vec<OutsideInputView>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OutsideInputView {
    pub name: String,
    pub value: f64,
    pub low: f64,
    pub high: f64,
}

impl From<&label_inference::InputWarning> for InputWarningView {
    fn from(warning: &label_inference::InputWarning) -> Self {
        Self {
            label: warning.label.to_string(),
            model_id: warning.model_version.to_string(),
            unfamiliar_share: warning.unfamiliar_share,
            worst: warning
                .worst
                .iter()
                .map(|w| OutsideInputView {
                    name: w.name.clone(),
                    value: w.value,
                    low: w.low,
                    high: w.high,
                })
                .collect(),
        }
    }
}

/// Decides when the recipe engine needs to hear from the label runtime. The runtime reports on every watch sample (tens of
/// times a second), but recipes only care when what they can see changes: what is loaded, what is detected, a one-shot
/// starting or being cut short, and a one-shot's moment ending. Telling the engine about every sample made every sample
/// cost an extra engine step.
#[derive(Default)]
struct PushGate {
    last: Option<(BTreeSet<String>, BTreeSet<String>)>,
    /// When a one-shot that started recently stops counting, so the engine is told once more to forget it.
    pulse_expires_ns: Option<u64>,
}

impl PushGate {
    fn needed(
        &mut self,
        loaded: &BTreeSet<String>,
        held: &BTreeSet<String>,
        edges: bool,
        now_ns: u64,
    ) -> bool {
        let changed = self
            .last
            .as_ref()
            .is_none_or(|(l, h)| l != loaded || h != held);
        if changed {
            self.last = Some((loaded.clone(), held.clone()));
        }
        let expired = self.pulse_expires_ns.is_some_and(|at| now_ns >= at);
        if expired {
            self.pulse_expires_ns = None;
        }
        if edges {
            // A little past the engine's own window, so the push that clears it lands after the pulse is over.
            self.pulse_expires_ns = Some(now_ns + crate::automation::MODEL_PULSE_NS + 1_000_000);
        }
        changed || edges || expired
    }
}

#[derive(Default)]
struct HostState {
    status: LabelRuntimeStatus,
    /// Labels whose detection is currently active and allowed to be acted on.
    actionable_active: BTreeSet<LabelId>,
    store: Option<RegistryStore<FileStore>>,
}

/// A model run beside the active ones, to compare it with the camera before anything is switched on. It has a runtime of
/// its own that is always in Monitor, so it can only report: what it detects goes to the display (`label-shadow-detections`)
/// and nowhere else, never to recipes, and it never changes which models are active. It runs only while the model runtime
/// itself is not Off.
struct ShadowSlot {
    model_id: String,
    label: String,
    runtime: LabelRuntime,
}

/// What the display is told about the model being compared.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowReport {
    pub model_id: String,
    pub label: String,
    pub events: Vec<DetectionEventView>,
}

/// The report for a shadow runtime's output, or nothing when it detected nothing new.
fn shadow_report(model_id: &str, label: &str, output: &RuntimeOutput) -> Option<ShadowReport> {
    (!output.events.is_empty()).then(|| ShadowReport {
        model_id: model_id.into(),
        label: label.into(),
        events: output.events.iter().map(DetectionEventView::from).collect(),
    })
}

pub struct LabelRuntimeHost {
    push_gate: Mutex<PushGate>,
    shadow: Mutex<Option<ShadowSlot>>,
    runtime: Mutex<LabelRuntime>,
    state: Mutex<HostState>,
    started_at: Instant,
    /// The hand's state last sent to the UI, so it is only sent when it changes.
    steadiness_shown: Mutex<Option<(String, bool)>>,
    /// The models' readiness last sent to the UI, and the wait the ready buzz ends.
    readiness: Mutex<ReadinessTracker>,
    /// Whether a gesture may only start from a still hand (the `steadyStartsOnly` setting).
    steady_starts: std::sync::atomic::AtomicBool,
}

impl Default for LabelRuntimeHost {
    fn default() -> Self {
        Self {
            push_gate: Mutex::new(PushGate::default()),
            shadow: Mutex::new(None),
            runtime: Mutex::new(runtime_with_gate(false)),
            state: Mutex::new(HostState::default()),
            started_at: Instant::now(),
            steadiness_shown: Mutex::new(None),
            readiness: Mutex::new(ReadinessTracker::default()),
            steady_starts: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::Off => "off",
        RuntimeMode::Monitor => "monitor",
        RuntimeMode::Live => "live",
    }
}

impl LabelRuntimeHost {
    fn now_ns(&self) -> u64 {
        self.started_at
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64
    }

    /// The labels with a detection that is active and cleared to be acted on.
    #[allow(dead_code)]
    pub fn active_detections(&self) -> BTreeSet<LabelId> {
        self.state
            .lock()
            .map(|s| s.actionable_active.clone())
            .unwrap_or_default()
    }

    /// Every label a project, mapping or model in the registry refers to; `None` when there is no registry to ask.
    pub fn labels_in_registry(&self) -> Option<BTreeSet<String>> {
        let state = self.state.lock().ok()?;
        let registry = state.store.as_ref()?.registry();
        let mut labels = BTreeSet::new();
        for project in registry.projects.values() {
            labels.insert(project.target.to_string());
            labels.extend(project.mapping.entries.keys().map(ToString::to_string));
        }
        labels.extend(registry.versions.values().map(|v| v.label.to_string()));
        Some(labels)
    }

    /// What the model registry's training history says about each label, for the Labels tab.
    pub fn registry_usage(&self) -> BTreeMap<String, LabelRegistryUsage> {
        let Ok(state) = self.state.lock() else {
            return BTreeMap::new();
        };
        state
            .store
            .as_ref()
            .map(|store| registry_usage_of(store.registry()))
            .unwrap_or_default()
    }

    pub fn training_history(&self) -> Vec<TrainingHistoryProject> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        state
            .store
            .as_ref()
            .map(|store| training_history_of(store.registry()))
            .unwrap_or_default()
    }

    /// Deletes the training history of one label: its project, that project's runs and their sealed snapshots. Refused
    /// while a model of the label exists, or while another label's training history refers to it (its snapshots are
    /// sealed and cannot be edited).
    pub fn delete_label_history(&self, app: &Host, label: &str) -> Result<usize, String> {
        let usage = self.registry_usage();
        if let Some(found) = usage.get(label)
            && !found.mapped_in.is_empty()
        {
            return Err(format!(
                "'{label}' is used as another label in the training history of {}. That history is sealed: delete the history of {} first, or archive '{label}' instead",
                found
                    .mapped_in
                    .iter()
                    .map(|l| format!("'{l}'"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if found.mapped_in.len() == 1 {
                    "that label"
                } else {
                    "those labels"
                },
            ));
        }
        let label_id = LabelId::new(label).map_err(|e| e.to_string())?;
        let project = self
            .state
            .lock()
            .map_err(|_| "model state is unavailable".to_string())?
            .store
            .as_ref()
            .and_then(|store| {
                store
                    .registry()
                    .projects
                    .values()
                    .find(|project| project.target == label_id)
                    .map(|project| project.id.clone())
            });
        let Some(project) = project else {
            return Ok(0);
        };
        self.change_registry(app, |registry| {
            registry
                .remove_project_history(&project)
                .map(|(runs, snapshots)| 1 + runs + snapshots)
        })
    }

    /// Runs `change` on the model registry, which saves it before adopting it. For work that runs outside this module.
    pub fn with_store<T>(
        &self,
        change: impl FnOnce(&mut RegistryStore<FileStore>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "model state is unavailable".to_string())?;
        let store = state
            .store
            .as_mut()
            .ok_or_else(|| "the model registry is not available".to_string())?;
        change(store)
    }

    /// Tells the UI the set of registered models changed.
    pub fn announce_models_changed(app: &Host) {
        let _ = app.emit(LABEL_MODELS_EVENT, ());
    }

    pub fn status(&self) -> LabelRuntimeStatus {
        relock(&self.state, "model state").status.clone()
    }

    /// Opens the registry (migrating the old one if needed), loads the active models and sets the mode. Anything that
    /// fails leaves the runtime Off and says why.
    pub fn load(&self, app: &Host) {
        let Ok(base) = app.path().app_data_dir() else {
            self.set_registry_error("could not resolve the app data directory".into());
            return;
        };
        let dir: PathBuf = base.join(MODEL_LAB_DIR_NAME);
        // Whatever an interrupted import left behind is not trusted.
        clean_staging(&dir);
        let legacy = dir.join("registry.json");
        let (mut store, report) = match open_registry(&dir, Some(&legacy)) {
            Ok(opened) => opened,
            Err(error) => {
                warn!(%error, "the per-label model registry could not be opened; label inference stays off");
                self.set_registry_error(error.to_string());
                return;
            }
        };
        if let Some(report) = &report {
            info!(
                legacy = report.legacy_models,
                quarantined = report.quarantined,
                "migrated the old model registry"
            );
        }
        if let Err(error) = purge_old_models(&mut store, &dir) {
            warn!(%error, "could not remove the models this app can no longer run");
        }
        // A remembered Live restarts as Monitor, and that is saved so the registry and the runtime agree.
        let startup_mode = store.registry().mode_at_startup();
        if startup_mode != store.registry().inference_mode
            && let Err(error) = store.mutate(|r| {
                r.set_inference_mode(startup_mode);
                Ok(())
            })
        {
            warn!(%error, "could not save the startup inference mode");
            // Running in the remembered Live mode is not an option: stay off.
            self.set_registry_error(format!(
                "could not save the startup inference mode: {error}"
            ));
            return;
        }
        let quarantined: Vec<QuarantinedView> = store
            .registry()
            .quarantined
            .iter()
            .map(|q| QuarantinedView {
                id: q.id.clone(),
                diagnostic: q.diagnostic.clone(),
            })
            .collect();
        if let Ok(mut state) = self.state.lock() {
            state.status = LabelRuntimeStatus {
                quarantined,
                ..LabelRuntimeStatus::default()
            };
            state.store = Some(store);
        }
        self.reload_models(app);
    }

    /// Loads whatever the registry now says is active into the runtime and sets its mode from the registry. A model
    /// that is being replaced is released before the new one is used (the runtime does that); anything that fails to
    /// load leaves that label without a model.
    fn reload_models(&self, app: &Host) {
        let Ok(dir) = Self::model_lab_dir(app) else {
            return;
        };
        let registry = match self.state.lock() {
            Ok(state) => state.store.as_ref().map(|s| s.registry().clone()),
            Err(_) => None,
        };
        let Some(registry) = registry else { return };
        let (models, failures) = load_active_models(&registry, &dir);
        for failure in &failures {
            warn!(label = %failure.label, version = %failure.version, detail = %failure.detail, "an active model could not be loaded");
        }
        let mode: RuntimeMode = registry.inference_mode.into();
        let loaded_labels: Vec<String> = models.iter().map(|m| m.label.to_string()).collect();
        let outputs = {
            let mut runtime = relock(&self.runtime, "model runtime");
            let first = runtime.set_models(models);
            let second = runtime.set_mode(mode);
            [first, second]
        };
        {
            let mut state = relock(&self.state, "model state");
            state.status.mode = mode_name(mode).to_string();
            state.status.loaded_labels = loaded_labels;
            state.status.load_failures = failures.iter().map(LoadFailureView::from).collect();
            state.status.registry_error = None;
        }
        for output in outputs {
            self.dispatch(app, output);
        }
    }

    /// Applies one registry change (saved before it is adopted), then reloads the runtime and tells the UI.
    fn change_registry<T>(
        &self,
        app: &Host,
        change: impl FnOnce(&mut model_lab_core::Registry) -> Result<T, model_lab_core::RegistryError>,
    ) -> Result<T, String> {
        let result = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "model state is unavailable".to_string())?;
            let store = state
                .store
                .as_mut()
                .ok_or_else(|| "the model registry is not available".to_string())?;
            store.mutate(change).map_err(|e| e.to_string())?
        };
        self.reload_models(app);
        let _ = app.emit(LABEL_MODELS_EVENT, ());
        Ok(result)
    }

    fn version_for(&self, id: &str) -> Result<model_lab_core::ModelVersion, String> {
        let id = ModelVersionId::new(id).map_err(|e| e.to_string())?;
        self.state
            .lock()
            .map_err(|_| "model state is unavailable".to_string())?
            .store
            .as_ref()
            .and_then(|s| s.registry().versions.get(&id).cloned())
            .ok_or_else(|| "there is no such model".to_string())
    }

    /// What the Inspect view shows about a model (see `ModelInspectionView`).
    pub fn inspect_model(
        &self,
        app: &Host,
        id: &str,
        output: Option<&str>,
    ) -> Result<ModelInspectionView, String> {
        let version = self.version_for(id)?;
        read_model_inspection_of(&Self::model_lab_dir(app)?, &version, output)
    }

    /// Moves a model between Draft, Evaluated, Approved and Archived. Becoming active is only through activation.
    pub fn set_model_state(&self, app: &Host, id: &str, to: LifecycleState) -> Result<(), String> {
        let id = ModelVersionId::new(id).map_err(|e| e.to_string())?;
        let now = Self::now_rfc3339();
        self.change_registry(app, |r| r.transition(&id, to, &now))
    }

    /// Lets a monitor-only model act in Live anyway, or takes that back. The running models reload, so it applies at once.
    pub fn set_live_override(&self, app: &Host, id: &str, allowed: bool) -> Result<(), String> {
        let id = ModelVersionId::new(id).map_err(|e| e.to_string())?;
        let now = Self::now_rfc3339();
        self.change_registry(app, |r| r.set_live_override(&id, allowed, &now))
    }

    /// Makes an approved model the label's active one. The model is loaded and checked first: a model that cannot run
    /// is never made active, so activating cannot silently leave a label without one.
    pub fn activate_model(&self, app: &Host, id: &str) -> Result<(), String> {
        let version = self.version_for(id)?;
        let dir = Self::model_lab_dir(app)?;
        // Only the files are checked here; the registry still has to agree to the move.
        label_inference::check_loadable(&version, &dir)?;
        let now = Self::now_rfc3339();
        let vid = version.id.clone();
        self.change_registry(app, |r| r.activate(&vid, &now).map(|_| ()))
    }

    /// Deletes an archived model: removed from the registry first (which is what counts), then its files. Only a folder
    /// this app made is ever deleted. If the files cannot be removed the model is already gone and the error says so.
    pub fn delete_model(&self, app: &Host, id: &str) -> Result<(), String> {
        if self.shadow_model().is_some_and(|(shadow, _)| shadow == id) {
            self.stop_shadow();
        }
        let version = self.version_for(id)?;
        let removed = self.change_registry(app, |r| r.remove_version(&version.id))?;
        let dir = Self::model_lab_dir(app)?;
        if let Some(files) = label_inference::removable_model_dir(&dir, &removed)
            && files.exists()
            && let Err(error) = std::fs::remove_dir_all(&files)
        {
            warn!(%error, path = %files.display(), "deleted a model but could not remove its files");
            return Err(format!(
                "The model was removed, but its files could not be deleted ({}): {error}",
                files.display()
            ));
        }
        Ok(())
    }

    /// Names a model (`None` clears it). Only what is shown changes, so the running models are not reloaded.
    pub fn rename_model(&self, app: &Host, id: &str, name: Option<&str>) -> Result<(), String> {
        let id = ModelVersionId::new(id).map_err(|e| e.to_string())?;
        {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "model state is unavailable".to_string())?;
            let store = state
                .store
                .as_mut()
                .ok_or_else(|| "the model registry is not available".to_string())?;
            store
                .mutate(|r| r.rename_version(&id, name))
                .map_err(|e| e.to_string())?;
        }
        let _ = app.emit(LABEL_MODELS_EVENT, ());
        Ok(())
    }

    /// Sets a model's activation threshold and, when given, its release; without one the release keeps its distance
    /// below the activation (at least 0.01). An active model runs with the new values as soon as the models reload.
    pub fn set_model_threshold(
        &self,
        app: &Host,
        id: &str,
        output: Option<&str>,
        activation: f64,
        release: Option<f64>,
        figures: Option<model_lab_core::ThresholdFigures>,
    ) -> Result<(), String> {
        let version = self.version_for(id)?;
        let output = output
            .map(|label| LabelId::new(label).map_err(|e| e.to_string()))
            .transpose()?;
        let current = output
            .as_ref()
            .and_then(|label| version.output_for(label))
            .map_or(version.thresholds, |(_, thresholds)| thresholds);
        let release = release.unwrap_or_else(|| default_release(&current, activation));
        let now = Self::now_rfc3339();
        self.change_registry(app, |r| {
            r.set_output_thresholds(
                &version.id,
                output.as_ref(),
                activation,
                release,
                figures,
                &now,
            )
        })?;
        info!(model = %version.id, activation, release, "changed a model's thresholds");
        Ok(())
    }

    /// Combines the copies of one multi-gesture network that earlier runs registered as a model per gesture (the same
    /// model file, each reading its gesture's output) into one model with an output for each: the copy of its first
    /// gesture becomes that model, each output keeping its copy's thresholds, and the others leave the registry, their
    /// files moved under `set-aside/<time>/` with their registry entries (never deleted). Refused while any is active.
    pub fn combine_copies(&self, app: &Host, dir: &Path, ids: &[String]) -> Result<String, String> {
        let versions = ids
            .iter()
            .map(|id| self.version_for(id))
            .collect::<Result<Vec<_>, _>>()?;
        let plan = combine_plan(dir, &versions)?;
        let keep = plan.keep.clone();
        let removed: Vec<model_lab_core::ModelVersion> =
            versions.iter().filter(|v| v.id != keep).cloned().collect();
        self.change_registry(app, |r| {
            r.set_outputs(&keep, plan.outputs)?;
            for version in &removed {
                // Only an archived model leaves the registry; its files are kept, set aside below.
                let now = Self::now_rfc3339();
                if version.state == LifecycleState::Draft {
                    r.transition(&version.id, LifecycleState::Evaluated, &now)?;
                }
                if version.state != LifecycleState::Archived {
                    r.transition(&version.id, LifecycleState::Archived, &now)?;
                }
                r.remove_version(&version.id)?;
            }
            Ok(())
        })?;
        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let record = serde_json::json!({ "why": format!("combined into {keep}, one multi-gesture model"), "versions": removed });
        let file = dir
            .join(SET_ASIDE_DIR)
            .join(&stamp)
            .join("registry-entries.json");
        if let Some(parent) = file.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(
                &file,
                serde_json::to_vec_pretty(&record).unwrap_or_default(),
            );
        }
        for version in &removed {
            if let Some(path) = label_inference::removable_model_dir(dir, version) {
                set_aside(dir, &path, &stamp);
            }
        }
        info!(model = %keep, combined = removed.len(), "combined a multi-gesture model's copies");
        Ok(keep.to_string())
    }

    pub fn deactivate_label(&self, app: &Host, label: &str) -> Result<(), String> {
        let label = LabelId::new(label).map_err(|e| e.to_string())?;
        let now = Self::now_rfc3339();
        self.change_registry(app, |r| r.deactivate(&label, &now).map(|_| ()))
    }

    pub fn rollback_label(&self, app: &Host, label: &str) -> Result<(), String> {
        let label = LabelId::new(label).map_err(|e| e.to_string())?;
        let now = Self::now_rfc3339();
        self.change_registry(app, |r| r.rollback(&label, &now).map(|_| ()))
    }

    /// Off, Monitor or Live. Monitor and Live need at least one active model to mean anything, but are allowed without.
    pub fn set_mode(&self, app: &Host, mode: model_lab_core::InferenceMode) -> Result<(), String> {
        self.change_registry(app, |r| {
            r.set_inference_mode(mode);
            Ok(())
        })
    }

    fn now_rfc3339() -> String {
        Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    pub(crate) fn model_lab_dir(app: &Host) -> Result<PathBuf, String> {
        app.path()
            .app_data_dir()
            .map(|base| base.join(MODEL_LAB_DIR_NAME))
            .map_err(|error| error.to_string())
    }

    /// Imports an external model bundle from a folder as a Draft. The copy and the validation happen without holding
    /// the registry, so detection is never held up by a slow import. Nothing is approved or activated.
    pub fn import_bundle(&self, app: &Host, source: &str) -> Result<ImportedModelView, String> {
        let dir = Self::model_lab_dir(app)?;
        let staged =
            stage_bundle(std::path::Path::new(source), &dir).map_err(|error| error.to_string())?;
        let now = Self::now_rfc3339();
        let outcome = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| "model state is unavailable")?;
            let store = state.store.as_mut().ok_or_else(|| {
                "the model registry is not available, so nothing can be imported".to_string()
            })?;
            publish_staged(staged, &dir, store, &now).map_err(|error| error.to_string())?
        };
        info!(label = %outcome.label, version = %outcome.version_id, "imported a model as a draft");
        let _ = app.emit(LABEL_MODELS_EVENT, ());
        Ok(ImportedModelView {
            id: outcome.version_id.to_string(),
            label: outcome.label.to_string(),
            model_sha256: outcome.model_sha256,
            project_created: outcome.project_created,
        })
    }

    /// Every registered model; with `model_lab_dir`, each one's held-out results are read from its manifest.
    pub fn list_models(&self, model_lab_dir: Option<&std::path::Path>) -> Vec<LabelModelView> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let Some(store) = &state.store else {
            return Vec::new();
        };
        let registry = store.registry();
        registry
            .versions
            .values()
            .map(|v| {
                let manifest = model_lab_dir.and_then(|dir| {
                    cached_manifest(&dir.join(&v.artifact_dir).join("manifest.json"))
                });
                LabelModelView {
                    id: v.id.to_string(),
                    label: v.label.to_string(),
                    name: v.name.clone(),
                    state: v.state,
                    deployable: v.deployable,
                    monitor_only: v.monitor_only,
                    live_override: v.live_override.clone(),
                    imported: matches!(v.origin, model_lab_core::ModelOrigin::Imported),
                    model_sha256: v.model_sha256.clone(),
                    created_at: v.created_at.clone(),
                    active: registry.active_by_label.get(&v.label) == Some(&v.id),
                    activation: v.thresholds.activation,
                    release: v.thresholds.release,
                    threshold_changes: v.threshold_changes.clone(),
                    evaluation: ModelEvaluationView::for_version(v, manifest.as_deref()),
                    outputs: v
                        .outputs
                        .iter()
                        .map(|o| ModelOutputView {
                            label: o.label.to_string(),
                            activation: o.thresholds.activation,
                            release: o.thresholds.release,
                            active: registry.active_by_label.get(&o.label) == Some(&v.id),
                            evaluation: o.figures.as_ref().map(|f| ModelEvaluationView {
                                recall: f.recall,
                                false_activations_per_hour: f.false_activations_per_hour,
                                at_threshold: Some(o.thresholds.activation),
                                measured: if v.threshold_changes.iter().any(|c| {
                                    c.output.as_ref() == Some(&o.label) && c.figures.is_some()
                                }) {
                                    "thresholdCard"
                                } else {
                                    "training"
                                },
                            }),
                        })
                        .collect(),
                    gestures: manifest
                        .as_ref()
                        .and_then(|m| m["provenance"]["gestures"].as_array().cloned())
                        .map(|list| {
                            list.iter()
                                .filter_map(|g| g.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect()
    }

    fn set_registry_error(&self, error: String) {
        if let Ok(mut state) = self.state.lock() {
            state.status = LabelRuntimeStatus {
                mode: "off".into(),
                registry_error: Some(error),
                ..LabelRuntimeStatus::default()
            };
        }
    }

    /// Runs one step of the model runtime and passes on what it says. A step that panics is contained here: it would
    /// otherwise end the task that called it (the watch's event loop, the timer), and nothing would reach the models again
    /// until a restart. The runtime is failed instead (every detection ended, its buffers started afresh), and goes on.
    fn with_runtime(&self, app: &Host, step: impl FnOnce(&mut LabelRuntime) -> RuntimeOutput) {
        let output = {
            let mut runtime = relock(&self.runtime, "model runtime");
            contained(&mut runtime, step)
        };
        self.dispatch(app, output);
    }

    pub fn observe_orientation(&self, app: &Host, sample: &WatchOrientationSample) {
        let now = self.now_ns();
        self.with_runtime(app, |runtime| runtime.observe_orientation(sample, now));
        self.with_shadow(app, |runtime| runtime.observe_orientation(sample, now));
    }

    pub fn observe_ppg(&self, app: &Host, batch: &WatchPpgBatchSample) {
        let now = self.now_ns();
        self.with_runtime(app, |runtime| runtime.observe_ppg(batch, now));
        self.with_shadow(app, |runtime| runtime.observe_ppg(batch, now));
    }

    pub fn tick(&self, app: &Host) {
        let now = self.now_ns();
        self.with_runtime(app, |runtime| runtime.tick(now));
        self.with_shadow(app, |runtime| runtime.tick(now));
        let view = self.hand_steadiness();
        if let Ok(mut shown) = self.steadiness_shown.lock()
            && shown.as_ref() != Some(&(view.state.clone(), view.gate_on))
        {
            *shown = Some((view.state.clone(), view.gate_on));
            let _ = app.emit(HAND_STEADINESS_EVENT, view);
        }
        let views = self.readiness(now);
        let (send, buzz) = self
            .readiness
            .lock()
            .map(|mut tracker| tracker.update(views.clone(), now))
            .unwrap_or((false, false));
        if send {
            let _ = app.emit(LABEL_READINESS_EVENT, &views);
        }
        let wanted = app
            .try_state::<crate::settings::SettingsRuntime>()
            .and_then(|settings| settings.get().ok())
            .is_some_and(|settings| settings.buzz_when_ready);
        if buzz
            && wanted
            && let Some(server) = app.try_state::<std::sync::Arc<watch_bridge::WatchBridgeServer>>()
            && let Err(error) = server.send_haptic_command_from(
                watch_bridge::HapticCommand {
                    duration_ms: READY_BUZZ_MS,
                },
                "ready",
            )
        {
            tracing::debug!(%error, "the ready buzz was not sent");
        }
    }

    /// Whether each running model can catch a gesture now, or that the watch is off the wrist. None while the runtime is
    /// off or has no models.
    pub fn readiness(&self, now_ns: u64) -> Vec<ReadinessView> {
        // Recovered, not given up on, if a panic left the lock poisoned: an empty answer hides the light.
        let runtime = relock(&self.runtime, "model runtime");
        let off_wrist = runtime.is_off_wrist();
        // Asked from the window (on the main thread, where a panic aborts the whole app) and from the timer: a fault in
        // it is logged and shows as no light, never more.
        let found =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.readiness(now_ns)))
                .unwrap_or_else(|_| {
                    error!("the readiness check panicked; showing no readiness this time");
                    Vec::new()
                });
        found
            .into_iter()
            .map(|(label, readiness)| ReadinessView {
                label: label.to_string(),
                state: if off_wrist {
                    "offWrist".into()
                } else {
                    readiness.name().into()
                },
                ready_in_ms: if off_wrist {
                    None
                } else {
                    readiness.ready_in_ms()
                },
            })
            .collect()
    }

    /// Requires (or stops requiring) the hand to have been still before a gesture starts, for the active models and the
    /// one being compared. A detection under way is not affected.
    pub fn set_steadiness_gate(&self, on: bool) {
        self.steady_starts
            .store(on, std::sync::atomic::Ordering::Relaxed);
        relock(&self.runtime, "model runtime").set_steadiness_gate(on);
        if let Ok(mut slot) = self.shadow.lock()
            && let Some(shadow) = slot.as_mut()
        {
            shadow.runtime.set_steadiness_gate(on);
        }
    }

    /// What the readiness light counts as the wrist moving, for the active models and the one being compared.
    pub fn set_motion_warning(&self, warning: label_inference::readiness::MotionWarning) {
        relock(&self.runtime, "model runtime").set_motion_warning(warning);
        if let Ok(mut slot) = self.shadow.lock()
            && let Some(shadow) = slot.as_mut()
        {
            shadow.runtime.set_motion_warning(warning);
        }
    }

    /// Whether the hand is still right now, or that the watch is off the wrist.
    pub fn hand_steadiness(&self) -> HandSteadinessView {
        let runtime = relock(&self.runtime, "model runtime");
        let gate_on = runtime.steadiness_gate();
        if runtime.is_off_wrist() {
            HandSteadinessView {
                state: "offWrist".into(),
                accel_spread: None,
                turning: None,
                tilt_change_deg: None,
                gate_on,
            }
        } else {
            HandSteadinessView {
                gate_on,
                ..runtime.hand_steadiness().into()
            }
        }
    }

    /// The watch's off-body detector said it was put on or taken off: off the wrist, every detection is released and the
    /// models score nothing until it is worn again.
    pub fn set_worn(&self, app: &Host, worn: bool) {
        self.with_runtime(app, |runtime| runtime.set_worn(worn));
        self.with_shadow(app, |runtime| runtime.set_worn(worn));
    }

    /// Feeds the model being compared (if there is one) and tells the display what it detected. Nothing here touches the
    /// recipes or the registry, and nothing runs while the model runtime is Off.
    fn with_shadow(&self, app: &Host, step: impl FnOnce(&mut LabelRuntime) -> RuntimeOutput) {
        let off = relock(&self.runtime, "model runtime").mode() == RuntimeMode::Off;
        let report = match self.shadow.lock() {
            Ok(mut slot) => match slot.as_mut() {
                Some(shadow) if !off => {
                    let output = contained(&mut shadow.runtime, step);
                    shadow_report(&shadow.model_id, &shadow.label, &output)
                }
                _ => None,
            },
            Err(_) => None,
        };
        if let Some(report) = report {
            let _ = app.emit(LABEL_SHADOW_EVENT, report);
        }
    }

    /// Starts running this model beside the active ones, to compare it (it replaces any model compared before). The model
    /// is loaded and checked like an active one but nothing about the registry changes.
    pub fn start_shadow(&self, app: &Host, id: &str) -> Result<(), String> {
        let version = self.version_for(id)?;
        if !version.runnable() {
            return Err(
                "this model cannot run (it has no model file that passed its checks)".into(),
            );
        }
        let dir = Self::model_lab_dir(app)?;
        let mut probe = version.clone();
        probe.state = LifecycleState::Active;
        let model = label_inference::load_version(&probe, &dir)?;
        // Judged as the active models are, gate included, so the comparison is fair.
        let mut runtime = runtime_with_gate(
            self.steady_starts
                .load(std::sync::atomic::Ordering::Relaxed),
        );
        runtime.set_motion_warning(relock(&self.runtime, "model runtime").motion_warning());
        runtime.set_models(vec![model]);
        runtime.set_mode(RuntimeMode::Monitor);
        *self
            .shadow
            .lock()
            .map_err(|_| "model state is unavailable")? = Some(ShadowSlot {
            model_id: version.id.to_string(),
            label: version.label.to_string(),
            runtime,
        });
        Ok(())
    }

    pub fn stop_shadow(&self) {
        if let Ok(mut slot) = self.shadow.lock() {
            *slot = None;
        }
    }

    /// The model being compared, if any, as (id, label).
    pub fn shadow_model(&self) -> Option<(String, String)> {
        self.shadow
            .lock()
            .ok()?
            .as_ref()
            .map(|s| (s.model_id.clone(), s.label.clone()))
    }

    /// The watch disconnected or sent something malformed: everything depending on it lets go.
    pub fn watch_lost(&self, app: &Host) {
        self.with_runtime(app, LabelRuntime::watch_lost);
    }

    pub fn fail(&self, app: &Host, detail: &str) {
        self.with_runtime(app, |runtime| runtime.fail(detail));
    }

    /// Ends every detection but keeps the buffered telemetry (see `LabelRuntime::release_all`).
    pub fn release_all(&self, app: &Host, detail: &str) {
        self.with_runtime(app, |runtime| runtime.release_all(detail));
    }

    /// Records an output and tells the UI. Releases always get through; a start only does in Live.
    fn dispatch(&self, app: &Host, output: RuntimeOutput) {
        if let Some(recorder) = app.try_state::<crate::miss_recorder::MissRecorder>() {
            recorder.observe_output(&output);
        }
        let changed = !output.events.is_empty()
            || !output.conflicts.is_empty()
            || !output.rejections.is_empty();
        let (loaded, held): (BTreeSet<String>, BTreeSet<String>) = {
            let mut state = relock(&self.state, "model state");
            record(&mut state, &output);
            (
                state.status.loaded_labels.iter().cloned().collect(),
                state
                    .actionable_active
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            )
        };
        // Recipes are told when something they can see changes, and by the 100 ms tick when a one-shot's moment is over.
        let (risen, mut dropped) = recipe_edges(&output);
        if output.reset_interactions {
            dropped.extend(loaded.iter().cloned());
        }
        let now = self.now_ns();
        let push = self
            .push_gate
            .lock()
            .map(|mut gate| {
                gate.needed(
                    &loaded,
                    &held,
                    !risen.is_empty() || !dropped.is_empty(),
                    now,
                )
            })
            .unwrap_or(true);
        if push {
            app.state::<AutomationRuntime>()
                .set_models(app, loaded, held, &risen, &dropped, now);
        }
        if changed {
            let report = DetectionReport {
                events: output.events.iter().map(DetectionEventView::from).collect(),
                conflicts: output.conflicts.iter().map(conflict_labels).collect(),
                rejections: output
                    .rejections
                    .iter()
                    .map(|r| format!("{}: {}", r.label, r.reason))
                    .collect(),
            };
            let _ = app.emit(LABEL_DETECTIONS_EVENT, report);
        }
    }
}

/// Locks `mutex`, carrying on if a panic left it poisoned: its value is still whole (every change to it is a single
/// step), and refusing it from then on left the runtime silent, its mode unknown to the page, until a restart. The
/// panic itself is in the log (`init_logging`'s hook).
/// `step` on `runtime`, or, if it panics, the runtime failed: every detection ended and its buffers started afresh, so a
/// fault in one model step cannot end the task that feeds the models.
fn contained(
    runtime: &mut LabelRuntime,
    step: impl FnOnce(&mut LabelRuntime) -> RuntimeOutput,
) -> RuntimeOutput {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(runtime))) {
        Ok(output) => output,
        Err(_) => {
            error!(
                "a model runtime step panicked; ending every detection and starting its buffers afresh"
            );
            runtime.fail("a model runtime step failed")
        }
    }
}

fn relock<'a, T>(mutex: &'a Mutex<T>, what: &str) -> std::sync::MutexGuard<'a, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!(
                what,
                "a panic had left this lock poisoned; carrying on with its last value"
            );
            mutex.clear_poison();
            poisoned.into_inner()
        }
    }
}

/// Updates what the host remembers from one runtime output: the latest scores, and which detections are active and
/// cleared to be acted on (only what the runtime marked actionable, so Monitor never adds one).
fn record(state: &mut HostState, output: &RuntimeOutput) {
    if let Some(warnings) = &output.input_warnings {
        state.status.input_warnings = warnings.iter().map(InputWarningView::from).collect();
    }
    for score in &output.scores {
        state
            .status
            .last_scores
            .insert(score.label.to_string(), score.confidence);
    }
    for event in &output.actionable {
        match event {
            DetectionEvent::Rising { label, .. } => {
                state.actionable_active.insert(label.clone());
            }
            DetectionEvent::Falling { label, .. } => {
                state.actionable_active.remove(label);
            }
            DetectionEvent::Active { .. } => {}
        }
    }
    state.status.active_detections = state
        .actionable_active
        .iter()
        .map(ToString::to_string)
        .collect();
}

/// The labels that just started (a one-shot recipe step fires on these) and those whose detection was cut short
/// rather than ending normally (a one-shot waiting on them must not fire).
fn recipe_edges(output: &RuntimeOutput) -> (Vec<String>, Vec<String>) {
    let mut risen = Vec::new();
    let mut dropped: Vec<String> = output
        .rejections
        .iter()
        .map(|r| r.label.to_string())
        .collect();
    dropped.extend(output.conflicts.iter().flat_map(conflict_labels));
    dropped.extend(output.blocked_labels.iter().map(ToString::to_string));
    for event in &output.actionable {
        match event {
            DetectionEvent::Rising { label, .. } => risen.push(label.to_string()),
            DetectionEvent::Falling { label, reason, .. }
                if *reason != ClearReason::ScoreBelowRelease =>
            {
                dropped.push(label.to_string());
            }
            _ => {}
        }
    }
    (risen, dropped)
}

fn conflict_labels(conflict: &Conflict) -> Vec<String> {
    conflict.labels.iter().map(ToString::to_string).collect()
}

/// Starts the timer that lets the runtime notice a stream that has stopped. Call once at startup.
pub fn spawn_timer(app: Host) {
    crate::runtime::spawn(async move {
        let mut interval = tokio::time::interval(TICK_INTERVAL);
        loop {
            interval.tick().await;
            app.state::<LabelRuntimeHost>().tick(&app);
        }
    });
}

/// What a label has in the model registry's training history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelRegistryUsage {
    /// Training projects for this label.
    pub projects: usize,
    pub runs: usize,
    pub snapshots: usize,
    /// Labels whose training history refers to this one as "not the gesture" or similar.
    pub mapped_in: Vec<String>,
}

/// Counts, per label, the training projects, runs and snapshots that are about it, and which other labels' projects
/// mention it. Models are listed separately, so they are not counted here.
pub(crate) fn registry_usage_of(
    registry: &model_lab_core::Registry,
) -> BTreeMap<String, LabelRegistryUsage> {
    let mut usage: BTreeMap<String, LabelRegistryUsage> = BTreeMap::new();
    for project in registry.projects.values() {
        let target = project.target.to_string();
        let entry = usage.entry(target.clone()).or_default();
        entry.projects += 1;
        entry.runs += registry
            .runs
            .values()
            .filter(|run| run.project_id == project.id)
            .count();
        entry.snapshots += registry
            .snapshots
            .values()
            .filter(|snapshot| snapshot.project_id == project.id)
            .count();
        for mapped in project
            .mapping
            .entries
            .keys()
            .map(ToString::to_string)
            .filter(|mapped| *mapped != target)
        {
            let other = usage.entry(mapped).or_default();
            if !other.mapped_in.contains(&target) {
                other.mapped_in.push(target.clone());
            }
        }
    }
    usage
}

/// One training run in a project's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainingHistoryRun {
    pub id: String,
    /// `queued`, `running` or `finished`.
    pub status: String,
    /// `deployable`, `evaluationOnly` or `failed`, once finished.
    pub outcome: Option<String>,
    pub queued_at: String,
    pub finished_at: Option<String>,
    pub failure: Option<String>,
    /// The recordings it trained on and was tested on (by id), from its sealed snapshot.
    pub train: Vec<String>,
    pub test: Vec<String>,
    /// The other labels it treated as not the gesture, and those it left out.
    pub negatives: Vec<String>,
    pub excludes: Vec<String>,
    /// How far the labels were moved (ms), and whether research checks ran; None for a run from before these were kept.
    pub label_offset_ms: Option<i64>,
    pub research: Option<bool>,
    /// The model it made, if it made one and it still exists.
    pub model: Option<String>,
}

/// What the registry keeps for one label's training project, for the Model Lab history list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainingHistoryProject {
    pub id: String,
    pub label: String,
    pub name: String,
    pub created_at: String,
    /// Newest first.
    pub runs: Vec<TrainingHistoryRun>,
    pub snapshots: usize,
    /// Models of this label that exist now.
    pub models: usize,
    /// Other labels this project's training treated as something else (for example "not the gesture").
    pub mentions: Vec<String>,
    /// Labels whose projects mention this project's label.
    pub mentioned_by: Vec<String>,
}

fn text_of<T: Serialize>(value: &T) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
}

/// A run's data and settings, from its snapshot and its trainer's parameters.
fn history_details(
    registry: &model_lab_core::Registry,
    run: &model_lab_core::TrainingRun,
) -> TrainingHistoryRun {
    let snapshot = registry.snapshots.get(&run.snapshot_id);
    let ids = |list: &[model_lab_core::RecordingId]| {
        list.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    let with_role = |role: model_lab_core::ExampleRole| {
        snapshot
            .map(|s| {
                s.mapping
                    .entries
                    .iter()
                    .filter(|(_, r)| **r == role)
                    .map(|(l, _)| l.to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    TrainingHistoryRun {
        id: String::new(),
        status: String::new(),
        outcome: None,
        queued_at: String::new(),
        finished_at: None,
        failure: None,
        train: snapshot.map(|s| ids(&s.split.train)).unwrap_or_default(),
        test: snapshot.map(|s| ids(&s.split.evaluation)).unwrap_or_default(),
        negatives: with_role(model_lab_core::ExampleRole::Negative),
        excludes: with_role(model_lab_core::ExampleRole::Exclude),
        label_offset_ms: run.trainer.params.get("labelOffsetMs").and_then(serde_json::Value::as_i64),
        research: run.trainer.params.get("research").and_then(serde_json::Value::as_bool),
        model: registry
            .versions
            .values()
            .find(|v| matches!(&v.origin, model_lab_core::ModelOrigin::Trained { run_id } if *run_id == run.id))
            .map(|v| v.id.to_string()),
    }
}

/// Every training project in the registry, by label, with its runs, snapshots and cross-references.
pub(crate) fn training_history_of(
    registry: &model_lab_core::Registry,
) -> Vec<TrainingHistoryProject> {
    let mut projects: Vec<TrainingHistoryProject> = registry
        .projects
        .values()
        .map(|project| {
            let label = project.target.to_string();
            let mut runs: Vec<TrainingHistoryRun> = registry
                .runs
                .values()
                .filter(|run| run.project_id == project.id)
                .map(|run| TrainingHistoryRun {
                    id: run.id.to_string(),
                    status: text_of(&run.status).unwrap_or_default(),
                    outcome: run.outcome.as_ref().and_then(text_of),
                    queued_at: run.queued_at.clone(),
                    finished_at: run.finished_at.clone(),
                    failure: run.failure.clone(),
                    ..history_details(registry, run)
                })
                .collect();
            runs.sort_by(|a, b| b.queued_at.cmp(&a.queued_at));
            let mentions = project
                .mapping
                .entries
                .keys()
                .map(ToString::to_string)
                .filter(|other| *other != label)
                .collect();
            TrainingHistoryProject {
                id: project.id.to_string(),
                label: label.clone(),
                name: project.name.clone(),
                created_at: project.created_at.clone(),
                runs,
                snapshots: registry
                    .snapshots
                    .values()
                    .filter(|s| s.project_id == project.id)
                    .count(),
                models: registry
                    .versions
                    .values()
                    .filter(|v| v.label.to_string() == label)
                    .count(),
                mentions,
                mentioned_by: Vec::new(),
            }
        })
        .collect();
    let mentions: Vec<(String, Vec<String>)> = projects
        .iter()
        .map(|p| (p.label.clone(), p.mentions.clone()))
        .collect();
    for project in &mut projects {
        project.mentioned_by = mentions
            .iter()
            .filter(|(owner, mentioned)| {
                *owner != project.label && mentioned.contains(&project.label)
            })
            .map(|(owner, _)| owner.clone())
            .collect();
    }
    projects.sort_by(|a, b| a.label.cmp(&b.label));
    projects
}

/// What the Inspect view needs about one model: where it came from, its manifest, and, for a model trained here, the
/// inspection the trainer wrote (the weights, the importance of each input, real windows, the scores on held-out windows).
type ManifestCache = Mutex<
    BTreeMap<
        std::path::PathBuf,
        (
            (u64, std::time::SystemTime),
            std::sync::Arc<serde_json::Value>,
        ),
    >,
>;
static MANIFESTS: std::sync::LazyLock<ManifestCache> = std::sync::LazyLock::new(Default::default);

/// A model's manifest, read once and remembered while the file is unchanged (its size and change time): the model list
/// is asked for every second while Model Lab is open, and read every model's manifest each time.
fn cached_manifest(path: &std::path::Path) -> Option<std::sync::Arc<serde_json::Value>> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.len(), meta.modified().ok()?);
    if let Ok(cache) = MANIFESTS.lock()
        && let Some((was, manifest)) = cache.get(path)
        && *was == stamp
    {
        return Some(manifest.clone());
    }
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let manifest = std::sync::Arc::new(manifest);
    if let Ok(mut cache) = MANIFESTS.lock() {
        cache.insert(path.to_path_buf(), (stamp, manifest.clone()));
    }
    Some(manifest)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInspectionView {
    pub id: String,
    pub label: String,
    /// `trained` (made in this app) or `imported`.
    pub origin: String,
    pub manifest: serde_json::Value,
    /// `None` for an imported model, or one trained before inspections existed.
    pub inspection: Option<serde_json::Value>,
}

/// Reads a model's manifest and (if it was trained here) its inspection from the model-lab directory.
#[cfg(test)]
fn read_model_inspection(
    model_lab_dir: &std::path::Path,
    version: &model_lab_core::ModelVersion,
) -> Result<ModelInspectionView, String> {
    read_model_inspection_of(model_lab_dir, version, None)
}

/// [`read_model_inspection`] for one gesture of a multi-gesture model (`output`, one of its outputs): the trainer's
/// inspection of that gesture (`gestures/<label>/inspection.json` in its run), so each gesture's scores, figures and
/// cut-off can be looked at. None, or the model's own label, gives the model's own.
pub fn read_model_inspection_of(
    model_lab_dir: &std::path::Path,
    version: &model_lab_core::ModelVersion,
    output: Option<&str>,
) -> Result<ModelInspectionView, String> {
    let output = output.filter(|o| *o != version.label.as_str());
    if let Some(o) = output
        && !version.outputs.iter().any(|out| out.label.as_str() == o)
    {
        return Err(format!("'{o}' is not one of this model's gestures"));
    }
    let dir = model_lab_dir.join(&version.artifact_dir);
    let manifest = std::fs::read(dir.join("manifest.json"))
        .map_err(|e| format!("could not read the model's manifest: {e}"))
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|e| format!("the model's manifest is not readable: {e}"))
        })?;
    let (origin, inspection) = match &version.origin {
        model_lab_core::ModelOrigin::Trained { run_id } => {
            let run = model_lab_dir.join("training-runs").join(run_id.to_string());
            let path = match output {
                Some(o) => run.join("gestures").join(o).join("inspection.json"),
                None => run.join("inspection.json"),
            };
            let inspection = std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            ("trained", inspection)
        }
        model_lab_core::ModelOrigin::Imported => ("imported", None),
    };
    Ok(ModelInspectionView {
        id: version.id.to_string(),
        label: output.unwrap_or(version.label.as_str()).to_string(),
        origin: origin.into(),
        manifest,
        inspection,
    })
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn list_training_history(host: State<'_, LabelRuntimeHost>) -> Vec<TrainingHistoryProject> {
    host.training_history()
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_label_registry_usage(
    host: State<'_, LabelRuntimeHost>,
) -> BTreeMap<String, LabelRegistryUsage> {
    host.registry_usage()
}

/// Deletes a label's training history (project, runs, snapshots). See [`LabelRuntimeHost::delete_label_history`].
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn delete_label_history(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    label: String,
) -> Result<usize, String> {
    host.delete_label_history(&app, &label)
}

/// Off the app's main thread: an inspection is several MB to read, and a plain command would hold up the window.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn inspect_label_model(
    app: Host,
    id: String,
    output: Option<String>,
) -> Result<ModelInspectionView, String> {
    crate::runtime::spawn_blocking(move || {
        app.state::<LabelRuntimeHost>()
            .inspect_model(&app, &id, output.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Whether each running model can catch a gesture now (see [`LabelRuntimeHost::readiness`]).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_label_readiness(host: State<'_, LabelRuntimeHost>) -> Vec<ReadinessView> {
    host.readiness(host.now_ns())
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_hand_steadiness(host: State<'_, LabelRuntimeHost>) -> HandSteadinessView {
    host.hand_steadiness()
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_label_runtime_status(host: State<'_, LabelRuntimeHost>) -> LabelRuntimeStatus {
    host.status()
}

/// Imports a model bundle (a folder with `manifest.json` and one ONNX model). It is added as a Draft.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn import_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    path: String,
) -> Result<ImportedModelView, String> {
    host.import_bundle(&app, &path)
}

/// Off the app's main thread, as Model Lab asks every second: a plain command runs on it and holds up the window.
#[cfg_attr(feature = "tauri", tauri::command)]
pub async fn list_label_models(app: Host) -> Vec<LabelModelView> {
    crate::runtime::spawn_blocking(move || {
        app.state::<LabelRuntimeHost>()
            .list_models(LabelRuntimeHost::model_lab_dir(&app).ok().as_deref())
    })
    .await
    .unwrap_or_default()
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_label_model_state(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
    state: LifecycleState,
) -> Result<(), String> {
    host.set_model_state(&app, &id, state)
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn activate_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
) -> Result<(), String> {
    host.activate_model(&app, &id)
}

/// Permanently deletes an archived model and its files.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn delete_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
) -> Result<(), String> {
    host.delete_model(&app, &id)
}

/// Names a model, or clears its name when `name` is absent or blank.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn rename_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
    name: Option<String>,
) -> Result<(), String> {
    host.rename_model(&app, &id, name.as_deref())
}

/// The release for a new `activation` when none is given: as far below it as the old release was below the old
/// activation, to the hundredth, and at least 0.01.
fn default_release(old: &model_lab_core::Thresholds, activation: f64) -> f64 {
    let gap = (old.activation - old.release).max(0.0);
    ((activation - gap) * 100.0).round().max(1.0) / 100.0
}

/// Lets a monitor-only model act in Live anyway, or takes it back (`LabelRuntimeHost::set_live_override`).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_label_model_live_override(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
    allowed: bool,
) -> Result<(), String> {
    host.set_live_override(&app, &id, allowed)
}

/// Changes a model's thresholds (`LabelRuntimeHost::set_model_threshold`).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_label_model_threshold(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
    output: Option<String>,
    activation: f64,
    release: Option<f64>,
    figures: Option<model_lab_core::ThresholdFigures>,
) -> Result<(), String> {
    host.set_model_threshold(&app, &id, output.as_deref(), activation, release, figures)
}

/// Combines the per-gesture copies of one multi-gesture network into one model (`LabelRuntimeHost::combine_copies`).
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn combine_multi_gesture_copies(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    ids: Vec<String>,
) -> Result<String, String> {
    let dir = LabelRuntimeHost::model_lab_dir(&app)?;
    host.combine_copies(&app, &dir, &ids)
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn deactivate_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    label: String,
) -> Result<(), String> {
    host.deactivate_label(&app, &label)
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn rollback_label_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    label: String,
) -> Result<(), String> {
    host.rollback_label(&app, &label)
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn set_label_runtime_mode(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    mode: model_lab_core::InferenceMode,
) -> Result<(), String> {
    host.set_mode(&app, mode)
}

/// How copies of one multi-gesture network become one model: which copy stays (its first gesture's) and its outputs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CombinePlan {
    pub keep: ModelVersionId,
    pub outputs: Vec<model_lab_core::ModelOutput>,
}

/// Checks `versions` are the copies of one multi-gesture network (one model file, manifests naming the same gestures,
/// one copy per gesture, none active, none combined already) and plans their combination, in the network's order.
pub(crate) fn combine_plan(
    dir: &Path,
    versions: &[model_lab_core::ModelVersion],
) -> Result<CombinePlan, String> {
    if versions.len() < 2 {
        return Err("choose two or more copies to combine".into());
    }
    let sha = versions[0].model_sha256.clone();
    if sha.is_none() || versions.iter().any(|v| v.model_sha256 != sha) {
        return Err("these are not copies of one model: their files differ".into());
    }
    if versions.iter().any(|v| v.state == LifecycleState::Active) {
        return Err("deactivate them first: a copy is active".into());
    }
    if versions.iter().any(|v| !v.outputs.is_empty()) {
        return Err("one of them is already a multi-gesture model".into());
    }
    let manifest = |v: &model_lab_core::ModelVersion| -> Result<serde_json::Value, String> {
        let path = label_inference::removable_model_dir(dir, v)
            .ok_or_else(|| format!("{}'s files are not in the model lab", v.id))?
            .join("manifest.json");
        std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
            .map_err(|e| format!("{}'s manifest could not be read: {e}", v.id))
    };
    let manifests = versions
        .iter()
        .map(manifest)
        .collect::<Result<Vec<_>, _>>()?;
    let gestures: Vec<String> = manifests[0]["provenance"]["gestures"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|g| g.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if gestures.len() < 2
        || manifests
            .iter()
            .any(|m| m["provenance"]["gestures"] != manifests[0]["provenance"]["gestures"])
    {
        return Err("these were not trained as one multi-gesture model".into());
    }
    let mut pairs: Vec<(&model_lab_core::ModelVersion, &serde_json::Value)> =
        versions.iter().zip(&manifests).collect();
    let position =
        |v: &model_lab_core::ModelVersion| gestures.iter().position(|g| g == v.label.as_str());
    if pairs.iter().any(|(v, _)| position(v).is_none())
        || pairs
            .iter()
            .map(|(v, _)| v.label.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != pairs.len()
    {
        return Err("each copy must be of a different gesture of the model".into());
    }
    pairs.sort_by_key(|(v, _)| position(v));
    let outputs = pairs
        .iter()
        .map(|(v, m)| {
            let index = m["output"]["positiveIndex"]
                .as_u64()
                .ok_or_else(|| format!("{}'s manifest names no output", v.id))?
                as usize;
            Ok(model_lab_core::ModelOutput {
                label: v.label.clone(),
                index,
                thresholds: v.thresholds,
                figures: ModelEvaluationView::for_version(v, Some(m)).and_then(|e| {
                    (e.at_threshold
                        .is_some_and(|at| (at - v.thresholds.activation).abs() < 1e-9))
                    .then_some(model_lab_core::ThresholdFigures {
                        recall: e.recall,
                        false_activations_per_hour: e.false_activations_per_hour,
                        recordings: 0,
                    })
                }),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(CombinePlan {
        keep: pairs[0].0.id.clone(),
        outputs,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_runtime_step_that_panics_fails_the_runtime_instead_of_ending_its_caller() {
        let mut runtime = label_inference::LabelRuntime::default();
        let output = super::contained(&mut runtime, |_| panic!("a model step went wrong"));
        assert!(
            output.reset_interactions,
            "a contained panic ends every detection"
        );
        // The runtime is still usable: the next step runs as usual.
        let next = super::contained(&mut runtime, |runtime| runtime.tick(1));
        assert!(!next.reset_interactions);
    }

    #[test]
    fn a_new_threshold_keeps_the_release_as_far_below_it() {
        let old = model_lab_core::Thresholds {
            activation: 0.99,
            release: 0.84,
            ..Default::default()
        };
        assert_eq!(super::default_release(&old, 0.95), 0.8);
        assert_eq!(
            super::default_release(&old, 0.1),
            0.01,
            "never at or below zero"
        );
    }

    #[test]
    fn a_manifests_held_out_results_are_read_when_it_has_them() {
        let manifest = serde_json::json!({"thresholds": {"activation": 0.95}, "provenance": {"evaluationGestureRecall": 0.83, "evaluationFalseActivationsPerHour": 0.0}});
        assert_eq!(
            super::ModelEvaluationView::from_manifest(&manifest),
            Some(super::ModelEvaluationView {
                recall: Some(0.83),
                false_activations_per_hour: Some(0.0),
                at_threshold: Some(0.95),
                measured: "training",
            })
        );

        // Measured when its threshold was set: shown while it runs at that threshold; its training figures otherwise.
        let mut version = model_lab_core::ModelVersion::new(
            model_lab_core::ModelVersionId::new("pinch_out-1").unwrap(),
            model_lab_core::ProjectId::new("p-pinch_out").unwrap(),
            model_lab_core::LabelId::new("pinch_out").unwrap(),
            model_lab_core::ModelOrigin::Imported,
            false,
            None,
            "label-models/pinch_out-1".into(),
            label_inference::cnn_v2_contract(),
            model_lab_core::Thresholds::default(),
            model_lab_core::QualityRules::default(),
            "2026-11-16T00:00:00Z",
        )
        .unwrap();
        let mut registry = model_lab_core::Registry::default();
        registry
            .versions
            .insert(version.id.clone(), version.clone());
        let figures = model_lab_core::ThresholdFigures {
            recall: Some(0.93),
            false_activations_per_hour: Some(5.0),
            recordings: 8,
        };
        registry
            .set_thresholds_measured(&version.id, 0.99, 0.85, Some(figures), "now")
            .unwrap();
        version = registry.versions[&version.id].clone();
        let shown = super::ModelEvaluationView::for_version(&version, Some(&manifest)).unwrap();
        assert_eq!(
            (shown.recall, shown.at_threshold, shown.measured),
            (Some(0.93), Some(0.99), "thresholdCard")
        );
        registry
            .set_thresholds(&version.id, 0.97, 0.8, "later")
            .unwrap();
        version = registry.versions[&version.id].clone();
        let shown = super::ModelEvaluationView::for_version(&version, Some(&manifest)).unwrap();
        assert_eq!(
            (shown.recall, shown.at_threshold, shown.measured),
            (Some(0.83), Some(0.95), "training")
        );
        assert_eq!(
            super::ModelEvaluationView::from_manifest(&serde_json::json!({"provenance": {}})),
            None
        );
        assert_eq!(
            super::ModelEvaluationView::from_manifest(&serde_json::json!({})),
            None
        );
    }

    /// A one-off look at what the cleanup does to a real store: point `PURGE_E2E_DIR` at a *copy* of a model-lab folder.
    /// One-off tool: imports model bundles into the app's registry while the app is closed (it keeps the registry in memory
    /// while it runs), exactly as Import model does: each is staged, validated and published as a Draft. `MODEL_LAB_DIR` is
    /// the app's `model-lab` folder, `IMPORT_BUNDLES` the bundle folders, separated by `;`.
    #[test]
    #[ignore = "a tool: needs MODEL_LAB_DIR and IMPORT_BUNDLES, with the app closed"]
    fn import_model_bundles_while_the_app_is_closed() {
        let dir = std::path::PathBuf::from(std::env::var("MODEL_LAB_DIR").expect("MODEL_LAB_DIR"));
        let (mut store, _) = open_registry(&dir, Some(&dir.join("registry.json"))).unwrap();
        for source in std::env::var("IMPORT_BUNDLES")
            .expect("IMPORT_BUNDLES")
            .split(';')
            .filter(|s| !s.is_empty())
        {
            let staged = stage_bundle(std::path::Path::new(source), &dir).unwrap();
            let outcome =
                publish_staged(staged, &dir, &mut store, &LabelRuntimeHost::now_rfc3339()).unwrap();
            println!(
                "imported {} as draft {} (model {})",
                outcome.label, outcome.version_id, outcome.model_sha256
            );
        }
        assert!(store.registry().validate().is_ok());
    }

    /// One-off tool: with the app closed, makes models active in Monitor only: each is marked monitor-only (it may never
    /// start a recipe), approved, checked that it loads, and activated, as Approve and Activate do; the runtime mode is set
    /// to Monitor. `MODEL_LAB_DIR` is the app's `model-lab` folder, `ACTIVATE_MODELS` the version ids, separated by `;`.
    #[test]
    #[ignore = "a tool: needs MODEL_LAB_DIR and ACTIVATE_MODELS, with the app closed"]
    fn activate_models_in_monitor_while_the_app_is_closed() {
        let dir = std::path::PathBuf::from(std::env::var("MODEL_LAB_DIR").expect("MODEL_LAB_DIR"));
        let (mut store, _) = open_registry(&dir, Some(&dir.join("registry.json"))).unwrap();
        let now = LabelRuntimeHost::now_rfc3339();
        for raw in std::env::var("ACTIVATE_MODELS")
            .expect("ACTIVATE_MODELS")
            .split(';')
            .filter(|s| !s.is_empty())
        {
            let id = ModelVersionId::new(raw).unwrap();
            store
                .mutate(|r| {
                    let version = r.versions.get_mut(&id).expect("no such model");
                    version.deployable = false;
                    version.monitor_only = true;
                    if version.state == LifecycleState::Draft {
                        r.transition(&id, LifecycleState::Evaluated, &now)?;
                    }
                    if r.versions[&id].state == LifecycleState::Evaluated {
                        r.transition(&id, LifecycleState::Approved, &now)?;
                    }
                    Ok(())
                })
                .unwrap();
            label_inference::check_loadable(&store.registry().versions[&id], &dir).unwrap();
            store.mutate(|r| r.activate(&id, &now).map(|_| ())).unwrap();
            println!("{raw}: active, monitor only");
        }
        store
            .mutate(|r| {
                r.set_inference_mode(model_lab_core::InferenceMode::Monitor);
                Ok(())
            })
            .unwrap();
        assert!(store.registry().validate().is_ok());
        println!("runtime mode: {:?}", store.registry().inference_mode);
    }

    #[test]
    #[ignore = "one-off: set PURGE_E2E_DIR to a copy of a model-lab folder"]
    fn the_cleanup_on_a_copy_of_a_real_store() {
        let dir = std::path::PathBuf::from(std::env::var("PURGE_E2E_DIR").expect("PURGE_E2E_DIR"));
        let (mut store, _) =
            model_lab_core::open_registry(&dir, Some(&dir.join("registry.json"))).unwrap();
        let before = (
            store.registry().versions.len(),
            store.registry().runs.len(),
            store.registry().snapshots.len(),
            store.registry().quarantined.len(),
        );
        purge_old_models(&mut store, &dir).unwrap();
        let r = store.registry();
        println!(
            "versions {} -> {}, runs {} -> {}, snapshots {} -> {}, quarantined {} -> {}",
            before.0,
            r.versions.len(),
            before.1,
            r.runs.len(),
            before.2,
            r.snapshots.len(),
            before.3,
            r.quarantined.len()
        );
        assert!(r.validate().is_ok());
        assert!(
            dir.join("datasets").is_dir() && dir.join("labels.json").is_file(),
            "recordings and labels are kept"
        );
    }

    #[test]
    fn every_kind_of_model_this_app_trains_survives_the_start_up_purge() {
        // The CNN v2's contract was missing from the purge's list, so every CNN v2 trained here (and its run) was deleted
        // at the next start of the app.
        let kept = kept_contracts();
        for backend in crate::label_training::TRAINED_BACKENDS {
            let contract = crate::label_training::trained_contract(backend)
                .unwrap_or_else(|| panic!("{backend} is listed as trained but has no contract"));
            assert!(
                kept.contains(&contract),
                "models trained with {backend} would be purged at start"
            );
        }
        assert!(kept.contains(&label_inference::cnn_v2_contract()));
        // A v2 CNN trained at any rate it can be trained at, not only the default.
        for hz in crate::label_training::V2_RATES {
            assert!(
                kept.contains(&label_inference::cnn_v2_contract_at(hz)),
                "a v2 CNN trained at {hz} Hz would be purged at start"
            );
        }
    }

    #[test]
    fn models_this_app_can_no_longer_run_are_removed_and_the_pulse_model_is_kept() {
        use model_lab_core::{FileStore, ModelOrigin, ModelVersion, Registry, RegistryStore};
        let lab = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../label-inference/tests/fixtures/ppg_onset_bundle");
        let mut store = RegistryStore::new(
            Registry::default(),
            FileStore::new(lab.path().join("registry-v2.json")),
        )
        .unwrap();
        let kept = label_inference::import_bundle(
            &fixture,
            lab.path(),
            &mut store,
            "2026-10-19T00:00:00Z",
        )
        .unwrap();
        // A CNN, which this app runs too.
        let cnn_fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../label-inference/tests/fixtures/ppg_imu_cnn_bundle");
        let cnn = label_inference::import_bundle(
            &cnn_fixture,
            lab.path(),
            &mut store,
            "2026-10-19T00:00:00Z",
        )
        .unwrap();
        // An older model of the same label, its ONNX bundle in its own folder.
        let old_dir = lab.path().join("label-models/pinch-old");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(
            old_dir.join("manifest.json"),
            r#"{"model":{"format":"onnx"},"preprocessing":{"kind":"none"}}"#,
        )
        .unwrap();
        let project = store.registry().versions[&kept.version_id]
            .project_id
            .clone();
        let contract = store.registry().versions[&kept.version_id].input.clone();
        let old = ModelVersion::new(
            ModelVersionId::new("pinch-old").unwrap(),
            project,
            label("pinch"),
            ModelOrigin::Imported,
            true,
            Some(model_lab_core::sha256_hex(b"old")),
            "label-models/pinch-old".into(),
            contract,
            model_lab_core::Thresholds::default(),
            model_lab_core::QualityRules::default(),
            "2026-10-01T00:00:00Z",
        )
        .unwrap();
        store.mutate(|r| r.register_version(old)).unwrap();
        std::fs::write(lab.path().join("network-designs.json"), "[]").unwrap();
        std::fs::create_dir_all(lab.path().join("datasets")).unwrap();
        // Run folders the registry no longer lists: an old backend's goes, the pulse model's stays.
        for (run, backend) in [
            ("run-old", "torch-mlp"),
            ("run-new", crate::label_training::BACKEND),
            ("run-cnn", crate::label_training::CNN_BACKEND),
        ] {
            let folder = lab.path().join("training-runs").join(run);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("spec.json"),
                format!(r#"{{"backend":"{backend}"}}"#),
            )
            .unwrap();
        }

        purge_old_models(&mut store, lab.path()).unwrap();
        let mut versions: Vec<String> = store
            .registry()
            .versions
            .keys()
            .map(ToString::to_string)
            .collect();
        versions.sort();
        let mut expected = vec![kept.version_id.to_string(), cnn.version_id.to_string()];
        expected.sort();
        assert_eq!(versions, expected, "the trees and the CNN are kept");
        assert!(lab.path().join("training-runs/run-cnn").exists());
        assert!(
            lab.path()
                .join(&store.registry().versions[&cnn.version_id].artifact_dir)
                .join("model.cnn")
                .is_file()
        );
        assert!(!old_dir.exists() && !lab.path().join("network-designs.json").exists());
        assert!(
            lab.path().join("datasets").is_dir(),
            "recordings are never touched"
        );
        // What was taken out is set aside, never deleted: its folder, the old run's folder, and its registry entry.
        let stamps: Vec<_> = std::fs::read_dir(lab.path().join(SET_ASIDE_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(stamps.len(), 1, "one start, one set-aside folder");
        let aside = &stamps[0];
        assert!(aside.join("label-models/pinch-old/manifest.json").is_file());
        assert!(aside.join("training-runs/run-old/spec.json").is_file());
        let record = std::fs::read_to_string(aside.join("registry-entries.json")).unwrap();
        assert!(record.contains("pinch-old"), "{record}");
        assert!(
            !lab.path().join("training-runs/run-old").exists()
                && lab.path().join("training-runs/run-new").exists()
        );
        let kept_dir = lab
            .path()
            .join(&store.registry().versions[&kept.version_id].artifact_dir);
        assert!(kept_dir.join("model.trees").is_file());
        // Nothing old is left, so a second start changes nothing.
        let before = store.registry().clone();
        purge_old_models(&mut store, lab.path()).unwrap();
        assert_eq!(*store.registry(), before);
    }

    use super::*;

    #[test]
    fn a_lock_a_panic_poisoned_is_used_again_with_its_last_value() {
        let lock = std::sync::Arc::new(Mutex::new(7));
        let held = std::sync::Arc::clone(&lock);
        let _ = std::thread::spawn(move || {
            let _guard = held.lock().unwrap();
            panic!("a fault while it was held");
        })
        .join();
        assert!(lock.is_poisoned());
        assert_eq!(*super::relock(&lock, "test"), 7);
        assert!(!lock.is_poisoned(), "and it is no longer refused");
    }

    #[test]
    fn copies_of_one_multi_gesture_network_combine_into_one_model_in_its_order() {
        let lab = tempfile::tempdir().unwrap();
        let gestures = ["pinch_in", "pinch_hold", "pinch_out"];
        let copy = |label: &str, index: u64, activation: f64| {
            let dir = format!("label-models/{label}-8f79");
            std::fs::create_dir_all(lab.path().join(&dir)).unwrap();
            std::fs::write(
                lab.path().join(&dir).join("manifest.json"),
                serde_json::json!({"output": {"positiveIndex": index}, "thresholds": {"activation": 0.95},
                    "provenance": {"gestures": gestures, "evaluationGestureRecall": 0.7, "evaluationFalseActivationsPerHour": 6.0}}).to_string(),
            )
            .unwrap();
            let mut v = model_lab_core::ModelVersion::new(
                ModelVersionId::new(format!("{label}-8f79")).unwrap(),
                model_lab_core::ProjectId::new(format!("p-{label}")).unwrap(),
                LabelId::new(label).unwrap(),
                model_lab_core::ModelOrigin::Imported,
                false,
                Some("ab".repeat(32)),
                dir,
                label_inference::cnn_v2_contract(),
                model_lab_core::Thresholds::default(),
                model_lab_core::QualityRules::default(),
                "2026-11-17T00:00:00Z",
            )
            .unwrap();
            v.thresholds.activation = activation;
            v
        };
        // Given in any order: the plan follows the network's.
        let copies = [
            copy("pinch_out", 3, 0.95),
            copy("pinch_in", 1, 0.9),
            copy("pinch_hold", 2, 0.95),
        ];
        let plan = super::combine_plan(lab.path(), &copies).unwrap();
        assert_eq!(plan.keep.as_str(), "pinch_in-8f79");
        assert_eq!(
            plan.outputs
                .iter()
                .map(|o| (o.label.as_str(), o.index, o.thresholds.activation))
                .collect::<Vec<_>>(),
            [
                ("pinch_in", 1, 0.9),
                ("pinch_hold", 2, 0.95),
                ("pinch_out", 3, 0.95)
            ]
        );
        // Training's figures are kept only where the threshold is still training's.
        assert!(plan.outputs[0].figures.is_none());
        assert_eq!(plan.outputs[1].figures.as_ref().unwrap().recall, Some(0.7));

        let mut other_file = copies.clone();
        other_file[1].model_sha256 = Some("cd".repeat(32));
        assert!(
            super::combine_plan(lab.path(), &other_file)
                .unwrap_err()
                .contains("files differ")
        );
        let mut active = copies.clone();
        active[0].state = LifecycleState::Active;
        assert!(
            super::combine_plan(lab.path(), &active)
                .unwrap_err()
                .contains("deactivate")
        );
        assert!(super::combine_plan(lab.path(), &copies[..1]).is_err());
    }

    fn view(label: &str, state: &str, ready_in_ms: Option<u64>) -> ReadinessView {
        ReadinessView {
            label: label.into(),
            state: state.into(),
            ready_in_ms,
        }
    }

    const SEC: u64 = 1_000_000_000;

    #[test]
    fn readiness_is_sent_when_it_changes_and_a_long_wait_ends_with_one_buzz() {
        let mut t = ReadinessTracker::default();
        assert_eq!(
            t.update(vec![view("pinch_in", "ready", None)], 0),
            (true, false)
        );
        assert_eq!(
            t.update(vec![view("pinch_in", "ready", None)], SEC / 10),
            (false, false),
            "nothing changed"
        );
        // The wrist moves, then settles: sent as it changes; a countdown that keeps its deadline is not sent again.
        assert!(t.update(vec![view("pinch_in", "moving", Some(900))], SEC).0);
        assert!(
            t.update(vec![view("pinch_in", "settling", Some(1_000))], 2 * SEC)
                .0
        );
        assert!(
            !t.update(
                vec![view("pinch_in", "settling", Some(900))],
                2 * SEC + SEC / 10
            )
            .0
        );
        // Ready again after 2 s of waiting: one buzz.
        assert_eq!(
            t.update(vec![view("pinch_in", "ready", None)], 3 * SEC),
            (true, true)
        );
        // A quick wobble ends too soon to buzz, and so does one right after a buzz.
        t.update(
            vec![view("pinch_in", "moving", Some(900))],
            3 * SEC + SEC / 2,
        );
        assert_eq!(
            t.update(vec![view("pinch_in", "ready", None)], 4 * SEC),
            (true, false)
        );
        t.update(
            vec![view("pinch_in", "gap", Some(9_000))],
            4 * SEC + SEC / 10,
        );
        assert_eq!(
            t.update(vec![view("pinch_in", "ready", None)], 5 * SEC + SEC / 2),
            (true, false),
            "within 3 s of the last buzz"
        );
        // While one model is not ready, nothing is ready.
        t.update(
            vec![
                view("pinch_in", "ready", None),
                view("pinch_out", "warmingUp", Some(4_000)),
            ],
            20 * SEC,
        );
        assert_eq!(
            t.update(
                vec![
                    view("pinch_in", "ready", None),
                    view("pinch_out", "ready", None)
                ],
                24 * SEC
            ),
            (true, true)
        );
    }

    #[test]
    fn the_status_shows_the_models_given_unfamiliar_inputs_and_forgets_them_when_they_stop() {
        let mut state = HostState::default();
        let warning = label_inference::InputWarning {
            label: LabelId::new("pinch").unwrap(),
            model_version: ModelVersionId::new("pinch-v1").unwrap(),
            unfamiliar_share: 0.9,
            worst: vec![label_inference::OutsideInput {
                name: "ppg_green".into(),
                value: 5_000.0,
                low: 95_000.0,
                high: 214_000.0,
                excess: 0.75,
            }],
        };
        let raised = RuntimeOutput {
            input_warnings: Some(vec![warning]),
            ..RuntimeOutput::default()
        };
        record(&mut state, &raised);
        let shown = &state.status.input_warnings;
        assert_eq!((shown.len(), shown[0].model_id.as_str()), (1, "pinch-v1"));
        assert_eq!(shown[0].worst[0].name, "ppg_green");
        // An output that says nothing about warnings leaves them as they were; an empty list takes them down.
        record(&mut state, &RuntimeOutput::default());
        assert_eq!(state.status.input_warnings.len(), 1);
        record(
            &mut state,
            &RuntimeOutput {
                input_warnings: Some(Vec::new()),
                ..RuntimeOutput::default()
            },
        );
        assert!(state.status.input_warnings.is_empty());
    }

    #[test]
    fn what_a_compared_model_detects_is_reported_for_display_and_nothing_else_is_made_of_it() {
        let nothing = RuntimeOutput::default();
        assert!(shadow_report("snap-v2", "snap", &nothing).is_none());
        let rising = RuntimeOutput {
            events: vec![label_inference::DetectionEvent::Rising {
                label: LabelId::new("snap").unwrap(),
                confidence: 0.9,
                timestamp_ns: 5,
            }],
            ..RuntimeOutput::default()
        };
        let report = shadow_report("snap-v2", "snap", &rising).unwrap();
        assert_eq!(
            (
                report.model_id.as_str(),
                report.label.as_str(),
                report.events.len()
            ),
            ("snap-v2", "snap", 1)
        );
    }
    use label_inference::LabelScore;
    use model_lab_core::ModelVersionId;

    fn version_with(origin: model_lab_core::ModelOrigin) -> model_lab_core::ModelVersion {
        use model_lab_core::{
            InputContract, ModelVersion, ProjectId, QualityRules, StreamSource, Thresholds,
        };
        ModelVersion::new(
            ModelVersionId::new("snap-v1").unwrap(),
            ProjectId::new("p-snap").unwrap(),
            label("snap"),
            origin,
            true,
            Some("0".repeat(64)),
            "models/snap-v1".into(),
            InputContract {
                sources: vec![StreamSource::WatchAcceleration],
                features: vec!["accel_x_std".into()],
                window_ms: 500,
                stride_ms: 150,
                max_gap_ms: 250,
                min_samples: 3,
            },
            Thresholds::default(),
            QualityRules::default(),
            "2026-10-12T00:00:00Z",
        )
        .unwrap()
    }

    #[test]
    fn the_inspect_view_gets_a_trained_models_inspection_and_an_imported_models_manifest_only() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("models/snap-v1")).unwrap();
        std::fs::write(
            root.path().join("models/snap-v1/manifest.json"),
            br#"{"targetLabel":"snap"}"#,
        )
        .unwrap();
        let trained = version_with(model_lab_core::ModelOrigin::Trained {
            run_id: model_lab_core::RunId::new("run-9").unwrap(),
        });

        // Trained before inspections existed (or its inspection could not be made): the manifest alone.
        let view = read_model_inspection(root.path(), &trained).unwrap();
        assert_eq!(
            (view.origin.as_str(), view.id.as_str()),
            ("trained", "snap-v1")
        );
        assert_eq!(view.manifest["targetLabel"], "snap");
        assert!(view.inspection.is_none());

        std::fs::create_dir_all(root.path().join("training-runs/run-9")).unwrap();
        std::fs::write(
            root.path().join("training-runs/run-9/inspection.json"),
            br#"{"version":1,"inputs":[]}"#,
        )
        .unwrap();
        let view = read_model_inspection(root.path(), &trained).unwrap();
        assert_eq!(view.inspection.unwrap()["version"], 1);

        // An imported model has no run to look in, even if a run directory by some name exists.
        let imported = version_with(model_lab_core::ModelOrigin::Imported);
        let view = read_model_inspection(root.path(), &imported).unwrap();
        assert_eq!(view.origin, "imported");
        assert!(view.inspection.is_none());

        // A multi-gesture model's gesture: that gesture's inspection, from its folder in the run.
        let mut multi = trained.clone();
        multi.outputs = vec![
            model_lab_core::ModelOutput {
                label: multi.label.clone(),
                index: 1,
                thresholds: model_lab_core::Thresholds::default(),
                figures: None,
            },
            model_lab_core::ModelOutput {
                label: model_lab_core::LabelId::new("pinch_in").unwrap(),
                index: 2,
                thresholds: model_lab_core::Thresholds::default(),
                figures: None,
            },
        ];
        std::fs::create_dir_all(root.path().join("training-runs/run-9/gestures/pinch_in")).unwrap();
        std::fs::write(
            root.path()
                .join("training-runs/run-9/gestures/pinch_in/inspection.json"),
            br#"{"version":2,"target":"pinch_in"}"#,
        )
        .unwrap();
        let view = read_model_inspection_of(root.path(), &multi, Some("pinch_in")).unwrap();
        assert_eq!(
            (view.label.as_str(), &view.inspection.unwrap()["target"]),
            ("pinch_in", &serde_json::json!("pinch_in"))
        );
        let own =
            read_model_inspection_of(root.path(), &multi, Some(multi.label.as_str())).unwrap();
        assert_eq!(
            own.inspection.unwrap()["version"],
            1,
            "its own label is the model's own inspection"
        );
        assert!(
            read_model_inspection_of(root.path(), &multi, Some("fist"))
                .unwrap_err()
                .contains("not one of")
        );

        // A model whose files are gone says so instead of showing nothing.
        let gone = tempfile::tempdir().unwrap();
        assert!(
            read_model_inspection(gone.path(), &trained)
                .unwrap_err()
                .contains("manifest")
        );
    }

    fn label(id: &str) -> LabelId {
        LabelId::new(id).unwrap()
    }

    fn rising(id: &str) -> DetectionEvent {
        DetectionEvent::Rising {
            label: label(id),
            confidence: 0.9,
            timestamp_ns: 1,
        }
    }

    fn falling(id: &str) -> DetectionEvent {
        DetectionEvent::Falling {
            label: label(id),
            timestamp_ns: 2,
            reason: ClearReason::ScoreBelowRelease,
        }
    }

    #[test]
    fn the_host_tracks_only_what_the_runtime_cleared_to_act_on() {
        let mut state = HostState::default();
        // Monitor: the rising edge is reported (events) but not actionable, so it is not an active detection.
        record(
            &mut state,
            &RuntimeOutput {
                events: vec![rising("swipe_left")],
                ..RuntimeOutput::default()
            },
        );
        assert!(state.actionable_active.is_empty() && state.status.active_detections.is_empty());

        // Live: actionable.
        let live = RuntimeOutput {
            events: vec![rising("swipe_left")],
            actionable: vec![rising("swipe_left")],
            ..RuntimeOutput::default()
        };
        record(&mut state, &live);
        assert_eq!(state.status.active_detections, ["swipe_left"]);

        // A release always gets through and removes it.
        record(
            &mut state,
            &RuntimeOutput {
                events: vec![falling("swipe_left")],
                actionable: vec![falling("swipe_left")],
                ..RuntimeOutput::default()
            },
        );
        assert!(state.status.active_detections.is_empty());
    }

    #[test]
    fn the_hand_state_is_shown_in_plain_words_with_its_measures() {
        use label_inference::steadiness::{Measures, Verdict};
        let m = Measures {
            accel_spread: 0.1,
            turning: 0.2,
            tilt_change_deg: 3.0,
        };
        let still = HandSteadinessView::from(Verdict::Steady(m));
        assert_eq!((still.state.as_str(), still.turning), ("still", Some(0.2)));
        assert_eq!(HandSteadinessView::from(Verdict::Moving(m)).state, "moving");
        let unknown = HandSteadinessView::from(Verdict::Unknown);
        assert_eq!(
            (unknown.state.as_str(), unknown.accel_spread),
            ("unknown", None)
        );
        // Before the watch streams anything there is nothing to tell.
        assert_eq!(
            LabelRuntimeHost::default().hand_steadiness().state,
            "unknown"
        );
    }

    #[test]
    fn pinch_in_and_pinch_out_can_never_both_be_acted_on() {
        let groups = exclusivity_groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0]
                .labels
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["pinch_in".to_string(), "pinch_out".to_string()]
        );
    }

    #[test]
    fn the_still_hand_rule_is_off_until_the_setting_turns_it_on_and_follows_it_after() {
        let host = LabelRuntimeHost::default();
        assert!(!host.runtime.lock().unwrap().steadiness_gate());
        host.set_steadiness_gate(true);
        assert!(host.runtime.lock().unwrap().steadiness_gate());
        host.set_steadiness_gate(false);
        assert!(!host.runtime.lock().unwrap().steadiness_gate());
    }

    #[test]
    fn the_latest_score_per_label_is_kept_for_the_status() {
        let mut state = HostState::default();
        let score = |c: f64| LabelScore {
            label: label("fist"),
            model_version: ModelVersionId::new("v1").unwrap(),
            confidence: c,
            timestamp_ns: 5,
            received_ns: 6,
            watch_ns: None,
            input_check: None,
        };
        record(
            &mut state,
            &RuntimeOutput {
                scores: vec![score(0.2)],
                ..RuntimeOutput::default()
            },
        );
        record(
            &mut state,
            &RuntimeOutput {
                scores: vec![score(0.7)],
                ..RuntimeOutput::default()
            },
        );
        assert_eq!(state.status.last_scores["fist"], 0.7);
    }

    #[test]
    fn a_failed_registry_leaves_the_runtime_off_with_the_reason() {
        let host = LabelRuntimeHost::default();
        host.set_registry_error("registry is corrupt".into());
        let status = host.status();
        assert_eq!(status.mode, "off");
        assert_eq!(
            status.registry_error.as_deref(),
            Some("registry is corrupt")
        );
        assert!(status.loaded_labels.is_empty());
    }

    #[test]
    fn recipes_hear_rising_edges_and_abnormal_ends_but_not_ordinary_releases() {
        let label = |name: &str| LabelId::new(name).unwrap();
        let output = RuntimeOutput {
            actionable: vec![
                DetectionEvent::Rising {
                    label: label("a"),
                    confidence: 0.9,
                    timestamp_ns: 1,
                },
                DetectionEvent::Falling {
                    label: label("b"),
                    timestamp_ns: 2,
                    reason: ClearReason::ScoreBelowRelease,
                },
                DetectionEvent::Falling {
                    label: label("c"),
                    timestamp_ns: 3,
                    reason: ClearReason::Rejected("stale".into()),
                },
            ],
            ..RuntimeOutput::default()
        };
        let (risen, dropped) = recipe_edges(&output);
        assert_eq!(risen, ["a"]);
        assert_eq!(dropped, ["c"]);
    }

    fn set(labels: &[&str]) -> BTreeSet<String> {
        labels.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn recipes_are_told_only_when_something_they_can_see_changes() {
        let mut gate = PushGate::default();
        let (loaded, none) = (set(&["snap"]), set(&[]));
        // The first word always goes, so the engine learns what is loaded.
        assert!(gate.needed(&loaded, &none, false, 1));
        // Thousands of identical samples after that are not worth an engine step.
        for n in 2..5000 {
            assert!(!gate.needed(&loaded, &none, false, n * 1_000_000), "{n}");
        }
        assert!(gate.needed(&loaded, &set(&["snap"]), false, 6_000_000_000));
        assert!(!gate.needed(&loaded, &set(&["snap"]), false, 6_001_000_000));
        assert!(gate.needed(
            &set(&["snap", "wave"]),
            &set(&["snap"]),
            false,
            6_002_000_000
        ));
    }

    #[test]
    fn a_one_shot_is_pushed_when_it_starts_and_once_more_when_its_moment_is_over() {
        let mut gate = PushGate::default();
        let (loaded, none) = (set(&["snap"]), set(&[]));
        gate.needed(&loaded, &none, false, 0);
        let start = 10_000_000_000;
        assert!(gate.needed(&loaded, &none, true, start));
        assert!(!gate.needed(&loaded, &none, false, start + 300_000_000));
        // Past the engine's window the engine is told once so it can forget the pulse, and then never again.
        assert!(gate.needed(&loaded, &none, false, start + 800_000_000));
        assert!(!gate.needed(&loaded, &none, false, start + 900_000_000));
    }
}

/// Compares this model with the camera beside the active ones, without switching anything on.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn start_shadow_model(
    app: Host,
    host: State<'_, LabelRuntimeHost>,
    id: String,
) -> Result<(), String> {
    host.start_shadow(&app, &id)
}

#[cfg_attr(feature = "tauri", tauri::command)]
pub fn stop_shadow_model(host: State<'_, LabelRuntimeHost>) {
    host.stop_shadow();
}

/// The model being compared: its id and label.
#[cfg_attr(feature = "tauri", tauri::command)]
pub fn get_shadow_model(host: State<'_, LabelRuntimeHost>) -> Option<(String, String)> {
    host.shadow_model()
}
