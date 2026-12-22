"""Offline XY correction ablation. Keeps historical velocities, attitude and control.
This is not a full EKF rerun. Sensor bursts and the full covariance aren't logged.
"""
import argparse
import csv
import math
import os
from pathlib import Path
import subprocess
import tempfile

FW = Path(os.environ.get("LITEWING_FIRMWARE", Path.home() / "esp/litewing-firmware"))
DRIVER = r"""
#include <assert.h>
#include <stdio.h>
#include "litewing_guard.h"
int main(void) {
  assert(lwHorizontalGain(-.5f,false)==-.5f);
  assert(lwHorizontalGain(.3f,true)==0);
  LwConsistency test={0};
  float e;
  // Consistent diagonal motion across timer wrap, then an unexplained jump.
  for(unsigned i=0;i<=2;i++)
    assert(!lwCheckMotion(&test,UINT32_MAX-50+100*i,i*.1f,-(float)i*.05f,1,-.5f,&e));
  assert(e<1e-5f);
  assert(!lwCheckMotion(&test,249,.3f,-.15f,1,-.5f,&e));
  assert(lwCheckMotion(&test,349,.4f,-.3f,1,-.5f,&e));
  assert(!lwCheckMotion(&test,500,50,50,0,0,&e) && e==0);
  assert(!lwCheckMotion(&test,510,NAN,0,0,0,&e) && !test.active);
  unsigned t;
  float x,y,vx,vy,dx,dy;
  LwConsistency old={0},patched={0};
  while(scanf("%u%f%f%f%f%f%f",&t,&x,&y,&vx,&vy,&dx,&dy)==7){
    float before,after;
    int a=lwCheckMotion(&old,t,x,y,vx,vy,&before);
    float keep=lwHorizontalGain(1,true);
    int b=lwCheckMotion(&patched,t,x+(keep-1)*dx,y+(keep-1)*dy,vx,vy,&after);
    if(t>=200) printf("%f %f %d %d\n",before,after,a,b);
  }
}
"""


def series(rows, age, fields):
    # Timestamp each block separately. Repeated snapshots can round by 1 ms.
    out = {}
    for r in rows:
        if not r[age] or not all(r[k] for k in fields):
            continue
        t = round(float(r["seconds"]) * 1000) - int(r[age])
        v = tuple(float(r[k]) for k in fields)
        if all(map(math.isfinite, v)) and (not out or t > next(reversed(out)) + 2):
            out[t] = v
    return out


def replay(path, exe):
    with path.open() as f:
        rows = [r for r in csv.DictReader(l for l in f if not l.startswith("#"))
                if r["phase"] in ("TakingOff", "Flying", "Landing")]
    pos = series(rows, "nav_age_ms", ("x", "y"))
    vel = series(rows, "attitude_age_ms", ("vx", "vy"))
    corr = series(rows, "correction_age_ms", ("flow_corr_x", "flow_corr_y",
                                              "tof_corr_x", "tof_corr_y"))
    if not pos or not vel or not corr:
        raise ValueError(f"{path}: missing active-flight diagnostic blocks")
    samples = {}
    for c, (fx, fy, tx, ty) in corr.items():
        t = min(pos, key=lambda k: abs(k-c))
        # Half the nominal 50 ms navigation period.
        if abs(t-c) <= 25:
            samples[t] = (fx+tx, fy+ty)
    # Each overlapping window has fresh endpoints. Interior position isn't
    # used by lwCheckMotion, which integrates velocity between endpoints.
    # Keep the final interval intact so the first check at >=200 ms
    # uses the synchronized end sample, never an intermediate velocity tick.
    windows = []
    for start, (cx, cy) in samples.items():
        end = next((t for t in samples if 200 <= t-start <= 260), None)
        if end is None:
            continue
        times = [start] + [t for t in vel if start < t < start + 200] + [end]
        if max(b-a for a, b in zip(times, times[1:])) > 100:
            continue
        lines = []
        for t in times:
            v = min(vel, key=lambda k: abs(k-t))
            if abs(v-t) > 40:
                break
            x, y = pos.get(t, pos[start])
            dx, dy = samples.get(t, (cx, cy))
            lines.append(f"{t-start} {x} {y} {vel[v][0]} {vel[v][1]} {dx-cx} {dy-cy}")
        else:
            result = subprocess.check_output([exe], input="\n".join(lines)+"\n", text=True)
            assert len(result.splitlines()) == 1
            windows.append((start, end, *map(float, result.split())))
    if not windows:
        raise ValueError(f"{path}: no usable synchronized windows")
    worst = max(windows, key=lambda w: w[2])
    print(f"{path.name}: {len(windows)} overlapping windows, "
          f"above 5 cm {sum(int(w[4]) for w in windows)} -> {sum(int(w[5]) for w in windows)}, "
          f"peak {100*worst[2]:.2f} -> {100*max(w[3] for w in windows):.2f} cm, "
          f"original worst {worst[0]}–{worst[1]} ms becomes {100*worst[3]:.2f} cm")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", nargs="+", type=Path)
    with tempfile.TemporaryDirectory() as temp:
        exe = Path(temp) / "check"
        subprocess.run(["cc", "-std=c11", "-I", FW/"components/core/crazyflie/modules/interface",
                        "-x", "c", "-", "-lm", "-o", exe], input=DRIVER, text=True, check=True)
        for recording in parser.parse_args().csv:
            replay(recording, exe)
