//! The registry's side of training a model: what has to be decided and recorded before a trainer runs, and how a run
//! ends.
//!
//! Before training, [`begin_run`] fixes everything that must not change afterwards: which recordings train and which
//! evaluate (never the same one), what every label in the data means, the streams and window the model may use. It seals
//! that as a snapshot and records a started run, in one saved registry change. The trainer is then only told what to do.
//!
//! A run ends one of two ways. [`fail_run`] records why it did not produce a model. [`complete_run`] stages and validates
//! the bundle the trainer wrote and, in the same saved change, marks the run finished and records the model as a Draft
//! that came from that run. A model is never recorded without the run that made it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use model_lab_core::{
    ArtifactRef, DatasetSnapshot, ExampleRole, InputContract, LabelId, LabelMapping, LabelProject,
    ModelOrigin, Persist, ProjectId, QualityRules, RecordingId, RecordingRef, RegistryStore, RunId,
    RunOutcome, SnapshotDraft, SnapshotId, Split, Thresholds, TrainerBackend, TrainerConfig,
    TrainingRun,
};
use thiserror::Error;

use crate::import::{ImportError, ImportOutcome, StagedBundle, publish_staged_with};
use crate::inputs::ModelKind;

#[derive(Debug, Error)]
pub enum TrainingError {
    #[error(
        "to test a model fairly there must be at least two recordings with '{target}' and two with something else (a recording with both counts for each): one of each to train on and one of each to test on. Record more sessions"
    )]
    NotEnoughRecordings { target: LabelId },
    #[error("'{0}' is in the recordings but has no role (target, negative or excluded)")]
    UnmappedLabel(LabelId),
    #[error("the label to train, '{0}', must be marked as the target")]
    TargetNotPositive(LabelId),
    #[error("{0}")]
    Registry(String),
    #[error(transparent)]
    Import(#[from] ImportError),
    #[error(transparent)]
    Id(#[from] model_lab_core::IdError),
}

fn registry_error(error: impl std::fmt::Display) -> TrainingError {
    TrainingError::Registry(error.to_string())
}

/// One recording, as far as planning needs to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingInfo {
    pub id: RecordingId,
    /// SHA-256 of the recording's contents.
    pub sha256: String,
    /// Every label on its rows.
    pub labels: BTreeSet<LabelId>,
}

/// What every model this app trains now reads: the pulse sensor and motion, the PPG + IMU pinch-start features, a decision
/// every 40 ms (see [`ModelKind::PpgImu`]). The trainer's manifest must declare exactly this.
pub fn pinch_start_contract() -> InputContract {
    ModelKind::PpgImu.contract()
}

/// What the CNN pinch-start model reads: the last 11 s of the pulse sensor and motion, a decision every 40 ms (see
/// [`ModelKind::Cnn`]).
pub fn cnn_contract() -> InputContract {
    ModelKind::Cnn.contract()
}

/// What the CNN pinch-start model the trainer now makes reads: the same 11 s, on the 100 Hz grid (900 inputs; see
/// [`pinch_inference::cnn_input::CnnGrid::HZ_100`]).
pub fn cnn_contract_100() -> InputContract {
    ModelKind::CnnMedian.contract_at(Some(100))
}

/// What the v2 CNN pinch-start model reads: the same 11 s on the 100 Hz grid, with the accelerometer's jerk envelope as a
/// tenth channel (1,000 inputs; see [`ModelKind::CnnV2`]).
pub fn cnn_v2_contract() -> InputContract {
    cnn_v2_contract_at(100)
}

/// What a v2 CNN trained at `hz` (25, 50 or 100) reads: the same spans, 10 channels of that rate's ticks.
pub fn cnn_v2_contract_at(hz: u32) -> InputContract {
    ModelKind::CnnV2.contract_at(Some(hz))
}

/// What a v3 CNN reads (see [`ModelKind::CnnV3`]): 1.5 s at 100 Hz of 11 channels, scaled against itself.
pub fn cnn_v3_contract() -> InputContract {
    ModelKind::CnnV3.contract()
}

/// What the earlier PPG-only pinch-start model reads (see [`ModelKind::PpgOnly`]); its versions and runs are kept.
pub fn ppg_onset_contract() -> InputContract {
    ModelKind::PpgOnly.contract()
}

/// The fewest pulse samples a decision's 5.6 s may hold (about 18 per second; the watch sends 25).
pub const MIN_WINDOW_SAMPLES: u32 = 100;

