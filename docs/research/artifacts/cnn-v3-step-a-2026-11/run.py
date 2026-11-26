"""CNN v3, step A (docs/architecture/cnn-v3-design.md): v3 against the trainer's own v2, on your snap and pinch, with and
without OpenWatch, at 1, 1.5 and 2 s windows; OpenWatch gestures scored on OpenWatch people never trained on.

Run: tools/label-trainer/.venv/bin/python -u docs/research/artifacts/cnn-v3-step-a-2026-11/run.py SEEDS [EPOCHS]
Writes results.json next to it after each cell. See README.md.
"""
from __future__ import annotations

import itertools, json, sys, time
from pathlib import Path

import numpy as np, torch
from torch import nn

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "tools/label-trainer/src"))
sys.path.insert(0, str(ROOT / "docs/research/artifacts/openwatch-snap-2026-11"))
from label_trainer import cnn, cnn_input, cnn_v2, csv_io, label_train, ppg_onset  # noqa: E402
import data  # noqa: E402  (OpenWatch loader from the first test)

HERE = Path(__file__).parent
APP = Path(data.APP)
DEV = cnn.device()
ms = 1_000_000

# ---- recordings: the same splits as the OpenWatch snap test ----
A = "d6600889 74803bf6 e186a56e 6e951951 b780a0dc".split(); B = "faa74035 69838963 f5d093f4 80f29f96".split()
LIVE = "526ddac3 fa037033 25e8b77a".split()
N1 = "a9508252 72f5fc5c".split(); N2 = "a41192e9 c9fd5996 200a88ea".split()
PIN = "0913b2a9 1707dc52 1a92f329 2c295232 426db664 47b41a96 5be1c51f 80517c57 8ed9fd23 9d150228 a37a1e96 a842ec17 b0aef199 b27c4030 c8fd9490 d8d2bf2d e5c2c3d1 ef0cedcb".split()
OURS = ("pinch_in", "pinch_hold", "pinch_out", "snap")
SOURCE_OF = {"snap_fingers": "snap"}          # our label -> output (snap_fingers + ow_snap = one snap output)


def load(prefix):
    path = next(APP.glob(prefix + "*"))
    r = csv_io.load_recording(path)
    pts, pulse = label_train.pulse_of(r); mts, motion = label_train.motion_of(r)
    held = [(s, e, SOURCE_OF.get(l, l)) for s, e, l in ppg_onset.holds(r.timestamps_ns, r.raw_labels)]
    return dict(id=prefix, pts=pts, pulse=pulse, mts=mts, motion=motion, held=held, t0=int(r.timestamps_ns[0]),
                hours=(int(r.timestamps_ns[-1]) - int(r.timestamps_ns[0])) / 3.6e12)


R = {i: load(i) for i in A + B + LIVE + N1 + N2 + PIN}
PIN.sort(key=lambda i: R[i]["t0"]); P1, P2 = PIN[:9], PIN[9:]


def y_of(rec, d, classes):
    """The trainer's multi-gesture labels (`label_train.cnn_examples`): i + 1 where gesture i starts, -1 left out."""
    each = [cnn.labels(d, [s for s, _, l in rec["held"] if l == g], []) for g in classes]
    y = np.zeros(len(d), dtype=np.int64)
    for ys in each: y[ys < 0] = -1
    for i, ys in enumerate(each): y[ys == 1] = i + 1
    return y


# ---- v3 inputs: the window scaled against itself, jerk envelope, pulse and pulse_present ----
def v3_grid(window_s):
    n = int(round(window_s * 100))
    return cnn_input.Grid(10 * ms, n, 1, 30, 50)


def v3_inputs(mts, motion, pts, pulse, d, g):
    """(decisions, 11, ticks) float32, NaN rows where the motion has a gap; pulse None = motion only."""
    out = np.full((len(d), 11, g.window), np.nan, np.float32)
    ok = cnn_input._gap_free(mts, d, g)
    if pulse is not None: ok &= cnn_input._gap_free(pts, d, g)
    for s in range(0, len(d), 2048):
        part = slice(s, s + 2048); dd = d[part]
        mg = cnn_input._held(mts, motion, dd, g)
        good = np.isfinite(mg).all(axis=(1, 2))
        m = cnn_input._median_scaled(np.nan_to_num(mg), False, None, g)
        env = cnn_input._median_scaled_floor(cnn_input._envelope_grid(np.nan_to_num(mg), 100),
                                             np.array([cnn_input.ENVELOPE_FLOOR_PER_HZ * 100]), np.zeros(mg.shape[:2], bool), g)
        if pulse is not None:
            pg = cnn_input._held(pts, pulse, dd, g); good &= np.isfinite(pg).all(axis=(1, 2))
            p = cnn_input._median_scaled(np.nan_to_num(pg), True, None, g); mask = np.ones((len(dd), g.window, 1))
        else:
            p = np.full((len(dd), g.window, 3), 0.5); mask = np.zeros((len(dd), g.window, 1))
        x = np.concatenate([m, p, env, mask], axis=2).transpose(0, 2, 1).astype(np.float32)
        x[~(good & ok[part])] = np.nan
        out[part] = x
    return out


