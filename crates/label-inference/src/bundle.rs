//! The model bundle: a directory with `manifest.json` and one model file, a tree ensemble or a small CNN.
//!
//! ```text
//! model-bundle/
//! |-- manifest.json
//! `-- model.trees   (or model.cnn)
//! ```
//!
//! A bundle is data, never code: the model is a plain list of trees (see [`crate::trees`]) or a CNN's weights (see
//! [`crate::cnn`]), not a pickle, joblib, torch or other serialisation that could run arbitrary code. The models this app
//! runs are the pinch-start models of [`crate::inputs::ModelKind`]: the PPG + IMU trees and CNN Model Lab trains, and the
//! earlier PPG-only trees. Validation reads the manifest, checks it declares exactly its kind's contract and file format,
//! hashes the model file, parses it, and runs the model on a few bounded inputs to prove it produces probabilities. Only a
//! bundle that passes all of it can be loaded.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use model_lab_core::{InputContract, LabelId, QualityRules, StreamSource, Thresholds, Trigger};
use pinch_inference::ppg_onset::{GRID_TICKS, MAX_GAP_MS, TICK_NS};

use crate::cnn::{Cnn, CnnError};
use crate::inputs::{
    CNN_MEDIAN_PREPROCESSING, CNN_PREPROCESSING, ModelKind, PPG_IMU_PREPROCESSING,
    PPG_ONLY_PREPROCESSING,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::trees::{TreeEnsemble, TreesError};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;
pub(crate) const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
pub(crate) const MAX_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// The tree models' file format.
pub const MODEL_FORMAT: &str = "trees";
/// The CNN's file format.
pub const CNN_MODEL_FORMAT: &str = "cnn";
/// The v2 CNN's file format: one branch per sensor ([`crate::cnn_branches`]).
pub const CNN_BRANCHES_MODEL_FORMAT: &str = "cnn-branches";
/// The pulse history a decision reads (its grid of ticks), and how often a model decides.
pub const WINDOW_MS: u32 = (GRID_TICKS as u64 * TICK_NS / 1_000_000) as u32;
pub const STRIDE_MS: u32 = (TICK_NS / 1_000_000) as u32;

#[derive(Debug, Error)]
pub enum BundleError {
    #[error("the bundle has no {0}")]
    MissingFile(String),
    #[error("{what} is {actual} bytes, over the {limit} byte limit")]
    TooLarge {
        what: &'static str,
        actual: u64,
        limit: u64,
    },
    #[error("the manifest is not valid: {0}")]
    BadManifest(String),
    #[error(
        "manifest schema version {0} is not supported (this app reads version {SUPPORTED_SCHEMA_VERSION})"
    )]
    UnsupportedSchema(u32),
    #[error("the model file name '{0}' must be a plain file name inside the bundle")]
    UnsafePath(String),
    #[error(
        "only the pinch-start models ('{MODEL_FORMAT}', '{CNN_MODEL_FORMAT}' or '{CNN_BRANCHES_MODEL_FORMAT}' files) can run in this app, not a '{0}' model: train a new one in Model Lab"
    )]
    UnsupportedFormat(String),
    #[error(
        "unsupported preprocessing '{0}': this app's models read '{PPG_IMU_PREPROCESSING}' (the pulse and motion), '{CNN_MEDIAN_PREPROCESSING}' or '{CNN_PREPROCESSING}' (the pulse and motion, for a CNN) or '{PPG_ONLY_PREPROCESSING}' (the pulse alone)"
    )]
    UnsupportedPreprocessing(String),
    #[error(
        "the model file hash is {actual} but the manifest says {declared}: the file was changed"
    )]
    HashMismatch { declared: String, actual: String },
    #[error("the bundle is for label '{found}', expected '{expected}'")]
    WrongLabel { expected: LabelId, found: LabelId },
    #[error("the model contract does not match the manifest: {0}")]
    ContractMismatch(String),
    #[error(transparent)]
    Trees(#[from] TreesError),
    #[error(transparent)]
    Cnn(#[from] CnnError),
    #[error("the model gave a bad answer on a test input: {0}")]
    BadTestOutput(String),
    #[error("{0}")]
    Settings(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelFile {
    pub file: String,
    pub sha256: String,
    pub format: String,
    /// Unused by tree models (0); kept so the manifest's shape does not change.
    #[serde(default)]
    pub opset: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Framework {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputSpec {
    pub name: String,
    /// `[null, features]`: any batch size, then one value per feature.
    pub shape: Vec<Option<u32>>,
    pub dtype: String,
    /// Ordered: position n is input n of the model. Always its kind's [`ModelKind::feature_names`].
    pub features: Vec<String>,
    /// The values each input usually takes in the decisions the model was trained on: one low and one high per input. Lets
    /// the app tell when live data is unlike anything the model trained on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub training_range: Option<TrainingRange>,
}

/// See [`InputSpec::training_range`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrainingRange {
    pub low: Vec<f64>,
    pub high: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputSpec {
    pub name: String,
    pub shape: Vec<Option<u32>>,
    pub dtype: String,
    /// Which output column is the positive class.
    pub positive_index: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowSpec {
    pub duration_ms: u32,
    pub stride_ms: u32,
    pub max_gap_ms: u32,
    pub min_samples: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThresholdSpec {
    pub activation: f64,
    pub release: f64,
    /// After a detection ends, the next one waits this long.
    #[serde(default)]
    pub cooldown_ms: u32,
    /// Which score starts a detection; bundles from before triggers existed start on the edge.
    #[serde(default)]
    pub trigger: Trigger,
    /// How long after a gesture starts the model decides it has (the trainer's positive moment). The steadiness gate
    /// judges the motion before that estimated start (`steadiness`). Bundles from before it say nothing: see
    /// [`crate::steadiness::DEFAULT_DECISION_DELAY_MS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_delay_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preprocessing {
    /// One of [`ModelKind::preprocessing`].
    pub kind: String,
    /// For a pulse + motion trees model: the rate of the motion grid it reads (50 or 100 Hz, see
    /// [`pinch_inference::imu_onset::MotionGrid`]). Absent in the first such models, which read 50 Hz, and for the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_hz: Option<u32>,
    /// For a v2 CNN: its peak gate. Absent for every other model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
}

/// A v2 CNN's peak gate: a decision scores 0 unless the accelerometer's jerk between two consecutive motion samples
/// reached `min_jerk` (m/s³) within the last `window_ms` ([`pinch_inference::cnn_input::spike`]). The trainer sets the
/// level so that 90% of its training pinch moments pass.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Gate {
    pub window_ms: u64,
    pub min_jerk: f64,
}

impl Preprocessing {
    /// The CNN grid a median-scaled or v2 CNN reads: what the manifest names, 50 Hz when it names none.
    pub fn cnn_grid(&self) -> pinch_inference::cnn_input::CnnGrid {
        self.motion_hz
            .and_then(pinch_inference::cnn_input::CnnGrid::at_hz)
            .unwrap_or(pinch_inference::cnn_input::CnnGrid::HZ_50)
    }

    /// The motion grid a pulse + motion trees model reads: what the manifest names, 50 Hz when it names none.
    pub fn motion_grid(&self) -> pinch_inference::imu_onset::MotionGrid {
        self.motion_hz
            .and_then(pinch_inference::imu_onset::MotionGrid::at_hz)
            .unwrap_or(pinch_inference::imu_onset::MotionGrid::HZ_50)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub model_id: String,
    pub target_label: LabelId,
    pub model: ModelFile,
    pub framework: Framework,
    pub input: InputSpec,
    pub output: OutputSpec,
    pub sources: Vec<StreamSource>,
    pub window: WindowSpec,
    pub quality: QualityRules,
    pub thresholds: ThresholdSpec,
    pub preprocessing: Preprocessing,
    #[serde(default)]
    pub provenance: serde_json::Map<String, serde_json::Value>,
}

impl Manifest {
    /// The input contract this model needs, in the form the rest of Model Lab uses.
    pub fn input_contract(&self) -> InputContract {
        InputContract {
            sources: self.sources.clone(),
            features: self.input.features.clone(),
            window_ms: self.window.duration_ms,
            stride_ms: self.window.stride_ms,
            max_gap_ms: self.window.max_gap_ms,
            min_samples: self.window.min_samples,
        }
    }

    pub fn threshold_config(&self) -> Thresholds {
        Thresholds {
            activation: self.thresholds.activation,
            release: self.thresholds.release,
            cooldown_ms: self.thresholds.cooldown_ms,
            trigger: self.thresholds.trigger,
            ..Thresholds::default()
        }
    }
}

/// A parsed model file of either format.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Network {
    Trees(TreeEnsemble),
    Cnn(Cnn),
    Branches(crate::cnn_branches::BranchCnn),
}

impl Network {
    fn parse(format: &str, bytes: &[u8]) -> Result<Self, BundleError> {
        Ok(if format == CNN_MODEL_FORMAT {
            Self::Cnn(Cnn::parse(bytes)?)
        } else if format == CNN_BRANCHES_MODEL_FORMAT {
            Self::Branches(crate::cnn_branches::BranchCnn::parse(bytes)?)
        } else {
            Self::Trees(TreeEnsemble::parse(bytes)?)
        })
    }

    pub(crate) fn features(&self) -> usize {
        match self {
            Self::Trees(trees) => trees.features(),
            Self::Cnn(cnn) => cnn.features(),
            Self::Branches(cnn) => cnn.features(),
        }
    }

    /// Every output's probability ([nothing, gesture...]); `input` must have [`Network::features`] values.
    pub(crate) fn predict_all(&self, input: &[f64]) -> Vec<f64> {
        match self {
            Self::Branches(cnn) => cnn.predict_all(input),
            other => {
                let p = other.predict(input);
                vec![1.0 - p, p]
            }
        }
    }

    /// A multi-gesture file's outputs, "nothing" first; `None` for one gesture.
    pub(crate) fn outputs(&self) -> Option<&[String]> {
        match self {
            Self::Branches(cnn) => cnn.outputs(),
            _ => None,
        }
    }

    /// The positive class's probability; `input` must have [`Network::features`] values.
    pub(crate) fn predict(&self, input: &[f64]) -> f64 {
        match self {
            Self::Trees(trees) => trees.predict(input),
            Self::Cnn(cnn) => cnn.predict(input),
            Self::Branches(cnn) => cnn.predict(input),
        }
    }
}

/// A bundle that passed every check. Holds the verified model, ready to run.
pub struct ValidatedBundle {
    pub manifest: Manifest,
    /// Which pinch-start model it is, from its preprocessing.
    pub kind: ModelKind,
    pub(crate) network: Arc<Network>,
    /// The model's SHA-256, as hashed from the very bytes that were parsed.
    pub model_sha256: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read_limited(path: &Path, what: &'static str, limit: u64) -> Result<Vec<u8>, BundleError> {
    let meta =
        fs::metadata(path).map_err(|_| BundleError::MissingFile(path.display().to_string()))?;
    if !meta.is_file() {
        return Err(BundleError::MissingFile(path.display().to_string()));
    }
    if meta.len() > limit {
        return Err(BundleError::TooLarge {
            what,
            actual: meta.len(),
            limit,
        });
    }
    fs::read(path)
        .map_err(|e| BundleError::BadManifest(format!("cannot read {}: {e}", path.display())))
}

/// The model file name must be a plain file name inside the bundle: no path separators, no '..', no hidden tricks.
pub(crate) fn safe_model_name(name: &str) -> bool {
    !(name.is_empty()
        || name.contains(['/', '\\', '\0'])
        || name == "."
        || name == ".."
        || name.starts_with('.'))
}

/// Validates the bundle in `dir`. If `expected_label` is given, the bundle must be for that label.
pub fn validate_bundle(
    dir: &Path,
    expected_label: Option<&LabelId>,
) -> Result<ValidatedBundle, BundleError> {
    let manifest_bytes =
        read_limited(&dir.join(MANIFEST_FILE), "the manifest", MAX_MANIFEST_BYTES)?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| BundleError::BadManifest(e.to_string()))?;

    if manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
        return Err(BundleError::UnsupportedSchema(manifest.schema_version));
    }
    if let Some(expected) = expected_label
        && *expected != manifest.target_label
    {
        return Err(BundleError::WrongLabel {
            expected: expected.clone(),
            found: manifest.target_label.clone(),
        });
    }
    let name = &manifest.model.file;
    if !safe_model_name(name) {
        return Err(BundleError::UnsafePath(name.clone()));
    }
    if manifest.model.format != MODEL_FORMAT
        && manifest.model.format != CNN_MODEL_FORMAT
        && manifest.model.format != CNN_BRANCHES_MODEL_FORMAT
    {
        return Err(BundleError::UnsupportedFormat(
            manifest.model.format.clone(),
        ));
    }
    let Some(kind) = ModelKind::from_preprocessing(&manifest.preprocessing.kind) else {
        return Err(BundleError::UnsupportedPreprocessing(
            manifest.preprocessing.kind.clone(),
        ));
    };
    let mismatch = |what: String| Err(BundleError::ContractMismatch(what));
    if let Some(hz) = manifest.preprocessing.motion_hz {
        if kind == ModelKind::CnnV3 {
            if hz != 100 {
                return mismatch(format!("a v3 CNN reads its motion at 100 Hz, not {hz} Hz"));
            }
        } else if kind != ModelKind::PpgImu && kind != ModelKind::CnnMedian && kind != ModelKind::CnnV2 {
            return mismatch(format!(
                "only a '{PPG_IMU_PREPROCESSING}' or '{CNN_MEDIAN_PREPROCESSING}' model reads its motion at a rate it names, not a '{}' one",
                kind.preprocessing()
            ));
        }
        if kind == ModelKind::CnnV2 {
            if pinch_inference::cnn_input::CnnGrid::at_hz(hz).is_none() {
                return mismatch(format!(
                    "a v2 CNN reads its motion at 25, 50 or 100 Hz, not {hz} Hz"
                ));
            }
        } else if pinch_inference::imu_onset::MotionGrid::at_hz(hz).is_none() {
            return mismatch(format!(
                "a '{}' model reads its motion at 50 or 100 Hz, not {hz} Hz",
                kind.preprocessing()
            ));
        }
    }
    if matches!(kind, ModelKind::CnnV2 | ModelKind::CnnV3) && manifest.preprocessing.motion_hz.is_none() {
        return mismatch("a v2 or v3 CNN must say the rate it reads its motion at".into());
    }
    match (kind, manifest.preprocessing.gate) {
        (ModelKind::CnnV2, Some(g))
            if !(1..=5_000).contains(&g.window_ms)
                || !g.min_jerk.is_finite()
                || g.min_jerk < 0.0 =>
        {
            return mismatch(
                "a v2 CNN's gate needs a window of 1 to 5000 ms and a level that is 0 or more"
                    .into(),
            );
        }
        (ModelKind::CnnV2, _) | (_, None) => {}
        (_, Some(_)) => return mismatch("only a v2 CNN has a peak gate".into()),
    }
    if manifest.model.format != kind.model_format() {
        return mismatch(format!(
            "a '{}' model is a '{}' file, not a '{}' one",
            kind.preprocessing(),
            kind.model_format(),
            manifest.model.format
        ));
    }
    if manifest.sources != kind.sources() {
        return mismatch(format!(
            "a '{}' model must read {:?}, not {:?}",
            kind.preprocessing(),
            kind.sources(),
            manifest.sources
        ));
    }
    let expected_features = kind.feature_names_at(manifest.preprocessing.motion_hz);
    let feature_count = expected_features.len();
    if manifest.input.features != expected_features {
        return mismatch(format!(
            "the model must read the {feature_count} features of a '{}' model in this app's order",
            kind.preprocessing()
        ));
    }
    if manifest.input.shape != [None, Some(feature_count as u32)] {
        return mismatch(format!("the input shape must be [batch, {feature_count}]"));
    }
    if manifest.input.dtype != "float32" || manifest.output.dtype != "float32" {
        return mismatch("inputs and outputs must be float32".into());
    }
    // A multi-gesture network's gesture models each read their own output (checked with its file below).
    if manifest.output.positive_index != 1 && manifest.model.format != CNN_BRANCHES_MODEL_FORMAT {
        return mismatch("the positive class must be output 1".into());
    }
    if manifest.window.duration_ms != kind.window_ms()
        || manifest.window.stride_ms != STRIDE_MS
        || u64::from(manifest.window.max_gap_ms) != MAX_GAP_MS
    {
        return mismatch(format!(
            "the window must be {} ms long, every {STRIDE_MS} ms, with gaps of at most {MAX_GAP_MS} ms",
            kind.window_ms()
        ));
    }
    if let Some(usual) = &manifest.input.training_range {
        let sound = usual.low.len() == feature_count
            && usual.high.len() == feature_count
            && usual
                .low
                .iter()
                .zip(&usual.high)
                .all(|(low, high)| low.is_finite() && high.is_finite() && low <= high);
        if !sound {
            return mismatch(format!(
                "the training range must give a finite low and high, low not above high, for each of the {feature_count} inputs"
            ));
        }
    }
    manifest
        .input_contract()
        .validate()
        .map_err(|e| BundleError::Settings(e.to_string()))?;
    manifest
        .threshold_config()
        .validate()
        .map_err(|e| BundleError::Settings(e.to_string()))?;
    manifest
        .quality
        .validate()
        .map_err(|e| BundleError::Settings(e.to_string()))?;

    // Hash and parse the very same bytes, so the file cannot change between the check and the use.
    let model_bytes = read_limited(&dir.join(name), "the model", MAX_MODEL_BYTES)?;
    let actual = sha256_hex(&model_bytes);
    if actual != manifest.model.sha256.to_ascii_lowercase() {
        return Err(BundleError::HashMismatch {
            declared: manifest.model.sha256.clone(),
            actual,
        });
    }
    let network = Network::parse(&manifest.model.format, &model_bytes)?;
    let network = match network {
        Network::Branches(cnn) => {
            let index = manifest.output.positive_index;
            match cnn.outputs() {
                Some(outputs) => {
                    if manifest.output.shape != [None, Some(outputs.len() as u32)] {
                        return mismatch(format!(
                            "the output shape must be [batch, {}], one for nothing and each gesture",
                            outputs.len()
                        ));
                    }
                    if outputs.get(index).map(String::as_str)
                        != Some(manifest.target_label.as_str())
                    {
                        return mismatch(format!(
                            "output {index} of the multi-gesture model is not '{}'",
                            manifest.target_label
                        ));
                    }
                }
                None if index != 1 => {
                    return mismatch("the positive class must be output 1".into());
                }
                None => {}
            }
            Network::Branches(cnn.reading(index)?)
        }
        other => other,
    };
    if network.features() != feature_count {
        return mismatch(format!(
            "the model file reads {} features, the manifest lists {feature_count}",
            network.features()
        ));
    }
    // A model that answers anything but a probability on ordinary inputs cannot be trusted on live ones.
    for value in [0.0, 1.0, -1.0, 1e6] {
        let p = network.predict(&vec![value; feature_count]);
        if !(0.0..=1.0).contains(&p) {
            return Err(BundleError::BadTestOutput(format!(
                "{p} for every input at {value}"
            )));
        }
    }
    Ok(ValidatedBundle {
        manifest,
        kind,
        network: Arc::new(network),
        model_sha256: actual,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The bundle the trainer made for the runtime's tests (see `tools/label-trainer/tests/make_runtime_bundle.py`).
    pub fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_onset_bundle")
    }

    /// The PPG + IMU bundle the trainer made for the runtime's tests.
    pub fn motion_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_onset_bundle")
    }

    /// The PPG + IMU bundle the trainer makes now: motion on the 100 Hz grid, as its manifest says.
    pub fn motion_100hz_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_onset_100hz_bundle")
    }

    /// The median-scaled CNN bundle the trainer makes now: on the 100 Hz grid, as its manifest says.
    /// The v2 CNN bundle: branches, the jerk envelope and a peak gate (its expected scores are gated).
    pub fn cnn_v2_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_cnn_v2_bundle")
    }

    /// A v2 CNN trained at 25 Hz (its manifest says so), its trace the watch's 100 Hz motion.
    pub fn cnn_v2_25hz_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_cnn_v2_25hz_bundle")
    }

    pub fn median_cnn_100hz_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_cnn_median_100hz_bundle")
    }

    /// The earlier rolling-scaled CNN bundle, kept for the versions people already have.
    pub fn cnn_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_cnn_bundle")
    }

    /// The CNN bundle the trainer makes now.
    pub fn median_cnn_fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ppg_imu_cnn_median_bundle")
    }

    #[test]
    fn the_trainers_median_cnn_bundle_is_valid_and_reads_its_own_contract() {
        let bundle = validate_bundle(&median_cnn_fixture_dir(), None).unwrap();
        assert_eq!(bundle.kind, ModelKind::CnnMedian);
        assert_eq!(bundle.manifest.model.format, CNN_MODEL_FORMAT);
        assert_eq!(
            bundle.manifest.input_contract(),
            ModelKind::CnnMedian.contract()
        );
        assert_eq!(bundle.manifest.thresholds.decision_delay_ms, Some(500));
    }

    #[test]
    fn the_trainers_cnn_bundle_is_valid_and_reads_its_own_contract() {
        let bundle = validate_bundle(&cnn_fixture_dir(), None).unwrap();
        assert_eq!(bundle.kind, ModelKind::Cnn);
        assert_eq!(bundle.manifest.model.format, CNN_MODEL_FORMAT);
        assert_eq!(bundle.manifest.input.features.len(), 450);
        assert_eq!(bundle.manifest.input_contract(), ModelKind::Cnn.contract());
        assert_eq!(bundle.manifest.threshold_config().trigger, Trigger::Peak);
        assert_eq!(bundle.manifest.thresholds.decision_delay_ms, Some(500));
    }

    #[test]
    fn each_gesture_of_a_multi_gesture_model_reads_its_own_output() {
        let dir = tempfile::tempdir().unwrap();
        let model = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/cnn_v2_multi_gesture/model.cnn"),
        )
        .unwrap();
        fs::write(dir.path().join("model.cnn"), &model).unwrap();
        let base: serde_json::Value =
            serde_json::from_slice(&fs::read(cnn_v2_fixture_dir().join("manifest.json")).unwrap())
                .unwrap();
        let write = |target: &str, index: usize, width: usize| {
            let mut manifest = base.clone();
            manifest["targetLabel"] = target.into();
            manifest["model"]["sha256"] = sha256_hex(&model).into();
            manifest["output"]["shape"] = serde_json::json!([null, width]);
            manifest["output"]["positiveIndex"] = index.into();
            fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
        };
        write("pinch_out", 2, 3);
        let bundle = validate_bundle(dir.path(), None).unwrap();
        let input = vec![0.5; bundle.network.features()];
        let out = bundle.network.predict(&input);
        write("pinch_in", 1, 3);
        let other = validate_bundle(dir.path(), None)
            .unwrap()
            .network
            .predict(&input);
        assert!(out > 0.0 && other > 0.0 && out + other < 1.0 && (out - other).abs() > 1e-9);
        write("pinch_out", 1, 3);
        assert!(validate_bundle(dir.path(), None).is_err());
        write("pinch_out", 2, 2);
        assert!(validate_bundle(dir.path(), None).is_err());
    }

    #[test]
    fn a_model_file_of_the_other_kind_s_format_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["manifest.json", "model.cnn"] {
            fs::copy(cnn_fixture_dir().join(file), dir.path().join(file)).unwrap();
        }
        let path = dir.path().join(MANIFEST_FILE);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["model"]["format"] = "trees".into();
        fs::write(&path, manifest.to_string()).unwrap();
        let refused = validate_bundle(dir.path(), None).err().unwrap().to_string();
        assert!(refused.contains("is a 'cnn' file"), "{refused}");
    }

    #[test]
    fn the_trainers_motion_bundle_is_valid_and_peaks() {
        let bundle = validate_bundle(&motion_fixture_dir(), None).unwrap();
        assert_eq!(bundle.kind, ModelKind::PpgImu);
        assert_eq!(
            bundle.manifest.sources,
            [StreamSource::WatchPpg, StreamSource::WatchOrientation]
        );
        assert_eq!(bundle.manifest.input.features.len(), 2733);
        assert_eq!(bundle.manifest.threshold_config().trigger, Trigger::Peak);
        assert_eq!(
            bundle.manifest.input_contract(),
            ModelKind::PpgImu.contract()
        );
    }

    #[test]
    fn a_bundle_from_before_triggers_starts_on_the_edge() {
        let bundle = validate_bundle(&fixture_dir(), None).unwrap();
        assert_eq!(bundle.manifest.threshold_config().trigger, Trigger::Edge);
    }

    /// A copy of the fixture, unchanged.
    pub fn copy_fixture() -> tempfile::TempDir {
        edited(|_| {})
    }

    /// A copy of the fixture, with its manifest changed by `edit`.
    pub fn edited(edit: impl FnOnce(&mut serde_json::Value)) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in ["manifest.json", "model.trees"] {
            fs::copy(fixture_dir().join(file), dir.path().join(file)).unwrap();
        }
        let path = dir.path().join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        dir
    }

    fn refused(edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let dir = edited(edit);
        match validate_bundle(dir.path(), None) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("the edited bundle was accepted"),
        }
    }

    #[test]
    fn the_trainers_bundle_is_valid_and_reads_the_ppg_features() {
        let bundle = validate_bundle(&fixture_dir(), None).unwrap();
        assert_eq!(bundle.kind, ModelKind::PpgOnly);
        assert_eq!(
            bundle.manifest.input.features.len(),
            pinch_inference::ppg_onset::FEATURE_COUNT
        );
        assert_eq!(bundle.manifest.sources, [StreamSource::WatchPpg]);
        assert_eq!(bundle.manifest.input_contract().window_ms, WINDOW_MS);
        assert_eq!(bundle.manifest.threshold_config().cooldown_ms, 1500);
        assert_eq!(bundle.model_sha256.len(), 64);
    }

    /// The PPG + IMU fixture with its manifest changed by `edit`, validated.
    fn motion_edited(
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> Result<ValidatedBundle, BundleError> {
        let dir = tempfile::tempdir().unwrap();
        for entry in fs::read_dir(motion_fixture_dir()).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
        }
        let path = dir.path().join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        validate_bundle(dir.path(), None)
    }

    #[test]
    fn a_motion_model_reads_motion_on_the_grid_its_manifest_names() {
        use pinch_inference::imu_onset::MotionGrid;
        // The first motion models name no rate: they read the 50 Hz grid they were trained on.
        let first = validate_bundle(&motion_fixture_dir(), None).unwrap();
        assert_eq!(first.manifest.preprocessing.motion_hz, None);
        assert_eq!(
            first.manifest.preprocessing.motion_grid(),
            MotionGrid::HZ_50
        );
        let fast = motion_edited(|m| m["preprocessing"]["motionHz"] = 100.into()).unwrap();
        assert_eq!(
            fast.manifest.preprocessing.motion_grid(),
            MotionGrid::HZ_100
        );
        let odd = motion_edited(|m| m["preprocessing"]["motionHz"] = 75.into())
            .err()
            .unwrap()
            .to_string();
        assert!(odd.contains("50 or 100 Hz, not 75 Hz"), "{odd}");
        assert!(
            refused(|m| m["preprocessing"]["motionHz"] = 100.into())
                .contains("only a 'ppg_imu_onset' or 'ppg_imu_cnn_median' model reads its motion at a rate it names")
        );
    }

    #[test]
    fn a_v2_cnn_reads_its_motion_at_25_50_or_100_hz_and_must_say_which() {
        use pinch_inference::cnn_input::CnnGrid;
        let slow = validate_bundle(&cnn_v2_25hz_fixture_dir(), None).unwrap();
        assert_eq!(slow.manifest.preprocessing.cnn_grid(), CnnGrid::HZ_25);
        assert_eq!(slow.manifest.input.features.len(), 250);
        let copy = |edit: &dyn Fn(&mut serde_json::Value)| {
            let dir = tempfile::tempdir().unwrap();
            for entry in fs::read_dir(cnn_v2_25hz_fixture_dir()).unwrap() {
                let entry = entry.unwrap();
                fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
            }
            let path = dir.path().join("manifest.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            edit(&mut manifest);
            fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            validate_bundle(dir.path(), None)
                .err()
                .map(|e| e.to_string())
        };
        let odd = copy(&|m| m["preprocessing"]["motionHz"] = 75.into()).unwrap();
        assert!(odd.contains("25, 50 or 100 Hz, not 75 Hz"), "{odd}");
        // Its 250 inputs are not the 1000 a 100 Hz model reads.
        let fast = copy(&|m| m["preprocessing"]["motionHz"] = 100.into()).unwrap();
        assert!(fast.contains("must read the 1000 features"), "{fast}");
        let unsaid = copy(&|m| {
            m["preprocessing"]
                .as_object_mut()
                .unwrap()
                .remove("motionHz");
        })
        .unwrap();
        assert!(unsaid.contains("must say the rate"), "{unsaid}");
    }

    #[test]
    fn a_cnn_reads_the_inputs_of_the_grid_its_manifest_names() {
        use pinch_inference::cnn_input::CnnGrid;
        let fast = validate_bundle(&median_cnn_100hz_fixture_dir(), None).unwrap();
        assert_eq!(fast.manifest.preprocessing.cnn_grid(), CnnGrid::HZ_100);
        assert_eq!(fast.manifest.input.features.len(), 900);
        let first = validate_bundle(&median_cnn_fixture_dir(), None).unwrap();
        assert_eq!(first.manifest.preprocessing.cnn_grid(), CnnGrid::HZ_50);
        // A 50 Hz CNN cannot claim 100 Hz: its 450 inputs are not the 900 it would then read.
        let dir = tempfile::tempdir().unwrap();
        for entry in fs::read_dir(median_cnn_fixture_dir()).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), dir.path().join(entry.file_name())).unwrap();
        }
        let path = dir.path().join("manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["preprocessing"]["motionHz"] = 100.into();
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let refused = validate_bundle(dir.path(), None).err().unwrap().to_string();
        assert!(refused.contains("must read the 900 features"), "{refused}");
    }

    #[test]
    fn an_old_kind_of_model_is_refused_with_what_to_do() {
        let onnx = refused(|m| m["model"]["format"] = "onnx".into());
        assert!(onnx.contains("train a new one in Model Lab"), "{onnx}");
        assert!(
            refused(|m| m["preprocessing"] =
                serde_json::json!({"kind": "spike_extraction", "method": "first_derivative"}))
            .contains("not valid")
        );
        assert!(
            refused(|m| m["preprocessing"]["kind"] = "none".into())
                .contains("unsupported preprocessing")
        );
    }

    #[test]
    fn a_bundle_that_does_not_read_exactly_the_ppg_features_is_refused() {
        assert!(
            refused(|m| m["sources"] = serde_json::json!(["watchPpg", "watchAcceleration"]))
                .contains("must read [WatchPpg]")
        );
        // A PPG-only model's features under the PPG + IMU kind's name are not that model.
        assert!(
            refused(|m| m["preprocessing"]["kind"] = "ppg_imu_onset".into())
                .contains("must read [WatchPpg, WatchOrientation]")
        );
        assert!(
            refused(|m| {
                m["input"]["features"].as_array_mut().unwrap().swap(0, 1);
            })
            .contains("in this app's order")
        );
        assert!(refused(|m| m["window"]["durationMs"] = 500.into()).contains("5640 ms"));
        assert!(
            refused(|m| m["input"]["trainingRange"]["low"][0] = 1e30.into())
                .contains("training range")
        );
    }

    #[test]
    fn a_changed_model_file_or_an_unsafe_name_is_refused() {
        let dir = edited(|_| {});
        let path = dir.path().join("model.trees");
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            validate_bundle(dir.path(), None),
            Err(BundleError::HashMismatch { .. })
        ));
        assert!(
            refused(|m| m["model"]["file"] = "../model.trees".into()).contains("plain file name")
        );
    }

    #[test]
    fn the_label_must_be_the_one_expected() {
        let other = LabelId::new("fist").unwrap();
        assert!(matches!(
            validate_bundle(&fixture_dir(), Some(&other)),
            Err(BundleError::WrongLabel { .. })
        ));
    }
}