/// Splits the recordings into those a model trains on and those that test it. Deterministic (the same recordings always
/// split the same way), about 30% held out, and never leaving either side without both the target and something else.
pub fn plan_split(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    target: &LabelId,
) -> Result<Split, TrainingError> {
    plan_split_among(recordings, mapping, std::slice::from_ref(target))
}

/// [`plan_split`] for a model of several gestures (`targets`): each side has the starts of every one of them, and
/// something that is none of them. The same recordings and `targets` always split the same way, whichever gesture's
/// mapping is given, as long as the mappings differ only in which of `targets` is the positive one.
pub fn plan_split_among(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    targets: &[LabelId],
) -> Result<Split, TrainingError> {
    // What each side must have: each target's starts, then something that is none of them.
    let kinds = targets.len() + 1;
    let covers = |r: &RecordingInfo, kind: usize| -> bool {
        match targets.get(kind) {
            Some(target) => r.labels.contains(target),
            None => r.labels.iter().any(|l| {
                mapping.entries.get(l) == Some(&ExampleRole::Negative) && !targets.contains(l)
            }),
        }
    };
    let not_enough = || TrainingError::NotEnoughRecordings {
        target: targets[0].clone(),
    };

    let mut order: Vec<&RecordingInfo> = recordings.iter().collect();
    order.sort_by_key(|r| model_lab_core::sha256_hex(r.id.as_str().as_bytes()));

    // Positions in `order` of the recordings held out for testing.
    let mut held: Vec<usize> = Vec::new();
    // Make sure testing sees each kind: the first of each (in the fixed order) that is not already covered.
    for kind in 0..kinds {
        if !held.iter().any(|&i| covers(order[i], kind))
            && let Some(position) =
                (0..order.len()).find(|i| covers(order[*i], kind) && !held.contains(i))
        {
            held.push(position);
        }
    }
    // Then fill up to about 30%, while what is left to train on still has every kind.
    let wanted = ((recordings.len() as f64) * 0.3).round() as usize;
    for candidate in 0..order.len() {
        if held.len() >= wanted {
            break;
        }
        if held.contains(&candidate) {
            continue;
        }
        let rest = || (0..order.len()).filter(|i| *i != candidate && !held.contains(i));
        if (0..kinds).all(|kind| rest().any(|i| covers(order[i], kind))) {
            held.push(candidate);
        }
    }

    let side = |held_out: bool| -> Vec<&RecordingInfo> {
        (0..order.len())
            .filter(|i| held.contains(i) == held_out)
            .map(|i| order[i])
            .collect()
    };
    let (evaluation, train) = (side(true), side(false));
    let every = |set: &[&RecordingInfo]| (0..kinds).all(|kind| set.iter().any(|r| covers(r, kind)));
    if !every(&evaluation) || !every(&train) {
        return Err(not_enough());
    }
    let ids = |set: Vec<&RecordingInfo>| set.into_iter().map(|r| r.id.clone()).collect();
    Ok(Split {
        train: ids(train),
        evaluation: ids(evaluation),
    })
}

/// Like [`plan_split`], but the recordings in `train_only` can only train, never test. The rest are split exactly as
/// they would be without them, so adding recordings to train on (to fine-tune a model on corrections) never changes which
/// recordings the model is tested on, and its score before and after stay comparable.
pub fn plan_split_keeping(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    target: &LabelId,
    train_only: &[RecordingId],
) -> Result<Split, TrainingError> {
    keeping_among(
        recordings,
        mapping,
        std::slice::from_ref(target),
        train_only,
    )
}

fn keeping_among(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    targets: &[LabelId],
    train_only: &[RecordingId],
) -> Result<Split, TrainingError> {
    if train_only.is_empty() {
        return plan_split_among(recordings, mapping, targets);
    }
    let base: Vec<RecordingInfo> = recordings
        .iter()
        .filter(|r| !train_only.contains(&r.id))
        .cloned()
        .collect();
    let mut split = plan_split_among(&base, mapping, targets)?;
    for recording in recordings {
        if train_only.contains(&recording.id) {
            split.train.push(recording.id.clone());
        }
    }
    Ok(split)
}

/// Like [`plan_split_keeping`], but each set in `sessions` (recordings that hold one session: they share watch samples,
/// as misses saved seconds apart do) stays on one side, so a model is never tested on samples it trained on. A set goes
/// into the split as one recording (its first member, with every member's labels) and comes out as all of them; a set
/// with a member that may only train, only trains. With no sets this is [`plan_split_keeping`] exactly.
pub fn plan_split_sessions(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    target: &LabelId,
    train_only: &[RecordingId],
    sessions: &[Vec<RecordingId>],
) -> Result<Split, TrainingError> {
    plan_split_sessions_among(
        recordings,
        mapping,
        std::slice::from_ref(target),
        train_only,
        sessions,
    )
}

