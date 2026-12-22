"""Read LiteWing recorder CSVs offline. Never opens the link or writes settings."""
import argparse
import csv
import math
import statistics
from pathlib import Path


def number(row, name):
    try:
        return float(row.get(name, ""))
    except (TypeError, ValueError):
        return math.nan


def load(path):
    with path.open(encoding="utf8") as stream:
        lines = stream.readlines()
    if any("dry run" in line.lower() for line in lines if line.startswith("#")):
        raise ValueError("dry run")
    return list(csv.DictReader(line for line in lines if not line.startswith("#")))


def steady(row):
    # A command near the apex of a climb is only a rough proxy for equilibrium.
    if "setpoint" in row and (row["setpoint"] not in ("position", "level") or
            any(number(row, key) != 0 for key in ("steer_forward", "steer_left", "steer_turn", "steer_up")) or
            any(not 0 <= number(row, key) < 150 for key in ("nav_age_ms", "attitude_age_ms"))):
        return False
    return (number(row, "seconds") >= 1.2 and
            0.15 < number(row, "range") < 1.1 and
            abs(number(row, "vz")) <= 0.05 and
            math.hypot(number(row, "vx"), number(row, "vy")) <= 0.15 and
            all(abs(number(row, key)) <= 5 for key in ("roll", "pitch")) and
            all(0 < number(row, key) < 65535 for key in ("m1", "m2", "m3", "m4")) and
            20000 <= number(row, "thrust") <= 50000)


def sustained_thrust(rows):
    """One second of contiguous, level, unsteered hover at a fixed target."""
    window = []
    for r in rows:
        t = number(r, "seconds")
        if (r.get("phase") != "Flying" or r.get("setpoint") not in ("level", "position")
                or not steady(r) or not math.isfinite(t)
                or not abs(number(r, "range") - number(r, "target")) <= .03
                or (r.get("tof_age_ms") and not 0 <= number(r, "tof_age_ms") < 100)):
            window.clear()
            continue
        if window and (not 0 <= t-window[-1][0] <= .15 or number(r, "target") != window[0][2]):
            window.clear()
        if not window or t-window[-1][0] >= .049:
            window.append((t, number(r, "thrust"), number(r, "target")))
        if len(window) >= 12 and t-window[0][0] >= 1:
            return statistics.median(x[1] for x in window)
    return None


def rotation(rows, axis, scale):
    """One slow rotation around the flow sensor's optical centre, starting and ending at rest."""
    if not .7 <= scale <= 1.3 or len(rows) < 12:
        raise ValueError("need a calibrated axis and at least 12 readings")
    for r in rows:
        if (r["phase"] != "Disarmed" or not number(r, "flow") >= 10
                or not .15 <= number(r, "range") <= 1
                or any(number(r, f"m{i}") != 0 for i in range(1, 5))):
            raise ValueError("requires disarmed, no motor output, good flow and valid height")
    angles = []
    for k in ("gyro_x", "gyro_y", "gyro_z"):
        angle = 0
        for a, b in zip(rows, rows[1:]):
            dt = number(b, "seconds") - number(a, "seconds")
            if not 0 < dt < .15:
                raise ValueError("gap in gyroscope readings")
            angle += .5*(number(a,k)+number(b,k))*dt
        angles.append(angle)
    index = 0 if axis == "roll" else 1
    angle = angles[index]
    if not 8 <= abs(angle) <= 35 or any(not abs(v) < .2*abs(angle)
                                         for i,v in enumerate(angles) if i != index):
        raise ValueError("use a single 8–35 degree rotation on one axis")
    key = "flow_sum_y" if axis == "roll" else "flow_sum_x"
    counts = number(rows[-1], key) - number(rows[0], key)
    factor = scale * counts * (4.2/30) / (angle if axis == "roll" else -angle)
    if not .5 <= factor <= 1.5:
        raise ValueError("rotation outside calibration bounds, check direction and sensor centre")
    return factor


