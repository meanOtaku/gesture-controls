"""Report figures in the defence deck's style, drawn at print size. Plotted values are read from the stored evidence
(codex-assets, replay-assets, the all-days results); nothing is trained or replayed.

    docs/paper/codex-assets/.venv/bin/python docs/paper/manuscript/report/make_figures.py
"""
import csv, json, sys
from pathlib import Path
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
from matplotlib.patches import Ellipse, Arc, FancyBboxPatch, Polygon, Rectangle

HERE = Path(__file__).resolve().parent
PAPER = HERE.parents[1]
REPO = PAPER.parents[1]
OUT = HERE / "figures"
BLUE, BLUE_T, GREEN, GREEN_D, GREEN_T = "#0070C0", "#DDE9F6", "#00B050", "#548235", "#E2EFDA"
ORANGE, ORANGE_T, GOLD, GOLD_T = "#ED7D31", "#FBE5D6", "#FFC000", "#FFF2CC"
RED, GREY, LGREY, LGREY_T = "#C00000", "#7F7F7F", "#A5A5A5", "#F2F2F2"
plt.rcParams.update({"font.family": ["Times New Roman", "DejaVu Serif"], "mathtext.fontset": "stix", "font.size": 10,
                     "axes.spines.top": False, "axes.spines.right": False, "pdf.fonttype": 42})


def save(fig, name):
    fig.savefig(OUT / f"{name}.pdf", bbox_inches="tight", pad_inches=0.04, metadata={"CreationDate": None})
    plt.close(fig)


def canvas(w, h):
    """Axes in inches with y down, as in the deck."""
    fig = plt.figure(figsize=(w, h)); ax = fig.add_axes([0, 0, 1, 1])
    ax.set(xlim=(0, w), ylim=(h, 0)); ax.axis("off")
    return fig, ax


def box(ax, x, y, w, h, fill, line, head, text="", hs=10.5, ts=9.5):
    ax.add_patch(Rectangle((x, y), w, h, fc=fill, ec=line, lw=1.1))
    n = text.count("\n") + 1 if text else 0
    total = 0.17 + 0.15 * n
    ax.text(x + w / 2, y + h / 2 - total / 2 + 0.085, head, ha="center", va="center", fontsize=hs, weight="bold")
    if text:
        ax.text(x + w / 2, y + h / 2 + 0.09, text, ha="center", va="center", fontsize=ts, linespacing=1.1)


def line(ax, pts, color="black", ls="-", head=True, lw=1.1):
    xs, ys = zip(*pts)
    ax.plot(xs, ys, color=color, ls=ls, lw=lw, solid_capstyle="butt")
    if head:
        ax.annotate("", pts[-1], pts[-2], arrowprops=dict(arrowstyle="-|>", color=color, lw=lw, shrinkA=0, shrinkB=0, ls=ls, mutation_scale=10))


def system_overview():
    fig, ax = canvas(6.5, 3.5)
    for x, t in [(0, "SENSE"), (2.0, "INFER AND FUSE (laptop)"), (4.75, "ACT")]:
        ax.text(x, 0.12, t, color=GREY, weight="bold", fontsize=9.5, va="center")
    box(ax, 0.02, 0.3, 1.6, 0.8, BLUE_T, BLUE, "Sony headphones", "head orientation\n(IMU)")
    box(ax, 0.02, 1.4, 1.6, 0.9, BLUE_T, BLUE, "Galaxy Watch", "PPG, accelerometer,\ngyroscope; BLE or Wi-Fi")
    box(ax, 0.02, 2.65, 1.6, 0.75, LGREY_T, LGREY, "Camera", "reference labels only")
    box(ax, 2.0, 0.3, 2.35, 0.8, GREEN_T, GREEN_D, "Head targeting", "calibration and 400 ms dwell")
    box(ax, 2.0, 1.4, 2.35, 0.9, GREEN_T, GREEN_D, "Gesture inference", "quality checks, scaling, CNN,\nthen pinch-in and pinch-out events")
    box(ax, 2.0, 2.65, 2.35, 0.75, LGREY_T, LGREY, "Model Lab", "record, label, train, evaluate")
    box(ax, 4.75, 0.3, 1.72, 1.3, ORANGE_T, ORANGE, "Recipe engine", "head, pinch and wrist\nstages; Off, Monitor\nor Live mode")
    box(ax, 4.75, 2.1, 1.72, 1.3, ORANGE_T, ORANGE, "Device output", "bounded volume\nchanges; on-screen\nknob")
    line(ax, [(1.62, .7), (2.0, .7)]); line(ax, [(1.62, 1.85), (2.0, 1.85)]); line(ax, [(4.35, .7), (4.75, .7)])
    line(ax, [(4.35, 1.85), (4.55, 1.85), (4.55, 1.2), (4.75, 1.2)]); line(ax, [(5.61, 1.6), (5.61, 2.1)])
    line(ax, [(1.62, 3.02), (2.0, 3.02)], GREY, "--"); line(ax, [(3.17, 2.65), (3.17, 2.3)], GREY, "--")
    save(fig, "system-overview")