_CACHE = {}


def rec_inputs(i, window_s, v2):
    """A recording's inputs at each pulse sample (cached: every arm and seed scores the same decisions)."""
    key = (i, window_s, v2)
    if any(k[1:] != key[1:] for k in _CACHE):   # one input kind at a time: they do not all fit in memory
        _CACHE.clear()
    if key not in _CACHE:
        r = R[i]; d = r["pts"]
        _CACHE[key] = (cnn_input.inputs(r["mts"], r["motion"], r["pts"], r["pulse"], d, hz=100, envelope=True).astype(np.float32) if v2
                       else v3_inputs(r["mts"], r["motion"], r["pts"], r["pulse"], d, v3_grid(window_s)))
    return _CACHE[key]


def ours_examples(ids, classes, window_s, v2=False):
    xs, ys = [], []
    for i in ids:
        r = R[i]; d = r["pts"]; y = y_of(r, d, classes)
        x = rec_inputs(i, window_s, v2)
        ok = np.isfinite(x).reshape(len(d), -1).all(1) & (y >= 0); xs.append(x[ok])
        ys.append(y[ok])
    return np.concatenate(xs), np.concatenate(ys)


def stream(score_fn, i, window_s, v2):
    r = R[i]; d = r["pts"]
    x = rec_inputs(i, window_s, v2)
    good = np.isfinite(x).reshape(len(d), -1).all(1)
    p = np.zeros((len(d), score_fn.width)); p[good] = score_fn(x[good]); p[~good] = 0
    return (d - d[0]) / 1e9, p, [((s - d[0]) / 1e9, (e - d[0]) / 1e9, l) for s, e, l in r["held"]]


# ---- OpenWatch clips as 100 Hz motion with no pulse, the gesture near the window's end ----
def ow_clips():
    out = []
    for person, pos, name, a in data.openwatch_raw():
        acc = a[:, :3] / 4096 * 9.81
        pad = np.pad(acc, ((50, 50), (0, 0)), mode="edge"); k = np.ones(101) / 101
        lin = acc - np.column_stack([np.convolve(pad[:, c], k, "valid") for c in range(3)])
        gyr = a[:, 3:6] / 16.4 * np.pi / 180
        j = np.convolve(np.linalg.norm(np.diff(acc, axis=0), axis=1), np.ones(5) / 5, "same")
        jolt = (100 + int(np.argmax(j[100:220]))) / 100
        label = {"snap": "snap", "pinch": "ow_pinch"}.get(name, name if name in ("double_pinch", "thumbs_up") else "ow_" + name)
        out.append(dict(person=person, label=label, motion=np.concatenate([lin, gyr], 1), jolt=jolt))
    return out


OW = ow_clips()
OW_LABELS = sorted({c["label"] for c in OW} - set(OURS))
CLASSES_MIX = OURS + tuple(OW_LABELS)
people = sorted({c["person"] for c in OW}); HOLD = set(np.random.default_rng(0).choice(people, 9, replace=False).tolist())


def rotate(m, rng, deg=20):
    v = rng.normal(size=3); v /= np.linalg.norm(v); a = np.radians(rng.uniform(-deg, deg))
    K = np.array([[0, -v[2], v[1]], [v[2], 0, -v[0]], [-v[1], v[0], 0]]); M = np.eye(3) + np.sin(a) * K + (1 - np.cos(a)) * K @ K
    return np.concatenate([m[:, :3] @ M.T, m[:, 3:] @ M.T], 1)


