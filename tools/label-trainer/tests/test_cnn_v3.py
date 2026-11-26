"""The v3 CNN: many gestures from your recordings and other people's, which may have no pulse."""
import json

import numpy as np
import pytest

from label_trainer import cnn, cnn_input, cnn_v3, label_train as lt

from .pulse_data import spec_for, write_pulse_recording


def motion_only(folder, name, seed, rename=None):
    """A recording with motion and no pulse, as another dataset's would be, its labels renamed by `rename`."""
    path = write_pulse_recording(folder, name, seed=seed, motion=True, motion_hz=100, every_s=5.0)
    lines = path.read_text().splitlines()
    kept = [lines[0], lines[1]] + [line for line in lines[2:] if line.split(",")[2] == ""]
    # No orientation either, as OpenWatch has none: the quaternion columns blank.
    kept = kept[:2] + [",".join(f[:11] + ["", "", "", ""] + f[15:]) for f in (line.split(",") for line in kept[2:])]
    for old, new in (rename or {}).items():
        kept = [line[: -len(old)] + new if line.endswith("," + old) else line for line in kept]
    path.write_text("\n".join(kept) + "\n")
    return str(path)


def v3_spec(tmp_path):
    spec = {**spec_for(tmp_path, motion=True, every_s=5.0, motion_hz=100), "backend": lt.CNN_V3_BACKEND, "motionHz": 100}
    others = {"o1": motion_only(tmp_path, "o1", 11, {"pinch": "ow_pinch"}), "o2": motion_only(tmp_path, "o2", 12, {"pinch": "ow_pinch"})}
    return {**spec, "negatives": [], "gestures": ["pinch", "fist"], "merge": {"pinch": ["ow_pinch"]},
            "recordings": {**spec["recordings"], **others}, "train": [*spec["train"], "o1"], "evaluation": [*spec["evaluation"], "o2"]}


def test_a_window_with_no_pulse_says_so_and_has_the_blanked_pulse():
    t = np.arange(0, 3_000_000_000, 10_000_000, dtype=np.int64)
    motion = np.random.default_rng(0).normal(size=(len(t), 6))
    pt = np.arange(0, 3_000_000_000, 40_000_000, dtype=np.int64)
    pulse = 1000 + np.random.default_rng(1).normal(size=(len(pt), 3))
    d = np.array([2_000_000_000], dtype=np.int64)
    with_pulse = cnn_input.inputs_v3(t, motion, pt, pulse, d).reshape(11, 150)
    without = cnn_input.inputs_v3(t, motion, pt[:0], pulse[:0], d).reshape(11, 150)
    assert with_pulse[10].min() == 1 and without[10].max() == 0
    assert np.all(without[6:9] == 0.5)
    np.testing.assert_array_equal(with_pulse[:6], without[:6])
    np.testing.assert_array_equal(with_pulse[9], without[9])
    # A gap in the pulse takes the pulse away; one in the motion takes the decision away.
    gap = pt[(pt < 1_000_000_000) | (pt > 1_400_000_000)]
    assert cnn_input.inputs_v3(t, motion, gap, pulse[: len(gap)], d).reshape(11, 150)[10].max() == 0
    holed = t[(t < 1_000_000_000) | (t > 1_400_000_000)]
    assert np.isnan(cnn_input.inputs_v3(holed, motion[: len(holed)], pt, pulse, d)).all()


def test_a_v3_spec_merges_labels_into_one_gesture_and_decides_where_there_is_no_pulse(tmp_path):
    spec = lt.parse_spec(v3_spec(tmp_path))
    assert spec.cnn_v3 and spec.classes == ("pinch", "fist") and spec.merge == {"pinch": ("ow_pinch",)}
    assert len(spec.feature_names) == 11 * 150
    recordings = lt.load_spec_recordings(spec)
    other = recordings["o1"]
    assert "ow_pinch" not in set(other.raw_labels.tolist()) and "pinch" in set(other.raw_labels.tolist())
    d = lt.decision_times(spec, other)
    assert len(d) and len(lt.pulse_of(other)[0]) == 0
    x = lt.inputs(spec, other, d)
    ok = np.isfinite(x).all(axis=1)
    assert ok.any() and (x[ok].reshape(-1, 11, 150)[:, 10] == 0).all()
    _, y, _ = lt.cnn_examples(spec, other)
    assert (y == 1).any()


