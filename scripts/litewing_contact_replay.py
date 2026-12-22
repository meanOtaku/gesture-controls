"""Replay launch state transitions and a pitch-only sensitivity model.

The log is downsampled. The model assumes support cancels acceleration while
in contact and g*sin(-pitch) after release. It does not simulate the EKF,
the change in motor response, or the actual path of the vehicle.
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
#include <stdio.h>
#define M2T(t) (t)
#include "litewing_launch.h"
int main(int argc, char **argv) {
  LwLaunch l={0};
  LwAgreement a={0};
  float h,vz,vx,vy,ax,ay;
  unsigned t,stamp,hold;
  while(scanf("%u %u %f %f %f %f %f %f %u",&t,&stamp,&h,&vz,&vx,&vy,&ax,&ay,&hold)==9) {
    if(!l.phase && argc>1) lwLaunchStep(&l,t,true,false,stamp,h,0,0);
    lwLaunchStep(&l,t,false,true,stamp,h,vz,hypotf(ax,ay));
    if(hold && l.phase!=LW_SPOOL) lwCompareVelocity(&a,t,vx,vy,ax,ay);
    else { a.active=false; a.checked=false; }
    printf("%u %u %.4f\n",l.phase,a.conflict,a.err);
  }
}
"""


def replay(path, exe, assume_lock=False):
    with path.open() as file:
        lines = file.readlines()
    if any('dry run' in line.lower() for line in lines if line.startswith('#')):
        raise ValueError('requires a real flight')
    rows = []
    for r in csv.DictReader(line for line in lines if not line.startswith('#')):
        if r['phase'] not in ('TakingOff', 'Flying') or r['setpoint'] not in ('position','level'):
            break
        rows.append(r)
    if not rows:
        raise ValueError('requires an active launch interval')
    hold = next(float(r['seconds']) for r in rows if r['setpoint']=='position')
    samples = []
    index = 0
    # Hold last observations at 100 Hz. Block ages bound the usable data.
    for ms in range(round(float(rows[0]['seconds'])*1000), round(float(rows[-1]['seconds'])*1000)+1, 10):
        while index+1<len(rows) and round(float(rows[index+1]['seconds'])*1000)<=ms:
            index += 1
        r = rows[index]
        lag = ms-round(float(r['seconds'])*1000)
        age = lag+float(r['nav_age_ms'])+float(r['tof_age_ms'])
        if lag>100 and ms<hold*1000:
            raise ValueError('gap during launch')
        stamp = (ms+1000-round(age)) % (2**32)
        # Desktop block ages are only proxies for sensor freshness on board.
        valid = (lag+float(r['attitude_age_ms'])<=100 and age<=150
                 and lag+float(r['flow_age_ms'])<=50 and float(r['flow'])>=10)
        inputs = [ms+1000,stamp,r['range'],r['vz'],r['vx'],r['vy'],
                  float(r['ax'])*9.81,float(r['ay'])*9.81,int(ms>=hold*1000 and valid)]
        samples.append((ms, -981*math.sin(math.radians(float(r['pitch']))), inputs))
    data = '\n'.join(' '.join(map(str, s[2])) for s in samples)
    locked = float(rows[0]['ground_phase']) == 2
    if locked and assume_lock:
        return
    out = subprocess.check_output([exe]+(['lock'] if locked or assume_lock else []),input=data,text=True).splitlines()
    x=v=guarded=speed=0
    release=conflict=None
    for (ms,acc,_),line in zip(samples,out,strict=True):
        phase,fault,_ = line.split()
        if phase=='3' and release is None:
            release=ms
        if fault=='1' and conflict is None:
            conflict=ms
        if ms>=hold*1000:
            continue
        dt=min(.01,hold-ms*.001)
        x+=(v+.5*acc*dt)*dt
        v+=acc*dt
        if phase=='2':
            speed=guarded=0
        else:
            guarded+=(speed+.5*acc*dt)*dt
            speed+=acc*dt
    if (locked or assume_lock) and (release is None or release>hold*1000):
        raise ValueError('contact not released by position hold')
    mode = 'recorded lock' if locked else ('hypothetical lock' if assume_lock else 'no lock in first row')
    print(f'{path.name} {mode}, release {release} ms, hold {hold*1000:.0f} ms, '
          f'forward model {x:.2f} -> {guarded:.2f} cm, first disagreement (ms) {conflict}')


if __name__ == '__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('recordings',nargs='+',type=Path)
    with tempfile.TemporaryDirectory() as folder:
        exe=Path(folder)/'contact'
        subprocess.run(['cc','-std=c11','-I',FW/'components/core/crazyflie/modules/interface',
                        '-x','c','-','-lm','-o',exe],input=DRIVER,text=True,check=True)
        for path in parser.parse_args().recordings:
            replay(path,exe)
            replay(path,exe,True)
