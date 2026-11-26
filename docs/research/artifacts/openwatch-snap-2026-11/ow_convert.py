"""Turns OpenWatch (CC BY 4.0) into Model Lab recording folders: one per person, clips end to end with 1 s gaps."""
import sys, os, json, collections, numpy as np
sys.path.insert(0, sys.argv[1]); import data
out = sys.argv[2]; os.makedirs(out, exist_ok=True)
MAP = {"snap": "snap_fingers", "pinch": "pinch", "double_pinch": "double_pinch", "thumbs_up": "thumbs_up"}
# Mapped momentary gestures get a span around the jolt, sized like the user's own labels; everything else the whole clip.
SPAN = {"snap_fingers": (-.35, .45), "pinch": (-.18, .18), "double_pinch": (-.5, .5)}
by = collections.defaultdict(list)
for p, pos, n, a in data.openwatch_raw(): by[p].append((pos, n, a))
labels = set()
for p, clips in sorted(by.items(), key=lambda kv: int(kv[0][3:])):
    clips.sort(key=lambda c: (c[0], c[1])); imu = []; ppg = []; t = 10**12; seq = 0
    for pos, n, a in clips:
        acc = a[:, :3] / 4096 * 9.81
        k = np.ones(101) / 101; pad = np.pad(acc, ((50, 50), (0, 0)), mode="edge")
        lin = acc - np.column_stack([np.convolve(pad[:, c], k, "valid") for c in range(3)])  # no gravity, like the watch's
        gyr = a[:, 3:6] / 16.4 * np.pi / 180
        lab = MAP.get(n, "ow_" + n); labels.add(lab)
        j = np.convolve(np.linalg.norm(np.diff(acc, axis=0), axis=1), np.ones(5) / 5, "same"); jolt = (100 + int(np.argmax(j[100:220]))) / 100
        lo, hi = (jolt + SPAN[lab][0], jolt + SPAN[lab][1]) if lab in SPAN else (0, 9)
        for i in range(len(a)):
            s = i / 100; seq += 1; L = lab if lo <= s <= hi else ""
            imu.append(f"{t + i*10_000_000},{seq}," + ",".join(f"{v:.6g}" for v in (*lin[i], *gyr[i])) + f",,,,,{L},")
        t += (len(a) + 100) * 10_000_000
    d = os.path.join(out, f"openwatch-{p}"); os.makedirs(d, exist_ok=True)
    head = ["# context.source: OpenWatch dataset (CC BY 4.0), converted", f"# context.person: {p}",
            f"# context.clips: {len(clips)} clips of 3 s, 1 s apart",
            "# context.ppg: none (OpenWatch keeps only a once-a-second pulse mean)",
            "# context.labels: snap, pinch and double pinch around the jolt; other gestures cover the whole clip"]
    open(f"{d}/imu.csv", "w").write("\n".join(head + ["timestamp_ns,sequence,accel_x,accel_y,accel_z,gyro_x,gyro_y,gyro_z,quat_w,quat_x,quat_y,quat_z,label,manual_label"] + imu) + "\n")
    open(f"{d}/ppg.csv", "w").write("\n".join(head + ["timestamp_ns,sequence,ppg_green,ppg_red,ppg_ir,contact_quality,label,manual_label"] + ppg) + "\n")
new = sorted(l for l in labels if l.startswith("ow_"))
open(os.path.join(out, "..", "ow_labels.txt"), "w").write(";".join(f"{l}:OpenWatch {l[3:].replace('_',' ')}:From the OpenWatch dataset; the label covers the whole 3 s clip" for l in new))
print(len(by), "people;", len(new), "new labels;", sorted(labels - set(new)))