def sensor_placement():
    fig, ax = canvas(5.0, 3.6); ox, oy = -5.6, -1.0
    half = [(.09, 1.78), (.1, 1.9), (.3, 1.98), (.43, 2.1), (.49, 2.42), (.53, 2.76), (.57, 3.06), (.61, 3.24), (.57, 3.36), (.5, 3.3),
            (.46, 3.08), (.42, 2.78), (.36, 2.5), (.31, 2.32), (.29, 2.65), (.32, 3.0), (.32, 3.4), (.27, 3.9), (.24, 4.26), (.31, 4.38),
            (.06, 4.4), (.07, 4.26), (.06, 3.9), (.04, 3.4), (0, 3.2)]
    ring = np.array([(x, y) for x, y in half + [(-x, y) for x, y in half[:-1][::-1]]]); n = len(ring); pts = []
    for i in range(n):
        p0, p1, p2, p3 = (ring[(i + d) % n] for d in (-1, 0, 1, 2))
        for t in np.arange(8) / 8:
            pts.append(.5 * (2 * p1 + (p2 - p0) * t + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t ** 2 + (3 * p1 - p0 - 3 * p2 + p3) * t ** 3))
    cx = 7.05 + ox
    ax.add_patch(Polygon(np.array(pts) + [cx, oy], fc="#D9D9D9", ec=GREY, lw=1))
    ax.add_patch(Ellipse((cx, 1.52 + oy), .56, .68, fc="#D9D9D9", ec=GREY, lw=1))
    ax.add_patch(Arc((cx, 1.41 + oy), .7, .66, theta1=180, theta2=360, color="#404040", lw=3))
    for dx in (-.39, .25):
        ax.add_patch(FancyBboxPatch((cx + dx + .03, 1.41 + oy), .08, .26, boxstyle="round,pad=.03", fc="#404040", ec="#262626"))
    ax.add_patch(FancyBboxPatch((cx + .43, 2.88 + oy), .2, .14, boxstyle="round,pad=.03", fc="#262626", ec="black"))
    ax.add_patch(Ellipse((cx + .53, 2.95 + oy), .08, .08, color=RED))
    box(ax, 2.75, .18, 2.1, .75, BLUE_T, BLUE, "Headphones", "IMU: head yaw, pitch, roll")
    box(ax, 2.75, 1.55, 2.1, .85, GREEN_T, GREEN_D, "Smartwatch", "PPG (green, red, infrared),\naccelerometer, gyroscope")
    line(ax, [(2.75, .55), (cx + .42, .55)], BLUE); line(ax, [(2.75, 1.95), (cx + .7, 1.95)], GREEN_D)
    save(fig, "sensor-placement")


def interaction_states():
    fig, ax = canvas(6.5, 2.05); W, G, Y, H = 1.14, .62, .5, 1.0
    X = lambda k: .03 + k * (W + G)
    st = [("Idle", "waiting; no\ntarget selected"), ("Target selected", "head held on a\ncalibrated target"),
          ("Grabbed", "wrist turn changes\nthe value in small,\npaced steps"), ("Released", "value kept; ready\nfor the next look")]
    for k, (h, t) in enumerate(st):
        box(ax, X(k), Y, W, H, GOLD_T if k == 2 else BLUE_T, GOLD if k == 2 else BLUE, f"{k + 1}. {h}", t, hs=10, ts=9)
        if k < 3:
            line(ax, [(X(k) + W, Y + H / 2), (X(k + 1), Y + H / 2)])
            ax.text(X(k) + W + G / 2, Y + H / 2 - .08, ["look\n400 ms", "pinch-in", "pinch-out"][k], ha="center", va="bottom", fontsize=9, style="italic", weight="bold", color=BLUE)
    yb, yc = Y + H + .28, .25
    line(ax, [(X(3) + W / 2, Y + H), (X(3) + W / 2, yb), (X(0) + W / 2, yb), (X(0) + W / 2, Y + H)])
    ax.text(3.25, yb + .05, "returns to Idle", ha="center", va="top", fontsize=9, style="italic", color=GREY)
    line(ax, [(X(2) + W / 2, Y), (X(2) + W / 2, yc), (X(0) + W * .7, yc), (X(0) + W * .7, Y)], RED, "--")
    line(ax, [(X(1) + W / 2, Y), (X(1) + W / 2, yc)], RED, "--", head=False)
    ax.text((X(1) + X(2) + W) / 2, yc - .04, "cancel", ha="center", va="bottom", fontsize=9, style="italic", weight="bold", color=RED)
    save(fig, "interaction-states")


