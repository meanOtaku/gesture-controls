# CNN v3: one model from your recordings and other people's

Status: **design, decisions agreed 26 November 2026**. Step A (offline test) is done: see
[its report](../research/artifacts/cnn-v3-step-a-2026-11/README.md). Step B (label column per group) and most of step C (CNN v3 in the app) are built.

## Goal

Train one multi-gesture CNN on two kinds of data:

- your hand-labelled recordings, with motion and pulse;
- other people's recordings, such as OpenWatch, often motion only.

It should detect **every gesture you select**, including OpenWatch gestures you have never recorded, next to snap and
pinch. CNN v3 is a new model type, built like v2 with the changes below. Nothing existing is replaced: `ae0a22bf` and
every trained model stay as they are.

## What stops this today, and the v3 answer

| Problem today | v3 | Section |
|---|---|---|
| A decision with no pulse is a row of NaN, so it is skipped | A pulse-present input gates the pulse branch | 1 |
| Each decision is scaled against the last 10 s with no gap; OpenWatch clips are 3 s | A 1.5 s window scaled against itself | 2 |
| `manual_label` wins over `label` for every recording, whatever its group | Each group sets which label column it trains from | 3 |
| The runtime allows at most 6 gestures per model | No such limit for v3: one output for each selected gesture | 4 |
| The same gesture from two sources has two labels | A project merges labels into one output | 4 |
| The model can learn the source instead of the gesture | Pulse blanking, balanced batches, rotation | 5 |

## 1. Missing pulse: a mask gate

v2 has one branch per sensor (accelerometer with its jerk envelope, gyroscope, pulse). It already blanks the pulse in 15%
of training windows. v3 adds three things:

- **An extra input channel, `pulse_present`**: 1 where the pulse was measured, 0 where it is missing. A missing pulse is
  set to 0 after scaling, the same value blanking uses.
- **The pulse branch's output is multiplied by `pulse_present`** before it joins the other branches. With no pulse, the
  model works from motion only, never from made-up pulse.
- **Blanking rises to about 40% of your own windows.** Then "no pulse" also happens in your data, and it cannot be used to
  recognise OpenWatch.

Live, the mask is 1 while the watch reports pulse. It can be 0 when the watch reports poor contact.

## 2. The window: 1.5 s, scaled against itself

v1 and v2 read 1 s and scale it against the last 10 s. v3 takes OpenWatch's approach, **scaling each window against
itself**: the median and spread of the window's own ticks. A short clip is then as usable as a long recording.

The window is **1.5 s, not OpenWatch's whole 3 s clip**:

- In every OpenWatch clip the gesture sits at about 1.5 s.
- A model trained on whole 3 s clips recognises a gesture only once it is in the middle of the window. Live, it would
  fire about 1.5 s late.
- v3 trains with the gesture 0.15–0.35 s before the window's end, as the earlier OpenWatch test did, so live it fires
  about as soon as v2.
- 1.5 s is the longest window that still fits before the gesture in an OpenWatch clip.

The window length is a named constant, so the offline test (step A) can try 1, 1.5 and 2 s. A pinch hold longer than
1.5 s is still seen, because the window slides with time. Clips stay separate segments: the 1 s gaps between them are
never bridged.

## 3. Label column per group

Each group in the Recordings tab says **which label column it trains from**. It is an order: use the first column, and
fall back to the next one where the first is blank.

| Group | Columns, in order |
|---|---|
| Manual Verified | hand-labelled (`manual_label`), then recorded (`label`) |
| openwatch | recorded (`label`) |
| Any other group, or a recording in no group | **recorded (`label`)**, the default |

"Hand-labelled" keeps its fallback because the Labelling page saves a hand label only on the rows you changed. On
26 November, Manual Verified held about 865,000 labelled rows with only the recorded label and about 90,000 with a hand
label. "Hand-labelled only" would drop most of that group's labels.

- **More label columns later.** The format can take more, such as `label_camera` or `label_motion`, each choosable in the
  order.
- **A blank cell.** A row blank in every chosen column is unlabelled. A hand label of "no label" (`NO_LABEL`) still
  clears the row, as today.
- **Where it lives.** The setting is kept in `model-lab/groups.json`. Each training run's snapshot saves it, so a model
  can always be traced back to its labels.
- **What it changes.** Recordings outside Manual Verified that have hand labels would train from recorded labels unless
  their group says otherwise. Model Lab lists those groups before the first v3 training.
- **Sealed tests.** A recording in a sealed test is never trained on, whatever its group says.

## 4. Outputs: every selected gesture, with merging

- **Outputs.** A v3 project lists the gestures it detects. There is one softmax output for each, plus "nothing". There is
  no 6-gesture limit: `MAX_GESTURES` in the runtime stays for v2, and v3 has its own, much higher limit.
