"""Offline signed-axis sensitivity check, not a Kalman or closed-loop simulation.

CSV flow sums already contain (-deltaY, -deltaX). Preserve the recorded
attitude, gyro and height for all candidates. Compare binned velocity changes
to integrated stateEstimate acceleration (world g, also estimator-dependent).
Host timestamps for acceleration are approximate. No independent ground truth.
"""
import argparse
import cmath
import csv
import itertools
import math
from pathlib import Path

AXES = [(x, y) for a, b in [('Y', 'X'), ('X', 'Y')]
        for x, y in itertools.product(('-'+a, '+'+a), ('-'+b, '+'+b))]
RAD = math.radians(4.2 / 30)


def transform(counts, axes):
    raw = {'X': -counts.imag, 'Y': -counts.real}
    return complex(*(raw[a[1]] * (1 if a[0] == '+' else -1) for a in axes))


def read(path):
    launch = None
    with path.open() as f:
        for row in csv.DictReader(line for line in f if not line.startswith('#')):
            if row['phase'] == 'TakingOff' and row.get('yaw'):
                launch = float(row['yaw'])
            if row['phase'] not in ('Flying', 'Landing'):
                continue
            keys = ('seconds flow_ms flow_sum_x flow_sum_y gyro_x gyro_y yaw '
                    'roll pitch z range flow ax ay nav_age_ms attitude_age_ms').split()
            if all(row.get(k) and math.isfinite(float(row[k])) for k in keys):
                yield dict({k: float(row[k]) for k in keys}, launch=launch)


def replay(rows, axes, width=.18, gyro_factor=1.25, max_age=500, trim=False):
    # Rotate every increment into the frame at launch, including acceleration.
    heading = math.radians(rows[0]['launch'] if rows[0].get('launch') is not None else rows[0]['yaw'])
    rotation = cmath.exp(-1j * heading)
    prev = None
    displacement = dv = 0j
    duration = over = 0.
    bins, errors = [], []
    gap = 0
    for r in rows:
        if not (.15 <= r['range'] < 4 and .1 <= r['z'] < 4 and r['flow'] >= 10
                and max(r['nav_age_ms'], r['attitude_age_ms']) <= max_age):
            prev = None
            bins = []
            continue
        if prev is None:
            prev = r
            continue
        dt = ((int(r['flow_ms']) - int(prev['flow_ms'])) & 0xffffff) / 1000
        if dt == 0:
            continue
        p, prev = prev, r
        if dt > .1 or r['seconds'] - p['seconds'] > .15:
            gap += 1
            bins = []
            continue
        def mean(key):
            return (r[key] + p[key]) / 2
        def height(a):
            return a['z'] / (math.cos(math.radians(a['pitch'])) * math.cos(math.radians(a['roll'])))
        counts = complex(r['flow_sum_x'] - p['flow_sum_x'], r['flow_sum_y'] - p['flow_sum_y'])
        gyro = complex(mean('gyro_y'), -mean('gyro_x')) * math.pi / 180
        turn = p['yaw'] + math.remainder(r['yaw'] - p['yaw'], 360) / 2
        angle = transform(counts, axes) * RAD + gyro_factor * gyro * dt
        step = angle * (height(p) + height(r)) / 2 * cmath.exp(1j * math.radians(turn)) * rotation
        # Keep fast samples in the comparison so rejecting one axis cannot win.
        if abs(step) > 2 * dt:
            over += dt
        # For a fair sensitivity check discard the same intervals for all
        # mappings when any candidate exceeds the desktop speed limit.
        if trim and any(abs(transform(counts, candidate) * RAD + gyro_factor * gyro * dt)
                        * (height(p) + height(r)) / 2 > 2 * dt for candidate in AXES):
            bins = []
            continue
        displacement += step
        duration += dt
        dv += complex(mean('ax'), mean('ay')) * 9.80665 * rotation * (r['seconds'] - p['seconds'])
        if not bins or bins[-1][0] >= width:
            bins.append([0., 0j, 0j])
        b = bins[-1]
        b[0] += dt
        b[1] += step
        b[2] += dv * dt
        if b[0] >= width and len(bins) > 1:
            a = bins[-2]
            errors.append((b[1]-b[2])/b[0] - (a[1]-a[2])/a[0])
    return displacement, duration, errors, gap, over


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('files', nargs='+', type=Path)
    parser.add_argument('--width', type=float, default=.18)
    parser.add_argument('--gyro', type=float, default=1.25)
    parser.add_argument('--max-age', type=float, default=500)
    parser.add_argument('--trim', action='store_true', help='common 2 m/s filter across all mappings')
    args = parser.parse_args()
    print('Raw mapping (forward,left), summed cm over retained intervals, '
          'RMS velocity-change mismatch m/s, seconds over 2 m/s')
    pooled = {a: [] for a in AXES}
    for path in args.files:
        rows = list(read(path))
        if not rows:
            raise ValueError(f'{path}: no complete airborne records')
        for axes in AXES:
            d, seconds, errors, gaps, over = replay(rows, axes, args.width, args.gyro, args.max_age, args.trim)
            if axes == AXES[0]:
                print(path.name, f'{seconds:.3f}s, {gaps} gaps, {len(errors)} comparisons')
            pooled[axes].extend(errors)
            print(*axes, f'{100*d.real:7.1f} {100*d.imag:7.1f} {rms(errors):6.3f} {over:.3f}')
    print('Pooled RMS', ' '.join(''.join(a)+f'={rms(e):.3f}' for a,e in pooled.items()))


def rms(values):
    return math.sqrt(sum(abs(v)**2 for v in values)/len(values)) if values else math.nan


if __name__ == '__main__':
    main()