/// [`plan_split_sessions`] for a model of several gestures (see [`plan_split_among`]).
pub fn plan_split_sessions_among(
    recordings: &[RecordingInfo],
    mapping: &LabelMapping,
    targets: &[LabelId],
    train_only: &[RecordingId],
    sessions: &[Vec<RecordingId>],
) -> Result<Split, TrainingError> {
    let sets: Vec<&Vec<RecordingId>> = sessions.iter().filter(|set| set.len() > 1).collect();
    if sets.is_empty() {
        return keeping_among(recordings, mapping, targets, train_only);
    }
    let set_of = |id: &RecordingId| sets.iter().position(|set| set.contains(id));
    let mut merged: Vec<RecordingInfo> = Vec::new();
    let mut merged_train_only: Vec<RecordingId> = Vec::new();
    for recording in recordings {
        match set_of(&recording.id) {
            None => {
                merged.push(recording.clone());
                if train_only.contains(&recording.id) {
                    merged_train_only.push(recording.id.clone());
                }
            }
            Some(index) => {
                let set = sets[index];
                if set[0] != recording.id && recordings.iter().any(|r| r.id == set[0]) {
                    continue;
                }
                let members: Vec<&RecordingInfo> =
                    recordings.iter().filter(|r| set.contains(&r.id)).collect();
                merged.push(RecordingInfo {
                    id: recording.id.clone(),
                    sha256: recording.sha256.clone(),
                    labels: members
                        .iter()
                        .flat_map(|r| r.labels.iter().cloned())
                        .collect(),
                });
                if members.iter().any(|r| train_only.contains(&r.id)) {
                    merged_train_only.push(recording.id.clone());
                }
            }
        }
    }
    let split = keeping_among(&merged, mapping, targets, &merged_train_only)?;
    let expand = |side: Vec<RecordingId>| -> Vec<RecordingId> {
        side.into_iter()
            .flat_map(|id| match set_of(&id) {
                Some(index) => recordings
                    .iter()
                    .filter(|r| sets[index].contains(&r.id))
                    .map(|r| r.id.clone())
                    .collect(),
                None => vec![id],
            })
            .collect()
    };
    Ok(Split {
        train: expand(split.train),
        evaluation: expand(split.evaluation),
    })
}

/// Everything about a training request that is decided up front.
#[derive(Debug, Clone)]
pub struct RunPlan {
    pub target: LabelId,
    pub mapping: LabelMapping,
    pub input: InputContract,
    pub quality: QualityRules,
    pub trainer: TrainerConfig,
    pub recordings: Vec<RecordingInfo>,
    /// Recordings that may train but never test (see [`plan_split_keeping`]); empty for an ordinary run.
    pub train_only: Vec<RecordingId>,
    /// Recordings that hold one session, set by set: each set stays on one side of the split (see
    /// [`plan_split_sessions`]). Empty when no two share samples.
    pub sessions: Vec<Vec<RecordingId>>,
    /// For one gesture's run of a multi-gesture model: every gesture of it, the target among them, in the same order for
    /// each of its runs, so they all split the same way ([`plan_split_among`]). Empty for a one-gesture model.
    pub split_among: Vec<LabelId>,
    /// Ends of the unique names for this run's records, e.g. a short random string.
    pub unique: String,
}

/// A run that has been recorded as started.
#[derive(Debug, Clone, PartialEq)]
pub struct BegunRun {
    pub run_id: RunId,
    pub snapshot_id: SnapshotId,
    pub project_id: ProjectId,
    pub split: Split,
}