def data_pipeline():
    fig, ax = canvas(6.5, 1.2); w = 1.3
    for k, (h, t) in enumerate([("1. Sense", "watch PPG and IMU;\nheadphone IMU"), ("2. Stream", "to the laptop"), ("3. Inspect", "live graphs and\nsignal checks"),
                                ("4. Record", "capture with\ngesture labels"), ("5. Train, act", "Model Lab trains;\nrecipes act")]):
        x = k * w
        ax.add_patch(Polygon([(x, .05), (x + w - .12, .05), (x + w + .0, .33), (x + w - .12, .61), (x, .61), (x + .12, .33)], fc="#1F4E79" if k % 2 else BLUE, ec="white"))
        ax.text(x + w / 2 + .03, .33, h, ha="center", va="center", color="white", weight="bold", fontsize=10.5)
        ax.text(x + w / 2, .72, t, ha="center", va="top", fontsize=9.5)
    save(fig, "data-pipeline")


def cnnv2():
    fig, ax = canvas(6.5, 2.75)
    for k, (h, t) in enumerate([("Accelerometer ×3", "and jerk envelope"), ("Gyroscope ×3", "wrist rotation"), ("PPG ×3", "green, red, infrared")]):
        y = .05 + .95 * k
        box(ax, .02, y, 1.45, .72, BLUE_T, BLUE, h, t, hs=10, ts=9); box(ax, 1.72, y, 1.0, .72, "white", BLUE, "Branch", "1-D convolution", hs=10, ts=9)
        line(ax, [(1.47, y + .36), (1.72, y + .36)]); line(ax, [(2.72, y + .36), (2.97, y + .36)])
    box(ax, 2.97, .05, .95, 2.62, GREEN_T, GREEN_D, "Fusion", "joined partway\nand again\nat the end", ts=9)
    box(ax, 4.17, .05, .98, 2.62, GOLD_T, GOLD, "Output", "binary: pinch-in\n\nmulti-gesture:\nnone, pinch-in,\nhold, pinch-out", ts=9)
    box(ax, 5.4, .05, 1.07, 1.1, "white", LGREY, "Threshold", "chosen on\ntraining data", ts=9); box(ax, 5.4, 1.57, 1.07, 1.1, ORANGE_T, ORANGE, "Event", "rising edge to\nrecipe engine", ts=9)
    line(ax, [(3.92, 1.36), (4.17, 1.36)]); line(ax, [(5.15, .6), (5.4, .6)]); line(ax, [(5.93, 1.15), (5.93, 1.57)])
    save(fig, "16-cnnv2-architecture")


