"""Offline comparison of LiteWing position and world velocity. Prints self-contained HTML."""
import argparse
import html
import math
from pathlib import Path
from statistics import median

from litewing_hover import load, number


def stream(rows, age, keys):
    # Same block may be observed on several recording ticks. Ages have ms resolution.
    samples = []
    for row in rows:
        t = round(number(row, "seconds") - number(row, age) / 1000, 3)
        sample = [t, *(number(row, k) for k in keys)]
        if not all(map(math.isfinite, sample)):
            raise ValueError("missing block timing or measurements")
        if samples and t - samples[-1][0] < .005:
            continue
        if samples and t - samples[-1][0] > .2:
            raise ValueError("telemetry gap over 200 ms")
        samples.append(sample)
    if len(samples) < 2:
        raise ValueError("too few distinct samples")
    return samples


def integrate(v, start, end, axis):
    """Trapezoids with linear interpolation at both ends, no extrapolation."""
    if not v[0][0] <= start <= end <= v[-1][0]:
        raise ValueError("velocity does not cover the time window")
    total = 0
    for a, b in zip(v, v[1:]):
        l, r = max(start, a[0]), min(end, b[0])
        if l < r:
            fraction = ((l+r)/2 - a[0]) / (b[0] - a[0])
            total += (r-l) * (a[axis] + fraction * (b[axis]-a[axis]))
    return total


def chart(title, points, names):
    low = min(0, math.floor(min(min(p[1:]) for p in points)))
    high = max(1, math.ceil(max(max(p[1:]) for p in points)))
    first, last = points[0][0], points[-1][0]
    def x(t):
        return 48 + 368*(t-first)/(last-first)
    def y(v):
        return 14 + 132*(high-v)/(high-low)
    out = [f'<h3>{title}</h3><svg viewBox="0 0 440 180" role="img" aria-label="{title}">']
    for val in sorted({low, 0, high}):
        out.append(f'<path d="M48 {y(val)}h368" stroke="#c8d4de"/><text x="40" y="{y(val)+4}" text-anchor="end">{val}</text>')
    for t in [first, (first+last)/2, last]:
        out.append(f'<text x="{x(t)}" y="169" text-anchor="middle">{t:.2f}s</text>')
    legend = []
    for i, (name, colour) in enumerate(zip(names, ["#006c71", "#b64216"]), 1):
        coords = " ".join(f"{x(p[0]):.2f},{y(p[i]):.2f}" for p in points)
        out.append(f'<polyline stroke="{colour}" stroke-width="2.4" fill="none" points="{coords}"/>')
        legend.append(f'<b style="color:{colour}">{name} {points[-1][i]:+.1f} cm</b>')
    return "".join(out) + '</svg>' + ' · '.join(legend)


def corrections(rows, start, end):
    """Keep corrections on their own receipt clock, with no invented intermediate samples."""
    if not any(r.get("flow_corr_x") for r in rows):
        return "<p>Legacy recording. No per-sensor correction totals.</p>"
    try:
        samples = stream(rows, "correction_age_ms", [
            "flow_corr_x", "flow_corr_y", "tof_corr_x", "tof_corr_y",
            "flow_rejects", "tof_rejects"])
    except ValueError:
        return "<p>Incomplete correction telemetry.</p>"
    selected = [s for s in samples if start <= s[0] <= end]
    if len(selected) < 3:
        return "<p>Too few correction samples.</p>"
    first, last = selected[0], selected[-1]
    if last[5] < first[5] or last[6] < first[6]:
        return "<p>Counter reset during analysis window.</p>"
    result = ""
    for axis, label in enumerate(["X", "Y"], 1):
        series = [(r[0], 100*(r[axis]-first[axis]), 100*(r[axis+2]-first[axis+2]))
                  for r in selected]
        result += chart(f"{label} corrections · cm", series, ["Optical flow", "Range"])
    return result + (f"<p>Rejected in this interval: {last[5]-first[5]:.0f} flow axes, "
                     f"{last[6]-first[6]:.0f} range readings.</p>")


def report(path):
    rows = [r for r in load(path) if r["phase"] == "Flying"]
    p = stream(rows, "nav_age_ms", ["x", "y", "range", "z"])
    v = stream(rows, "attitude_age_ms", ["vx", "vy"])
    end = min(p[-1][0], v[-1][0])
    window = [r for r in p if max(v[0][0], end-.6) <= r[0] <= end]
    if len(window) < 3 or window[-1][0]-window[0][0] < .4:
        raise ValueError("insufficient overlap")
    ref = window[0]
    result = f'<section><h2>{html.escape(path.stem)}</h2>'
    result += f'<p>Peak range <strong>{max(r[3] for r in p)*100:.1f} cm</strong> · median absolute height disagreement {median(abs(r[3]-r[4]) for r in p)*100:.1f} cm</p>'
    for axis, label in enumerate(["X", "Y"], 1):
        data = [(r[0], 100*(r[axis]-ref[axis]), 100*integrate(v,ref[0],r[0],axis)) for r in window]
        result += chart(f"{label} displacement · cm", data, ["Position change", "Integrated velocity"])
    result += corrections(rows,ref[0],window[-1][0])
    result += chart("Height during Flying · cm", [(r[0], r[3]*100, r[4]*100) for r in p], ["Range", "Estimate"])
    return result + '</section>'


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="+")
    args = parser.parse_args()
    reports = "".join(report(path) for path in args.files)
    print("""<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>LiteWing · Estimator check</title><style>
body{font:16px/1.5 system-ui;background:#f2f6f7;color:#142e42;margin:4% auto;padding:0 3%;max-width:1100px}
main{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,425px),1fr));gap:20px}
section{background:white;border:1px solid #dce6eb;border-radius:16px;padding:5%}
h2{font-size:18px}h3{font-size:15px;border-top:1px solid #ddd;padding-top:18px}
text{font-size:12px;fill:#516479}svg{width:100%}b{font-size:13px}p{max-width:90ch}
</style><h1>LiteWing · Estimator check</h1>
<p>XY charts start at zero over the last shared 0.6 seconds or less of the Flying phase.
The lines compare two outputs of the same filter. Their separation can include measurement corrections,
sampling and timing error. Neither line is independent ground truth.</p><main>""" + reports + """</main>
<p>Times are seconds from recording start, adjusted for each block’s age on the host.
Velocity is interpolated between packets. Height spans the recorded Flying phase, excluding landing and motor cutoff.</p>""")