/// Seals the plan as a snapshot and records the run as started, in one saved registry change. Refused, with nothing
/// recorded, if a label has no role, the data cannot be split fairly, or a recording is not what it was.
pub fn begin_run<P: Persist>(
    store: &mut RegistryStore<P>,
    plan: &RunPlan,
    known_labels: &BTreeSet<LabelId>,
    now: &str,
) -> Result<BegunRun, TrainingError> {
    if plan.mapping.entries.get(&plan.target) != Some(&ExampleRole::Positive) {
        return Err(TrainingError::TargetNotPositive(plan.target.clone()));
    }
    let labels_in_data: BTreeSet<LabelId> = plan
        .recordings
        .iter()
        .flat_map(|r| r.labels.iter().cloned())
        .collect();
    if let Some(missing) = labels_in_data
        .iter()
        .find(|l| !plan.mapping.entries.contains_key(*l))
    {
        return Err(TrainingError::UnmappedLabel(missing.clone()));
    }
    if !plan.split_among.is_empty() && !plan.split_among.contains(&plan.target) {
        return Err(TrainingError::TargetNotPositive(plan.target.clone()));
    }
    let split = plan_split_sessions_among(
        &plan.recordings,
        &plan.mapping,
        if plan.split_among.is_empty() {
            std::slice::from_ref(&plan.target)
        } else {
            &plan.split_among
        },
        &plan.train_only,
        &plan.sessions,
    )?;

    let run_id = RunId::new(format!("run-{}", plan.unique))?;
    let snapshot_id = SnapshotId::new(format!("snap-{}", plan.unique))?;
    let existing = store
        .registry()
        .projects
        .values()
        .find(|p| p.target == plan.target)
        .cloned();
    let project_id = match &existing {
        Some(project) => project.id.clone(),
        None => ProjectId::new(format!("p-{}", plan.target))?,
    };
    let sessions: Vec<RecordingId> = plan.recordings.iter().map(|r| r.id.clone()).collect();
    let store_view: BTreeMap<RecordingId, String> = plan
        .recordings
        .iter()
        .map(|r| (r.id.clone(), r.sha256.clone()))
        .collect();
    let draft = SnapshotDraft {
        id: snapshot_id.clone(),
        project_id: project_id.clone(),
        target: plan.target.clone(),
        mapping: plan.mapping.clone(),
        input: plan.input.clone(),
        quality: plan.quality,
        recordings: plan
            .recordings
            .iter()
            .map(|r| RecordingRef {
                id: r.id.clone(),
                sha256: r.sha256.clone(),
            })
            .collect(),
        split: split.clone(),
        created_at: now.to_string(),
    };

    store
        .mutate(|registry| {
            let project = LabelProject {
                id: project_id.clone(),
                name: existing
                    .as_ref()
                    .map_or_else(|| plan.target.to_string(), |p| p.name.clone()),
                target: plan.target.clone(),
                sessions: sessions.clone(),
                mapping: plan.mapping.clone(),
                input: plan.input.clone(),
                quality: plan.quality,
                trainer: plan.trainer.clone(),
                thresholds: existing
                    .as_ref()
                    .map_or_else(Thresholds::default, |p| p.thresholds),
                created_at: existing
                    .as_ref()
                    .map_or_else(|| now.to_string(), |p| p.created_at.clone()),
                updated_at: now.to_string(),
            };
            if existing.is_some() {
                registry.update_project(project)?;
            } else {
                registry.create_project(project)?;
            }
            let snapshot = DatasetSnapshot::seal(draft, known_labels, &store_view, &labels_in_data)
                .map_err(|e| model_lab_core::RegistryError::Corrupt(e.to_string()))?;
            registry.add_snapshot(snapshot)?;
            registry.queue_run(TrainingRun::queue(
                run_id.clone(),
                project_id.clone(),
                snapshot_id.clone(),
                plan.trainer.clone(),
                now,
            ))?;
            registry.start_run(&run_id, now)
        })
        .map_err(registry_error)?;
    Ok(BegunRun {
        run_id,
        snapshot_id,
        project_id,
        split,
    })
}

/// Records that the run did not produce a model, and why. The message is shown to the person who started it.
pub fn fail_run<P: Persist>(
    store: &mut RegistryStore<P>,
    run_id: &RunId,
    message: &str,
    now: &str,
) -> Result<(), TrainingError> {
    store
        .mutate(|registry| {
            registry.finish_run(
                run_id,
                RunOutcome::Failed,
                Some(message.to_string()),
                Vec::new(),
                now,
            )
        })
        .map_err(registry_error)
}

/// Records that the run trained and scored a model that is not worth keeping, so there is nothing to review or approve.
/// The run is finished (and immutable) with the reason and the evaluation it produced.
pub fn evaluation_only_run<P: Persist>(
    store: &mut RegistryStore<P>,
    run_id: &RunId,
    message: &str,
    artifacts: Vec<ArtifactRef>,
    now: &str,
) -> Result<(), TrainingError> {
    store
        .mutate(|registry| {
            registry.finish_run(
                run_id,
                RunOutcome::EvaluationOnly,
                Some(message.to_string()),
                artifacts,
                now,
            )
        })
        .map_err(registry_error)
}