def ow_examples(clips, classes, window_s, rng, copies=2, ends=(0.15, 0.2, 0.25, 0.3, 0.35)):
    """Positives at decisions 0.15-0.35 s after the jolt, as the trainer's 0.4-0.6 s after a label start; a clip too short
    for the window before them gives none (counted)."""
    g = v3_grid(window_s); xs, ys, used = [], [], 0
    for c in clips:
        ts = np.arange(len(c["motion"]), dtype=np.int64) * 10 * ms
        d = np.array([int(round((c["jolt"] + e) * 100)) * 10 * ms for e in ends], dtype=np.int64)
        d = d[(d >= (g.window - 1) * 10 * ms) & (d <= ts[-1])]
        if not len(d): continue
        used += 1
        for k in range(copies):
            m = c["motion"] if k == 0 else rotate(c["motion"], rng)
            xs.append(v3_inputs(ts, m, None, None, d, g)); ys += [classes.index(c["label"]) + 1] * len(d)
    return np.concatenate(xs), np.array(ys), used


# ---- the v3 network: v2's branches, the pulse branch gated by pulse_present ----
GROUPS3 = ((0, 1, 2, 9), (3, 4, 5), (6, 7, 8))


def v3_net(outputs):
    def stack(c_in, layers):
        out = []
        for width, dil in layers:
            out += [nn.Conv1d(c_in, width, cnn.KERNEL, padding=dil * (cnn.KERNEL - 1) // 2, dilation=dil), nn.BatchNorm1d(width), nn.ReLU()]
            c_in = width
        return nn.Sequential(*out), c_in

    class Net(nn.Module):
        def __init__(s):
            super().__init__()
            made = [stack(len(g), cnn_v2.BRANCH) for g in GROUPS3]
            s.branches = nn.ModuleList([m for m, _ in made]); joined = sum(c for _, c in made)
            s.shared, c = stack(joined, cnn_v2.SHARED)
            s.head = nn.Sequential(nn.Linear(2 * joined + 2 * c, cnn.HIDDEN), nn.ReLU(), nn.Dropout(0.2), nn.Linear(cnn.HIDDEN, outputs))

        def forward(s, x):
            mask = x[:, 10:11, :1]                                    # (n, 1, 1): pulse measured or not
            maps = [b(x[:, list(g), :]) for b, g in zip(s.branches, GROUPS3)]
            maps[2] = maps[2] * mask                                  # no pulse: the pulse branch says nothing
            h = s.shared(torch.cat(maps, 1))
            pooled = [torch.cat([m.amax(2), m.mean(2)], 1) for m in maps] + [torch.cat([h.amax(2), h.mean(2)], 1)]
            return s.head(torch.cat(pooled, 1))
    return Net()


def v3_augment(x, gen, ours, blank_share=0.4):
    """v2's augmentation (size, noise, warping, 40 ms shift) on the ten signal channels; the pulse blanked in
    `blank_share` of our windows, with pulse_present set to 0 (OpenWatch's are blank already)."""
    sig, mask = x[:, :10], x[:, 10:].clone()
    lg = torch.logit(sig.clamp(1e-5, 1 - 1e-5)); n, ch, t = lg.shape
    lo, hi = cnn.AUGMENT_SCALE
    lg = lg * torch.empty(n, ch, 1, device=lg.device).uniform_(lo, hi, generator=gen)
    lg = lg + cnn.AUGMENT_NOISE * torch.randn(lg.shape, device=lg.device, generator=gen)
    lg = lg * cnn_v2._smooth_curves(n, ch, t, cnn_v2.MAGNITUDE_WARP, gen, lg.device)
    speed = cnn_v2._smooth_curves(n, 1, t, cnn_v2.TIME_WARP, gen, lg.device).clamp(0.3, 3.0)[:, 0, :]
    pos = torch.cumsum(speed, 1); pos = (pos - pos[:, :1]) / (pos[:, -1:] - pos[:, :1]).clamp_min(1e-6) * (t - 1)
    lg = torch.gather(lg, 2, pos.round().long().clamp(0, t - 1)[:, None, :].expand(-1, ch, -1))
    most = round(cnn.AUGMENT_SHIFT_MS / 10)          # 10 ms ticks
    sh = torch.randint(-most, most + 1, (n,), device=lg.device, generator=gen)
    src = (torch.arange(t, device=lg.device)[None, :] - sh[:, None]).clamp(0, t - 1)
    lg = torch.gather(lg, 2, src[:, None, :].expand(-1, ch, -1))
    blank = (torch.rand(n, device=lg.device, generator=gen) < blank_share) & ours
    lg[blank, 6:9, :] = 0.0; mask[blank] = 0.0
    return torch.cat([torch.sigmoid(lg), mask], 1)


def v3_fit(x, y, ours, weight, classes, seed, epochs):
    """Like `cnn_v2.fit` for a multi-gesture network: MEMBERS networks, cosine schedule, rare gestures weighted up to
    MAX_POSITIVE_WEIGHT; plus per-window weights (OpenWatch's) and source-aware blanking."""
    rng = np.random.default_rng(seed)
    neg = np.flatnonzero(y == 0)
    if len(neg) > cnn.MAX_NEGATIVES:
        keep = np.sort(np.concatenate([np.flatnonzero(y >= 1), rng.choice(neg, cnn.MAX_NEGATIVES, replace=False)]))
        x, y, ours, weight = x[keep], y[keep], ours[keep], weight[keep]
    X = torch.from_numpy(x).to(DEV); Y = torch.from_numpy(y).to(DEV); O = torch.from_numpy(ours).to(DEV); W = torch.from_numpy(weight.astype(np.float32)).to(DEV)
    counts = np.bincount(y, minlength=len(classes) + 1).astype(float)
    cw = torch.tensor([1.0] + [min(cnn.MAX_POSITIVE_WEIGHT, counts[0] / max(1.0, c)) for c in counts[1:]], dtype=torch.float32, device=DEV)
    nets = []
    for member in range(cnn_v2.MEMBERS):
        torch.manual_seed(seed + member); net = v3_net(len(classes) + 1).to(DEV)
        opt = torch.optim.Adam(net.parameters(), lr=cnn.LEARNING_RATE, weight_decay=cnn.WEIGHT_DECAY)
        sch = torch.optim.lr_scheduler.CosineAnnealingLR(opt, max(1, epochs * ((len(y) + cnn.BATCH - 1) // cnn.BATCH)))
        gen = torch.Generator(device=DEV).manual_seed(seed * 1000 + member); r = np.random.default_rng(seed + member)
        for _ in range(epochs):
            net.train(); order = torch.from_numpy(r.permutation(len(y))).to(DEV)
            for b in range(0, len(order), cnn.BATCH):
                pick = order[b:b + cnn.BATCH]
                if len(pick) < 2: continue
                loss = (nn.functional.cross_entropy(net(v3_augment(X[pick], gen, O[pick])), Y[pick], weight=cw, reduction="none") * W[pick]).sum() / (cw[Y[pick]] * W[pick]).sum()
                opt.zero_grad(); loss.backward(); opt.step(); sch.step()
        nets.append(net.eval())

    def score(xx):
        p = 0
        with torch.no_grad():
            for net in nets:
                p = p + np.concatenate([torch.softmax(net(torch.from_numpy(xx[i:i + 4096]).to(DEV)), 1).cpu().numpy() for i in range(0, len(xx), 4096)])
        return p / len(nets)
    score.width = len(classes) + 1
    return score


def v2_fit(x, y, classes, seed, epochs):
    model = cnn_v2.fit(x, y, seed, epochs=epochs, classes=classes)
    f = lambda xx: model.predict_proba(xx.reshape(len(xx), -1))  # noqa: E731
    f.width = len(classes) + 1
    return f


# ---- scoring ----
def fire(t, s, th):
    out = []; last = -9.0
    for k in np.flatnonzero(s >= th):
        if t[k] - last >= 1.5: out.append(t[k]); last = t[k]
    return out


def events(streams, ids, col, gesture, th):
    hit = n = fa = 0; hours = 0.0
    for i in ids:
        t, p, held = streams[i]; f = fire(t, p[:, col], th); used = set()
        mine = [(s, e) for s, e, l in held if l == gesture]
        for s, e in mine:
            n += 1; m = [x for x in f if s + 0.1 <= x <= s + 1.2 and x not in used]
            if m: hit += 1; used.add(m[0])
        anyheld = [(s, e) for s, e, l in held if l in OURS]   # a gesture's own time; everyday-noise labels are not
        fa += sum(not any(s - 0.2 <= x <= max(e, s + 1.2) + 0.3 for s, e in anyheld) for x in f); hours += R[i]["hours"]
    return hit, n, fa, hours


def matched(streams, noise, col, gesture, target):
    """Lowest threshold with at most `target` false activations an hour on the test everyday noise (oracle, disclosed)."""
    allp = np.concatenate([streams[i][1][:, col] for i in noise])
    cand = np.unique(np.concatenate([np.quantile(allp, 1 - np.geomspace(1e-2, 1e-7, 50)), np.linspace(0.3, 0.999, 30)]))
    best = 1.01
    for th in cand[::-1]:
        h, n, fa, hrs = events(streams, noise, col, gesture, th)
        if fa / hrs <= target: best = th
        else: break
    return float(best)


def ow_scores(score, clips, classes, window_s):
    """Per held-out OpenWatch clip: top-1 among the gestures at the decision 0.25 s after the jolt (best of 0.15-0.35)."""
    g = v3_grid(window_s); right = total = 0; per = {}
    for c in clips:
        ts = np.arange(len(c["motion"]), dtype=np.int64) * 10 * ms
        d = np.array([int(round((c["jolt"] + e) * 100)) * 10 * ms for e in (0.15, 0.25, 0.35)], dtype=np.int64)
        d = d[(d >= (g.window - 1) * 10 * ms) & (d <= ts[-1])]
        if not len(d): continue
        p = score(v3_inputs(ts, c["motion"], None, None, d, g))[:, 1:].max(0)
        ok = classes[int(np.argmax(p))] == c["label"]; right += ok; total += 1
        a = per.setdefault(c["label"], [0, 0]); a[0] += ok; a[1] += 1
    return right, total, per


def noise_fires(streams, noise, cols, th):
    """False activations an hour on the test everyday noise from all of `cols` together at threshold th."""
    fa = 0; hours = sum(R[i]["hours"] for i in noise)
    for i in noise:
        t, p, _ = streams[i]
        for c in cols: fa += len(fire(t, p[:, c], th))
    return fa / hours


if __name__ == "__main__":
    SEEDS = int(sys.argv[1]); EPOCHS = int(sys.argv[2]) if len(sys.argv) > 2 else cnn.EPOCHS
    QUICK = len(sys.argv) > 3
    out = []; path = HERE / ("results-quick.json" if QUICK else "results.json")
    arms = [("v2", 1.0, False), ("v3", 1.5, False), ("v3+ow", 1.0, True), ("v3+ow", 1.5, True), ("v3+ow", 2.0, True)]
    if QUICK: arms = [("v2", 1.0, False), ("v3+ow", 1.5, True)]
    folds = (("A->B", A + P1 + N1, B, P2, N2), ("B->A", B + P2 + N2, A, P1, N1))
    ow_train = [c for c in OW if c["person"] not in HOLD]; ow_test = [c for c in OW if c["person"] in HOLD]
    for (fold, train_ids, snap_test, pin_test, noise_test), seed, (arm, wsec, mix) in ((f, s, a) for s in range(SEEDS) for a in arms for f in folds):
        t0 = time.time(); v2 = arm == "v2"; classes = CLASSES_MIX if mix else OURS
        x, y = ours_examples(train_ids, classes, wsec, v2=v2)
        info = dict(fold=fold, seed=seed, arm=arm, window=wsec, ours_windows=int(len(y)), ours_pos=int((y > 0).sum()))
        if v2:
            score = v2_fit(x, y, classes, seed, EPOCHS)
        else:
            ours = np.ones(len(y), bool); w = np.ones(len(y))
            if mix:
                xo, yo, used = ow_examples(ow_train, classes, wsec, np.random.default_rng(seed))
                info.update(ow_windows=int(len(yo)), ow_clips_used=used, ow_clips=len(ow_train))
                x = np.concatenate([x, xo]); y = np.concatenate([y, yo]); ours = np.concatenate([ours, np.zeros(len(yo), bool)])
                w = np.concatenate([w, np.full(len(yo), 0.5)])
            score = v3_fit(x, y, ours, w, classes, seed, EPOCHS)
        ids = snap_test + pin_test + noise_test + LIVE
        st = {i: stream(score, i, wsec, v2) for i in ids}
        res = {}
        for gesture in ("snap", "pinch_in", "pinch_out"):
            col = classes.index(gesture) + 1; gset = snap_test + LIVE if gesture == "snap" else pin_test
            for target in (2, 5, 20):
                th = matched(st, noise_test, col, gesture, target)
                res[f"{gesture}@{target}"] = dict(th=th, test=events(st, (snap_test if gesture == "snap" else pin_test), col, gesture, th),
                                                  live=events(st, LIVE, col, gesture, th) if gesture == "snap" else None,
                                                  noise=events(st, noise_test, col, gesture, th))
        if mix:
            r, n, per = ow_scores(score, ow_test, classes, wsec)
            owcols = [classes.index(l) + 1 for l in OW_LABELS]
            res["ow"] = dict(top1=[r, n], per=per, noise_fires_per_h={str(th): noise_fires(st, noise_test, owcols, th) for th in (0.9, 0.99, 0.999)},
                             snap_on_ow_people=per.get("snap"))
        out.append(dict(**info, res=res, minutes=round((time.time() - t0) / 60, 1)))
        print(fold, seed, arm, wsec, f"{out[-1]['minutes']} min", flush=True)
        json.dump(out, open(path, "w"))
