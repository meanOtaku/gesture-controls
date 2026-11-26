"""Does OpenWatch motion help a motion-only snap model on recordings of ours it has not seen? See README.md."""
import json, sys, copy, itertools
from pathlib import Path
import numpy as np, torch, torch.nn as nn
sys.path.insert(0, str(Path(__file__).parent)); import data
torch.set_num_threads(6)
A = "d6600889 74803bf6 e186a56e 6e951951 b780a0dc".split(); B = "faa74035 69838963 f5d093f4 80f29f96".split()
LIVE = "526ddac3 fa037033 25e8b77a".split()
N1 = "a9508252 72f5fc5c".split(); N2 = "a41192e9 c9fd5996 200a88ea".split()
PIN = "0913b2a9 1707dc52 1a92f329 2c295232 426db664 47b41a96 5be1c51f 80517c57 8ed9fd23 9d150228 a37a1e96 a842ec17 b0aef199 b27c4030 c8fd9490 d8d2bf2d e5c2c3d1 ef0cedcb".split()
R = {i: data.app(i) for i in A + B + LIVE + N1 + N2 + PIN}
PIN.sort(key=lambda i: R[i]["t0"]); P1, P2 = PIN[:9], PIN[9:]
UNIT = np.array([3, 3, 3, 1.5, 1.5, 1.5], np.float32); W = 100
def snaps(r): return [(b, e) for l, b, e in r["runs"] if l == "snap_fingers"]
def jolt(r, b, e):
    j = np.convolve(np.linalg.norm(np.diff(r["x"][:, :3], axis=0), axis=1), np.ones(5) / 5, "same")
    lo, hi = int(b * 100), int(min(e, b + 0.9) * 100) + 10
    return lo + int(np.argmax(j[lo:hi]))
def wins(x, ends): return np.stack([x[e - W:e] for e in ends]) if len(ends) else np.zeros((0, W, 6), np.float32)
def prep(w): return np.arcsinh((w - np.median(w, axis=1, keepdims=True)) / UNIT).transpose(0, 2, 1).astype(np.float32)
def rot(w, rng, deg=20):
    v = rng.normal(size=3); v /= np.linalg.norm(v); a = np.radians(rng.uniform(-deg, deg))
    K = np.array([[0, -v[2], v[1]], [v[2], 0, -v[0]], [-v[1], v[0], 0]]); M = np.eye(3) + np.sin(a) * K + (1 - np.cos(a)) * K @ K
    return np.concatenate([w[..., :3] @ M.T, w[..., 3:] @ M.T], -1)
def aug(w, rng):
    out = np.stack([rot(x, rng) for x in w]) * rng.uniform(.8, 1.25, (len(w), 1, 6))
    return out + rng.normal(0, 1, out.shape) * np.array([.03] * 3 + [.015] * 3)
class Net(nn.Module):
    def __init__(s, k):
        super().__init__(); L = []; c = 6
        for o, d in ((32, 1), (32, 2), (64, 4), (64, 8)): L += [nn.Conv1d(c, o, 5, dilation=d, padding=2 * d), nn.BatchNorm1d(o), nn.ReLU()]; c = o
        s.body = nn.Sequential(*L); s.mid = nn.Sequential(nn.Dropout(.2), nn.Linear(128, 32), nn.ReLU()); s.out = nn.Linear(32, k)
    def forward(s, x): h = s.body(x); return s.out(s.mid(torch.cat([h.amax(2), h.mean(2)], 1)))