/// Publishes the model a run produced as a Draft and marks the run finished, in one saved registry change. If the
/// bundle is refused or the registry cannot be saved, neither happens and the caller should [`fail_run`].
pub fn complete_run<P: Persist>(
    store: &mut RegistryStore<P>,
    staged: StagedBundle,
    model_lab_dir: &Path,
    run_id: &RunId,
    artifacts: Vec<ArtifactRef>,
    now: &str,
) -> Result<ImportOutcome, TrainingError> {
    let finished = run_id.clone();
    Ok(publish_staged_with(
        staged,
        model_lab_dir,
        store,
        now,
        ModelOrigin::Trained {
            run_id: run_id.clone(),
        },
        true,
        move |registry| {
            registry.finish_run(&finished, RunOutcome::Deployable, None, artifacts, now)
        },
    )?)
}

/// Publishes the model of a run that did not pass the checks for going live as a monitor-only Draft, and marks the run
/// finished as evaluation-only with the reason, in one saved registry change. The model can be approved and activated,
/// but it only ever runs in Monitor: it reports what it detects and nothing acts on it.
pub fn monitor_only_run<P: Persist>(
    store: &mut RegistryStore<P>,
    staged: StagedBundle,
    model_lab_dir: &Path,
    run_id: &RunId,
    message: &str,
    artifacts: Vec<ArtifactRef>,
    now: &str,
) -> Result<ImportOutcome, TrainingError> {
    let finished = run_id.clone();
    let message = message.to_string();
    Ok(publish_staged_with(
        staged,
        model_lab_dir,
        store,
        now,
        ModelOrigin::Trained {
            run_id: run_id.clone(),
        },
        false,
        move |registry| {
            registry.finish_run(
                &finished,
                RunOutcome::EvaluationOnly,
                Some(message),
                artifacts,
                now,
            )
        },
    )?)
}

