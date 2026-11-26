# CNN v3, step A: offline test (26 November 2026)

Step A of [the CNN v3 design](../../../architecture/cnn-v3-design.md). This is an offline test only, with no app change.
Script: `run.py`. Results: `results.json` (30 cells). `results-quick.json` is a 1-epoch smoke run; ignore its numbers.

## Verdict

**v3 with OpenWatch and a 1.5 s window is worth building.** Compared with v2:

- your snap gains 10–14 points;
- pinch in holds level;
- pinch out loses 3–7 points;
- the model also detects a first set of OpenWatch gestures.

The 1 s window gains more on snap but costs too much pinch out. The 2 s window is worse, because it could use only 135
of the 1,601 OpenWatch clips.

## Set-up

- **Folds.** Two folds of your recordings: A→B and B→A. Each fold also holds out different pinch and everyday-noise
  recordings. 3 seeds per fold. Training uses 20 epochs and 3 members, as in the app.
- **Arms.**
  - `v2`: today's CNN v2, with a 1 s window scaled against 10 s.
  - `v3 1.5`: the v3 model (mask gate, self-scaled window, 40% pulse blanking), trained on your data only.
  - `v3+ow 1.0`, `v3+ow 1.5`, `v3+ow 2.0`: v3 plus OpenWatch.
- **OpenWatch training data.**
  - Snap is one merged output (`snap_fingers` + `ow_snap`); `ow_pinch` is its own output.
  - The other OpenWatch gestures are outputs too, 56 in all.
  - OpenWatch windows have weight 0.5 and rotation of ±20°.
  - 9 OpenWatch people are held out for testing.
- **Scoring your gestures.** Each gesture's threshold is set so that it fires at most 2, 5 or 20 times an hour on the
  held-out everyday noise. The score is the share of held-out gestures caught at that threshold.

## Your gestures: share caught (mean of 3 seeds × 2 folds)

The figures in brackets are the smallest and largest per-seed change against v2.

| Arm | snap ≤2/h | snap ≤5/h | snap ≤20/h | pinch in ≤2/h | pinch in ≤5/h | pinch out ≤2/h | pinch out ≤5/h |
|---|---|---|---|---|---|---|---|
| v2 1 s | 77% | 78% | 84% | 74% | 76% | 70% | 74% |
| v3 1.5 s, yours only | 79% (−2/+4) | 82% (+4/+4) | 89% (+4/+6) | 75% (−2/+3) | 77% (−1/+4) | 70% (−2/+2) | 74% (−3/+3) |
| v3+ow 1 s | **93%** (+13/+20) | **96%** (+15/+20) | 98% | 67% (−12/0) | 69% (−9/0) | **49%** (−27/−18) | 54% (−28/−14) |
| **v3+ow 1.5 s** | **90%** (+10/+14) | **93%** (+12/+18) | 97% | **76%** (−2/+9) | **78%** (0/+7) | 66% (−5/−3) | 69% (−7/−3) |
| v3+ow 2 s | 84% (+5/+8) | 86% (+2/+11) | 93% | 56% (−25/−14) | 60% (−22/−12) | 69% (−3/+2) | 74% (−5/+2) |

What the table shows:

- **Without OpenWatch, v3 is as good as v2.** The mask gate and the self-scaled window cost nothing, and snap gains a
  little.
- **The snap gain comes from fold A→B.** At ≤5/h, A→B rises from 54% (v2) to 83% (v3+ow 1.5 s). B→A was already 95–100%.
- **Pinch out loses some with OpenWatch.** A likely cause, not yet checked, is `ow_pinch`: it is a quick pinch and
  release, so it competes with pinch out in the softmax.

### Live snaps (8 per run; 16 per seed across both folds), at ≤2/5/20 an hour

| Arm | Seed 0 | Seed 1 | Seed 2 | False activations in the live session, all 6 runs |
|---|---|---|---|---|
| v2 | 5 / 5 / 5 | 5 / 5 / 5 | 5 / 5 / 5 | 12 / 12 / 12 |
| v3+ow 1 s | 14 / 13 / 11 | 14 / 13 / 14 | 14 / 16 / 14 | 21 / 23 / 23 |
| v3+ow 1.5 s | 8 / 8 / 8 | 13 / 8 / 11 | 16 / 15 / 16 | 13 / 18 / 25 |
| v3+ow 2 s | 2 / 2 / 2 | 2 / 5 / 2 | 4 / 6 / 5 | 0 / 2 / 8 |

The live session is about 2 minutes long and holds 8 snaps. The extra live false activations with OpenWatch are a warning
to check in step D.

## OpenWatch gestures on the 9 unseen people

Top-1 means the right gesture scored highest out of all of them, 0.15–0.35 s after the jolt.

| Window | Top-1 | Clips per run | Gestures at 50% or more | Gestures never right |
|---|---|---|---|---|
| 1 s | 34% (1,103 of 3,264) | 544 | 9 of 56 | 26 |
| 1.5 s | 34% (1,075 of 3,186) | 531 | 7 of 55 | 25 |
| 2 s | 20% (38 of 186) | 31 | 4 of 19 | 11 |

Picking 1 of 56 gestures at random would be right about 2% of the time.

At 1.5 s:

- **Best gestures:**
  - `ow_double_snap`: 84%
  - `ow_rotate_in`: 73%
  - `thumbs_up`: 56%
  - `double_pinch`: 55%
  - `ow_double_clench`: 52%
  - `ow_flex`: 51%
  - `ow_double_spread`: 50%
  - merged snap: 47%
- **Worst:** `ow_pinch` was right 5% of the time (13% at 1 s), so it is almost never recognised.
- **False activations on your noise:** together, the OpenWatch gesture outputs fired **0 times an hour** on your
  held-out noise, even at a threshold of 0.9. This is good if it holds up. But it may mean the model learnt "this is not
  OpenWatch" from your data. If so, those outputs would also stay quiet when you make the gesture. Only step D, your own
  recordings of these gestures, can tell.

## Limits

- **Optimistic thresholds.** Each threshold was picked on the same noise it is scored on.
- **One wearer, a small live check.** All your data is from one person, and the live check has only 8 snaps.
- **Few seeds.** 3 seeds and 2 folds. Snap fold B→A is close to 100%, so most of the snap difference rests on one fold.
- **Estimated labels.** OpenWatch event times are estimated from the motion jolt, not hand-labelled.
- **Different hardware.** OpenWatch used a different watch, worn differently. None of its gestures has been tested on your
  wrist.
- **The 2 s window was starved.** Few OpenWatch clips leave 2 s before the gesture, so it saw almost no OpenWatch data.

## Next

- **B: label column per group**, as designed.
- **C: CNN v3 in the app**, with a 1.5 s window. It is worth trying `ow_pinch` merged into pinch in, or left out, to win
  back pinch out.
- **D: record a sealed test of your own** of 10–20 per OpenWatch gesture before any recipe uses it.
