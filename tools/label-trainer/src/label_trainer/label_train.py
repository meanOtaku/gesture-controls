"""Trains one label's pinch-start model from PPG and motion and writes a bundle the desktop can import.

The model (research: `docs/research/ppg-imu-fusion-and-triggers-2026-10.md`):

    PPG (green, red, IR) -> causal z-score against the previous 1, 2 and 4 s -> causal slope, curvature and jerk
    -> 1,701 window summaries (`ppg_onset.py`)
    + accelerometer and gyroscope -> 1,032 window summaries of the last 0.3-1.3 s (`imu_onset.py`)
    -> ExtraTrees (300 trees) -> a detection at the top of the score's climb (the peak trigger)

It learns from a positive 880 ms after each start of the gesture and, as negatives, other labels' starts, moments inside
holds, quiet time, and moments 0, 200 and 400 ms after each start (so it does not fire before the moment).

The cut-off is the one that, replayed over training recordings the model did not see, catches the most starts while firing
by mistake at most `FALSE_ACTIVATIONS_BUDGET_PER_HOUR` (per hour without the gesture), the same budget the release check holds
the held-out recordings to (`docs/research/gesture-detector-evaluation-metrics.md`). A spec whose sources are the pulse sensor alone trains the earlier
PPG-only model instead (its cut-off from Youden's J, the edge trigger), so its runs can be repeated.

It fires about 0.9 s after a gesture starts. The desktop owns the decisions that must be recorded and cannot change
afterwards, so this script does not make them: which recordings train and which evaluate (never the same one), and what
each label means (the target, negatives, or excluded). It receives them in a `spec.json`, trains, evaluates on the
held-out recordings, writes the model as `model.trees` (see `trees.py`), checks the file reproduces the trained model,
and writes:

    <out>/bundle/manifest.json   what the desktop's bundle validator reads
    <out>/bundle/model.trees
    <out>/evaluation.json        metrics on the held-out recordings: per decision, and as a detector over whole recordings
    <out>/result.json            the outcome: deployable, evaluationOnly or failed, and why

A model that is not good enough to go live (`verdict`) is still written, as evaluationOnly: the desktop can run it in
Monitor, where it only reports.

    uv run label-classifier-train --spec spec.json --out run-dir
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import warnings
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any

import numpy as np

from . import cnn_input, imu_onset, ppg_onset, steadiness, trees
from .csv_io import HAND_THEN_RECORDED, LABEL_COLUMNS, Recording, load_recording, repair_millisecond_ppg_timestamps, shift_labels
from .events import Policy, detect, summarise

# scikit-learn 1.9 warns once per parallel task while ExtraTrees trains and scores its trees on every core: harmless, and it
# buries the progress lines the desktop shows.
warnings.filterwarnings("ignore", message=r".*sklearn\.utils\.parallel\.delayed.* should be used with .*", category=UserWarning)

SPEC_VERSION = 1
BACKEND = "ppg-onset-trees"
# The CNN (`cnn.py`): the last second of motion and pulse into a small convolutional network. It needs PyTorch.
CNN_BACKEND = "ppg-imu-cnn"
# The v2 CNN (`cnn_v2.py`): one branch per sensor, the accelerometer's jerk envelope as a tenth channel, warping and
# noise-overlay augmentation, a peak gate, and a cut-off chosen on the no-gesture recordings
# (docs/research/artifacts/pinch-cnn-v2-2026-11). It needs PyTorch, and reads motion at 100 Hz unless the spec names
# 25 or 50 (`motionHz`, `cnn_input.V2_RATES`).
CNN_V2_BACKEND = "ppg-imu-cnn-v2"
# The v3 CNN (`cnn_v3.py`): many gestures in one network, from your recordings and other people's (often with no pulse).
CNN_V3_BACKEND = "ppg-imu-cnn-v3"
BACKENDS = (BACKEND, CNN_BACKEND, CNN_V2_BACKEND, CNN_V3_BACKEND)
CNN_PREPROCESSING = "ppg_imu_cnn_median"
CNN_V2_PREPROCESSING = "ppg_imu_cnn_v2"
CNN_V3_PREPROCESSING = "ppg_imu_cnn_v3"
# The v2 gate's level: this quantile of `cnn_input.spike` at the training recordings' pinch moments (those the CNN learns
# as starts), so that 90% of them pass. On the research test set it removed every everyday false activation and no pinch.
GATE_QUANTILE = 0.10
# The v2 cut-off candidates: its gated scores stay useful far below the first CNN's.
V2_THRESHOLD_CANDIDATES = (0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.85, 0.9, 0.95, 0.97, 0.98, 0.99, 0.995, 0.998, 0.999)
# Noise overlay (`overlay_copies`): each training recording with a start of the target gets this many copies whose raw
# accelerometer and gyroscope carry a random stretch of a training everyday-noise recording's motion (less its mean),
# scaled by a factor in OVERLAY_SCALE. So the model sees its pinches made with the arm moving.
OVERLAY_COPIES = 2
# A CNN's catches count from this long after a start (`Spec.match_window_ms`), not from 300 ms (200 ms before its
# 500 ms decision delay). On 2026-11-16, on the same 59 camera-timed pinch-outs, a v2 CNN fired with full confidence 150
# to 290 ms after 12 of them and the first CNN after 9: counted as missed, though the model had caught them.
CNN_MATCH_EARLIEST_MS = 100
OVERLAY_SCALE = (0.5, 1.0)
CNN_WINDOW_MS = 11_000
CNN_V3_WINDOW_MS = 1_500        # the v3 CNN's 1.5 s, scaled against itself
CNN_V3_MIN_SAMPLES = 1          # the pulse is optional to it, so one sample is enough (the runtime's `CNN_V3_MIN_SAMPLES`)
PPG_SOURCES = ("watchPpg",)
MOTION_SOURCES = ("watchPpg", "watchOrientation")
SOURCES = MOTION_SOURCES                # what a spec that names none trains
PREPROCESSING = {PPG_SOURCES: "ppg_multiscale_onset", MOTION_SOURCES: "ppg_imu_onset"}
# The trees: frozen in the research and not tuned here.
TREES = 300
MIN_SAMPLES_LEAF = 3
MAX_FEATURES = 0.7
# The exported file must reproduce the trained model this closely, or it is not shipped (its leaves are single precision).
PARITY_TOLERANCE = 1e-6
MIN_POSITIVE_TRAIN = 10
MIN_PER_CLASS_EVAL = 3
ACTIVATION = 0.5
MAX_THRESHOLD_FOLDS = 5
MAX_LABEL_OFFSET_MS = 1500
# The runtime's release threshold sits this far under the activation threshold, and after a detection ends the next one
# waits this long (the research's refractory time).
RELEASE_GAP = 0.15
MIN_RELEASE = 0.05
COOLDOWN_MS = ppg_onset.COOLDOWN_MS
# What the runtime keeps of the pulse stream for a decision, and how often it decides.
WINDOW_MS = ppg_onset.GRID_TICKS * ppg_onset.TICK_NS // 1_000_000
STRIDE_MS = ppg_onset.TICK_NS // 1_000_000
MIN_WINDOW_SAMPLES = 100
# How often a model may fire with no gesture under way, per hour of such time. One budget, used twice: the PPG + IMU model's
# cut-off is the one that catches the most starts within it, replayed over training recordings each scored by a model that
# did not see it; and a model whose held-out replay exceeds it cannot go live (`verdict`).
FALSE_ACTIVATIONS_BUDGET_PER_HOUR = 5.0
# Results are judged on the camera-timed recordings when there are at least this many gestures in them (and enough time
# without one); estimated timings put gestures where they were not, which reads as misses and false activations.
MIN_COHORT_GESTURES = 20
# "noGesture": a recording of everyday activity with no gesture in it (the Recorder's Everyday noise session). It has no
# gesture timing to doubt, so it is judged with the camera-timed recordings, and is where false activations matter most.
LABEL_TIMINGS = ("camera", "estimated", "noGesture")
TRUSTED_TIMINGS = ("camera", "noGesture")
# A recording with no start of the target (everyday noise) gives the trees this many decisions a minute of it, spread
# evenly, instead of PER_KIND: it is only there to show what is not the gesture.
NOISE_PER_MINUTE = 30
THRESHOLD_CANDIDATES = tuple(round(t, 2) for t in np.arange(0.30, 0.951, 0.05))
# The CNN's scores crowd towards 1 (its sigmoid saturates), so its cut-off may also be one of these.
CNN_THRESHOLD_CANDIDATES = THRESHOLD_CANDIDATES + (0.96, 0.97, 0.98, 0.99)


class TrainingRefused(Exception):
    """Training cannot go ahead, for a reason a person can act on."""


# A training plan's limits, and how much of the earlier stages a rehearsing stage mixes back in.
MAX_STAGES = 8
MAX_STAGE_EPOCHS = 50
REHEARSAL_NEGATIVE_SHARE = 0.5     # of the earlier stages' other moments; their starts are always all rehearsed
MINED_GROUP = "__mined__"          # the group of the false activations `reinforce` adds, which train in the last stage


@dataclass(frozen=True)
class TrainingStage:
    """One step of a training plan: the CNN trains on these recordings (and, rehearsing, on part of the earlier stages'),
    for `epochs` passes, starting from where the stage before left it."""
    name: str
    recordings: tuple[str, ...]
    rehearse: bool = True
    epochs: int | None = None


@dataclass(frozen=True)
class StartFrom:
    """A trained v2 CNN to continue training from: its model file, the name it goes by, and how it runs (its cut-off and
    gate), so it can be replayed on the same held-out recordings as the new one."""
    model: Path
    name: str
    threshold: float
    gate_min_jerk: float | None = None

    def model_bytes(self) -> bytes:
        return self.model.read_bytes()


@dataclass(frozen=True)
class Spec:
    target: str
    negatives: list[str]
    excludes: list[str]
    recordings: dict[str, Path]
    train: list[str]
    evaluation: list[str]
    research: bool
    seed: int
    label_offset_ms: int = 0
    sources: tuple[str, ...] = SOURCES
    # Keep only the decisions the live runtime's steadiness gate would let start (`steadiness`), in training, testing and
    # the replay. Off in a spec that does not say; the desktop asks for it.
    steady_starts: bool = False
    backend: str = BACKEND
    # How each recording's labels were timed: "camera", "estimated" (from motion) or "noGesture" (no gesture to time); a
    # recording not named is unknown.
    label_timing: dict[str, str] = field(default_factory=dict)
    # Train again with the moments the model fired by mistake on its own training recordings (`reinforce`).
    hard_negatives: bool = False
    # A training plan: the CNN trains through these in order (`fit`). Empty trains on everything at once.
    stages: tuple[TrainingStage, ...] = ()
    # Recordings that hold one session (they share watch samples, as misses saved seconds apart do): each recording's
    # session, named by its first recording. A session stays on one side of every split, the desktop's and the folds here.
    sessions: dict[str, str] = field(default_factory=dict)
    # For a recording of a session whose start is also in an earlier one: the watch time (ns) up to which that earlier one
    # has its moments. Its decisions start after it, so no moment counts twice; its earlier samples are still history.
    decide_from_ns: dict[str, int] = field(default_factory=dict)
    # The rate of the grid a motion model reads (`imu_onset.GRIDS` for the trees, `cnn_input.GRIDS` for the CNN); the bundle
    # says it, so the runtime reads the same. 100 unless the spec asks for 50 (to train again as the first models were).
    motion_hz: int = imu_onset.MOTION_HZ
    # The v2 CNN's gate level (m/s^3, `cnn_input.spike`), set by `run` from the training recordings; None: no gate.
    gate_min_jerk: float | None = None
    # The v2 CNN only: train on from this model instead of from scratch (`cnn_v2.fit(start=...)`).
    start_from: StartFrom | None = None
    # The v2 CNN only: the gestures one network learns together (`multi_gesture.run_multi`), `target` the first of them.
    # Empty: one gesture, `target`.
    classes: tuple[str, ...] = ()
    # The label columns each recording trains from, in order (the desktop's `group_settings`, by the recording's group).
    # A recording not named trains from its hand label, then its recorded one, as every spec did before.
    label_columns: dict[str, tuple[str, ...]] = field(default_factory=dict)
    # The v3 CNN only: labels that train as another gesture's output, by that gesture (`snap_fingers: (ow_snap,)`). They are
    # renamed to it when the recordings are read (`load_spec_recordings`).
    merge: dict[str, tuple[str, ...]] = field(default_factory=dict)

    @property
    def match_window_ms(self) -> tuple[int, int]:
        """How long after a start a detection may come and still catch it: `ppg_onset.match_window_ms` for the model's
        decision delay, but from CNN_MATCH_EARLIEST_MS for a CNN, which often fires as the gesture's motion starts, before
        a window built around its decision delay opens."""
        earliest, latest = ppg_onset.match_window_ms(self.decision_delay_ms)
        return (CNN_MATCH_EARLIEST_MS, latest) if self.cnn else (earliest, latest)

    @property
    def gestures(self) -> tuple[str, ...]:
        """Every gesture the model learns: `classes`, or the target alone."""
        return self.classes or (self.target,)

    def session_of(self, rid: str) -> str:
        """The session a recording belongs to: its own id unless it shares one with others."""
        return self.sessions.get(rid, rid)

    def decided(self, rid: str, times: np.ndarray) -> np.ndarray:
        """Which of `times` are this recording's own to decide (all of them, unless an earlier recording of its session has them)."""
        start = self.decide_from_ns.get(rid)
        return np.ones(len(times), dtype=bool) if start is None else np.asarray(times) > start

    @property
    def cnn(self) -> bool:
        """Whether this is a CNN (the first or v2) rather than the trees."""
        return self.backend in (CNN_BACKEND, CNN_V2_BACKEND, CNN_V3_BACKEND)

    @property
    def cnn_v2(self) -> bool:
        """Whether this is the v2 CNN."""
        return self.backend == CNN_V2_BACKEND

    @property
    def cnn_v3(self) -> bool:
        """Whether this is the v3 CNN."""
        return self.backend == CNN_V3_BACKEND

    @property
    def motion(self) -> bool:
        """Whether the model reads motion as well as the pulse."""
        return self.sources == MOTION_SOURCES

    @property
    def decision_delay_ms(self) -> int:
        """How long after a gesture starts the model decides it has."""
        from . import cnn

        return cnn.DECISION_DELAY_MS if self.cnn else ppg_onset.ONSET_DELAY_MS

    @property
    def feature_names(self) -> tuple[str, ...]:
        if self.cnn_v3:
            return cnn_input.v3_feature_names()
        if self.cnn:
            return cnn_input.feature_names(self.motion_hz, envelope=self.cnn_v2)
        return ppg_onset.FEATURE_NAMES + imu_onset.FEATURE_NAMES if self.motion else ppg_onset.FEATURE_NAMES

    @property
    def trigger(self) -> str:
        return "peak" if self.motion else "edge"


def parse_spec(raw: dict[str, Any]) -> Spec:
    if raw.get("version") != SPEC_VERSION:
        raise TrainingRefused(f"unsupported spec version {raw.get('version')!r}; expected {SPEC_VERSION}")
    backend = raw.get("backend", BACKEND)
    if backend not in BACKENDS:
        raise TrainingRefused(f"unknown backend {backend!r}; this trainer makes {' or '.join(repr(b) for b in BACKENDS)}")
    sources = tuple(raw.get("sources", SOURCES))
    if sources not in PREPROCESSING:
        raise TrainingRefused(f"the model reads the pulse sensor and motion {list(MOTION_SOURCES)}, or the pulse sensor alone {list(PPG_SOURCES)}, not {list(sources)}")
    if backend in (CNN_BACKEND, CNN_V2_BACKEND, CNN_V3_BACKEND) and sources != MOTION_SOURCES:
        raise TrainingRefused(f"the CNN reads the pulse sensor and motion {list(MOTION_SOURCES)}, not {list(sources)}")
    recordings = {rid: Path(path) for rid, path in raw.get("recordings", {}).items()}
    train, evaluation = list(raw.get("train", [])), list(raw.get("evaluation", []))
    if set(train) & set(evaluation):
        raise TrainingRefused("a recording is in both the training and the evaluation set")
    if set(train) | set(evaluation) != set(recordings):
        raise TrainingRefused("every recording must be in exactly one of the training and evaluation sets")
    label_offset_ms = raw.get("labelOffsetMs", 0) or 0
    if isinstance(label_offset_ms, bool) or not isinstance(label_offset_ms, int) or abs(label_offset_ms) > MAX_LABEL_OFFSET_MS:
        raise TrainingRefused(f"the label offset must be a whole number of milliseconds from -{MAX_LABEL_OFFSET_MS} to {MAX_LABEL_OFFSET_MS}, got {label_offset_ms!r}")
    target = raw.get("target")
    if not target:
        raise TrainingRefused("the spec has no target label")
    steady_starts = raw.get("steadyStarts", False)
    if not isinstance(steady_starts, bool):
        raise TrainingRefused(f"steadyStarts must be true or false, got {steady_starts!r}")
    label_timing = raw.get("labelTiming", {}) or {}
    if not isinstance(label_timing, dict) or any(rid not in recordings or t not in LABEL_TIMINGS for rid, t in label_timing.items()):
        raise TrainingRefused(f"labelTiming must give recordings of the spec one of {list(LABEL_TIMINGS)}")
    hard_negatives = raw.get("hardNegatives", False)
    if not isinstance(hard_negatives, bool):
        raise TrainingRefused(f"hardNegatives must be true or false, got {hard_negatives!r}")
    stages = parse_stages(raw.get("stages") or [], backend, train)
    sessions = raw.get("sessions", {}) or {}
    if not isinstance(sessions, dict) or any(rid not in recordings or session not in recordings for rid, session in sessions.items()):
        raise TrainingRefused("sessions must name recordings of the spec")
    for session in set(sessions.values()):
        members = [rid for rid, s in sessions.items() if s == session]
        if len({rid in train for rid in members}) > 1:
            raise TrainingRefused(f"the recordings of one session ({', '.join(sorted(members))}) are split between training and evaluation")
    motion_hz = raw.get("motionHz", imu_onset.MOTION_HZ)
    rates = (cnn_input.V2_RATES if backend == CNN_V2_BACKEND else (cnn_input.V3_HZ,) if backend == CNN_V3_BACKEND
             else tuple(sorted(imu_onset.GRIDS)))
    if isinstance(motion_hz, bool) or motion_hz not in rates:
        raise TrainingRefused(f"motionHz must be one of {list(rates)} for this model, got {motion_hz!r}")
    decide_from_ns = raw.get("decideFromNs", {}) or {}
    if not isinstance(decide_from_ns, dict) or any(rid not in recordings or isinstance(t, bool) or not isinstance(t, int) for rid, t in decide_from_ns.items()):
        raise TrainingRefused("decideFromNs must give recordings of the spec a whole number of nanoseconds")
    label_columns = raw.get("labelColumns", {}) or {}
    if not isinstance(label_columns, dict) or any(
            rid not in recordings or not isinstance(cols, list) or not cols or len(set(cols)) != len(cols)
            or any(c not in LABEL_COLUMNS for c in cols) for rid, cols in label_columns.items()):
        raise TrainingRefused(f"labelColumns must give recordings of the spec one or more of {list(LABEL_COLUMNS)}, each once")
    start_from = parse_start_from(raw.get("startFrom"), backend, stages)
    classes = parse_gestures(raw.get("gestures"), backend, target, start_from, stages)
    merge = parse_merge(raw.get("merge"), backend, classes)
    return Spec(
        classes=classes,
        start_from=start_from,
        target=target,
        negatives=list(raw.get("negatives", [])),
        excludes=list(raw.get("excludes", [])),
        recordings=recordings,
        train=train,
        evaluation=evaluation,
        research=bool(raw.get("research", False)),
        seed=int(raw.get("seed", 17)),
        label_offset_ms=int(label_offset_ms),
        sources=sources,
        steady_starts=steady_starts,
        backend=backend,
        label_timing=dict(label_timing),
        hard_negatives=hard_negatives,
        stages=stages,
        sessions={str(rid): str(session) for rid, session in sessions.items()},
        decide_from_ns={str(rid): int(t) for rid, t in decide_from_ns.items()},
        motion_hz=int(motion_hz),
        label_columns={str(rid): tuple(cols) for rid, cols in label_columns.items()},
        merge=merge,
    )


MAX_GESTURES = 6


def parse_gestures(raw: Any, backend: str, target: str, start_from: StartFrom | None,
                   stages: tuple[TrainingStage, ...]) -> tuple[str, ...]:
    """A spec's gestures for one multi-gesture network, checked: the v2 CNN only, 2 to MAX_GESTURES different labels with
    the target first, trained from scratch at once."""
    if raw is None:
        if backend == CNN_V3_BACKEND:
            raise TrainingRefused("the v3 CNN is told which gestures it learns")
        return ()
    if backend not in (CNN_V2_BACKEND, CNN_V3_BACKEND):
        raise TrainingRefused("only the v2 and v3 CNNs can learn several gestures in one model")
    if not isinstance(raw, list) or not all(isinstance(g, str) and g for g in raw) or len(set(raw)) != len(raw):
        raise TrainingRefused("gestures must be different label names")
    from . import cnn_v3

    lowest, most = (1, cnn_v3.MAX_GESTURES) if backend == CNN_V3_BACKEND else (2, MAX_GESTURES)
    if not lowest <= len(raw) <= most:
        raise TrainingRefused(f"this model learns {lowest} to {most} gestures, not {len(raw)}")
    if raw[0] != target:
        raise TrainingRefused("the first gesture must be the target")
    if start_from is not None or stages:
        raise TrainingRefused("a multi-gesture model trains from scratch, on everything at once")
    return tuple(raw)


def parse_merge(raw: Any, backend: str, classes: tuple[str, ...]) -> dict[str, tuple[str, ...]]:
    """A spec's merged labels, checked: the v3 CNN only, each by one of its gestures, none a gesture itself or merged twice."""
    if not raw:
        return {}
    if backend != CNN_V3_BACKEND:
        raise TrainingRefused("only the v3 CNN merges labels into one gesture")
    if not isinstance(raw, dict) or not all(isinstance(v, list) and v and all(isinstance(l, str) and l for l in v) for v in raw.values()):
        raise TrainingRefused("merge gives each gesture a list of labels that train as it")
    merged = [label for labels in raw.values() for label in labels]
    if any(g not in classes for g in raw) or any(l in classes for l in merged) or len(set(merged)) != len(merged):
        raise TrainingRefused("merge must name the model's gestures, each with labels that are not gestures of it and are merged once")
    return {g: tuple(labels) for g, labels in raw.items()}


def parse_start_from(raw: Any, backend: str, stages: tuple[TrainingStage, ...]) -> StartFrom | None:
    """A spec's model to continue from, checked: the v2 CNN only, not with a training plan, and its file there."""
    if raw is None:
        return None
    if backend != CNN_V2_BACKEND:
        raise TrainingRefused("only the v2 CNN can continue from a trained model")
    if stages:
        raise TrainingRefused("a model continued from another trains on everything at once, not in stages")
    if not isinstance(raw, dict) or not isinstance(raw.get("model"), str):
        raise TrainingRefused("startFrom must give the model file to start from")
    model = Path(raw["model"])
    if not model.is_file():
        raise TrainingRefused(f"the model to start from is not there: {model}")
    threshold = raw.get("threshold")
    if isinstance(threshold, bool) or not isinstance(threshold, (int, float)) or not 0 < threshold < 1:
        raise TrainingRefused(f"startFrom's threshold must be between 0 and 1, got {threshold!r}")
    gate = raw.get("gateMinJerk")
    if gate is not None and (isinstance(gate, bool) or not isinstance(gate, (int, float)) or gate < 0):
        raise TrainingRefused(f"startFrom's gateMinJerk must be a positive number, got {gate!r}")
    return StartFrom(model, str(raw.get("name") or model.parent.name), float(threshold), None if gate is None else float(gate))


def parse_stages(raw: list[Any], backend: str, train: list[str]) -> tuple[TrainingStage, ...]:
    """A spec's training plan, checked: only the CNN trains in stages, every stage names training recordings only, and
    every training recording is in a stage (the held-out ones never are)."""
    if not raw:
        return ()
    if backend != CNN_BACKEND:
        raise TrainingRefused("only the CNN can train in stages; the trees learn from everything at once")
    if not isinstance(raw, list) or len(raw) > MAX_STAGES:
        raise TrainingRefused(f"a training plan has 1 to {MAX_STAGES} stages")
    stages, staged = [], set()
    for number, item in enumerate(raw, 1):
        if not isinstance(item, dict):
            raise TrainingRefused(f"stage {number} is not a stage")
        name = str(item.get("name") or f"Stage {number}")
        recordings = item.get("recordings")
        if not isinstance(recordings, list) or not recordings or not all(isinstance(r, str) for r in recordings):
            raise TrainingRefused(f"stage {number} ({name}) names no recordings")
        outside = [r for r in recordings if r not in train]
        if outside:
            raise TrainingRefused(f"stage {number} ({name}) names recordings that are not training recordings: {', '.join(outside)}")
        epochs = item.get("epochs")
        if epochs is not None and (isinstance(epochs, bool) or not isinstance(epochs, int) or not 1 <= epochs <= MAX_STAGE_EPOCHS):
            raise TrainingRefused(f"stage {number} ({name}) must train for 1 to {MAX_STAGE_EPOCHS} passes, got {epochs!r}")
        rehearse = item.get("rehearse", True)
        if not isinstance(rehearse, bool):
            raise TrainingRefused(f"stage {number} ({name}): rehearse must be true or false")
        stages.append(TrainingStage(name, tuple(dict.fromkeys(recordings)), rehearse, epochs))
        staged.update(recordings)
    missing = [r for r in train if r not in staged]
    if missing:
        raise TrainingRefused(f"every training recording must be in a stage; not in any: {', '.join(missing)}")
    return tuple(stages)


def load_spec_recordings(spec: Spec) -> dict[str, Recording]:
    """Every recording the spec names, as training reads it: repaired if needed, labels moved by the chosen offset."""
    renamed = {label: gesture for gesture, labels in spec.merge.items() for label in labels}

    def merged(recording: Recording) -> Recording:
        if not renamed:
            return recording
        labels = np.array([renamed.get(label, label) for label in recording.raw_labels.tolist()], dtype=object)
        return replace(recording, raw_labels=labels)

    return {
        rid: merged(replace(shift_labels(repair_millisecond_ppg_timestamps(
            load_recording(path, spec.label_columns.get(rid, HAND_THEN_RECORDED))), spec.label_offset_ms), session_id=rid))
        for rid, path in spec.recordings.items()
    }


def compact(spec: Spec, x: np.ndarray) -> np.ndarray:
    """Examples as they are kept: single precision for the v3 CNN (as the network reads them, so nothing is lost), as they
    are for the others."""
    return x.astype(np.float32) if spec.cnn_v3 else x


def _task(name: str | None) -> None:
    """Names what the CNN trains next in its progress lines (`cnn.task`)."""
    from . import cnn

    cnn.task(name)


def decision_times(spec: Spec, recording: Recording) -> np.ndarray:
    """Where the model decides in a recording: at each pulse sample, as live; for the v3 CNN, a recording with no pulse
    on a 25 Hz grid of its motion (`cnn_input.v3_decisions`)."""
    ts, _ = pulse_of(recording)
    if spec.cnn_v3:
        return cnn_input.v3_decisions(ts, motion_of(recording)[0])
    return ts


def pulse_of(recording: Recording) -> tuple[np.ndarray, np.ndarray]:
    """The recording's real PPG samples: their timestamps and (green, red, IR)."""
    rows = recording.ppg_observed if recording.ppg_observed is not None else np.ones(len(recording.timestamps_ns), dtype=bool)
    values = np.stack([recording.channels[c][rows] for c in ("ppg_green", "ppg_red", "ppg_ir")], axis=1)
    return recording.timestamps_ns[rows].astype(np.int64), values


def motion_of(recording: Recording) -> tuple[np.ndarray, np.ndarray]:
    """The recording's real motion samples: their timestamps and (accelerometer x/y/z, gyroscope x/y/z). A motion row is one
    with the watch's orientation; in a recording with none at all (another dataset's, such as OpenWatch), every row that
    is not a pulse sample."""
    rows = recording.orient_observed if recording.orient_observed is not None else np.ones(len(recording.timestamps_ns), dtype=bool)
    if not rows.any() and recording.ppg_observed is not None:
        rows = ~recording.ppg_observed
    values = np.stack([recording.channels[c][rows] for c in imu_onset.AXES], axis=1)
    return recording.timestamps_ns[rows].astype(np.int64), values


def still_mask(recording: Recording, decisions_ns: np.ndarray, delay_ms: int = ppg_onset.ONSET_DELAY_MS) -> np.ndarray:
    """Whether the hand was still before each decision's gesture, as the runtime's gate judges it (`steadiness`), for a
    model that decides `delay_ms` after a gesture starts."""
    rows = recording.orient_observed if recording.orient_observed is not None else np.ones(len(recording.timestamps_ns), dtype=bool)
    channel = lambda name: recording.channels[name][rows]  # noqa: E731
    return steadiness.still_before(
        recording.timestamps_ns[rows].astype(np.int64),
        np.stack([channel(c) for c in imu_onset.AXES[:3]], axis=1),
        np.stack([channel(c) for c in imu_onset.AXES[3:]], axis=1),
        np.stack([channel(c) for c in ("quat_w", "quat_x", "quat_y", "quat_z")], axis=1),
        np.asarray(decisions_ns, dtype=np.int64),
        delay_ms * 1_000_000,
    )


def inputs(spec: Spec, recording: Recording, decisions_ns: np.ndarray) -> np.ndarray:
    """The model's inputs at each decision: the PPG features, then (for a motion model) the motion features; a row of NaN
    where either has none. The CNN's inputs (`cnn_input`) instead."""
    ts, values = pulse_of(recording)
    if spec.cnn_v3:
        motion_ts, axes = motion_of(recording)
        return cnn_input.inputs_v3(motion_ts, axes, ts, values, decisions_ns)
    if spec.cnn:
        motion_ts, axes = motion_of(recording)
        return cnn_input.inputs(motion_ts, axes, ts, values, decisions_ns, hz=spec.motion_hz, envelope=spec.cnn_v2)
    x = ppg_onset.features(ts, values, decisions_ns)
    if not spec.motion:
        return x
    motion_ts, axes = motion_of(recording)
    return np.concatenate([x, imu_onset.features(motion_ts, axes, decisions_ns, hz=spec.motion_hz)], axis=1)


def check_labels(spec: Spec, recordings: dict[str, Recording]) -> None:
    present = {label for recording in recordings.values() for label in recording.raw_labels.tolist() if label}
    known = {*spec.gestures, *spec.negatives, *spec.excludes}
    unmapped = sorted(present - known)
    if unmapped:
        raise TrainingRefused(
            "the following label(s) in the recordings have no training role (target, negative or excluded): "
            f"{', '.join(unmapped)}. Assign a role for each before training; a label is never silently treated as negative."
        )


@dataclass
class Examples:
    x: np.ndarray
    y: np.ndarray
    groups: np.ndarray
    kinds: list[str]
    decisions: np.ndarray


class ExampleRows:
    """Examples gathered recording by recording, then made into `Examples` (`finish`). In memory; or, with `path`, each
    recording's inputs appended to that file in single precision as they are made, so only one recording's are in memory
    at a time, and `finish` gives them as a read-only memory map of the file: the v3 CNN's examples, from many recordings
    and copies of them, are larger than a 16 GB Mac's memory. Training reads only the rows it uses (`cnn_v3.fit`)."""

    def __init__(self, width: int, path: Path | None = None, start: Examples | None = None):
        self.width, self.path = width, path
        self.xs: list[np.ndarray] = [] if start is None else [start.x]
        self.ys = [] if start is None else [start.y]
        self.groups: list[np.ndarray] = [] if start is None else [np.asarray(start.groups)]
        self.kinds: list[str] = [] if start is None else list(start.kinds)
        self.decisions = [] if start is None else [start.decisions]
        self.rows = 0
        self.file = None
        if path is not None:
            path.parent.mkdir(parents=True, exist_ok=True)
            self.file = open(path, "wb")

    def add(self, rid: str, x: np.ndarray, y: np.ndarray, kinds: list[str], decisions: np.ndarray) -> None:
        if self.file is not None:
            self.file.write(np.ascontiguousarray(x, dtype=np.float32).tobytes())
        else:
            self.xs.append(x)
        self.rows += len(y)
        self.ys.append(y); self.groups.append(np.array([rid] * len(y))); self.kinds += kinds; self.decisions.append(decisions)

    def _rest(self) -> tuple[np.ndarray, np.ndarray, list[str], np.ndarray]:
        y = np.concatenate(self.ys) if self.ys else np.zeros(0, dtype=np.int64)
        groups = np.concatenate(self.groups) if self.groups else np.zeros(0, dtype=object)
        decisions = np.concatenate(self.decisions) if self.decisions else np.zeros(0, dtype=np.int64)
        return y, groups, list(self.kinds), decisions

    def labels(self) -> Examples:
        """What is gathered so far, without its inputs (for the checks that read only the labels)."""
        y, groups, kinds, decisions = self._rest()
        return Examples(np.zeros((len(y), 0), dtype=np.float32), y, groups, kinds, decisions)

    def finish(self) -> Examples:
        y, groups, kinds, decisions = self._rest()
        if self.file is not None:
            self.file.close()
            self.file = None
            x = (np.memmap(self.path, dtype=np.float32, mode="r", shape=(len(y), self.width)) if len(y)
                 else np.zeros((0, self.width), dtype=np.float32))
        else:
            x = np.concatenate(self.xs) if self.xs else np.zeros((0, self.width))
        return Examples(x, y, groups, kinds, decisions)


def cnn_examples(spec: Spec, recording: Recording) -> tuple[np.ndarray, np.ndarray, list[str]]:
    """The CNN's decisions in a recording: every pulse sample (`decision_times`), labelled by `cnn.labels` (those it leaves
    out dropped)."""
    from . import cnn

    ts = decision_times(spec, recording)
    held = ppg_onset.holds(recording.timestamps_ns, recording.raw_labels)
    excluded = [(s, e) for s, e, label in held if label in set(spec.excludes)]
    if spec.classes:
        # Each gesture labelled as alone, then together: left out where any is unsure, gesture i + 1 where it starts.
        each = [cnn.labels(ts, [s for s, _, label in held if label == g], excluded) for g in spec.classes]
        y = np.zeros(len(ts), dtype=np.int64)
        for ys in each:
            y[ys < 0] = -1
        for i, ys in enumerate(each):
            y[ys == 1] = i + 1
    else:
        y = cnn.labels(ts, [s for s, _, label in held if label == spec.target], excluded)
    keep = y >= 0
    return ts[keep], y[keep], ["start" if v >= 1 else "other" for v in y[keep].tolist()]


def examples(spec: Spec, recordings: dict[str, Recording], ids: list[str], rows: ExampleRows | None = None) -> Examples | None:
    """The decisions each recording gives (`ppg_onset.sample_decisions`, or for the CNN `cnn_examples`) and their features;
    one without features (a gap or too little history before it) is left out, as the runtime would not score it. Given
    `rows`, they are added to it (and None returned) instead."""
    own = rows is None
    rows = rows if rows is not None else ExampleRows(len(spec.feature_names))
    for number, rid in enumerate(ids, 1):
        if spec.cnn:
            from . import cnn

            print(f"{cnn.PROGRESS}Reading the recordings' moments: {number} of {len(ids)}", flush=True)
        if spec.cnn:
            d, y, k = cnn_examples(spec, recordings[rid])
            x = inputs(spec, recordings[rid], d)
            ok = np.isfinite(x).all(axis=1) & spec.decided(rid, d)
            if spec.steady_starts:
                ok &= still_mask(recordings[rid], d, spec.decision_delay_ms)
            rows.add(rid, compact(spec, x[ok]), y[ok], [kind for kind, keep in zip(k, ok.tolist()) if keep], d[ok])
            continue
        recording = recordings[rid]
        ts, values = pulse_of(recording)
        held = ppg_onset.holds(recording.timestamps_ns, recording.raw_labels)
        early = ppg_onset.EARLY_OFFSETS_MS if spec.motion else ()
        most = None
        if ts.size and not any(label == spec.target for _, _, label in held):
            most = max(ppg_onset.PER_KIND, round(NOISE_PER_MINUTE * (int(ts[-1]) - int(ts[0])) / 60e9))
        d, y, k = ppg_onset.sample_decisions(ts, held, spec.target, set(spec.excludes), early, most)
        x = inputs(spec, recording, d)
        ok = np.isfinite(x).all(axis=1) & spec.decided(rid, d)
        if spec.steady_starts:
            ok &= still_mask(recording, d)
        rows.add(rid, x[ok], y[ok], [kind for kind, keep in zip(k, ok.tolist()) if keep], d[ok])
    return rows.finish() if own else None


def gate_level(spec: Spec, recordings: dict[str, Recording]) -> float | None:
    """The v2 gate's level: GATE_QUANTILE of `cnn_input.spike` at the training recordings' start moments (the CNN's
    positives); None when they have none."""
    spikes = []
    for rid in spec.train:
        d, y, _ = cnn_examples(spec, recordings[rid])
        if (y >= 1).any():
            motion_ts, axes = motion_of(recordings[rid])
            spikes.append(cnn_input.spike(motion_ts, axes, d[y >= 1]))
    return float(np.quantile(np.concatenate(spikes), GATE_QUANTILE)) if spikes else None


def _overlaid(recording: Recording, noise: list[Recording], rng: np.random.Generator) -> Recording | None:
    """A copy of `recording` whose raw accelerometer and gyroscope carry a random stretch of one of `noise`'s motion, less
    its mean, times a factor in OVERLAY_SCALE (interpolated onto the recording's rows). None when no noise is long enough."""
    ts = recording.timestamps_ns
    span = int(ts[-1] - ts[0])
    long_enough = [n for n in noise if int(n.timestamps_ns[-1] - n.timestamps_ns[0]) > span]
    if not long_enough:
        return None
    source = long_enough[rng.integers(len(long_enough))]
    nts, motion = motion_of(source)
    start = int(nts[0]) + int(rng.integers(0, int(nts[-1] - nts[0]) - span))
    pick = (nts >= start) & (nts <= start + span)
    stretch = (motion[pick] - motion[pick].mean(axis=0)) * rng.uniform(*OVERLAY_SCALE)
    channels = dict(recording.channels)
    for i, axis in enumerate(imu_onset.AXES):
        channels[axis] = recording.channels[axis] + np.interp(ts - ts[0], nts[pick] - start, stretch[:, i])
    return replace(recording, channels=channels)


def overlay_copies(spec: Spec, recordings: dict[str, Recording], train: Examples | None, say=lambda _: None,
                   rows: ExampleRows | None = None) -> Examples | None:
    """The v2 CNN's training examples with OVERLAY_COPIES noise-overlay copies of each training recording that has a start
    of the target. The motion comes from the training recordings labelled everyday_noise only (never a held-out one). A
    copy's examples belong to its recording (`groups`), so a fold that leaves a recording out leaves its copies out. Given
    `rows` (with `train` already in them), the copies are added to it and None returned."""
    own = rows is None
    noise = [recordings[rid] for rid in spec.train if "everyday_noise" in set(recordings[rid].raw_labels.tolist())
             and not any(label in spec.gestures for _, _, label in ppg_onset.holds(recordings[rid].timestamps_ns, recordings[rid].raw_labels))]
    if not noise:
        say("No everyday-noise recording to train on, so no noise-overlay copies")
        return train if own else None
    rng = np.random.default_rng(spec.seed)
    rows = rows if rows is not None else ExampleRows(len(spec.feature_names), start=train)
    copies = 0
    for rid in spec.train:
        recording = recordings[rid]
        if not any(label in spec.gestures for _, _, label in ppg_onset.holds(recording.timestamps_ns, recording.raw_labels)):
            continue
        if spec.cnn_v3 and not len(pulse_of(recording)[0]):
            continue    # another dataset's motion-only recording gets a rotated copy instead (`rotated_copies`)
        for _ in range(OVERLAY_COPIES):
            copy = _overlaid(recording, noise, rng)
            if copy is None:
                continue
            d, y, k = cnn_examples(spec, copy)
            x = inputs(spec, copy, d)
            ok = np.isfinite(x).all(axis=1) & spec.decided(rid, d)
            rows.add(rid, compact(spec, x[ok]), y[ok], [kind for kind, keep in zip(k, ok.tolist()) if keep], d[ok])
            copies += 1
    say(f"Added {copies} noise-overlay copies of the training gesture recordings, with motion from {len(noise)} everyday-noise recordings")
    return rows.finish() if own else None


ROTATION_DEGREES = 20


def _rotated(recording: Recording, rng: np.random.Generator) -> Recording:
    """A copy of `recording` with its accelerometer and gyroscope turned by up to ROTATION_DEGREES about a random axis: the
    watch worn a little differently."""
    axis = rng.normal(size=3)
    axis /= np.linalg.norm(axis)
    angle = np.radians(rng.uniform(-ROTATION_DEGREES, ROTATION_DEGREES))
    k = np.array([[0, -axis[2], axis[1]], [axis[2], 0, -axis[0]], [-axis[1], axis[0], 0]])
    turn = np.eye(3) + np.sin(angle) * k + (1 - np.cos(angle)) * k @ k
    channels = dict(recording.channels)
    for names in (imu_onset.AXES[:3], imu_onset.AXES[3:]):
        v = np.stack([recording.channels[n] for n in names], axis=1) @ turn.T
        for i, n in enumerate(names):
            channels[n] = v[:, i]
    return replace(recording, channels=channels)


def rotated_copies(spec: Spec, recordings: dict[str, Recording], train: Examples | None, say=lambda _: None,
                   rows: ExampleRows | None = None) -> Examples | None:
    """The v3 CNN's training examples with one rotated copy (`_rotated`) of each training recording that has no pulse
    (another dataset's, recorded on another watch). A copy's examples belong to its recording (`groups`). Given `rows`
    (with `train` already in them), the copies are added to it and None returned."""
    own = rows is None
    rng = np.random.default_rng(spec.seed + 1)
    rows = rows if rows is not None else ExampleRows(len(spec.feature_names), start=train)
    copies = 0
    for rid in spec.train:
        if len(pulse_of(recordings[rid])[0]):
            continue
        copy = _rotated(recordings[rid], rng)
        d, y, k = cnn_examples(spec, copy)
        x = inputs(spec, copy, d)
        ok = np.isfinite(x).all(axis=1) & spec.decided(rid, d)
        rows.add(rid, compact(spec, x[ok]), y[ok], [kind for kind, keep in zip(k, ok.tolist()) if keep], d[ok])
        copies += 1
    if copies:
        say(f"Added a rotated copy of each of the {copies} training recordings with no pulse")
    return rows.finish() if own else None


def check_enough(train: Examples, held_out: Examples, steady_starts: bool = False) -> None:
    still = " made with the hand still (only those count)" if steady_starts else ""
    if int(train.y.sum()) < MIN_POSITIVE_TRAIN:
        raise TrainingRefused(
            f"only {int(train.y.sum())} starts of the target label{still} are in the training recordings "
            f"(at least {MIN_POSITIVE_TRAIN} are needed). Record more of it"
        )
    if int((train.y == 0).sum()) < MIN_POSITIVE_TRAIN:
        raise TrainingRefused("the training recordings have too few moments of anything else for the model to learn the difference")
    positives, negatives = int(held_out.y.sum()), int((held_out.y == 0).sum())
    if positives < MIN_PER_CLASS_EVAL or negatives < MIN_PER_CLASS_EVAL:
        raise TrainingRefused(
            f"the held-out recordings have {positives} starts of the target and {negatives} other moments; each needs at "
            f"least {MIN_PER_CLASS_EVAL} to be tested fairly. Record more sessions"
        )


def cnn_device() -> str:
    """Where the CNN trains, for the log."""
    from . import cnn

    return cnn.device()


def fit(x: np.ndarray, y: np.ndarray, seed: int, n_trees: int = TREES, backend: str = BACKEND, keep: np.ndarray | None = None,
        groups: np.ndarray | None = None, stages: tuple[TrainingStage, ...] = (), start: bytes | None = None):
    """The model trained on `x` and `y`. For the CNN, `keep` marks rows it must train on whatever it leaves out to stay
    within its number of negatives (the false activations `reinforce` adds); the trees train on every row. With `stages`
    (and each row's recording in `groups`), the CNN trains through them in order (`stage_rows`). With `start` (a v2 model
    file), the v2 CNN trains on from it."""
    if backend == CNN_V2_BACKEND:
        from . import cnn_v2

        return cnn_v2.fit(x, y, seed, start=start)
    if backend == CNN_BACKEND:
        from . import cnn

        if stages and groups is not None:
            plan = stage_rows(stages, y, groups, keep, seed)
            if plan:
                return cnn.fit_stages([(x[rows], y[rows], None if keep is None else keep[rows], epochs or cnn.EPOCHS)
                                       for rows, epochs in plan], seed)
        return cnn.fit(x, y, seed, keep)
    from sklearn.ensemble import ExtraTreesClassifier

    return ExtraTreesClassifier(n_estimators=n_trees, min_samples_leaf=MIN_SAMPLES_LEAF, max_features=MAX_FEATURES,
                                n_jobs=-1, random_state=seed).fit(x, y)


def stage_rows(stages: tuple[TrainingStage, ...], y: np.ndarray, groups: np.ndarray, keep: np.ndarray | None,
               seed: int) -> list[tuple[np.ndarray, int | None]]:
    """The rows each stage trains on, and its passes. A stage takes its recordings' rows; rehearsing, it also takes every
    start from the earlier stages' recordings and REHEARSAL_NEGATIVE_SHARE of their other moments, so what they taught is
    not trained away. The rows `keep` marks (`reinforce`'s false activations, group MINED_GROUP) train in the last stage
    that has rows. A stage left with no rows (its recordings held out in a fold) is skipped."""
    rng = np.random.default_rng(seed)
    groups = np.asarray(groups)
    plan, earlier = [], np.zeros(len(y), dtype=bool)
    for stage in stages:
        own = np.isin(groups, stage.recordings)
        rows = own.copy()
        if stage.rehearse and earlier.any():
            back = earlier & ~own
            rows |= back & (y == 1)
            others = np.flatnonzero(back & (y == 0))
            if len(others):
                rows[rng.choice(others, int(round(len(others) * REHEARSAL_NEGATIVE_SHARE)), replace=False)] = True
        earlier |= own
        if rows.any():
            plan.append([rows, stage.epochs])
    mined = groups == MINED_GROUP if keep is None else (np.asarray(keep, dtype=bool) | (groups == MINED_GROUP))
    if plan and mined.any():
        plan[-1][0] = plan[-1][0] | mined
    return [(np.flatnonzero(rows), epochs) for rows, epochs in plan]


def _rates(probability: np.ndarray, y: np.ndarray, threshold: float) -> dict[str, Any]:
    predicted = probability >= threshold
    tp = int(((predicted == 1) & (y == 1)).sum())
    fp = int(((predicted == 1) & (y == 0)).sum())
    fn = int(((predicted == 0) & (y == 1)).sum())
    tn = int(((predicted == 0) & (y == 0)).sum())
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    f1 = 2 * precision * recall / (precision + recall) if precision + recall else 0.0
    return {
        "threshold": threshold, "precision": precision, "recall": recall, "f1": f1,
        "accuracy": (tp + tn) / max(y.shape[0], 1),
        "falseActivationRate": fp / max(fp + tn, 1),
        "confusion": {"truePositive": tp, "falsePositive": fp, "falseNegative": fn, "trueNegative": tn},
    }


def choose_threshold(probability: np.ndarray, y: np.ndarray) -> float:
    """The cut-off that best tells starts from other moments: the highest share of starts found less the share of others
    flagged (Youden's J; ties go to fewer false alarms, then the higher cut-off)."""
    best = (-2.0, 0.0, 0.0)
    for threshold in np.round(np.arange(0.05, 0.96, 0.01), 2):
        rates = _rates(probability, y, float(threshold))
        key = (rates["recall"] - rates["falseActivationRate"], -rates["falseActivationRate"], float(threshold))
        if key > best:
            best = key
    return best[2]


def reinforce(spec: Spec, model, train: Examples, recordings: dict[str, Recording], ids: list[str]):
    """With `spec.hard_negatives`, the model trained again with the moments it fired by mistake (a false activation) on its
    own training recordings `ids` added as more examples of what is not the gesture: an everyday-noise recording teaches
    most this way. They are found at the lowest cut-off the threshold may then be chosen at, so every mistake it could make
    at any of them is learnt from (at a fixed 0.5, a model whose scores stay lower found none and was trained the same
    again). Returns the model (the same one without them) and how many were added."""
    if not spec.hard_negatives or spec.cnn_v2 or spec.cnn_v3:      # the v2 CNN learned nothing more from them in the research
        return model, 0
    predict = lambda x: model.predict_proba(x)[:, 1]  # noqa: E731
    lowest = min(CNN_THRESHOLD_CANDIDATES if spec.cnn else THRESHOLD_CANDIDATES)
    xs = []
    for rid in ids:
        scored = timeline(spec, recordings[rid], predict)
        if scored is None:
            continue
        rises = detections(spec, recordings[rid], *scored, policy_for(lowest, spec.trigger))["falseRisesNs"]
        if rises:
            x = inputs(spec, recordings[rid], np.array(rises, dtype=np.int64))
            xs.append(x[np.isfinite(x).all(axis=1)])
    mined = np.concatenate(xs) if xs else np.zeros((0, train.x.shape[1]))
    if mined.shape[0] == 0:
        return model, 0
    x = np.concatenate([train.x, mined])
    y = np.concatenate([train.y, np.zeros(mined.shape[0], dtype=train.y.dtype)])
    keep = np.concatenate([np.zeros(train.y.shape[0], dtype=bool), np.ones(mined.shape[0], dtype=bool)])
    groups = np.concatenate([np.asarray(train.groups, dtype=object), np.full(mined.shape[0], MINED_GROUP, dtype=object)])
    return fit(x, y, spec.seed, backend=spec.backend, keep=keep, groups=groups, stages=spec.stages), int(mined.shape[0])


def out_of_fold_threshold(spec: Spec, train: Examples, recordings: dict[str, Recording], say=lambda _: None) -> tuple[float, str, float | None, dict[str, Any] | None]:
    """The cut-off, chosen without looking at the held-out recordings: models trained on all but a group of the training
    recordings score the group left out, and the cut-off is chosen on those scores. For a motion model, those models also
    replay the recordings they left out as the runtime would, and the cut-off is the one that catches the most starts while
    firing by mistake at most FALSE_ACTIVATIONS_BUDGET_PER_HOUR (`budget_threshold`); for a PPG-only model it is Youden's J
    on the left-out decisions. Returns it, where it came from ("trainingRecordings", or "default" when the training
    recordings are too few to judge each other), the ROC AUC of the left-out decisions, and (motion) the replay at the
    chosen cut-off."""
    from sklearn.metrics import roc_auc_score

    groups = sorted(set(train.groups.tolist()))
    sessions = sorted({spec.session_of(g) for g in groups})
    if len(sessions) < 2:
        return ACTIVATION, "default", None, None
    # By session, so the recordings of one session are always left out together.
    folds = min(MAX_THRESHOLD_FOLDS, len(sessions))
    fold_of_session = {session: index % folds for index, session in enumerate(sessions)}
    fold_of = {group: fold_of_session[spec.session_of(group)] for group in groups}
    fold = np.array([fold_of[g] for g in train.groups.tolist()])
    held_out = np.full(train.y.shape[0], np.nan)
    timelines: list[tuple[Recording, np.ndarray, np.ndarray]] = []
    say(f"Choosing the cut-off on the training recordings: training {folds} more times, each without some of them")
    for k in range(folds):
        test = fold == k
        if int(train.y[~test].sum()) < MIN_POSITIVE_TRAIN or int((train.y[~test] == 0).sum()) < MIN_POSITIVE_TRAIN:
            continue
        _task(f"Cut-off model {k + 1} of {folds}")
        model = fit(train.x[~test], train.y[~test], spec.seed, backend=spec.backend, groups=train.groups[~test], stages=spec.stages,
                    start=start_bytes(spec))
        if spec.hard_negatives:
            fold_train = Examples(train.x[~test], train.y[~test], train.groups[~test], [], train.decisions[~test])
            model, _ = reinforce(spec, model, fold_train, recordings, [g for g in groups if fold_of[g] != k])
        held_out[test] = model.predict_proba(train.x[test])[:, 1]
        if spec.motion:
            for group in (g for g in groups if fold_of[g] == k):
                scored = timeline(spec, recordings[group], lambda x: model.predict_proba(x)[:, 1])
                if scored is not None:
                    timelines.append((recordings[group], *scored))
    judged = ~np.isnan(held_out)
    if not judged.any() or not 0 < int(train.y[judged].sum()) < int(judged.sum()):
        return ACTIVATION, "default", None, None
    scores, truth = held_out[judged], train.y[judged]
    auc = float(roc_auc_score(truth, scores))
    if not spec.motion:
        return choose_threshold(scores, truth), "trainingRecordings", auc, None
    if not timelines:
        return ACTIVATION, "default", auc, None
    if spec.cnn_v2 or spec.cnn_v3:
        threshold, events = v2_threshold(spec, timelines)
        return threshold, "trainingRecordings", auc, events
    threshold, events = budget_threshold(spec, timelines)
    return threshold, "trainingRecordings", auc, events


def v2_threshold(spec: Spec, timelines: list[tuple[Recording, np.ndarray, np.ndarray]]) -> tuple[float, dict[str, Any]]:
    """The v2 CNN's cut-off: of V2_THRESHOLD_CANDIDATES, the one catching the most starts in `timelines` (each scored by a
    model that did not see it, gated) whose false activations on the NO-GESTURE recordings among them stay within
    FALSE_ACTIVATIONS_BUDGET_PER_HOUR (ties: the higher cut-off). Unlabelled time inside gesture recordings is not
    counted: it may hold gestures nobody labelled, which kept the first rule's cut-off at 0.97-0.99. With no no-gesture
    recording among them, `budget_threshold`'s rule instead."""
    def has_target(r):
        # A recording of any gesture the model learns is not a no-gesture one.
        return any(label in (spec.target, *spec.classes) for _, _, label in ppg_onset.holds(r.timestamps_ns, r.raw_labels))
    quiet = [(r, t, s) for r, t, s in timelines if not has_target(r)]
    if not quiet:
        return budget_threshold(spec, timelines)
    quiet_ids = {id(r) for r, _, _ in quiet}
    replays = {}
    for t in V2_THRESHOLD_CANDIDATES:
        policy = policy_for(t, spec.trigger)
        caught = gestures = fa = 0
        quiet_ns = 0
        for r, times, scores in timelines:
            d = detections(spec, r, times, scores, policy)
            caught += d["caught"]; gestures += d["gestures"]
            if id(r) in quiet_ids:
                fa += d["falseActivations"]; quiet_ns += d["negativeNs"]
        hours = quiet_ns / 3.6e12
        replays[t] = {"caught": caught, "gestures": gestures, "falseActivations": fa, "noGestureHours": hours,
                      "falseActivationsPerHour": fa / hours if hours else None}
    within = [t for t, e in replays.items() if e["falseActivationsPerHour"] is not None
              and e["falseActivationsPerHour"] <= FALSE_ACTIVATIONS_BUDGET_PER_HOUR]
    best = max(within, key=lambda t: (replays[t]["caught"], t)) if within else max(V2_THRESHOLD_CANDIDATES)
    return float(best), {**replays[best], "falseActivationsBudgetPerHour": FALSE_ACTIVATIONS_BUDGET_PER_HOUR,
                         "withinTarget": bool(within), "rule": "noGestureRecordings"}


def budget_threshold(spec: Spec, timelines: list[tuple[Recording, np.ndarray, np.ndarray]]) -> tuple[float, dict[str, Any]]:
    """Of THRESHOLD_CANDIDATES, the cut-off whose replay of `timelines` (each recording's decision times and the scores a
    model that did not see it gave them) catches the most starts with at most FALSE_ACTIVATIONS_BUDGET_PER_HOUR false
    activations per hour without the gesture (ties: the higher cut-off), judged on the recordings `cohort` trusts. When none
    stays within it, the one that catches the most starts for its false activations (caught less false; ties: the higher
    cut-off), never simply the highest: on recordings packed with gestures that would catch almost none. Returns it and its
    replay."""
    minutes = sum((times[-1] - times[0]) / 60e9 for _, times, _ in timelines)
    replays = {}
    for t in CNN_THRESHOLD_CANDIDATES if spec.cnn else THRESHOLD_CANDIDATES:
        per_recording = [(r.session_id, detections(spec, r, times, scores, policy_for(t, spec.trigger))) for r, times, scores in timelines]
        replays[t] = {**cohort(spec, per_recording), "recordingMinutes": minutes}
    within = [t for t, e in replays.items() if within_budget(e)]
    if within:
        best = max(within, key=lambda t: (replays[t]["caught"], t))
    else:
        best = max(replays, key=lambda t: (replays[t]["caught"] - replays[t]["falseActivations"], t))
    return float(best), {**replays[best], "falseActivationsBudgetPerHour": FALSE_ACTIVATIONS_BUDGET_PER_HOUR,
                         "withinTarget": bool(within)}


def within_budget(events: dict[str, Any]) -> bool:
    """Whether a replay fired by mistake at most FALSE_ACTIVATIONS_BUDGET_PER_HOUR; with no time without the gesture, only
    when it never did."""
    per_hour = events["falseActivationsPerHour"]
    return events["falseActivations"] == 0 if per_hour is None else per_hour <= FALSE_ACTIVATIONS_BUDGET_PER_HOUR


def cohort(spec: Spec, per_recording: list[tuple[str, dict[str, Any]]]) -> dict[str, Any]:
    """The totals to judge a replay by, with which recordings they cover ("cohort"): the camera-timed ones (with any
    recordings of no gesture, which have no timing to doubt) when the spec says some recordings were timed otherwise and the
    camera-timed ones hold at least MIN_COHORT_GESTURES gestures and those MIN_NEGATIVE_SECONDS without one; otherwise all
    of them. With timings given, also the totals of each ("byLabelTiming")."""
    everything = summarise([r for _, r in per_recording])
    if not spec.label_timing:
        return {**everything, "cohort": "all"}
    by_timing = {}
    for timing in (*LABEL_TIMINGS, "unknown"):
        part = [r for rid, r in per_recording if spec.label_timing.get(rid, "unknown") == timing]
        if part:
            by_timing[timing] = summarise(part)
    camera = by_timing.get("camera")
    trusted = [r for rid, r in per_recording if spec.label_timing.get(rid) in TRUSTED_TIMINGS]
    judged = summarise(trusted) if trusted else None
    mixed = len(set(by_timing) - {"noGesture"}) > 1
    if mixed and camera and judged and camera["gestures"] >= MIN_COHORT_GESTURES and judged["negativeSeconds"] >= MIN_NEGATIVE_SECONDS:
        return {**judged, "cohort": "camera", "byLabelTiming": by_timing}
    return {**everything, "cohort": "all", "byLabelTiming": by_timing}


CALIBRATION_BINS = 10


def calibration(probability: np.ndarray, y: np.ndarray) -> dict[str, float]:
    probability = np.asarray(probability, dtype=np.float64)
    bins = np.minimum((probability * CALIBRATION_BINS).astype(int), CALIBRATION_BINS - 1)
    gap = 0.0
    for b in range(CALIBRATION_BINS):
        members = bins == b
        if members.any():
            gap += float(members.mean()) * abs(float(probability[members].mean()) - float(y[members].mean()))
    return {"brierScore": float(np.mean((probability - y) ** 2)), "expectedCalibrationError": gap}


def evaluate(probability: np.ndarray, y: np.ndarray, threshold: float, threshold_source: str) -> dict[str, Any]:
    """The held-out decisions' numbers at `threshold`, which was not chosen on them."""
    from sklearn.metrics import roc_auc_score

    chosen = _rates(probability, y, threshold)
    return {
        "windows": int(y.shape[0]),
        "positiveWindows": int(y.sum()),
        "negativeWindows": int((y == 0).sum()),
        "rocAuc": float(roc_auc_score(y, probability)),
        "activationThreshold": threshold,
        "thresholdSource": threshold_source,
        "thresholdChosenOnEvaluationRecordings": threshold_source == "evaluationRecordings",
        **{k: v for k, v in chosen.items() if k != "threshold"},
        "balancedAccuracy": (chosen["recall"] + 1.0 - chosen["falseActivationRate"]) / 2.0,
        "atDefaultThreshold": _rates(probability, y, ACTIVATION),
        **calibration(probability, y),
    }


def policy_for(threshold: float, trigger: str = "edge") -> Policy:
    """What the manifest gives the runtime: release a little under activation, the cooldown after a detection, and the
    trigger."""
    return Policy(activation=threshold, release=round(max(MIN_RELEASE, threshold - RELEASE_GAP), 2), cooldown_ms=COOLDOWN_MS,
                  trigger=trigger)


def timeline(spec: Spec, recording: Recording, predict) -> tuple[np.ndarray, np.ndarray] | None:
    """Every PPG sample of the recording the runtime would decide on (those with inputs), and `predict`'s score for each;
    None when it has none."""
    ts = decision_times(spec, recording)
    x = inputs(spec, recording, ts)
    # Only the moments that are this recording's own: one an earlier recording of its session has is scored there.
    ok = np.isfinite(x).all(axis=1) & spec.decided(recording.session_id, ts)
    if not ok.any():
        return None
    scores = predict(x[ok])
    if spec.gate_min_jerk is not None:
        # The v2 gate, as the runtime applies it: no spike in the last GATE_WINDOW_MS, no score.
        motion_ts, axes = motion_of(recording)
        scores = np.where(cnn_input.spike(motion_ts, axes, ts[ok]) >= spec.gate_min_jerk, scores, 0.0)
    return ts[ok], scores


def gesture_episodes(held: list[tuple[int, int, str]], target: str) -> list[tuple[int, int]]:
    """(start, end) of each gesture of `target` as a whole: its hold, extended through the holds that follow it without a
    gap of HOLD_MERGE_GAP_MS and are labels of the same gesture (the same name before the first "_": `pinch_in`, then
    `pinch_hold` and `pinch_out`)."""
    stem = target.split("_")[0]
    episodes = []
    for i, (start, end, label) in enumerate(held):
        if label != target:
            continue
        for next_start, next_end, next_label in held[i + 1:]:
            if next_label == target or next_label.split("_")[0] != stem or next_start - end >= ppg_onset.HOLD_MERGE_GAP_MS * 1_000_000:
                break
            end = next_end
        episodes.append((start, end))
    return episodes


def detections(spec: Spec, recording: Recording, times: np.ndarray, scores: np.ndarray, policy: Policy) -> dict[str, Any]:
    """One recording's scores through the runtime's detection rule (`events.detect`), counted as the evaluation standard
    counts them (`docs/research/gesture-detector-evaluation-metrics.md`). A detection catches a start of the target label when
    it rises `ppg_onset.match_window_ms` after it (for the model's delay; `ppg_onset.match_pairs`). Any other detection while
    that gesture is under way (from its start, through the parts of it that follow, to the end of its match window) is a
    repeat when the gesture was caught and late when it was not; a detection inside an excluded label's hold is ignored; any
    other is a false activation. Time while a gesture is under way, and an excluded label's, is not time without the gesture.
    `falseOn` counts the false activations by the label held where the start it fired for would be (`decision_delay_ms`
    before it), "unlabelled" where none is."""
    held = ppg_onset.holds(recording.timestamps_ns, recording.raw_labels)
    earliest_ms, latest_ms = spec.match_window_ms
    latest_ns = latest_ms * 1_000_000
    starts = [s for s, _, label in held if label == spec.target and times[0] <= s + earliest_ms * 1_000_000 <= times[-1]]
    ignored = [(s, e) for s, e, label in held if label in set(spec.excludes)]
    rises = [rise for rise, _ in detect(times, scores, policy) if not any(s <= rise <= e for s, e in ignored)]
    if spec.steady_starts and rises:
        # The runtime withholds a start the hand was not still before.
        still = still_mask(recording, np.array(rises, dtype=np.int64), spec.decision_delay_ms).tolist()
        rises = [rise for rise, ok in zip(rises, still) if ok]
    pairs = ppg_onset.match_pairs(rises, starts, spec.decision_delay_ms, spec.match_window_ms)
    caught_rises, caught_starts = {i for i, _ in pairs}, {starts[j] for _, j in pairs}
    # Each gesture under way: from its start to the later of its end and its match window's.
    under_way = [(s, max(e, s + latest_ns), s in caught_starts) for s, e in gesture_episodes(held, spec.target)]
    repeats = late = false_activations = 0
    false_on: dict[str, int] = {}
    false_rises: list[int] = []
    for i, rise in enumerate(rises):
        if i in caught_rises:
            continue
        during = [caught for s, e, caught in under_way if s <= rise <= e]
        if during:
            if any(during):
                repeats += 1
            else:
                late += 1
            continue
        false_activations += 1
        false_rises.append(rise)
        at = rise - spec.decision_delay_ms * 1_000_000
        label = next((label for s, e, label in held if s <= at <= e), None) or next(
            (label for s, e, label in held if s <= rise <= e), "unlabelled")
        false_on[label] = false_on.get(label, 0) + 1
    busy = [(s, e) for s, e, _ in under_way] + ignored
    observed = int(times[-1] - times[0])
    covered = sum(max(0, min(e, times[-1]) - max(s, times[0])) for s, e in merge_spans(busy))
    return {
        "gestures": len(starts), "caught": len(pairs), "repeats": repeats, "late": late,
        "falseActivations": false_activations,
        "latenciesMs": [(rises[i] - starts[j]) / 1e6 for i, j in pairs],
        "negativeNs": max(observed - covered, 0),
        "falseOn": false_on,
        "falseRisesNs": false_rises,
        "caughtStartsNs": sorted(caught_starts),
    }


def merge_spans(spans: list[tuple[int, int]]) -> list[tuple[int, int]]:
    """The spans with overlapping ones joined, so time in two is counted once."""
    merged: list[list[int]] = []
    for start, end in sorted(spans):
        if merged and start <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    return [(a, b) for a, b in merged]


def continued_from(start: StartFrom) -> dict[str, Any]:
    """What a model continued from, for its provenance: the model (by name and file hash) and how it trained on."""
    from . import cnn_v2

    return {"name": start.name, "sha256": hashlib.sha256(start.model_bytes()).hexdigest(),
            "epochs": cnn_v2.CONTINUE_EPOCHS, "learningRateScale": cnn_v2.CONTINUE_LEARNING_RATE_SCALE}


def start_bytes(spec: Spec) -> bytes | None:
    """The model file a spec continues from, or None to train from scratch."""
    return None if spec.start_from is None else spec.start_from.model_bytes()


class _SavedModel:
    """A saved v2 model file with the `predict_proba` the evaluation uses, scored as the runtime scores it."""

    def __init__(self, model_bytes: bytes):
        self.model_bytes = model_bytes

    def predict_proba(self, x: np.ndarray) -> np.ndarray:
        from . import cnn_v2

        p = cnn_v2.predict(self.model_bytes, x) if len(x) else np.zeros(0)
        return np.stack([1.0 - p, p], axis=1)


def started_from_metrics(spec: Spec, recordings: dict[str, Recording], held_out: "Examples") -> dict[str, Any]:
    """The model continued from, on exactly the held-out recordings the new one is tested on, at its own cut-off and gate:
    the side-by-side the user decides on. None of these recordings trained it (the desktop keeps its training recordings
    out of the test)."""
    start = spec.start_from
    assert start is not None
    saved = _SavedModel(start.model_bytes())
    probability = saved.predict_proba(held_out.x)[:, 1]
    as_it_runs = replace(spec, gate_min_jerk=start.gate_min_jerk)
    return {"name": start.name, "threshold": start.threshold,
            **evaluate(probability, held_out.y, start.threshold, "startedFrom"),
            "events": replay(as_it_runs, saved, recordings, start.threshold)}


def replay(spec: Spec, model, recordings: dict[str, Recording], threshold: float,
           timelines: dict[str, tuple[np.ndarray, np.ndarray]] | None = None) -> dict[str, Any]:
    """The model as a detector over each held-out recording, as the runtime runs it: scored at every PPG sample, through the
    runtime's detection rule (see `detections`). `timelines` gives recordings already scored (`timeline`'s answer, as a
    multi-gesture run has them for every output), so they are not scored again."""
    policy = policy_for(threshold, spec.trigger)
    per_recording = []
    for rid in sorted(spec.evaluation):
        scored = (timelines[rid] if timelines is not None and rid in timelines
                  else timeline(spec, recordings[rid], lambda x: model.predict_proba(x)[:, 1]))
        if scored is not None:
            per_recording.append((rid, detections(spec, recordings[rid], *scored, policy)))
    return {**cohort(spec, per_recording), "policy": {"activation": policy.activation, "release": policy.release,
                                                   "cooldownMs": COOLDOWN_MS, "trigger": policy.trigger}}


MIN_AUC = 0.7
MIN_BALANCED_ACCURACY = 0.7
MAX_FALSE_ACTIVATION_RATE = 0.1
MAX_FALSE_ACTIVATIONS_PER_HOUR = FALSE_ACTIVATIONS_BUDGET_PER_HOUR
MIN_NEGATIVE_SECONDS = 60.0
MIN_GESTURE_RECALL = 0.5
MORE_DATA = ". Record more sessions of the gesture (at least three, in different positions)"


def cross_check_advice(metrics: dict[str, Any]) -> str | None:
    """Why it failed when, trained on some training recordings and replayed over the others, no cut-off kept its false
    activations within FALSE_ACTIVATIONS_BUDGET_PER_HOUR: the cut-off then had to be a poor one. Names the label most of
    those false activations fell on, since that label often holds the gesture itself (recordings labelled before the
    gesture was split up). None when the cut-off was found within it, or there was no replay."""
    events = metrics.get("crossCheckEvents")
    if not events or events.get("withinTarget", True):
        return None
    advice = (
        f". No cut-off kept it to {FALSE_ACTIVATIONS_BUDGET_PER_HOUR:.0f} false alarms an hour without the gesture on the training "
        f"recordings: at the best one ({metrics['activationThreshold']:.2f}) it caught {events['caught']} of "
        f"{events['gestures']} starts there and fired {events['falseActivations']} times without one"
    )
    false_on = {label: n for label, n in (events.get("falseOn") or {}).items() if label != "unlabelled"}
    if false_on:
        label, n = max(false_on.items(), key=lambda item: (item[1], item[0]))
        return advice + (
            f". {n} of those were during '{label}'. If '{label}' stretches hold the gesture too (recordings labelled "
            f"before it was split into parts), leave those recordings out or relabel them on the Labelling page; "
            f"otherwise record more '{label}' so it learns to ignore it"
        )
    return advice + ". Record more ordinary activity and other gestures, so it learns what to ignore"


def verdict(metrics: dict[str, Any]) -> str | None:
    """Why a model may not go live, in words; None when it is good enough to review. A model that fails can still run
    in Monitor, where it only reports."""
    auc = metrics["rocAuc"]
    if auc < 0.5:
        return f"It scored the gesture's starts *lower* than other moments on recordings it had not seen (AUC {auc:.2f}; 0.5 is chance)" + MORE_DATA
    if auc < MIN_AUC:
        return f"It could barely tell the gesture's starts from other moments on recordings it had not seen (AUC {auc:.2f}; at least {MIN_AUC} is needed)" + MORE_DATA
    cross = metrics.get("crossCheckRocAuc")
    if cross is not None and cross < MIN_AUC:
        return (
            f"The training recordings do not agree with each other: trained on some of them, it could not tell the starts "
            f"apart in the others (AUC {cross:.2f}; at least {MIN_AUC} is needed), so doing well on the test recordings was luck"
            + MORE_DATA
        )
    threshold = metrics["activationThreshold"]
    if metrics["balancedAccuracy"] < MIN_BALANCED_ACCURACY:
        return (
            f"At its cut-off ({threshold:.2f}) it found {metrics['recall']:.0%} of the starts and wrongly flagged "
            f"{metrics['falseActivationRate']:.0%} of the other moments on recordings it had not seen (balanced accuracy "
            f"{metrics['balancedAccuracy']:.2f}; at least {MIN_BALANCED_ACCURACY} is needed)"
            + (cross_check_advice(metrics) or MORE_DATA)
        )
    if metrics["falseActivationRate"] > MAX_FALSE_ACTIVATION_RATE:
        return (
            f"At its cut-off ({threshold:.2f}) it wrongly flagged {metrics['falseActivationRate']:.0%} of the other moments "
            f"on recordings it had not seen (at most {MAX_FALSE_ACTIVATION_RATE:.0%} is allowed)" + MORE_DATA
        )
    events = metrics.get("events")
    if events is None:
        return None
    if events["negativeSeconds"] < MIN_NEGATIVE_SECONDS:
        return (
            f"The held-out recordings hold only {events['negativeSeconds']:.0f} s without the gesture, too little to tell how "
            f"often it would fire by mistake (at least {MIN_NEGATIVE_SECONDS:.0f} s is needed). Record a few minutes of "
            "ordinary activity, in sessions of its own"
        )
    where = "the camera-timed held-out recordings" if events.get("cohort") == "camera" else "the held-out recordings"
    per_hour = events["falseActivationsPerHour"]
    if per_hour is not None and per_hour > MAX_FALSE_ACTIVATIONS_PER_HOUR:
        return (
            f"Replayed over {where} it fired {events['falseActivations']} times with no gesture under way, about "
            f"{per_hour:.0f} times an hour (at most {MAX_FALSE_ACTIVATIONS_PER_HOUR:.0f} is allowed). Record more ordinary "
            "activity and other gestures, so it learns what to ignore"
        )
    recall = events["gestureRecall"]
    if recall is not None and recall < MIN_GESTURE_RECALL:
        return (f"Replayed over {where} it caught {events['caught']} of {events['gestures']} starts (at least "
                f"{MIN_GESTURE_RECALL:.0%} is needed)" + (cross_check_advice(metrics) or MORE_DATA))
    return None


RANGE_LOW_PERCENT = 1
RANGE_HIGH_PERCENT = 99
RANGE_MIN_WINDOWS = 20


def training_range(x_train: np.ndarray) -> dict[str, list[float]] | None:
    """Per input, its usual low and high in the training decisions (1st to 99th percentile), so the app can tell when live
    data is unlike anything the model trained on."""
    if x_train.shape[0] < RANGE_MIN_WINDOWS:
        return None
    round_ = lambda value: float(f"{value:.8g}")  # noqa: E731
    low, high = np.percentile(x_train, RANGE_LOW_PERCENT, axis=0), np.percentile(x_train, RANGE_HIGH_PERCENT, axis=0)
    return {"low": [round_(v) for v in low], "high": [round_(v) for v in high]}


def write_bundle(spec: Spec, out: Path, model_bytes: bytes, metrics: dict[str, Any], x_train: np.ndarray) -> str:
    bundle = out / "bundle"
    bundle.mkdir(parents=True, exist_ok=True)
    file, format_ = ("model.cnn", "cnn-branches" if spec.cnn_v2 or spec.cnn_v3 else "cnn") if spec.cnn else ("model.trees", "trees")
    (bundle / file).write_bytes(model_bytes)
    sha = hashlib.sha256(model_bytes).hexdigest()
    policy = policy_for(metrics["activationThreshold"], spec.trigger)
    names = list(spec.feature_names)
    if spec.cnn:
        import torch

        framework = {"name": "pytorch", "version": torch.__version__.split("+")[0]}
        pipeline = ("accelerometer, gyroscope and PPG on a 50 Hz grid -> each channel scaled by the median and median absolute deviation of its last 11 s, sigmoid"
                    " -> the last 1 s (9 x 50) -> CNN (3 dilated convolutions, max and mean pooling, 2 dense) -> peak trigger")
        from . import cnn

        details = {"convolutions": [c for c, _ in cnn.CONVOLUTIONS_FOR.get(cnn_input.grid_of(spec.motion_hz).window, ())],
                   "kernel": cnn.KERNEL, "epochs": cnn.EPOCHS}
        if spec.cnn_v2:
            from . import cnn_v2

            pipeline = (f"accelerometer, gyroscope, PPG and the accelerometer's jerk envelope on a {spec.motion_hz} Hz grid -> each channel scaled by the median and"
                        f" median absolute deviation of its last 11 s, sigmoid -> the last 1 s (10 x {cnn_input.grid_of(spec.motion_hz).window}) -> one branch per sensor (2 convolutions each),"
                        " 2 shared convolutions, max and mean pooling of every branch and the shared maps, 2 dense -> 3 networks averaged"
                        " -> peak gate (accelerometer jerk in the last 600 ms) -> peak trigger")
            details = {"branches": [list(g) for g in cnn_v2.GROUPS], "branchConvolutions": [c for c, _ in cnn_v2.BRANCH],
                       "sharedConvolutions": [c for c, _ in cnn_v2.SHARED], "kernel": cnn.KERNEL, "epochs": cnn.EPOCHS,
                       "networks": cnn_v2.MEMBERS, "augmentation": "size, noise, 40 ms shift, pulse blanking, time and magnitude warping",
                       "noiseOverlayCopies": OVERLAY_COPIES}
        if spec.cnn_v3:
            from . import cnn_v2, cnn_v3

            pipeline = ("accelerometer, gyroscope, PPG and the accelerometer's jerk envelope on a 100 Hz grid -> the last 1.5 s, each channel"
                        " scaled by its own median and median absolute deviation, sigmoid, and whether the pulse was measured"
                        f" (11 x {cnn_v3.LENGTH}) -> one branch per sensor (2 convolutions each), the pulse branch gated by it,"
                        " 2 shared convolutions, max and mean pooling, 2 dense -> 3 networks averaged -> softmax over the gestures -> peak trigger")
            details = {"branches": [list(g) for g in cnn_v3.GROUPS], "branchConvolutions": [c for c, _ in cnn_v2.BRANCH],
                       "sharedConvolutions": [c for c, _ in cnn_v2.SHARED], "kernel": cnn.KERNEL, "epochs": cnn.EPOCHS,
                       "networks": cnn_v3.MEMBERS, "pulseGate": {"branch": cnn_v3.PULSE_BRANCH, "channel": cnn_v3.PRESENT},
                       "augmentation": f"size, noise, 40 ms shift, pulse blanking ({cnn_v3.PULSE_BLANK:.0%} of windows with a pulse),"
                                       " time and magnitude warping, a rotated copy of each recording with no pulse",
                       "noPulseWeight": cnn_v3.NO_PULSE_WEIGHT, "noiseOverlayCopies": OVERLAY_COPIES,
                       **({"merged": {g: list(v) for g, v in spec.merge.items()}} if spec.merge else {})}
    else:
        import sklearn

        framework = {"name": "scikit-learn", "version": sklearn.__version__}
        pipeline = ("PPG -> causal z-score (1 s, 2 s, 4 s) -> causal cubic slope, curvature, jerk -> 1701 summaries"
                    + (f" + accelerometer and gyroscope at {spec.motion_hz} Hz -> 1032 summaries (0.3-1.3 s) -> ExtraTrees -> peak trigger" if spec.motion else " -> ExtraTrees"))
        details = {"trees": TREES, "minSamplesLeaf": MIN_SAMPLES_LEAF, "maxFeatures": MAX_FEATURES}
    manifest = {
        "schemaVersion": 1,
        "modelId": f"{spec.target}-{sha[:8]}",
        "targetLabel": spec.target,
        "model": {"file": file, "sha256": sha, "format": format_, "opset": 0},
        "framework": framework,
        "input": {"name": "X", "shape": [None, len(names)], "dtype": "float32", "features": names},
        # A multi-gesture network has an output for nothing and for each gesture; this gesture's model reads its own.
        "output": {"name": "probabilities", "shape": [None, len(spec.classes) + 1 if spec.classes else 2], "dtype": "float32",
                   "positiveIndex": spec.classes.index(spec.target) + 1 if spec.classes else 1},
        "sources": list(spec.sources),
        "window": {"durationMs": CNN_V3_WINDOW_MS if spec.cnn_v3 else CNN_WINDOW_MS if spec.cnn else WINDOW_MS, "strideMs": STRIDE_MS, "maxGapMs": ppg_onset.MAX_GAP_MS,
                   "minSamples": CNN_V3_MIN_SAMPLES if spec.cnn_v3 else MIN_WINDOW_SAMPLES},
        "quality": {"maxContactQuality": 0.0, "minSampleCount": 3},
        "thresholds": {"activation": policy.activation, "release": policy.release, "cooldownMs": COOLDOWN_MS,
                       **({"trigger": policy.trigger} if spec.motion else {}),
                       # How long after a gesture starts the model decides: the runtime's still-hand gate looks before that.
                       "decisionDelayMs": spec.decision_delay_ms},
        "preprocessing": {"kind": (CNN_V3_PREPROCESSING if spec.cnn_v3 else CNN_V2_PREPROCESSING if spec.cnn_v2 else CNN_PREPROCESSING)
                          if spec.cnn else PREPROCESSING[spec.sources],
                          # The v2 gate: the runtime scores 0 where the accelerometer's jerk did not reach minJerk in the last windowMs.
                          **({"gate": {"windowMs": cnn_input.GATE_WINDOW_MS, "minJerk": spec.gate_min_jerk}}
                             if spec.cnn_v2 and spec.gate_min_jerk is not None else {}),
                          # The grid the motion (and for the CNN, the pulse) is read on; absent (50 Hz) in the first models and
                          # for the pulse alone.
                          **({"motionHz": spec.motion_hz} if spec.motion else {})},
        "provenance": {
            "backend": spec.backend,
            "pipeline": pipeline,
            **details,
            **({"gestures": list(spec.classes)} if spec.classes else {}),
            "trainRecordings": sorted(spec.train),
            "evaluationRecordings": sorted(spec.evaluation),
            **({"trainingStages": [{"name": st.name, "recordings": list(st.recordings), "rehearse": st.rehearse,
                                    "epochs": st.epochs} for st in spec.stages]} if spec.stages else {}),
            "seed": spec.seed,
            "evaluationRocAuc": metrics["rocAuc"],
            "evaluationBalancedAccuracy": metrics["balancedAccuracy"],
            "evaluationFalseActivationRate": metrics["falseActivationRate"],
            "evaluationF1": metrics["f1"],
            "evaluationFalseActivationsPerHour": (metrics.get("events") or {}).get("falseActivationsPerHour"),
            "evaluationGestureRecall": (metrics.get("events") or {}).get("gestureRecall"),
            "thresholdSource": metrics["thresholdSource"],
            "thresholdChosenOnEvaluationRecordings": metrics["thresholdChosenOnEvaluationRecordings"],
            "falseActivationsBudgetPerHour": FALSE_ACTIVATIONS_BUDGET_PER_HOUR,
            "evaluationCohort": (metrics.get("events") or {}).get("cohort"),
            "labelOffsetMs": spec.label_offset_ms,
            **({"hardNegatives": metrics.get("hardNegatives", 0)} if spec.hard_negatives else {}),
            **({"continuedFrom": continued_from(spec.start_from)} if spec.start_from is not None else {}),
        },
    }
    usual = training_range(x_train)
    if usual is not None:
        manifest["input"]["trainingRange"] = usual
    (bundle / "manifest.json").write_text(json.dumps(manifest) + "\n")
    return sha


def run_research_checks(spec: Spec, recordings: dict[str, Recording]) -> dict[str, Any] | None:
    """The learning curve and leave-one-recording-out (see `research.py`). An extra: if it fails the model still ships."""
    try:
        from .research import run_research

        everything = examples(spec, recordings, sorted(spec.recordings))
        print("Running the research checks: they retrain the model several times, so this takes a while", flush=True)
        # By session: leaving one recording of a session out while training on its twin would test on samples it trained on.
        session = np.array([spec.session_of(g) for g in everything.groups.tolist()], dtype=object)
        sessions_in = lambda ids: sorted({spec.session_of(rid) for rid in ids})  # noqa: E731
        return run_research(lambda xs, ys: fit(xs, ys, spec.seed, backend=spec.backend), everything.x, everything.y, session,
                            sessions_in(spec.train), sessions_in(spec.evaluation), spec.seed, lambda line: print(line, flush=True))
    except Exception as error:  # noqa: BLE001 - an extra must never stop a model being shipped
        print(f"could not run the research checks: {type(error).__name__}: {error}", flush=True)
        return None


def feature_importance(model, names: tuple[str, ...], top: int = 25) -> list[dict[str, Any]]:
    """The inputs the trees lean on most (mean decrease in impurity), for the Inspect view."""
    order = np.argsort(model.feature_importances_)[::-1][:top]
    return [{"name": names[i], "importance": float(model.feature_importances_[i])} for i in order]


def run(raw_spec: dict[str, Any], out: Path) -> dict[str, Any]:
    """Trains and writes everything under `out`. Returns the result (also written as `result.json`)."""
    out.mkdir(parents=True, exist_ok=True)
    result: dict[str, Any] = {"outcome": "failed", "message": ""}
    try:
        spec = parse_spec(raw_spec)
        if spec.classes:
            from .multi_gesture import run_multi

            return run_multi(spec, out)
        recordings = load_spec_recordings(spec)
        check_labels(spec, recordings)
        say = lambda line: print(line, flush=True)  # noqa: E731
        train = examples(spec, recordings, spec.train)
        held_out = examples(spec, recordings, spec.evaluation)
        check_enough(train, held_out, spec.steady_starts)
        if spec.cnn_v2:
            spec = replace(spec, gate_min_jerk=gate_level(spec, recordings))
            if spec.gate_min_jerk is not None:
                say(f"Peak gate: a decision may fire only after an accelerometer jerk of {spec.gate_min_jerk:.0f} m/s^3 in the last "
                    f"{cnn_input.GATE_WINDOW_MS} ms (90% of the training pinch moments have one)")
            train = overlay_copies(spec, recordings, train, say)
        what = (f"the v2 CNN on {cnn_device()}" if spec.cnn_v2 else f"the CNN on {cnn_device()}") if spec.cnn else f"{TREES} trees"
        say(f"Training {what} on {train.y.shape[0]} moments ({int(train.y.sum())} starts) from {len(spec.train)} recordings")
        for number, stage in enumerate(spec.stages, 1):
            rows = np.isin(train.groups, stage.recordings)
            say(f"Stage {number} of {len(spec.stages)}, {stage.name}: {int(rows.sum())} moments ({int(train.y[rows].sum())} starts) "
                f"from {len(stage.recordings)} recordings" + (", rehearsing the stages before" if stage.rehearse and number > 1 else ""))
        if spec.start_from is not None:
            from . import cnn_v2

            say(f"Continuing from {spec.start_from.name}: {cnn_v2.CONTINUE_EPOCHS} passes at {cnn_v2.CONTINUE_LEARNING_RATE_SCALE:g} of the"
                " learning rate, on every training recording (its own and the new ones together, so it keeps what it learnt)")
        _task("Training the model")
        model = fit(train.x, train.y, spec.seed, backend=spec.backend, groups=train.groups, stages=spec.stages, start=start_bytes(spec))
        model, mined = reinforce(spec, model, train, recordings, spec.train)
        if spec.hard_negatives:
            say(f"Trained again with the {mined} moments it fired by mistake on the training recordings")
        threshold, source, cross_check, cross_events = out_of_fold_threshold(spec, train, recordings, say)
        probability = model.predict_proba(held_out.x)[:, 1]
        metrics = evaluate(probability, held_out.y, threshold, source)
        metrics["crossCheckRocAuc"] = cross_check
        if cross_events is not None:
            # The replay the cut-off was chosen on: training recordings, each scored by a model that had not seen it.
            metrics["crossCheckEvents"] = cross_events
        say("Replaying the held-out recordings as the runtime would")
        metrics["events"] = replay(spec, model, recordings, threshold)
        if spec.start_from is not None:
            say(f"Replaying the same held-out recordings with {spec.start_from.name}, as it runs now, to compare")
            metrics["startedFrom"] = started_from_metrics(spec, recordings, held_out)
        metrics["steadyStarts"] = spec.steady_starts
        if spec.hard_negatives:
            metrics["hardNegatives"] = mined
        (out / "evaluation.json").write_text(json.dumps(metrics, indent=2) + "\n")

        if spec.cnn_v2:
            from . import cnn_v2

            model_bytes, tolerance = cnn_v2.to_bytes(model), cnn_v2.PARITY_TOLERANCE
            exported = cnn_v2.predict(model_bytes, held_out.x)
        elif spec.cnn:
            from . import cnn

            model_bytes, tolerance = cnn.to_bytes(model), cnn.PARITY_TOLERANCE
            exported = cnn.predict(model_bytes, held_out.x)
        else:
            model_bytes, tolerance = trees.to_bytes(model, len(spec.feature_names)), PARITY_TOLERANCE
            exported = trees.predict(model_bytes, held_out.x)
        parity = float(np.max(np.abs(exported - probability))) if probability.size else 0.0
        (out / "parity.json").write_text(json.dumps({"maxAbsDifference": parity, "tolerance": tolerance, "windows": int(held_out.y.shape[0])}, indent=2) + "\n")
        if parity > tolerance:
            raise TrainingRefused(f"the exported model differs from the trained one by {parity:.2e} (the limit is {tolerance}), so it is not shipped")
        sha = write_bundle(spec, out, model_bytes, metrics, train.x)
        research = run_research_checks(spec, recordings) if spec.research else None
        inspection = {
            "version": 2, "kind": "cnn" if spec.cnn else "trees", "backend": spec.backend, "target": spec.target,
            "inputCount": len(spec.feature_names), "trees": 0 if spec.cnn else TREES, "sources": list(spec.sources), "trigger": spec.trigger,
            "importance": [] if spec.cnn else feature_importance(model, spec.feature_names),
            # Every held-out decision's score, for the Inspect view's curves: its recording, whether it is a start, the score.
            "evaluation": {"threshold": threshold, "recordings": held_out.groups.tolist(), "labels": held_out.y.tolist(),
                           "probabilities": [round(float(p), 6) for p in probability], "kinds": held_out.kinds, "metrics": metrics},
            "examples": {"train": int(train.y.shape[0]), "trainStarts": int(train.y.sum()),
                         "evaluation": int(held_out.y.shape[0]), "evaluationStarts": int(held_out.y.sum())},
            "research": research,
        }
        (out / "inspection.json").write_text(json.dumps(inspection) + "\n")
        poor = verdict(metrics)
        result = {
            "outcome": "evaluationOnly" if poor is not None else "deployable",
            "message": poor or "",
            "bundleDir": "bundle",
            "modelSha256": sha,
            "backend": spec.backend,
            "features": list(spec.feature_names),
            "trainWindows": int(train.y.shape[0]),
            "evaluationWindows": int(held_out.y.shape[0]),
            "metrics": metrics,
            "parityMaxAbsDifference": parity,
        }
    except TrainingRefused as refusal:
        result["message"] = str(refusal)
    except Exception as error:  # noqa: BLE001 - any failure must be reported, not crash without a result
        result["message"] = f"{type(error).__name__}: {error}"
    (out / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


# The label offsets (milliseconds) tried when looking for the timing that fits the recordings best.
OFFSET_CANDIDATES_MS: tuple[int, ...] = (-1000, -750, -500, -250, 0, 250, 500, 750, 1000, 1250, 1500)
OFFSET_TREES = 100


def suggest_label_offset(raw_spec: dict[str, Any], candidates: tuple[int, ...] | None = None) -> list[dict[str, Any]]:
    """How well the recordings separate the gesture's starts from other moments at each label offset: for each candidate
    the labels are moved that far, then every recording is scored by trees trained on all the others, and the score is
    the ROC AUC over all of them together. (Chosen using all of them, so the score at the chosen offset is a little
    optimistic.)"""
    from sklearn.metrics import roc_auc_score

    results: list[dict[str, Any]] = []
    for offset in candidates or OFFSET_CANDIDATES_MS:
        spec = parse_spec({**raw_spec, "labelOffsetMs": offset, "research": False})
        recordings = load_spec_recordings(spec)
        everything = examples(spec, recordings, sorted(spec.recordings))
        held_out = np.full(everything.y.shape[0], np.nan)
        for group in sorted(set(everything.groups.tolist())):
            test = everything.groups == group
            if int(everything.y[~test].sum()) < MIN_POSITIVE_TRAIN or int((everything.y[~test] == 0).sum()) < MIN_POSITIVE_TRAIN:
                continue
            held_out[test] = fit(everything.x[~test], everything.y[~test], spec.seed, OFFSET_TREES).predict_proba(everything.x[test])[:, 1]
        judged = ~np.isnan(held_out)
        scoreable = bool(judged.any()) and 0 < int(everything.y[judged].sum()) < int(judged.sum())
        results.append({
            "offsetMs": offset,
            "auc": round(float(roc_auc_score(everything.y[judged], held_out[judged])), 4) if scoreable else None,
            "windows": int(judged.sum()),
            "positives": int(everything.y[judged].sum()),
        })
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--spec", type=Path, required=True, help="the training spec the desktop wrote")
    parser.add_argument("--out", type=Path, help="directory for the results")
    parser.add_argument("--suggest-offset", action="store_true", help="try label offsets and say how well each fits the recordings, instead of training")
    args = parser.parse_args(argv)
    if args.suggest_offset:
        try:
            scores = suggest_label_offset(json.loads(args.spec.read_text()))
            print(json.dumps({"outcome": "ok", "scores": scores}), flush=True)
            return 0
        except TrainingRefused as refusal:
            print(json.dumps({"outcome": "refused", "message": str(refusal)}), flush=True)
            return 2
    if args.out is None:
        parser.error("--out is required to train")
    result = run(json.loads(args.spec.read_text()), args.out)
    print(json.dumps({"outcome": result["outcome"], "message": result["message"]}), flush=True)
    return 0 if result["outcome"] in ("deployable", "evaluationOnly") else 2


def cli() -> None:
    code = main()
    sys.stdout.flush()
    sys.stderr.flush()
    os._exit(code)


if __name__ == "__main__":
    cli()