def event_scoring():
    fig, ax = canvas(6.5, 2.2); x0, cw, base = 1.0, 1.06, 1.48
    for y, t in [(.2, "Annotated pinch"), (.65, "Match window"), (1.18, "Emitted event")]:
        ax.text(x0 - .06, y, t, ha="right", va="center", weight="bold", fontsize=9)
    line(ax, [(x0, base), (x0 + 5 * cw + .12, base)]); ax.text(x0 + 5 * cw + .14, base + .1, "time", fontsize=9, style="italic", color=GREY, ha="right", va="top")
    cases = [("Caught", "hit", GREEN_D, [(.56, GREEN)]), ("Missed", "miss", RED, []), ("Too early", "miss", ORANGE, [(.2, ORANGE)]),
             ("Repeat", "hit and 1 repeat", ORANGE, [(.5, GREEN), (.82, ORANGE)]), ("False activation", "counted per hour", RED, [(.53, RED)])]
    for k, (name, res, col, ev) in enumerate(cases):
        cx = x0 + k * cw
        if k:
            ax.plot([cx, cx], [.05, 2.15], color="#BFBFBF", ls="--", lw=.8)
        if k < 4:
            p = cx + .1
            ax.add_patch(Rectangle((p, .1), .84, .2, fc=BLUE_T, ec=BLUE, lw=.8)); ax.add_patch(Rectangle((p + .26, .55), .44, .2, fc=GREEN_T, ec=GREEN_D, lw=.8))
            ax.add_patch(Polygon([(p - .06, base), (p + .06, base), (p, base - .11)], color=BLUE))
            if k == 0:
                ax.text(p + .26, .78, "+300", ha="center", va="top", fontsize=7.5, color=GREY); ax.text(p + .72, .78, "+900 ms", ha="center", va="top", fontsize=7.5, color=GREY)
        else:
            ax.text(cx + cw / 2, .2, "no gesture", ha="center", va="center", style="italic", color=GREY, fontsize=9)
        for dx, c in ev:
            ax.add_patch(Polygon([(cx + dx - .08, 1.1), (cx + dx + .08, 1.1), (cx + dx, 1.26)], color=c))
        if not ev:
            ax.text(cx + cw / 2, 1.18, "no event", ha="center", va="center", style="italic", color=GREY, fontsize=9)
        ax.text(cx + cw / 2, base + (.24 if k < 4 else .28), name, ha="center", va="center", weight="bold", color=col, fontsize=10)
        ax.text(cx + cw / 2, base + .48, res, ha="center", va="center", fontsize=9)
    save(fig, "event-scoring")


def hardware():
    fig, ax = canvas(6.5, 1.55)
    box(ax, .02, .04, 3.05, 1.45, ORANGE_T, ORANGE, "μDPad: purpose-built prototype", "ESP32-S3 board with six-axis IMU\nsecond microcontroller\neight-channel spatial PPG\npinch close, open and wrist rotation")
    box(ax, 3.4, .04, 3.05, 1.45, GREEN_T, GREEN_D, "This project: consumer devices", "unmodified Samsung Galaxy Watch\nbuilt-in green, red, infrared PPG and IMU\nheadphone head tracking\nlaptop inference and bounded control")
    save(fig, "03-hardware-positioning")


def protocol():
    fig, ax = canvas(6.5, 2.05); W, H = 1.95, .8; X = [.02, 2.27, 4.52]
    items = [("1. Recording groups", "hashes and label versions;\nduplicates kept together"), ("2. Development only", "grouped inner validation;\nchoose the architecture"), ("3. Freeze", "models, code, matching\nrules, hypotheses"),
             ("4. New data", "new people and days;\nno threshold changes"), ("5. Replay and live tasks", "catch, miss, repeat, late;\ndecision and action latency"), ("6. Report everything", "per label and per person;\nexposure, uncertainty, failures")]
    pos = [(0, .04), (1, .04), (2, .04), (2, 1.2), (1, 1.2), (0, 1.2)]
    for (h, t), (c, y) in zip(items, pos):
        box(ax, X[c], y, W, H, BLUE_T if y < 1 else GREEN_T, BLUE if y < 1 else GREEN_D, h, t, hs=10, ts=9)
    for c in (0, 1):
        line(ax, [(X[c] + W, .44), (X[c + 1], .44)]); line(ax, [(X[c + 1], 1.6), (X[c] + W, 1.6)])
    line(ax, [(X[2] + W / 2, .84), (X[2] + W / 2, 1.2)])
    save(fig, "prospective-protocol")


def day_transfer():
    found = []
    for l in (REPO / "docs/research/artifacts/cnn-all-days-2026-11/results.md").read_text().splitlines():
        p = [s.strip() for s in l.split("|")]
        if len(p) > 6 and p[2] == "all moments, no still-hand gate":
            c, n = p[4].split("(")[0].strip().split("/")
            found.append((p[1], int(c), int(n), p[4].split("·")[1].strip(), p[5].split("(")[0].strip()))
    assert len(found) == 4
    C, N = sum(f[1] for f in found), sum(f[2] for f in found)
    fig, ax = plt.subplots(figsize=(6.3, 3.0)); pct = [100 * f[1] / f[2] for f in found]
    ax.bar(range(4), pct, color=BLUE, width=.55)
    for i, f in enumerate(found):
        ax.text(i, pct[i] + 1.5, f"{f[1]}/{f[2]} ({pct[i]:.1f}%)", ha="center")
    ax.axhline(100 * C / N, ls="--", color="#333333", lw=1); ax.text(3.95, 100 * C / N + 1.5, f"pooled\n{C}/{N}\n{100*C/N:.1f}%", ha="right", va="bottom", fontsize=9)
    ax.set_xticks(range(4), [f"{f[0]}\nFA, pinch: {f[3]}\nFA, noise: {f[4]}" for f in found]); ax.set(ylim=(0, 95), xlim=(-.5, 4.0), ylabel="Caught pinch-in starts (%)")
    save(fig, "historical-day-transfer")


