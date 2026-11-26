"""Loads the app's recordings and OpenWatch's clips as 100 Hz motion in the same units (m/s^2 with no gravity, rad/s)."""
import csv, glob, hashlib, os, collections
import numpy as np
APP = os.path.expanduser("~/Library/Application Support/dev.meanotaku.spatial-gesture-control/model-lab/datasets")
OW = os.path.join(os.path.dirname(__file__), "../../../../data/external/openwatch/open_watch_without_augmentations")

def app(prefix):
    p = glob.glob(f"{APP}/{prefix}*/imu.csv")[0]
    t, x, lab = [], [], []
    with open(p) as f:
        for r in csv.DictReader(l for l in f if not l.startswith("#")):
            t.append(int(r["timestamp_ns"]))
            x.append([float(r[k] or "nan") for k in ("accel_x","accel_y","accel_z","gyro_x","gyro_y","gyro_z")])
            lab.append(r.get("manual_label") or r["label"])
    t = np.array(t); x = np.array(x); o = np.argsort(t, kind="stable"); t, x = t[o], x[o]; lab = [lab[i] for i in o]
    s = (t - t[0]) / 1e9
    runs = []; i = 0
    while i < len(lab):
        j = i
        while j + 1 < len(lab) and lab[j + 1] == lab[i]: j += 1
        if lab[i]: runs.append((lab[i], s[i], s[j]))
        i = j + 1
    g = np.arange(0, s[-1], 0.01)
    u = np.column_stack([np.interp(g, s, x[:, c]) for c in range(6)])
    k = np.clip(np.searchsorted(s, g), 1, len(s) - 1)
    ok = (s[k] - s[k - 1]) < 0.25
    return dict(id=prefix, t0=int(t[0]), x=u.astype(np.float32), ok=ok, runs=runs, rate=len(s) / s[-1],
                sha=hashlib.sha1(open(p, "rb").read()).hexdigest()[:8], raw=p)

def openwatch_raw():
    seen = set(); out = []
    for f in sorted(glob.glob(f"{OW}/id_[0-9]*/*/*.csv")):
        b = open(f, "rb").read(); h = hashlib.md5(b).hexdigest()
        if h in seen: continue
        seen.add(h); a = np.genfromtxt(f, delimiter=",", skip_header=1)[:, 1:]
        if not 3000 < np.median(np.linalg.norm(a[:, :3], axis=1)) < 5000: continue
        q = f.split("/"); out.append((q[-3], q[-2], q[-1][:-4].split("(")[0], a))
    return out
