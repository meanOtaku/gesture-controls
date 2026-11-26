# Does OpenWatch help a snap model?

Offline test, 25-26 November 2026. **Verdict: not enough to use it.** It helps a model with only
5 training snaps on one of the two session splits, and changes little with 20 or more.

## Setup

- A small motion-only CNN (1 s at 100 Hz), not the app's CNN: that one needs about 11 s of history
  and three pulse channels, which OpenWatch's 3 s clips don't have.
- `ours`: our recordings only. `pretrained`: body pretrained on OpenWatch's 59 classes.
  `mixed`: OpenWatch snaps added as positives and its other gestures as negatives.
- Train on session A (100 snaps), test on B (70), then the reverse. 5, 20 or all snaps; 5 seeds.
- `live` is 12 snaps from recordings of live misses, never trained on (the same 12 in both directions).
- OpenWatch: CC BY 4.0, in `data/external/openwatch/` (not committed). 2,145 clips, 46 people after
  removing duplicates and clips with unexpected units. On 9 unseen people, 59-class accuracy was 0.369
  and snap recall 0.556.

## Results

Mean over both directions and 5 seeds: snaps caught / live snaps caught / false activations an hour on
the held-out pinch recordings.

| Everyday limit | Training snaps | ours | pretrained | mixed |
|---|---|---|---|---|
| 2/h | 5 | 88.0% / 88.3% / 11 | 94.5% / 98.3% / 3 | 97.4% / 93.3% / 0 |
| 2/h | 20 | 95.8% / 95.0% / 1 | 97.3% / 96.7% / 2 | 97.8% / 91.7% / 1 |
| 2/h | all | 94.0% / 91.7% / 3 | 97.1% / 97.5% / 1 | 95.5% / 91.7% / 1 |
| 5/h | 5 | 94.2% / 91.7% / 14 | 95.2% / 95.0% / 5 | 97.9% / 91.7% / 3 |
| 5/h | 20 | 98.4% / 91.7% / 5 | 97.8% / 92.5% / 4 | 98.4% / 90.0% / 3 |
| 5/h | all | 98.8% / 90.8% / 7 | 98.5% / 93.3% / 9 | 98.7% / 90.0% / 6 |
| 20/h | 5 | 97.9% / 90.0% / 32 | 96.6% / 91.7% / 25 | 98.5% / 88.3% / 17 |
| 20/h | 20 | 98.9% / 89.2% / 37 | 97.9% / 87.5% / 23 | 98.6% / 90.0% / 15 |
| 20/h | all | 99.3% / 90.0% / 50 | 98.9% / 84.2% / 41 | 99.3% / 86.7% / 21 |

The directions disagree. At 2/h with all snaps, A->B goes from 98.6% to 96.3% (both OpenWatch arms),
while B->A goes from 90.8% to 97.6% / 95.0%, mostly from one seed (+29 points for pretrained).
The 88% at 5 snaps is also B->A: one seed there gains 60 points in both arms.
The steadiest gain is fewer false activations on pinches with `mixed`, at the 20/h limit.

## Limits

- Cut-offs are picked on the test everyday noise. The numbers compare arms at a matched rate;
  they are not performance to expect live.
- One wearer, two snap sessions, 12 live snaps, 5 seeds. One live snap is 8 points.
- Everyday noise is 0.78 h per direction, so the 2/h limit allows one event, 5/h three and 20/h fifteen.
  Pinch test time is about 0.35 h per direction, so one false activation there is about 3/h.
- Windows are aligned on the jolt, and the network is not the app's. Nothing here tests live use.
- The gyroscope scale was inferred from the data (gravity fit R² 0.32), and the pulse is unused.

Run: `tools/label-trainer/.venv/bin/python -u run.py 5` (about 2 h). Needs the private recordings.