def test_a_v3_spec_is_refused_without_gestures_and_with_bad_merges(tmp_path):
    spec = v3_spec(tmp_path)
    for change in ({"gestures": None}, {"motionHz": 50}, {"merge": {"pinch": ["fist"]}}, {"merge": {"tap": ["ow_pinch"]}},
                   {"merge": {"pinch": ["ow_pinch"], "fist": ["ow_pinch"]}}):
        with pytest.raises(lt.TrainingRefused):
            lt.parse_spec({**spec, **change})
    with pytest.raises(lt.TrainingRefused):
        lt.parse_spec({**spec, "backend": lt.CNN_V2_BACKEND})       # v2 does not merge


def test_a_v3_run_writes_a_model_for_each_gesture_that_the_file_alone_scores_the_same(tmp_path, monkeypatch):
    monkeypatch.setattr(cnn_v3, "MEMBERS", 1)
    monkeypatch.setattr(cnn, "EPOCHS", 1)
    result = lt.run(v3_spec(tmp_path), tmp_path / "run")
    assert result["outcome"] in ("deployable", "evaluationOnly"), result["message"]
    assert result["parityMaxAbsDifference"] <= cnn_v3.PARITY_TOLERANCE
    for index, gesture in enumerate(["pinch", "fist"], 1):
        bundle = tmp_path / "run" / "gestures" / gesture / "bundle"
        manifest = json.loads((bundle / "manifest.json").read_text())
        assert manifest["preprocessing"] == {"kind": lt.CNN_V3_PREPROCESSING, "motionHz": 100}
        assert manifest["window"]["durationMs"] == lt.CNN_V3_WINDOW_MS
        assert manifest["output"]["positiveIndex"] == index
        assert manifest["provenance"]["merged"] == {"pinch": ["ow_pinch"]}
        file = json.loads((bundle / "model.cnn").read_bytes())
        assert (file["version"], file["gate"], file["outputs"]) == (2, {"branch": 2, "channel": 10}, ["nothing", "pinch", "fist"])


def test_examples_kept_on_disk_are_the_ones_kept_in_memory(tmp_path):
    spec = lt.parse_spec(v3_spec(tmp_path))
    recordings = lt.load_spec_recordings(spec)
    in_memory = lt.rotated_copies(spec, recordings, lt.examples(spec, recordings, spec.train))
    rows = lt.ExampleRows(len(spec.feature_names), tmp_path / "store" / "train.f32")
    lt.examples(spec, recordings, spec.train, rows)
    before = rows.labels()
    lt.rotated_copies(spec, recordings, None, rows=rows)
    on_disk = rows.finish()
    assert isinstance(on_disk.x, np.memmap) and on_disk.x.dtype == np.float32
    np.testing.assert_array_equal(np.asarray(on_disk.x), in_memory.x)
    np.testing.assert_array_equal(on_disk.y, in_memory.y)
    assert on_disk.groups.tolist() == in_memory.groups.tolist() and on_disk.kinds == in_memory.kinds
    np.testing.assert_array_equal(on_disk.decisions, in_memory.decisions)
    assert before.y.shape[0] < on_disk.y.shape[0], "the rotated copies were added"


def test_a_v3_network_trains_on_the_rows_it_is_given_reading_only_those(tmp_path, monkeypatch):
    monkeypatch.setattr(cnn_v3, "MEMBERS", 1)
    rng = np.random.default_rng(0)
    x = rng.uniform(0, 1, (300, 11 * 150)).astype(np.float32)
    x.reshape(300, 11, 150)[:, 10] = 1.0
    path = tmp_path / "x.f32"
    x.tofile(path)
    mapped = np.memmap(path, dtype=np.float32, mode="r", shape=x.shape)
    y = rng.integers(0, 3, 300)
    read = []
    original = cnn_v3._train

    def spy(net, x, y, rng, epochs, rows=None):
        read.append(None if rows is None else np.asarray(rows))
        return original(net, x, y, rng, epochs, rows)

    monkeypatch.setattr(cnn_v3, "_train", spy)
    model = cnn_v3.fit(mapped, y, 1, ("a", "b"), epochs=1, rows=np.arange(0, 300, 2))
    assert read[0].tolist() == list(range(0, 300, 2))
    p = model.predict_proba(mapped)
    np.testing.assert_allclose(cnn_v3.predict(cnn_v3.to_bytes(model), mapped), p, atol=cnn_v3.PARITY_TOLERANCE)


def test_a_v3_run_leaves_no_examples_on_disk(tmp_path, monkeypatch):
    monkeypatch.setattr(cnn_v3, "MEMBERS", 1)
    monkeypatch.setattr(cnn, "EPOCHS", 1)
    lt.run(v3_spec(tmp_path), tmp_path / "run")
    assert not (tmp_path / "run" / "examples").exists()