/// The trainer backends this app offers, as the registry records them.
pub fn trainer_backend(name: &str) -> Option<TrainerBackend> {
    match name {
        "ppg-onset-trees" => Some(TrainerBackend::ScikitLearn),
        "ppg-imu-cnn" | "ppg-imu-cnn-v2" | "ppg-imu-cnn-v3" => Some(TrainerBackend::PyTorch),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use model_lab_core::{LifecycleState, Registry, StoreError};

    use super::*;
    use crate::bundle::tests::fixture_dir;
    use crate::import::stage_bundle;

    const NOW: &str = "2026-10-05T00:00:00Z";

    #[derive(Default)]
    struct Memory;
    impl Persist for Memory {
        fn save(&mut self, _: &Registry) -> Result<(), StoreError> {
            Ok(())
        }
    }

    fn label(id: &str) -> LabelId {
        LabelId::new(id).unwrap()
    }

    fn info(id: &str, labels: &[&str]) -> RecordingInfo {
        RecordingInfo {
            id: RecordingId::new(id).unwrap(),
            sha256: model_lab_core::sha256_hex(id.as_bytes()),
            labels: labels.iter().map(|l| label(l)).collect(),
        }
    }

    #[test]
    fn a_multi_gesture_split_tests_every_gesture_and_splits_alike_for_each() {
        // Recordings of pinch only, fist only, and idle only: a one-gesture split for pinch could train on every fist.
        let recordings: Vec<RecordingInfo> = (0..12)
            .map(|i| {
                info(
                    &format!("r{i}"),
                    &[["pinch", "idle"], ["fist", "idle"], ["idle", "idle"]][i % 3],
                )
            })
            .collect();
        let gestures = [label("pinch"), label("fist")];
        let as_positive = |positive: &str, other: &str| LabelMapping {
            entries: [
                (label(positive), ExampleRole::Positive),
                (label(other), ExampleRole::Negative),
                (label("idle"), ExampleRole::Negative),
            ]
            .into(),
        };
        let split = plan_split_sessions_among(
            &recordings,
            &as_positive("pinch", "fist"),
            &gestures,
            &[],
            &[],
        )
        .unwrap();
        let has = |side: &[RecordingId], l: &str| {
            side.iter().any(|id| {
                recordings
                    .iter()
                    .any(|r| &r.id == id && r.labels.contains(&label(l)))
            })
        };
        for l in ["pinch", "fist"] {
            assert!(has(&split.train, l) && has(&split.evaluation, l), "{l}");
        }
        assert_eq!(
            split,
            plan_split_sessions_among(
                &recordings,
                &as_positive("fist", "pinch"),
                &gestures,
                &[],
                &[]
            )
            .unwrap()
        );
        // With no fist to test on, it is refused rather than split unfairly.
        let one_fist: Vec<RecordingInfo> = recordings
            .iter()
            .filter(|r| !r.labels.contains(&label("fist")) || r.id.as_str() == "r1")
            .cloned()
            .collect();
        assert!(plan_split_among(&one_fist, &as_positive("pinch", "fist"), &gestures).is_err());
    }

    fn mapping() -> LabelMapping {
        LabelMapping {
            entries: [
                (label("pinch"), ExampleRole::Positive),
                (label("idle"), ExampleRole::Negative),
                (label("walking"), ExampleRole::Exclude),
            ]
            .into(),
        }
    }

    fn sessions() -> Vec<RecordingInfo> {
        vec![
            info("s1", &["pinch"]),
            info("s2", &["pinch"]),
            info("s3", &["pinch"]),
            info("i1", &["idle"]),
            info("i2", &["idle"]),
            info("i3", &["idle"]),
            info("w1", &["walking"]),
        ]
    }

    #[test]
    fn recordings_of_one_session_stay_on_one_side_of_the_split() {
        let mut recordings = sessions();
        recordings.push(info("s1b", &["pinch"]));
        recordings.push(info("s1c", &["idle"]));
        let id = |s: &str| RecordingId::new(s).unwrap();
        let set = vec![id("s1"), id("s1b"), id("s1c")];
        let split = plan_split_sessions(
            &recordings,
            &mapping(),
            &label("pinch"),
            &[],
            std::slice::from_ref(&set),
        )
        .unwrap();
        let held = set.iter().filter(|r| split.evaluation.contains(r)).count();
        assert!(held == 0 || held == set.len(), "{split:?}");
        assert_eq!(split.train.len() + split.evaluation.len(), recordings.len());
        // With no sets it splits exactly as before.
        assert_eq!(
            plan_split_sessions(&sessions(), &mapping(), &label("pinch"), &[], &[]).unwrap(),
            plan_split(&sessions(), &mapping(), &label("pinch")).unwrap()
        );
    }

    fn plan(recordings: Vec<RecordingInfo>) -> RunPlan {
        let input = ppg_onset_contract();
        RunPlan {
            target: label("pinch"),
            mapping: mapping(),
            input,
            quality: QualityRules::default(),
            trainer: TrainerConfig {
                backend: TrainerBackend::ScikitLearn,
                params: BTreeMap::new(),
            },
            recordings,
            train_only: Vec::new(),
            split_among: Vec::new(),
            sessions: Vec::new(),
            unique: "abc12345".into(),
        }
    }

    fn known() -> BTreeSet<LabelId> {
        ["pinch", "idle", "walking"]
            .iter()
            .map(|l| label(l))
            .collect()
    }

    fn store() -> RegistryStore<Memory> {
        RegistryStore::new(Registry::default(), Memory).unwrap()
    }

    #[test]
    fn the_split_never_shares_a_recording_and_leaves_both_kinds_on_both_sides() {
        let recordings = sessions();
        let split = plan_split(&recordings, &mapping(), &label("pinch")).unwrap();
        let set =
            |ids: &[RecordingId]| ids.iter().map(ToString::to_string).collect::<BTreeSet<_>>();
        let (train, eval) = (set(&split.train), set(&split.evaluation));
        assert!(train.is_disjoint(&eval));
        assert_eq!(train.len() + eval.len(), recordings.len());
        for side in [&train, &eval] {
            assert!(side.iter().any(|id| id.starts_with('s')), "{side:?}");
            assert!(side.iter().any(|id| id.starts_with('i')), "{side:?}");
        }
        // About 30% are held out, and the same recordings always split the same way.
        assert_eq!(eval.len(), 2);
        assert_eq!(
            split,
            plan_split(&recordings, &mapping(), &label("pinch")).unwrap()
        );
        // The order they are given in makes no difference.
        let mut reversed = recordings.clone();
        reversed.reverse();
        let again = plan_split(&reversed, &mapping(), &label("pinch")).unwrap();
        assert_eq!(set(&again.evaluation), eval);
    }

    #[test]
    fn a_timeline_recording_with_both_kinds_can_stand_for_each() {
        let recordings = vec![info("a", &["pinch", "idle"]), info("b", &["pinch", "idle"])];
        let split = plan_split(&recordings, &mapping(), &label("pinch")).unwrap();
        assert_eq!((split.train.len(), split.evaluation.len()), (1, 1));
    }

    #[test]
    fn it_refuses_when_there_is_nothing_to_test_on_or_learn_the_difference_from() {
        for recordings in [
            vec![info("s1", &["pinch"]), info("i1", &["idle"])],
            vec![
                info("s1", &["pinch"]),
                info("s2", &["pinch"]),
                info("i1", &["idle"]),
            ],
            vec![
                info("s1", &["pinch"]),
                info("s2", &["pinch"]),
                info("w1", &["walking"]),
            ],
            vec![info("i1", &["idle"]), info("i2", &["idle"])],
            vec![],
        ] {
            assert!(
                matches!(
                    plan_split(&recordings, &mapping(), &label("pinch")),
                    Err(TrainingError::NotEnoughRecordings { .. })
                ),
                "{recordings:?}"
            );
        }
    }

    #[test]
    fn beginning_a_run_seals_the_decisions_and_records_it_as_started() {
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        let registry = store.registry();
        let run = &registry.runs[&begun.run_id];
        assert_eq!(run.status, model_lab_core::RunStatus::Running);
        let snapshot = &registry.snapshots[&begun.snapshot_id];
        assert_eq!(snapshot.split, begun.split);
        assert_eq!(snapshot.mapping, mapping());
        assert_eq!(snapshot.recordings.len(), 7);
        assert_eq!(registry.projects[&begun.project_id].target, label("pinch"));
        assert!(registry.versions.is_empty());
    }

    #[test]
    fn a_refused_plan_records_nothing() {
        let mut store = store();
        let before = store.registry().clone();
        // A label with no role.
        let mut recordings = sessions();
        recordings.push(info("t1", &["typing"]));
        assert!(matches!(
            begin_run(&mut store, &plan(recordings), &known(), NOW),
            Err(TrainingError::UnmappedLabel(_))
        ));
        // Not enough recordings.
        assert!(
            begin_run(
                &mut store,
                &plan(vec![info("s1", &["pinch"])]),
                &known(),
                NOW
            )
            .is_err()
        );
        // A label that is not in the catalogue.
        let unknown: BTreeSet<LabelId> = [label("pinch"), label("idle")].into();
        assert!(begin_run(&mut store, &plan(sessions()), &unknown, NOW).is_err());
        // The target not marked as the target.
        let mut wrong = plan(sessions());
        wrong
            .mapping
            .entries
            .insert(label("pinch"), ExampleRole::Negative);
        assert!(matches!(
            begin_run(&mut store, &wrong, &known(), NOW),
            Err(TrainingError::TargetNotPositive(_))
        ));
        assert_eq!(*store.registry(), before);
    }

    #[test]
    fn a_label_that_already_has_a_project_keeps_it_and_its_name() {
        let mut store = store();
        let first = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        let mut second_plan = plan(sessions());
        second_plan.unique = "def67890".into();
        let second = begin_run(&mut store, &second_plan, &known(), NOW).unwrap();
        assert_eq!(first.project_id, second.project_id);
        assert_eq!(store.registry().projects.len(), 1);
        assert_eq!(store.registry().runs.len(), 2);
    }

    #[test]
    fn a_failed_run_is_recorded_with_its_reason() {
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        fail_run(&mut store, &begun.run_id, "Python is not installed", NOW).unwrap();
        let run = &store.registry().runs[&begun.run_id];
        assert_eq!(run.outcome, Some(RunOutcome::Failed));
        assert_eq!(run.failure.as_deref(), Some("Python is not installed"));
        // A finished run is immutable.
        assert!(fail_run(&mut store, &begun.run_id, "again", NOW).is_err());
    }

    fn trained_bundle() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let from = fixture_dir();
        for file in ["manifest.json", "model.trees"] {
            fs::copy(from.join(file), dir.path().join(file)).unwrap();
        }
        dir
    }

    #[test]
    fn a_completed_run_publishes_its_model_as_a_draft_that_came_from_that_run() {
        let lab = tempfile::tempdir().unwrap();
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        let bundle = trained_bundle();
        let staged = stage_bundle(bundle.path(), lab.path()).unwrap();
        let sha = staged.model_sha256.clone();
        let artifacts = vec![ArtifactRef {
            kind: "model".into(),
            path: "label-models/x/model.trees".into(),
            sha256: sha.clone(),
        }];
        let outcome = complete_run(
            &mut store,
            staged,
            lab.path(),
            &begun.run_id,
            artifacts,
            NOW,
        )
        .unwrap();
        let registry = store.registry();
        let version = &registry.versions[&outcome.version_id];
        assert_eq!(version.state, LifecycleState::Draft);
        assert_eq!(
            version.origin,
            ModelOrigin::Trained {
                run_id: begun.run_id.clone()
            }
        );
        assert_eq!(version.project_id, begun.project_id);
        assert!(!outcome.project_created);
        let run = &registry.runs[&begun.run_id];
        assert_eq!(run.outcome, Some(RunOutcome::Deployable));
        assert_eq!(run.artifacts[0].sha256, sha);
        assert!(registry.active_by_label.is_empty());
    }

    #[test]
    fn a_bundle_that_cannot_be_published_leaves_the_run_open_and_no_model() {
        let lab = tempfile::tempdir().unwrap();
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        let bundle = trained_bundle();
        let staged = stage_bundle(bundle.path(), lab.path()).unwrap();
        // A run that does not exist makes the combined change fail as a whole.
        let other = RunId::new("run-nope").unwrap();
        let result = complete_run(&mut store, staged, lab.path(), &other, Vec::new(), NOW);
        assert!(result.is_err());
        assert!(store.registry().versions.is_empty());
        assert_eq!(
            store.registry().runs[&begun.run_id].status,
            model_lab_core::RunStatus::Running
        );
        assert!(
            fs::read_dir(lab.path().join(crate::IMPORTED_MODELS_DIR))
                .map_or(true, |mut d| d.next().is_none())
        );
    }

    #[test]
    fn a_run_whose_model_was_not_worth_keeping_is_finished_without_a_model() {
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        evaluation_only_run(
            &mut store,
            &begun.run_id,
            "it memorised the training recordings",
            Vec::new(),
            NOW,
        )
        .unwrap();
        let run = &store.registry().runs[&begun.run_id];
        assert_eq!(run.outcome, Some(RunOutcome::EvaluationOnly));
        assert_eq!(
            run.failure.as_deref(),
            Some("it memorised the training recordings")
        );
        assert!(store.registry().versions.is_empty());
        assert!(evaluation_only_run(&mut store, &begun.run_id, "again", Vec::new(), NOW).is_err());
    }

    #[test]
    fn the_only_backend_is_the_pulse_model_and_its_contract_is_sound() {
        assert_eq!(
            trainer_backend("ppg-onset-trees"),
            Some(TrainerBackend::ScikitLearn)
        );
        assert_eq!(trainer_backend("logreg"), None);
        let contract = ppg_onset_contract();
        contract.validate().unwrap();
        let bundle = crate::bundle::validate_bundle(&fixture_dir(), None).unwrap();
        assert_eq!(
            bundle.manifest.input_contract(),
            contract,
            "the trainer declares exactly this"
        );
    }

    #[test]
    fn a_run_that_cannot_go_live_publishes_a_model_that_can_only_run_in_monitor() {
        let lab = tempfile::tempdir().unwrap();
        let mut store = store();
        let begun = begin_run(&mut store, &plan(sessions()), &known(), NOW).unwrap();
        let bundle = trained_bundle();
        let staged = stage_bundle(bundle.path(), lab.path()).unwrap();
        let outcome = monitor_only_run(
            &mut store,
            staged,
            lab.path(),
            &begun.run_id,
            "it fired too often",
            Vec::new(),
            NOW,
        )
        .unwrap();
        let registry = store.registry();
        let version = &registry.versions[&outcome.version_id];
        assert!(version.monitor_only && !version.deployable && version.runnable());
        let run = &registry.runs[&begun.run_id];
        assert_eq!(run.outcome, Some(RunOutcome::EvaluationOnly));
        assert_eq!(run.failure.as_deref(), Some("it fired too often"));
    }

    #[test]
    fn recordings_that_can_only_train_never_change_which_ones_test() {
        let base = sessions();
        let original = plan_split(&base, &mapping(), &label("pinch")).unwrap();
        let mut more = base.clone();
        more.push(info("extra1", &["pinch", "idle"]));
        more.push(info("extra2", &["pinch", "idle"]));
        let keep = [
            RecordingId::new("extra1").unwrap(),
            RecordingId::new("extra2").unwrap(),
        ];
        let split = plan_split_keeping(&more, &mapping(), &label("pinch"), &keep).unwrap();
        assert_eq!(split.evaluation, original.evaluation);
        assert_eq!(split.train.len(), original.train.len() + 2);
        assert!(
            keep.iter()
                .all(|id| split.train.contains(id) && !split.evaluation.contains(id))
        );
        assert_eq!(
            plan_split_keeping(&base, &mapping(), &label("pinch"), &[]).unwrap(),
            original
        );
    }
}
