"""The v3 CNN: one network for many gestures, trained on your recordings and on other people's, which often have no pulse.

Design: `docs/architecture/cnn-v3-design.md`. Offline test: `docs/research/artifacts/cnn-v3-step-a-2026-11/`.

It is the v2 network (`cnn_v2`: one branch per sensor, joined partway and at the end, `MEMBERS` networks averaged, a
softmax over "nothing" and each gesture) with these changes:

- **Its input** (`cnn_input.inputs_v3`): 1.5 s at 100 Hz, each window scaled against itself, and an eleventh channel,
  `pulse_present`, 1 when the pulse was measured and 0 when it was not.
- **The pulse branch is gated**: its maps are multiplied by `pulse_present` before they join the others, so with no pulse
  the network works from motion alone, never from made-up pulse.
- **Pulse blanking** rises to `PULSE_BLANK` of the windows that have a pulse (v2: 15%), setting `pulse_present` to 0 too,
  so "no pulse" happens in your recordings as well and cannot tell the other datasets apart.
- **Windows with no pulse weigh `NO_PULSE_WEIGHT`** in the loss, so a large motion-only dataset cannot outweigh yours.
- **No limit of 6 gestures**: up to `MAX_GESTURES` outputs.

The file is the v2 file (`ppg-imu-cnn-branches`) at version 2, with `"gate": {"branch": 2, "channel": 10}`: branch 2's
output is multiplied by input channel 10's first value. `crates/label-inference/src/cnn_branches.rs` reads it.
"""

from __future__ import annotations

import json

import numpy as np

from . import cnn, cnn_input, cnn_v2

FORMAT = cnn_v2.FORMAT
VERSION = 2
CHANNELS = len(cnn_input.V3_CHANNELS)
LENGTH = cnn_input.V3_WINDOW_TICKS
GROUPS = cnn_v2.GROUPS                      # accelerometer and its jerk envelope, gyroscope, pulse
PULSE_BRANCH = 2
PRESENT = CHANNELS - 1                      # the pulse_present channel
PULSE = cnn_v2.PULSE
PULSE_BLANK = 0.4
NO_PULSE_WEIGHT = 0.5
MAX_GESTURES = 64
MEMBERS = cnn_v2.MEMBERS
PARITY_TOLERANCE = cnn_v2.PARITY_TOLERANCE
NOTHING = cnn_v2.NOTHING