def operating_points(metrics):
    by = {d["name"]: d for d in metrics["v2"]}
    order = [("First model", "ref-ae0a22bf", LGREY), ("CNNv2, no overlay", "final-branches-warp-env-m3-gate600q10", ORANGE),
             ("CNNv2", "final-branches-warp-env-m3-overlay2-gate600q10", BLUE), ("CNNv2, trained in the application", "app-trained-v2-pinch_in-6e2053d0", "#1F4E79")]
    fig, axs = plt.subplots(2, 1, figsize=(6.4, 5.0), layout="constrained"); w = .2
    for i, (name, key, color) in enumerate(order):
        g = by[key]["groups"]; dx = (i - 1.5) * w
        a = [g[k] for k in ("live", "moving", "resting")]
        b = axs[0].bar(np.arange(3) + dx, [100 * r["caught"] / r["gestures"] for r in a], w * .94, color=color, label=f'{name} (τ = {by[key]["threshold"]})')
        axs[0].bar_label(b, [f'{r["caught"]}/{r["gestures"]}' for r in a], padding=2, fontsize=8)
        a = [g[k] for k in ("moving", "resting", "everyday", "still")]
        v = [r["fa"] / r["neg_h"] for r in a]; b = axs[1].bar(np.arange(4) + dx, v, w * .94, color=color); axs[1].bar_label(b, [f"{x:.1f}" if x else "0" for x in v], padding=2, fontsize=8)
    axs[0].set_xticks(range(3), ["Real use", "Arm moving", "Resting"]); axs[0].set(ylabel="Event recall (%)", ylim=(0, 100))
    axs[0].legend(ncol=2, fontsize=8.5, loc="lower center", bbox_to_anchor=(.5, 1.0), frameon=False)
    axs[1].set_xticks(range(4), ["Arm moving", "Resting", "Everyday activity", "Still"]); axs[1].set_ylabel("False activations per hour")
    save(fig, "10-v2-operating-points")


def four_class(metrics):
    rows = list(csv.reader((PAPER / "codex-assets/derived/confusion-seed-17.csv").open())); cm = np.array([r[1:] for r in rows[1:]], int)
    o = [0, 1, 3, 2]; cm = cm[o][:, o]; pct = 100 * cm / cm.sum(1, keepdims=True); lab = ["Background", "Pinch-in", "Pinch-hold", "Pinch-out"]
    fig, ax = plt.subplots(figsize=(5.0, 3.3)); ax.imshow(pct, cmap="Blues", vmin=0, vmax=100, aspect="auto")
    for i in range(4):
        for j in range(4):
            ax.text(j, i, f"{pct[i, j]:.1f}%\n({cm[i, j]:,})", ha="center", va="center", fontsize=9.5, color="white" if pct[i, j] > 60 else "black")
    ax.set_xticks(range(4), lab); ax.set_yticks(range(4), [f"{l}\n(n = {n:,})" for l, n in zip(lab, cm.sum(1))])
    ax.set(xlabel="Predicted state", ylabel="Annotated state"); ax.spines[:].set_visible(False); ax.tick_params(length=0); save(fig, "11-multiclass-confusion")
    t = next(m for m in metrics["multiclass"] if m["seed"] == 17)["test"]
    vals = [("Accuracy", 100 * t["accuracy"], BLUE), ("Balanced accuracy", 100 * t["balanced_accuracy"], ORANGE), ("Macro-F1", 100 * t["macro_f1"], ORANGE), ("Pinch-hold recall", pct[2, 2], RED)]
    fig, ax = plt.subplots(figsize=(5.2, 1.6)); b = ax.barh([v[0] for v in vals], [v[1] for v in vals], color=[v[2] for v in vals], height=.6)
    ax.bar_label(b, [f"{v[1]:.1f}%" for v in vals], padding=4); ax.invert_yaxis(); ax.set(xlim=(0, 108)); ax.spines["bottom"].set_visible(False); ax.set_xticks([]); ax.tick_params(length=0)
    save(fig, "four-class-metrics")