def hover(rows):
    flying = [r for r in rows if r["phase"] == "Flying"]
    if not flying:
        raise ValueError("no flight")
    peak = max((number(r, "range") - number(r, "target") for r in flying
                if 0 < number(r, "range") < 4), default=math.nan)
    xy = [math.hypot(number(r, "x") - number(r, "spot_x"),
                     number(r, "y") - number(r, "spot_y")) for r in flying
          if r.get("setpoint", "position") == "position"]
    samples = []
    last = -math.inf
    for r in flying:
        # The controller block arrives at 20 Hz, slower than CSV writes.
        if steady(r) and number(r, "seconds") - last >= 0.05:
            samples.append(number(r, "thrust"))
            last = number(r, "seconds")
    estimate = statistics.median(samples) if len(samples) >= 5 else None
    print(f"peak over target {peak*100:.1f} cm, peak estimated XY error "
          f"{max(filter(math.isfinite, xy), default=math.nan)*100:.1f} cm, "
          f"{len(samples)} low-speed samples, thrust {estimate or 'insufficient data'}")
    return estimate


def carry(rows, axis, metres):
    if not math.isfinite(metres) or metres < 0.2 or len(rows) < 10:
        raise ValueError("use a measured carry of at least 20 cm and 10 samples")
    for r in rows:
        if (r["phase"] != "Disarmed" or
                not all(number(r, k) == 0 for k in ("m1", "m2", "m3", "m4")) or
                not 0.15 <= number(r, "range") <= 1 or
                not number(r, "flow") >= 10 or
                not all(abs(number(r, k)) < 5 for k in ("roll", "pitch")) or
                not abs(math.remainder(number(r, "yaw")-number(rows[0], "yaw"), 360)) < 5):
            raise ValueError("carry requires disarmed, level, steady heading and good flow")
    heights = [number(r, "range") for r in rows]
    if max(heights) - min(heights) > 0.05:
        raise ValueError("carry height varied by more than 5 cm")
    # The firmware already maps its cumulative counts to body forward and left.
    unit = statistics.median(heights) * math.radians(4.2) / 30
    delta = [(number(rows[-1], k) - number(rows[0], k))*unit
             for k in ("flow_sum_x", "flow_sum_y")]
    along, across = delta if axis == "forward" else reversed(delta)
    if not math.isfinite(along + across) or along <= 0 or abs(across) > 0.2 * along:
        raise ValueError(f"check direction, mounting and counters, forward/left metres {delta}")
    return along, across, metres / along


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="+")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--rotation", choices=["roll", "pitch"])
    mode.add_argument("--calibrate-thrust", action="store_true")
    parser.add_argument("--scale", type=float, default=1.0)
    mode.add_argument("--carry", choices=["forward", "left"])
    parser.add_argument("--metres", type=float, default=0.5)
    args = parser.parse_args()
    estimates = []
    for path in dict.fromkeys(path.resolve() for path in args.files):
        print(path.name, end="  ")
        try:
            rows = load(path)
            if args.calibrate_thrust:
                estimate = sustained_thrust(rows)
                if estimate is None:
                    raise ValueError("no continuous second of settled hover")
                estimates.append(estimate)
                print(f"settled thrust {estimate:.0f}")
            elif args.rotation:
                print(f"gyro compensation estimate {rotation(rows, args.rotation, args.scale):.3f}")
            elif args.carry:
                along, across, factor = carry(rows, args.carry, args.metres)
                print(f"{along:.3f} m along, {across:.3f} m across, relative scale {factor:.3f}")
            else:
                estimate = hover(rows)
                if estimate:
                    estimates.append(estimate)
        except (ValueError, KeyError) as exc:
            print(f"skipped ({exc})")
    if args.calibrate_thrust and (len(estimates)<3 or max(estimates)-min(estimates) > .05*statistics.median(estimates)):
        print("Calibration withheld. Need three distinct consistent flights within a 5% spread.")
        return
    if estimates:
        print(f"Median low-speed thrust across {len(estimates)} flights: "
              f"{statistics.median(estimates):.0f}. Diagnostic only, no settings changed.")


if __name__ == "__main__":
    main()