def _net(outputs: int):
    import torch
    from torch import nn

    def stack(c_in, layers):
        out = []
        for width, dilation in layers:
            out += [nn.Conv1d(c_in, width, cnn.KERNEL, padding=dilation * (cnn.KERNEL - 1) // 2, dilation=dilation),
                    nn.BatchNorm1d(width), nn.ReLU()]
            c_in = width
        return nn.Sequential(*out), c_in

    class Net(nn.Module):
        def __init__(self):
            super().__init__()
            self.groups = [list(g) for g in GROUPS]
            made = [stack(len(g), cnn_v2.BRANCH) for g in GROUPS]
            self.branches = nn.ModuleList([m for m, _ in made])
            joined = sum(c for _, c in made)
            self.shared, c = stack(joined, cnn_v2.SHARED)
            self.head = nn.Sequential(nn.Linear(2 * joined + 2 * c, cnn.HIDDEN), nn.ReLU(), nn.Dropout(0.2),
                                      nn.Linear(cnn.HIDDEN, outputs))
            self.outputs = outputs

        def forward(self, x):
            present = x[:, PRESENT:PRESENT + 1, :1]
            maps = [b(x[:, g, :]) for b, g in zip(self.branches, self.groups)]
            maps[PULSE_BRANCH] = maps[PULSE_BRANCH] * present
            h = self.shared(torch.cat(maps, 1))
            pooled = [torch.cat([m.amax(2), m.mean(2)], 1) for m in maps] + [torch.cat([h.amax(2), h.mean(2)], 1)]
            return self.head(torch.cat(pooled, 1))

    return Net()


class Model:
    """Trained networks, averaged: `predict_proba` gives [nothing, each gesture...] for rows of v3 inputs."""

    def __init__(self, nets, classes: tuple[str, ...]):
        self.nets = nets
        self.classes = classes
        self.length = LENGTH

    def predict_proba(self, x: np.ndarray) -> np.ndarray:
        import torch

        where = cnn.device()
        # A chunk at a time, so examples kept on disk (`label_train.ExampleRows`) are never all read at once.
        p = np.zeros((len(x), len(self.classes) + 1))
        with torch.no_grad():
            for net in self.nets:
                net.to(where).eval()
                for i in range(0, len(x), 4096):
                    chunk = torch.from_numpy(np.array(x[i:i + 4096], dtype=np.float32).reshape(-1, CHANNELS, LENGTH))
                    p[i:i + 4096] += torch.softmax(net(chunk.to(where)), 1).cpu().numpy().astype(np.float64)
                net.to("cpu")
        return p / len(self.nets)


def _augmented(windows, generator):
    """v2's augmentation (size, noise, magnitude and time warping, 40 ms shift) on the ten signal channels, then the pulse
    blanked in PULSE_BLANK of the windows that have one, with `pulse_present` set to 0."""
    import torch

    signal, present = windows[:, :PRESENT], windows[:, PRESENT:].clone()
    logit = torch.logit(signal.clamp(1e-5, 1 - 1e-5))
    n, channels, ticks = logit.shape
    low, high = cnn.AUGMENT_SCALE
    logit = logit * torch.empty(n, channels, 1, device=logit.device).uniform_(low, high, generator=generator)
    logit = logit + cnn.AUGMENT_NOISE * torch.randn(logit.shape, device=logit.device, generator=generator)
    logit = logit * cnn_v2._smooth_curves(n, channels, ticks, cnn_v2.MAGNITUDE_WARP, generator, logit.device)
    speed = cnn_v2._smooth_curves(n, 1, ticks, cnn_v2.TIME_WARP, generator, logit.device).clamp(0.3, 3.0)[:, 0, :]
    position = torch.cumsum(speed, 1)
    position = (position - position[:, :1]) / (position[:, -1:] - position[:, :1]).clamp_min(1e-6) * (ticks - 1)
    logit = torch.gather(logit, 2, position.round().long().clamp(0, ticks - 1)[:, None, :].expand(-1, channels, -1))
    most = round(cnn.AUGMENT_SHIFT_MS * cnn_input.V3_HZ / 1000)
    shifts = torch.randint(-most, most + 1, (n,), device=logit.device, generator=generator)
    source = (torch.arange(ticks, device=logit.device)[None, :] - shifts[:, None]).clamp(0, ticks - 1)
    logit = torch.gather(logit, 2, source[:, None, :].expand(-1, channels, -1))
    blank = (torch.rand(n, device=logit.device, generator=generator) < PULSE_BLANK) & (present[:, 0, 0] > 0.5)
    logit[blank, PULSE, :] = 0.0
    present[blank] = 0.0
    return torch.cat([torch.sigmoid(logit), present], 1)


def weights_of(x: np.ndarray) -> np.ndarray:
    """Each window's weight in the loss: NO_PULSE_WEIGHT where it has no pulse, else 1."""
    present = np.asarray(x).reshape(-1, CHANNELS, LENGTH)[:, PRESENT, 0]
    return np.where(present > 0.5, 1.0, NO_PULSE_WEIGHT)


def _train(net, x: np.ndarray, y: np.ndarray, rng: np.random.Generator, epochs: int, rows: np.ndarray | None = None) -> None:
    """Trains on the rows of `x` it may use (`rows`, all when None): every gesture moment and at most `cnn.MAX_NEGATIVES`
    others, chosen at random. Only those are read, so `x` can be a memory map of examples on disk."""
    import torch
    from torch import nn

    rows = np.arange(len(y)) if rows is None else np.asarray(rows)
    negatives = rows[y[rows] == 0]
    if len(negatives) > cnn.MAX_NEGATIVES:
        negatives = rng.choice(negatives, cnn.MAX_NEGATIVES, replace=False)
    rows = np.sort(np.concatenate([rows[y[rows] >= 1], negatives]))
    x, y = np.asarray(x[rows], dtype=np.float32), np.asarray(y)[rows]
    where = cnn.device()
    net.to(where)
    windows = torch.from_numpy(np.asarray(x, dtype=np.float32).reshape(-1, CHANNELS, LENGTH)).to(where)
    truth = torch.from_numpy(np.asarray(y, dtype=np.int64)).to(where)
    weight = torch.from_numpy(weights_of(x).astype(np.float32)).to(where)
    # Each gesture weighted by how rare it is, at most MAX_POSITIVE_WEIGHT, as the v2 multi-gesture network.
    counts = np.bincount(np.asarray(y, dtype=np.int64), minlength=net.outputs).astype(np.float64)
    classes = torch.tensor([1.0] + [min(cnn.MAX_POSITIVE_WEIGHT, counts[0] / max(1.0, c)) for c in counts[1:]],
                           dtype=torch.float32, device=where)
    optimiser = torch.optim.Adam(net.parameters(), lr=cnn.LEARNING_RATE, weight_decay=cnn.WEIGHT_DECAY)
    schedule = torch.optim.lr_scheduler.CosineAnnealingLR(optimiser, max(1, epochs * ((len(y) + cnn.BATCH - 1) // cnn.BATCH)))
    generator = torch.Generator(device=where).manual_seed(int(rng.integers(2**31)))
    for _ in cnn.passes(epochs):
        net.train()
        order = torch.from_numpy(rng.permutation(len(y))).to(where)
        for b in range(0, len(order), cnn.BATCH):
            pick = order[b:b + cnn.BATCH]
            if len(pick) < 2:
                continue
            out = net(_augmented(windows[pick], generator))
            each = nn.functional.cross_entropy(out, truth[pick], weight=classes, reduction="none") * weight[pick]
            loss = each.sum() / (classes[truth[pick]] * weight[pick]).sum()
            optimiser.zero_grad()
            loss.backward()
            optimiser.step()
            schedule.step()
    net.to("cpu")


def fit(x: np.ndarray, y: np.ndarray, seed: int, classes: tuple[str, ...], epochs: int | None = None,
        rows: np.ndarray | None = None) -> Model:
    """MEMBERS networks trained on `x` (decisions x 1,650 v3 inputs, in memory or a memory map) and `y` (0 for nothing,
    i + 1 for `classes[i]`), each from its own seed, on the rows `rows` (all when None)."""
    import torch

    if x.shape[1] != CHANNELS * LENGTH:
        raise ValueError(f"the v3 CNN reads {CHANNELS} channels of {LENGTH} ticks, not {x.shape[1]} inputs")
    if not 1 <= len(classes) <= MAX_GESTURES:
        raise ValueError(f"the v3 CNN learns 1 to {MAX_GESTURES} gestures")
    nets = []
    for member in range(MEMBERS):
        torch.manual_seed(seed + member)
        cnn.network(member + 1, MEMBERS)
        torch.set_num_threads(max(1, torch.get_num_threads()))
        net = _net(len(classes) + 1)
        _train(net, x, np.asarray(y), np.random.default_rng(seed + member), epochs or cnn.EPOCHS, rows)
        nets.append(net.eval())
    return Model(nets, tuple(classes))


def to_bytes(model: Model) -> bytes:
    file = {"format": FORMAT, "version": VERSION, "channels": CHANNELS, "length": LENGTH,
            "outputs": [NOTHING, *model.classes], "gate": {"branch": PULSE_BRANCH, "channel": PRESENT},
            "members": [cnn_v2._member(net) for net in model.nets]}
    return (json.dumps(cnn._single_precision(file), separators=(",", ":")) + "\n").encode()


def _predict_member(member: dict, x: np.ndarray, gate: dict) -> np.ndarray:
    maps = [cnn_v2._run_convs(b["conv"], x[:, b["channels"], :], LENGTH) for b in member["branches"]]
    maps[gate["branch"]] = maps[gate["branch"]] * x[:, gate["channel"], :1][:, None, :]
    shared = cnn_v2._run_convs(member["shared"], np.concatenate(maps, axis=1), LENGTH)
    v = np.concatenate([np.concatenate([m.max(axis=2), m.mean(axis=2)], axis=1) for m in maps + [shared]], axis=1)
    for n, d in enumerate(member["dense"]):
        v = v @ np.asarray(d["weight"]).reshape(d["out"], d["in"]).T + np.asarray(d["bias"])
        if n + 1 < len(member["dense"]):
            v = np.maximum(v, 0.0)
    e = np.exp(v - v.max(axis=1, keepdims=True))
    return e / e.sum(axis=1, keepdims=True)


def predict(model_bytes: bytes, x: np.ndarray) -> np.ndarray:
    """Every output's probability for each row of `x` (rows x [nothing, gestures...]), from the model file alone, as the
    runtime computes it."""
    file = json.loads(model_bytes)
    if file.get("format") != FORMAT or file.get("version") != VERSION:
        raise ValueError(f"not a {FORMAT} file of version {VERSION}")
    out = np.zeros((len(x), len(file["outputs"])))
    for i in range(0, len(x), 2048):     # a chunk at a time: the convolutions' maps of every row would not fit in memory
        chunk = np.asarray(x[i:i + 2048], dtype=np.float64).reshape(-1, file["channels"], file["length"])
        out[i:i + 2048] = np.mean([_predict_member(m, chunk, file["gate"]) for m in file["members"]], axis=0)
    return out