def replay_plots():
    d = json.loads((PAPER / "replay-assets/replay-sweeps.json").read_text()); first, cur = d["first"], d["current"]
    fig, ax = plt.subplots(figsize=(5.6, 3.3))
    for sweep, op, label, color, marker, off in [(first["sweep"]["pinch_in"], first["operatingThreshold"], "First model, pinch-in", BLUE, "o", (10, -13)),
            (cur["sweep"]["pinch_in"], cur["operatingThresholds"]["pinch_in"], "Current model, pinch-in", ORANGE, "s", (8, -13)), (cur["sweep"]["pinch_out"], cur["operatingThresholds"]["pinch_out"], "Current model, pinch-out", GREEN_D, "^", (10, -11))]:
        f = lambda s: (s["falseActivationsPerHour"], 100 * s["caught"] / s["gestures"])
        ax.plot(*zip(*map(f, sweep)), color=color, lw=1.3, marker=marker, ms=3.5, label=label); p = next(s for s in sweep if s["threshold"] == op)
        ax.plot(*f(p), marker=marker, ms=9, mfc="white", mec=color, mew=1.7)
        ax.annotate(f'{p["caught"]}/{p["gestures"]}', f(p), textcoords="offset points", xytext=off, color=color, weight="bold", fontsize=9.5)
    ax.axvline(6.2, color="0.5", lw=.9, ls=":"); ax.text(6.5, 99.5, "95% upper bound for 0 events in 0.48 h", fontsize=8.5, color="0.35", va="top")
    ax.set(xlabel="False activations per hour of no-gesture time", ylabel="Event recall (%)", ylim=(50, 100), xlim=(-1, 25)); ax.legend(loc="lower right", frameon=False); save(fig, "operating-curve")
    c = cur["eventConfusion"]; g = c["gestures"]; names = {"pinch_in": "Pinch-in", "pinch_hold": "Pinch-hold", "pinch_out": "Pinch-out"}; no = c["noGesture"]; n = len(g)
    m = np.array([[r["caughtBy"][k] for k in g] + [r["missed"]] for r in c["rows"]], float); pct = 100 * m / np.array([[r["starts"]] for r in c["rows"]])
    fig, ax = plt.subplots(figsize=(5.0, 3.3)); ax.imshow(pct, cmap="Blues", vmin=0, vmax=100, aspect="auto", extent=(-.5, n + .5, n - .5, -.5))
    for i in range(n):
        for j in range(n + 1):
            ax.text(j, i, f"{int(m[i, j])}\n({pct[i, j]:.0f}%)", ha="center", va="center", fontsize=9.5, color="white" if pct[i, j] > 60 else "black")
    for j, k in enumerate(g):
        ax.add_patch(Rectangle((j - .5, n - .5), 1, 1, color=plt.get_cmap("Reds")(min(no["falseActivationsPerHour"][k], 20) / 20 * .6 + .08), lw=0))
        ax.text(j, n, f'{no["falseActivations"][k]}\n({no["falseActivationsPerHour"][k]:.1f} per hour)', ha="center", va="center", fontsize=9.5)
    ax.add_patch(Rectangle((n - .5, n - .5), 1, 1, color=plt.get_cmap("Blues")(.08), lw=0)); ax.text(n, n, "correctly\nquiet", ha="center", va="center", fontsize=9.5)
    h = list(no["hours"].values()); hrs = f"{min(h):.2f}" if f"{min(h):.2f}" == f"{max(h):.2f}" else f"{min(h):.2f}-{max(h):.2f}"
    ax.axhline(n - .5, color="white", lw=3); ax.set_xticks(range(n + 1), [names[k] for k in g] + ["None"])
    ax.set_yticks(range(n + 1), [f'{names[r["gesture"]]}\n(n = {r["starts"]})' for r in c["rows"]] + [f"No gesture\n({hrs} h)"])
    ax.set(xlim=(-.5, n + .5), ylim=(n + .5, -.5), xlabel="Detector that fired", ylabel="Annotated"); ax.spines[:].set_visible(False); ax.tick_params(length=0); save(fig, "event-confusion")


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    metrics = json.loads((PAPER / "codex-assets/derived/metrics.json").read_text())
    for f in (system_overview, sensor_placement, interaction_states, data_pipeline, cnnv2, event_scoring, hardware, protocol, day_transfer, replay_plots): f()
    operating_points(metrics); four_class(metrics)
