"""How badly the optical flow slips in LiteWing flight recordings.

When the sensor matches its picture a whole pixel off, it reports 10 to 11 counts per pixel (30 pixels over 42
degrees, 4.2 degrees per 30 counts) that never happened. Those readings pile up near 10, 21, 31 and 42.
"speed" is what the added-up counts claim over 0.1 s: a hovering drone's should vary by well under 0.3 m/s.

    python3 scripts/litewing_slip.py <flight.csv> ...
"""
import csv
import math
import statistics
import sys

METRES = math.radians(4.2) / 30


def slipped(count):
    size = abs(count)
    return size >= 9 and min(abs(size - 10.4 * pixels) for pixels in (1, 2, 3, 4)) <= 1


def airborne(path):
    """Distinct flow readings above 15 cm with the motors on."""
    last, rows = None, []
    with open(path) as file:
        for row in csv.DictReader(line for line in file if not line.startswith("#")):
            needed = ("flow_dx", "flow_dy", "flow_ms", "flow_sum_x", "flow_sum_y", "range", "m1", "shutter", "flow")
            if not all(row.get(name) for name in needed):
                continue
            reading = {name: float(row[name]) for name in needed}
            if reading["flow_ms"] == last or reading["range"] < 0.15 or reading["m1"] <= 0:
                continue
            last = reading["flow_ms"]
            rows.append(reading)
    return rows


def speeds(rows, axis):
    found, start = [], 0
    for end in range(1, len(rows)):
        seconds = (rows[end]["flow_ms"] - rows[start]["flow_ms"]) / 1000
        if seconds >= 0.095:
            counts = rows[end][axis] - rows[start][axis]
            if seconds < 0.3:
                found.append(counts * METRES * rows[start]["range"] / seconds)
            start = end
    return found


def main():
    print("recording              readings  slipped  speed spread fwd/left m/s  quality  shutter")
    for path in sys.argv[1:]:
        rows = airborne(path)
        forward, left = speeds(rows, "flow_sum_x"), speeds(rows, "flow_sum_y")
        if len(forward) < 5:
            print(path.rsplit("/", 1)[-1], " too short")
            continue
        share = statistics.mean(slipped(r["flow_dx"]) or slipped(r["flow_dy"]) for r in rows)
        print(f"{path.rsplit('/', 1)[-1]}  {len(rows):5}  {share:6.0%}   {statistics.pstdev(forward):8.2f} / "
              f"{statistics.pstdev(left):.2f}  {statistics.median(r['flow'] for r in rows):12.0f}  "
              f"{statistics.median(r['shutter'] for r in rows):7.0f}")


if __name__ == "__main__":
    main()