- **Merging.** A project can merge several labels into one output. **snap = `snap_fingers` + `ow_snap`**: one gesture, two
  sources. If they were two outputs, the model would have to tell the same snap apart by whose watch recorded it, and it
  would learn the source.
- **Separate outputs.** `ow_pinch` stays its own output. OpenWatch's pinch is a quick tap, unlike your pinch in, hold and
  out, which keep their phases.
- **Negatives.** A gesture that is not selected still trains, as "not one of mine".
- **Thresholds and false activations.** Each output gets its own threshold. Only gestures used by a recipe act; the
  others only compete in the softmax. Each recipe gesture adds false activations, so Model Lab shows false activations an
  hour per gesture on your everyday noise.

## 5. Keeping the model honest

- **Balance by source in each batch**, so 2,145 OpenWatch clips cannot outweigh your recordings. Merged snap is in both
  sources, which helps the model link them.
- **Rotation augmentation** of about ±20°. OpenWatch used its own custom watch, worn differently from your Galaxy Watch.
- **Your everyday noise stays the main negative.** OpenWatch has none, so false activations are only measured on yours.
- **Evaluation by source, separately**:
  - your gestures on your held-out sessions;
  - OpenWatch gestures on OpenWatch people never trained on;
  - false activations an hour on your held-out everyday noise.

## What OpenWatch cannot tell you

A gesture learnt only from other people is untested on **your** wrist. Model Lab shows "not tested on you" for it until
you record a sealed test of 10–20 of your own. Static poses such as peace or thumbs up are found by the movement into
them, not by the hand holding still.

## Data changes made so far (26 November)

- OpenWatch is imported as 46 recordings in the group "openwatch".
- Its snap and pinch were renamed `ow_snap` and `ow_pinch` (7,640 rows); `double_pinch` and `thumbs_up` stay mapped to
  yours.
- The other 55 OpenWatch gestures are `ow_*` labels.
- Backups are in the app's model-lab folder, ending `.before-openwatch-2026-11-26` and `.before-ow-rename-2026-11-26`.

## How it fits the app

| Part | Change |
|---|---|
| Trainer (`tools/label-trainer`) | New `cnn_v3.py`: v2's branches and training, plus the mask gate, the 1.5 s self-scaled window, label columns per group, merged outputs, per-source batches. Backend `ppg-imu-cnn-v3` |
| Input code (Python and `crates/label-inference`) | The v3 input: 1.5 s scaled against itself, the jerk envelope and `pulse_present`, kept equal by shared cases |
| Runtime (`crates/label-inference`) | Reads the v3 file (`ppg-imu-cnn-branches` version 2, with the gate and many outputs) |
| Desktop (`label_training.rs`) | v3 added to `method_named` **and** `TRAINED_BACKENDS`. Otherwise the start-up purge deletes its models, as it did CNN v2's on 15 November |
| Model Lab UI | "CNN v3" as a trainer; the label-column setting on each group; gesture picking and merging in a project; per-source results; "not tested on you" |
| Recipes | Any v3 output can drive a recipe, like a v2 gesture |

## Steps, each one stopping for your go-ahead

- **A. Offline test**, in `docs/research/artifacts/`, with no app change:
  - v3 against v2 on your snap and pinch, with and without OpenWatch;
  - windows of 1, 1.5 and 2 s;
  - OpenWatch gestures scored on unseen OpenWatch people.
- **B. Label column per group** in the Recordings tab and the training snapshot. Built:
  - `group_settings.rs` keeps `groups.json`;
  - each run's `spec.json` has `labelColumns` per recording;
  - the trainer reads rows with `csv_io.label_from`;
  - each group in the Recordings tab has a "Trains from" choice.
  Until anything is saved, Manual Verified trains from hand labels, then recorded, and every other group from recorded.
- **C. CNN v3** in the trainer, the input code, the runtime and Model Lab, with tests and a parity fixture. Built:
  - trainer: `cnn_v3.py`, `cnn_input.inputs_v3`, backend `ppg-imu-cnn-v3`, `merge` in the spec, decisions on a 25 Hz motion
    grid where a recording has no pulse, a rotated copy of each such recording, weight 0.5 for windows with no pulse;
  - runtime: `inputs_v3` in `pinch-inference`, `ModelKind::CnnV3`, the gated version 2 file (up to 64 gestures), the shared
    input cases and the `ppg_imu_cnn_v3_bundle` fixture;
  - desktop: in `method_named` and `TRAINED_BACKENDS`, 2 to 64 gestures, merging checked;
  - Model Lab: "CNN v3" in Train, more than six gestures, "Also learn each gesture from" for merging.
  Not built yet: results by source (your sessions, unseen OpenWatch people) and the "not tested on you" mark. Every
  OpenWatch label was moved around its clip's jolt on 26 November so the positives land on the gesture.
- **D. A sealed test of 10–20 of each new gesture, recorded yourself**, before a recipe uses it.