OWR = data.openwatch_raw(); names = sorted({o[2] for o in OWR}); OWX = []
for p, pos, n, a in OWR: OWX.append(np.concatenate([a[:, :3] / 4096 * 9.81, a[:, 3:] / 16.4 * np.pi / 180], 1).astype(np.float32))
OWY = np.array([names.index(o[2]) for o in OWR]); OWP = np.array([o[0] for o in OWR])
def ow_windows(idx, rng): return np.stack([OWX[i][e - W:e] for i, e in zip(idx, 148 + rng.integers(15, 36, len(idx)))])
def pretrain(seed, tr):
    rng = np.random.default_rng(seed); torch.manual_seed(seed); net = Net(len(names)); E = 40
    opt = torch.optim.AdamW(net.parameters(), 2e-3, weight_decay=1e-4); sch = torch.optim.lr_scheduler.CosineAnnealingLR(opt, E)
    for _ in range(E):
        net.train()
        for b in np.array_split(rng.permutation(tr), max(1, len(tr) // 64)):
            x = torch.from_numpy(prep(aug(ow_windows(b, rng), rng))); opt.zero_grad(); nn.functional.cross_entropy(net(x), torch.from_numpy(OWY[b])).backward(); opt.step()
        sch.step()
    return net
def train(seed, sn, neg, arm, pre):
    """sn: [(recording, start, end)] to learn; neg: recordings to take negatives from."""
    rng = np.random.default_rng(seed); torch.manual_seed(seed); net = Net(1)
    if arm == "pretrained": net.body.load_state_dict(pre.body.state_dict())
    J = [(R[i]["x"], jolt(R[i], b, e)) for i, b, e in sn]
    NE = []
    for i in neg:
        r = R[i]; m = r["ok"].copy()
        for b, e in snaps(r): m[max(0, int(b * 100) - 20):int(e * 100) + 130] = False
        m[:W + 5] = False; NE += [(i, k) for k in np.flatnonzero(m)[::10]]
    owsnap = np.flatnonzero(OWY == names.index("snap")); owneg = np.flatnonzero(~np.isin(OWY, [names.index(n) for n in ("snap", "double_snap")]))
    E, B_ = 12, 128; opt = torch.optim.AdamW(net.parameters(), 1e-3, weight_decay=1e-4); steps = E * 60; sch = torch.optim.lr_scheduler.CosineAnnealingLR(opt, steps)
    hard = []
    for s in range(steps):
        if s == steps // 2:  # the negatives it now scores highest, as the trainer's hard negatives
            net.eval(); pick = [NE[k] for k in rng.choice(len(NE), min(20000, len(NE)), False)]
            sc = score(net, np.stack([R[i]["x"][k - W:k] for i, k in pick])); hard = [pick[k] for k in np.argsort(-sc)[:400]]
        net.train(); w = []; y = []
        for x, j in (J[k] for k in rng.integers(0, len(J), 32)):
            e = min(len(x), j + int(rng.integers(15, 36))); w.append(x[e - W:e]); y.append(1.)
        for k in rng.integers(0, len(NE), 72 if hard else 96): i, e = NE[k]; w.append(R[i]["x"][e - W:e]); y.append(0.)
        if hard:
            for k in rng.integers(0, len(hard), 24): i, e = hard[k]; w.append(R[i]["x"][e - W:e]); y.append(0.)
        if arm == "mixed":
            w += list(ow_windows(rng.choice(owsnap, 16), rng)); y += [1.] * 16; w += list(ow_windows(rng.choice(owneg, 16), rng)); y += [0.] * 16
        x = torch.from_numpy(prep(aug(np.stack(w), rng))); opt.zero_grad()
        nn.functional.binary_cross_entropy_with_logits(net(x)[:, 0], torch.tensor(y)).backward(); opt.step(); sch.step()
    net.eval(); return net
def score(net, w):
    with torch.no_grad(): return np.concatenate([net(torch.from_numpy(prep(b)))[:, 0].numpy() for b in np.array_split(w, max(1, len(w) // 2000))])
def stream(net, i):
    r = R[i]; e = np.arange(W, len(r["x"]), 4); s = score(net, wins(r["x"], e)); s[~r["ok"][e]] = -99; return e / 100, s
def fire(t, s, th):
    out = []; last = -9
    for k in np.flatnonzero(s >= th):
        if t[k] - last >= 1.5: out.append(t[k]); last = t[k]
    return out
def evaluate(nets_streams, groups, th):
    c = {}
    for g, ids in groups.items():
        hit = n = fa = 0; quiet = 0.
        for i in ids:
            t, s = nets_streams[i]; f = fire(t, s, th); ss = snaps(R[i]); used = set()
            for b, e in ss:
                n += 1; m = [x for x in f if b + .1 <= x <= b + 1.2 and x not in used]
                if m: hit += 1; used.add(m[0])
            fa += sum(not any(b - .2 <= x <= max(e, b + 1.2) + .3 for b, e in ss) for x in f); quiet += len(R[i]["x"]) / 100 - sum(max(e, b + 1.2) + .5 - b for b, e in ss)
        c[g] = (hit, n, fa, quiet / 3600)
    return c
if __name__ == "__main__":
    SEEDS = int(sys.argv[1]); out = []
    people = np.unique(OWP); rng = np.random.default_rng(0); hold = rng.choice(people, 9, False); te = np.flatnonzero(np.isin(OWP, hold)); tr = np.flatnonzero(~np.isin(OWP, hold))
    n0 = pretrain(0, tr); n0.eval(); pr = n0(torch.from_numpy(prep(ow_windows(te, rng)))).argmax(1).numpy()
    print("OpenWatch sanity: unseen people,", len(names), "classes, accuracy", round(float((pr == OWY[te]).mean()), 3), "snap recall", round(float((pr == OWY[te])[OWY[te] == names.index("snap")].mean()), 3), flush=True)
    pres = [pretrain(s, np.arange(len(OWY))) for s in range(SEEDS)]
    for (fold, trs, tes, trn, ten, trp, tep) in (("A->B", A, B, N1, N2, P1, P2), ("B->A", B, A, N2, N1, P2, P1)):
        for k, seed in itertools.product((5, 20, 999), range(SEEDS)):
            r0 = np.random.default_rng(100 + seed); allsn = [(i, b, e) for i in trs for b, e in snaps(R[i])]
            sn = [allsn[j] for j in r0.permutation(len(allsn))[:k]]
            for arm in ("ours", "pretrained", "mixed"):
                net = train(seed, sn, trn + trp + trs, arm, pres[seed]); G = {"snaps": tes, "live": LIVE, "everyday": ten, "pinches": tep}
                st = {i: stream(net, i) for g in G.values() for i in g}
                for tgt in (2, 5, 20):  # lowest cut-off with at most tgt false activations an hour on the test everyday noise
                    lo = None
                    cand = np.unique(np.quantile(np.concatenate([st[i][1] for i in ten]), 1 - np.geomspace(1e-2, 1e-6, 60))); cand = np.append(cand, np.arange(-2, 14, .25)); cand.sort()
                    for th in cand[::-1]:
                        h = evaluate(st, {"e": ten}, th)["e"]
                        if h[2] / h[3] <= tgt: lo = th
                        else: break
                    if lo is None: lo = 99.
                    out.append(dict(fold=fold, k=k, seed=seed, arm=arm, fa=tgt, th=float(lo), res=evaluate(st, G, lo)))
            print(fold, k, seed, flush=True)
            json.dump(out, open(Path(__file__).parent / "results.json", "w"))
