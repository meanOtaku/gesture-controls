"""Compare initial hands-off position hold across LiteWing flight CSVs.

Times are desktop observations. Blocks arrive separately and can be stale.
Left is positive in the current body frame. Acceleration is the reported
world-frame estimate rotated by heading, not raw IMU or ground truth.
"""
import argparse
import csv
import math
from pathlib import Path
from statistics import median


def left(row, x, y):
    heading = math.radians(float(row['yaw']))
    return math.cos(heading)*float(row[y]) - math.sin(heading)*float(row[x])


def analyze(path):
    with path.open() as f:
        reader = csv.DictReader(line for line in f if not line.startswith('#'))
        launch = []
        for row in reader:
            if row['phase'] not in ('TakingOff', 'Flying'):
                if launch:
                    break
                continue
            if row['setpoint'] not in ('level', 'position') or any(
                    float(row[k] or 0) for k in ('steer_forward','steer_left','steer_up','steer_turn')):
                break
            launch.append(row)
    hold = [r for r in launch if r['setpoint'] == 'position']
    if not hold:
        return None
    start = float(hold[0]['seconds'])
    before = [r for r in launch if start-.090 <= float(r['seconds']) < start]
    if not before:
        return None
    def first_ms(condition):
        return next((round(1000*(float(r['seconds'])-start)) for r in hold if condition(r)), None)

    motors = [float(r[k]) for r in hold for k in ('m1','m2','m3','m4') if r[k]]
    return {
        'file': path.name,
        'initial_yaw_deg': round(float(launch[0]['yaw']), 1),
        'initial_left_acc_g': round(left(launch[0], 'ax', 'ay'), 3),
        'roll_before_hold_deg': round(median(float(r['roll']) for r in before), 2),
        'hold_ms': round(start*1000),
        'range_at_hold_cm': round(float(hold[0]['range'])*100, 1),
        'first_right_request_after_hold_ms': first_ms(lambda r: float(r['want_roll']) > 0),
        'first_nonnegative_roll_after_hold_ms': first_ms(lambda r: float(r['roll']) >= 0),
        'last_unsteered_left_cm_s': round(100*left(hold[-1], 'vx', 'vy'), 1),
        'max_rtt_ms': max((int(r['rtt_ms']) for r in launch if r['rtt_ms']), default=None),
        'max_attitude_age_ms': max((int(r['attitude_age_ms']) for r in hold if r['attitude_age_ms']), default=None),
        'min_motor_request': min(motors, default=None),
        'max_motor_request': max(motors, default=None),
    }


if __name__ == '__main__':
    import sys
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('flights', nargs='+', type=Path)
    results = [report for path in parser.parse_args().flights if (report := analyze(path))]
    if not results:
        parser.error('No initial unsteered level-to-position transitions found')
    writer = csv.DictWriter(sys.stdout, fieldnames=list(results[0]))
    writer.writeheader()
    writer.writerows(results)
