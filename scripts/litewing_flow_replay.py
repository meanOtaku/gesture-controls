"""Exercise the firmware's actual innovation gate on sparse saved EKF pairs.

This tests decisions on historical predictions, not closed-loop trajectories.
The CSV has one max jitter value, no historical P cross terms, no per-burst dt,
and asynchronous blocks. Approximate HPH' by velocity variance at nominal 5 ms.
"""
import argparse
import csv
import math
from test_litewing_firmware import FirmwareTests, FW
from pathlib import Path
import subprocess
import tempfile


DRIVER = r"""
#include <assert.h>
#include <stdio.h>
#include "litewing_flow.h"
#include "flow_noise.h"
int main(void) {
  assert(lwFlowWeight(0,0,1,1,0,0)==1);
  assert(lwFlowWeight(1,-1,1,1,0,1)==2);
  assert(lwFlowWeight(3,0,1,1,0,0)==1.5f);
  assert(lwFlowWeight(3,3,1,1,0,0)==0);
  assert(lwFlowWeight(3,3,1,1,.8f,0)>1);
  assert(lwFlowWeight(3,-3,1,1,.8f,0)==0);
  assert(lwFlowWeight(5,0,1,1,0,1)==0);
  assert(lwFlowWeight(1,0,1,1,1,0)==0);
  assert(lwFlowWeight(NAN,0,1,1,0,0)==0);
  assert(lwFlowWeight(0,0,0,1,0,0)==0);
  // Steady translation, jitter, recovery, and an isolated spike.
  flowNoise_t noise={0};
  for(int i=0;i<80;i++) flowNoiseUpdate(&noise,3);
  assert(noise.variance==0);
  for(int i=0;i<100;i++) flowNoiseUpdate(&noise,3+(i%2?10:-10));
  assert(noise.variance>100);
  for(int i=0;i<300;i++) flowNoiseUpdate(&noise,3);
  assert(noise.variance<.02f);
  float prior=1+noise.variance;
  flowNoiseUpdate(&noise,9);
  assert(!lwFlowWeight(6,0,prior,1,0,0));
  assert(lwFlowWeight(0,0,prior,1,0,0)==1);
  float ex,ey,z,sigma,vx,vy;
  int conflict;
  while(scanf("%f%f%f%f%f%f%d",&ex,&ey,&z,&sigma,&vx,&vy,&conflict)==7) {
    // Replay each residual around zero velocity. This preserves the recorded
    // innovation and velocity Jacobian without inventing P cross terms.
    kalmanCoreData_t k={0};
    k.Pm=(Mat){9,9,&k.P[0][0]};
    k.S[KC_STATE_Z]=z;
    k.R[2][2]=1;
    k.P[KC_STATE_PX][KC_STATE_PX]=vx;
    k.P[KC_STATE_PY][KC_STATE_PY]=vy;
    Axis3f gyro={0};
    flowMeasurement_t f={.dt=.005f,.stdDevX=sigma,.stdDevY=sigma,.dpixelx=ex,.dpixely=ey};
    uint32_t old=flowSoftened;
    bool ok=kalmanCoreUpdateWithFlow(&k,&f,&gyro,conflict);
    float h=.005f/(.14f*DEG_TO_RAD*z);
    float xx=h*h*vx+sigma*sigma, yy=h*h*vy+sigma*sigma;
    float dx=ex*ex<=25*xx ? ex*h*vx/xx : 0;
    float dy=ey*ey<=25*yy ? ey*h*vy/yy : 0;
    printf("%d %.8f %.8f\n",!ok?0:old==flowSoftened?1:2,
           hypotf(dx,dy),hypotf(k.S[KC_STATE_PX],k.S[KC_STATE_PY]));
  }
}
"""


def snapshots(path):
    last = -math.inf
    with path.open() as f:
        for r in csv.DictReader(line for line in f if not line.startswith("#")):
            if r["phase"] not in ("Flying", "Landing"):
                continue
            fields = ("seconds ekf_age_ms launch_age_ms xy_conflict range z flow_noise "
                      "shutter flow pred_x pred_y meas_x meas_y var_vx var_vy").split()
            if not all(r.get(k) and math.isfinite(float(r[k])) for k in fields):
                continue
            v = {k: float(r[k]) for k in fields}
            stamp = round(1000*v["seconds"]) - v["ekf_age_ms"]
            if stamp <= last+2:
                continue
            last = stamp
            if (v["ekf_age_ms"] > 100 or not .15 <= v["range"] < 4 or v["flow"] < 10
                    or not .1 <= v["z"] < 4):
                continue
            # Do not assign an old warning to a new burst.
            conflict = v["xy_conflict"] and v["launch_age_ms"] <= 150
            sigma = max(.1, .0007984*v["shutter"]+.4335, v["flow_noise"])
            yield (v["meas_x"]-v["pred_x"], v["meas_y"]-v["pred_y"], sigma,
                   v["z"], v["var_vx"], v["var_vy"], int(conflict))


def evaluate(exe, samples, scale):
    lines = []
    for x, y, sigma, z, vx, vy, conflict in samples:
        lines.append(f"{x} {y} {z} {sigma*scale} {vx} {vy} {conflict}\n")
    result = subprocess.run([exe], input="".join(lines), text=True, capture_output=True, check=True)
    decisions = [list(map(float, line.split())) for line in result.stdout.splitlines()]
    assert len(decisions) == len(samples)
    weights, before, after = zip(*decisions)
    counts = [weights.count(w) for w in (1, 2, 0)]
    return f"{counts} max |dv| {max(before):.3f} -> {max(after):.3f} m/s"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, nargs="*")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        exe = Path(folder) / "flow"
        subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-I",
                        FW/"components/core/crazyflie/modules/interface", "-I",
                        FW/"components/drivers/spi_devices/pmw3901/include",
                        "-x", "c", "-", "-lm", "-o", exe], input=FirmwareTests.flow_source() + DRIVER, text=True, check=True)
        subprocess.run([exe], input="", text=True, check=True)
        print("Synthetic firmware checks passed. Counts are full / softened / rejected.")
        for path in args.files:
            samples = list(snapshots(path))
            if not samples:
                raise ValueError(f"No usable flight samples in {path}")
            print(path.name, len(samples), *(f"{s}x {evaluate(exe,samples,s)}" for s in (1,.8,1.2)))


if __name__ == "__main__":
    main()
