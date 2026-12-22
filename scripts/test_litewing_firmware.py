"""Exercise the actual LiteWing outer PID and estimator guards on a host, without hardware."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

FW = Path(os.environ.get("LITEWING_FIRMWARE", Path.home() / "esp/litewing-firmware"))
CORE = FW / "components/core/crazyflie"

# Supply only platform types/hooks. The production filter, PID and position
# controller implementations are compiled together, including the default gains.
PLATFORM = """
#include <assert.h>
#include <stdint.h>
#include <stdbool.h>
#define CONFIG_TARGET_ESP32_S2_DRONE_V1_2 1
#define POSITION_RATE 100
#define M_PI_F 3.14159265358979323846f
#define DEBUG_PRINTI(...)
#define LOG_GROUP_START(...)
#define LOG_GROUP_STOP(...)
#define PARAM_GROUP_START(...)
#define PARAM_GROUP_STOP(...)
#define PARAM_ADD(...)
#define LOG_ADD(...)
typedef enum {modeDisable,modeAbs,modeVelocity} stab_mode_t;
typedef struct {float x,y,z;} vec;
typedef struct {float roll,pitch,yaw;} attitude_t;
typedef struct {vec position,velocity; attitude_t attitude; bool lateralFlowReady,xyConflict;} state_t;
typedef struct {struct {stab_mode_t x,y,z;} mode; vec position,velocity; attitude_t attitude; bool velocity_body;} setpoint_t;
void velocityController(float*,attitude_t*,setpoint_t*,const state_t*);
static inline float constrain(float x,float lo,float hi){return x<lo?lo:(x>hi?hi:x);}
#include "filter.c"
#include "pid.c"
#include "position_controller_pid.c"
"""

CHECKS = """
int main(void) {
  assert(!lwRangeValid(0,-1) && !lwRangeValid(0,65535) && !lwRangeValid(0,0));
  assert(!lwRangeValid(4,300) && lwRangeValid(0,300) && lwRangeValid(6,300));
  uint64_t t=0;
  assert(lwBurstSeconds(&t,5000)==0);
  lwBurstSeconds(&t,10000); // rejected burst still advances clock
  assert(fabsf(lwBurstSeconds(&t,15000)-.005f)<1e-6f);
  assert(lwBurstSeconds(&t,100000)==0);
  assert(lwInnovationValid(10,4,5) && !lwInnovationValid(-11,4,5));
  assert(!lwInnovationValid(NAN,4,5) && !lwInnovationValid(1,0,5));
  assert(lwGain(NAN,1,.7f,1.3f)==1);
  assert(!lwWindup(15,-10,10,-.1f));
  positionControllerInit();
  state_t st={0};
  attitude_t angle={0};
  setpoint_t sp={.mode={modeAbs,modeAbs,modeAbs}};
  float thrust=0;
  st.position.z=sp.position.z=.3f;
  positionController(&thrust,&angle,&sp,&st);
  assert(thrust==36000 && angle.roll==0 && angle.pitch==0);
  // Vertical disturbance has no horizontal demand. Check both asymmetric rails.
  st.velocity.z=-5;
  for(int i=0;i<200;i++) positionController(&thrust,&angle,&sp,&st);
  assert(thrust==65535 && this.pidVZ.pid.integ==0);
  st.velocity.z=5;
  for(int i=0;i<200;i++) positionController(&thrust,&angle,&sp,&st);
  assert(thrust==8000 && this.pidVZ.pid.integ==0);
  st.velocity.z=0;
  sp.position.x=10;
  for(int i=0;i<500;i++) positionController(&thrust,&angle,&sp,&st);
  assert(this.pidX.pid.integ==0 && this.pidVX.pid.integ==0);
  assert(angle.pitch==-20 && angle.roll==0 && thrust==36000);
  // Small persistent bias should accumulate an opposing command.
  sp.position.x=0;
  st.velocity.y=.05f;
  for(int i=0;i<100;i++) positionController(&thrust,&angle,&sp,&st);
  assert(this.pidVY.pid.integ<0 && angle.roll>1.25f && thrust==36000);
  sp.mode.x=sp.mode.y=modeDisable;
  for(int i=0;i<200;i++) positionController(&thrust,&angle,&sp,&st);
  assert(this.pidVY.pid.integ==0 && this.pidVY.pid.outI==0);
  st.velocity.y=0;
  sp.mode.x=sp.mode.y=modeAbs;
  positionController(&thrust,&angle,&sp,&st);
  assert(angle.roll==0 && angle.pitch==0 && limitedUpdates>0);
  return 0;
}
"""


class FirmwareTests(unittest.TestCase):
    @unittest.skipUnless((CORE / "modules/interface/litewing_guard.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_first_hold_tick_counters_body_drift(self):
        # Exercise the real position, attitude and rate PIDs. No transport,
        # motor dynamics or IMU delay is simulated here.
        source = PLATFORM + r"""
#define ATTITUDE_RATE 500
#include "attitude_pid_controller.c"
int main(void) {
  positionControllerInit();
  attitudeControllerInit(1.f / ATTITUDE_RATE);
  for (int heading=-180; heading<=180; heading+=45) {
    for (int sign=-1; sign<=1; sign+=2) {
      positionControllerResetAllPID();
      attitudeControllerResetAllPID();
      state_t st={0};
      st.attitude.yaw=heading;
      float yaw=heading*M_PI_F/180;
      st.velocity.x=-sinf(yaw)*sign*.10f;
      st.velocity.y=cosf(yaw)*sign*.10f;
      setpoint_t sp={.mode={modeDisable,modeDisable,modeAbs}};
      sp.position.z=st.position.z=.3f;
      float thrust,rr,pr,yr;
      attitude_t a={0};
      for(int i=0;i<50;i++) positionController(&thrust,&a,&sp,&st);
      assert(a.roll==0 && a.pitch==0);
      sp.mode.x=sp.mode.y=modeAbs;
      positionController(&thrust,&a,&sp,&st);
      assert(fabsf(a.roll-sign*2.501f)<.001f && fabsf(a.pitch)<.001f);
      attitudeControllerCorrectAttitudePID(0,0,heading,a.roll,a.pitch,heading,&rr,&pr,&yr);
      assert(rr*sign>13 && rr*sign<14);
      attitudeControllerCorrectRatePID(0,0,0,rr,pr,yr);
      assert(rollOutput*sign>0);
    }
  }
}
"""
        self.run_controller(source)

    @unittest.skipUnless((CORE / "modules/interface/litewing_guard.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_lateral_damping(self):
        self.run_controller(PLATFORM + r"""
int main(void) {
  positionControllerInit();
  for(int heading=-180; heading<=180; heading+=45) {
    for(int sign=-1; sign<=1; sign+=2) {
      positionControllerResetAllPID();
      state_t st={.lateralFlowReady=true};
      float yaw=heading*M_PI_F/180;
      st.attitude.yaw=heading;
      st.position.x=-sinf(yaw)*sign*.03f;
      st.position.y=cosf(yaw)*sign*.03f;
      st.velocity.x=-sinf(yaw)*sign*.25f;
      st.velocity.y=cosf(yaw)*sign*.25f;
      setpoint_t sp={.mode={modeAbs,modeAbs,modeAbs}};
      sp.position.z=st.position.z=.30f;
      float thrust;
      attitude_t a={0};
      for(int i=0;i<50;i++) {
        positionController(&thrust,&a,&sp,&st);
        assert(thrust==36000 && fabsf(a.pitch)<.001f);
        assert(a.roll*sign>0 && fabsf(a.roll)<=rpLimit);
        if(i<5) assert(drift.roll==0);
        if(i==5) assert(fabsf(drift.roll-.05f*sign)<.001f);
      }
      assert(fabsf(drift.roll-.75f*sign)<.001f);
      for(int condition=0;condition<8;condition++) {
        state_t test=st;
        setpoint_t command=sp;
        for(int i=0;i<12;i++) positionController(&thrust,&a,&sp,&st);
        assert(drift.roll*sign>0);
        switch(condition) {
          case 0: test.lateralFlowReady=false; break;
          case 1: test.position.z=.10f; break;
          case 2: command.mode.x=command.mode.y=modeVelocity; break;
          case 3: command.position.x=.01f; break;
          case 4: test.velocity.x*=-1; test.velocity.y*=-1; break;
          case 5: command.attitude.yaw+=1; break;
          case 6: command.mode.x=command.mode.y=modeDisable; break;
          case 7: test.velocity.x=test.velocity.y=0; break;
        }
        positionController(&thrust,&a,&command,&test);
        assert(drift.roll==0);
      }
    }
  }
}
""")

    @unittest.skipUnless((CORE / "modules/interface/litewing_launch.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_launch_and_conflict(self):
        self.run_controller(PLATFORM + r"""
#define M2T(x) (x)
#include "litewing_launch.h"
int main(void) {
  LwLaunch l={0};
  lwLaunchStep(&l,10,false,true,10,.03f,0,0);
  assert(l.phase==LW_FREE); // never assume contact on a midair restart
  unsigned t=UINT32_MAX-200;
  lwLaunchStep(&l,t,true,false,t,.03f,0,0);
  for (int i=1;i<=40;i++) {
    lwLaunchStep(&l,t+10*i,false,true,t+10*i,.032f,.03f,.5f);
    assert(l.phase==LW_SPOOL);
  }
  LwLaunch floor=l;
  lwLaunchStep(&l,t+410,false,true,t+410,.055f,.05f,0);
  lwLaunchStep(&l,t+420,false,true,t+410,.055f,.05f,0);
  assert(l.phase==LW_SPOOL); // one range sample, read twice
  lwLaunchStep(&l,t+430,false,true,t+430,.056f,.05f,0);
  assert(l.phase==LW_RELEASED);
  lwLaunchStep(&l,t+440,false,true,t+440,.03f,0,0);
  assert(l.phase==LW_RELEASED);
  l=floor; lwLaunchStep(&l,t+410,false,true,t+410,.055f,.2f,0);
  assert(l.phase==LW_RELEASED);
  l=floor; lwLaunchStep(&l,t+410,false,true,t+410,.08f,0,0);
  assert(l.phase==LW_RELEASED);
  l=floor; lwLaunchStep(&l,t+560,false,true,t+400,.03f,0,0);
  assert(l.phase==LW_RELEASED);
  l=floor; lwLaunchStep(&l,t+810,false,true,t+810,.03f,0,0);
  assert(l.phase==LW_RELEASED);
  l=floor;
  for(int i=0;i<3;i++) lwLaunchStep(&l,t+410+i*10,false,true,t+410,.03f,0,2);
  assert(l.phase==LW_RELEASED);
  LwAgreement a={0};
  assert(lwLimitPosition(&l,&a,true,true));
  assert(lwLimitPosition(&floor,&a,false,true));
  for(int i=0;i<=15;i++) lwCompareVelocity(&a,10*i,.02f*i,0,2,0);
  assert(a.err<.001f && !a.conflict);
  assert(!lwLimitPosition(&l,&a,true,true));
  assert(lwLimitPosition(&l,&a,true,false));
  assert(lwLimitPosition(&(LwLaunch){0},&a,true,true));
  for(int i=1;i<=15;i++) lwCompareVelocity(&a,150+10*i,.3f-.02f*i,0,2,0);
  assert(a.err>.59f && a.conflict && lwLimitPosition(&l,&a,true,true));
  lwCompareVelocity(&a,640,0,0,0,0);
  assert(a.conflict);
  lwCompareVelocity(&a,650,0,0,0,0);
  assert(!a.conflict);
  positionControllerInit();
  state_t st={.lateralFlowReady=true,.xyConflict=true};
  setpoint_t sp={.mode={modeAbs,modeAbs,modeAbs}};
  sp.position.z=st.position.z=.3f;
  st.velocity.x=.4f; st.velocity.y=-.4f;
  attitude_t angle={0};
  float thrust;
  for(int i=0;i<20;i++) positionController(&thrust,&angle,&sp,&st);
  assert(angle.roll==-4 && angle.pitch==4 && thrust==36000 && drift.roll==0);
  st.xyConflict=false;
  positionController(&thrust,&angle,&sp,&st);
  assert(angle.roll < -9 && angle.pitch>9);
}
""")

    @staticmethod
    def run_controller(source):
        with tempfile.TemporaryDirectory() as folder:
            for name in ["num", "commander", "log", "param", "position_controller",
                         "debug_cf", "physicalConstants", "FreeRTOS", "attitude_controller"]:
                Path(folder, name + ".h").touch()
            Path(folder, "test.c").write_text(source)
            includes = ["-I" + str(CORE / path) for path in
                        ["modules/interface", "modules/src", "utils/interface", "utils/src"]]
            subprocess.run(["cc", "-std=gnu11", "-I.", *includes, "test.c", "-lm", "-o", "test"],
                           cwd=folder, check=True)
            subprocess.run(["./test"], cwd=folder, check=True)

    @unittest.skipUnless((CORE / "modules/interface/litewing_guard.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    @staticmethod
    def flow_source():
        # Compile the production scalar update with host equivalents of DSP operations.
        core = (CORE / "modules/src/kalman_core.c").read_text()
        flow = core[core.index("static float predictedNX;"):core.index("void kalmanCoreUpdateWithTof(")]
        update = core[core.index("static void scalarUpdateChecked("):
                      core.index("static void scalarUpdate(", core.index("static void scalarUpdateChecked("))]
        source = r"""
#include <assert.h>
#include "litewing_guard.h"
#include "litewing_yaw.h"
#define CONFIG_TARGET_ESP32_S2_DRONE_V1_2 1
#define NO_DMA_CCM_SAFE_ZERO_INIT
#define ASSERT assert
#define MAX_COVARIANCE 100
#define MIN_COVARIANCE 1e-6f
#define assertStateNotNaN(s) assert(isfinite((s)->S[0]))
enum { KC_STATE_X, KC_STATE_Y, KC_STATE_Z, KC_STATE_PX, KC_STATE_PY,
       KC_STATE_PZ, KC_STATE_D0, KC_STATE_D1, KC_STATE_D2, KC_STATE_DIM };
typedef struct { int numRows,numCols; float *pData; } xtensa_matrix_instance_f32;
typedef xtensa_matrix_instance_f32 Mat;
typedef struct { float S[9],P[9][9],R[3][3]; Mat Pm; bool groundHeading; } kalmanCoreData_t;
#include "litewing_flow.h"
static uint32_t flowRejected, flowSoftened;
static void mat_trans(Mat *a,Mat *b) {
  for(int i=0;i<a->numRows;i++) for(int j=0;j<a->numCols;j++)
    b->pData[j*b->numCols+i]=a->pData[i*a->numCols+j];
}
static void mat_mult(Mat *a,Mat *b,Mat *out) {
  for(int i=0;i<a->numRows;i++) for(int j=0;j<b->numCols;j++) {
    float v=0;
    for(int k=0;k<a->numCols;k++) v+=a->pData[i*a->numCols+k]*b->pData[k*b->numCols+j];
    out->pData[i*out->numCols+j]=v;
  }
}
#define DEG_TO_RAD 0.01745329252f
typedef struct {float x,y,z;} Axis3f;
typedef struct {float dpixelx,dpixely,dt,stdDevX,stdDevY;} flowMeasurement_t;
static float scaleX=1,scaleY=1,gyroFactor=1.25f,flowCorrectionX,flowCorrectionY;
""" + update + flow
        return source

    def test_xy_scalar_and_flow_updates(self):
        source = self.flow_source() + r"""
int main(void) {
  // At 10 ms and 0.14 degrees per count, a 22.4 deg/s rotation
  // contributes two counts at the production 1.25 gyro multiplier.
  for(int sign=-1;sign<=1;sign+=2) for(int axis=0;axis<2;axis++) {
    for(int translate=0;translate<=1;translate++) {
      kalmanCoreData_t k={0};
      k.Pm=(Mat){9,9,&k.P[0][0]};
      for(int i=0;i<9;i++) k.P[i][i]=.01f;
      k.R[2][2]=1;
      k.S[KC_STATE_Z]=.3f;
      Axis3f gyro={0};
      flowMeasurement_t f={.dt=.01f,.stdDevX=1,.stdDevY=1};
      if(axis==0) {
        gyro.y=sign*22.4f;
        f.dpixelx=sign*(-2+translate);
      } else {
        gyro.x=sign*22.4f;
        f.dpixely=sign*(2+translate);
      }
      assert(kalmanCoreUpdateWithFlow(&k,&f,&gyro,false));
      assert(fabsf(k.S[KC_STATE_PX+1-axis])<1e-6f);
      float v=k.S[KC_STATE_PX+axis];
      if(translate) assert(sign*v>.01f);
      else assert(fabsf(v)<1e-6f);
    }
  }
  // A bad Y measurement must not partially fuse X. A subsequent good
  // measurement must be accepted, with reduced gain during IMU disagreement.
  float normal=0;
  for(int conflict=0;conflict<2;conflict++) {
    kalmanCoreData_t k={0};
    k.Pm=(Mat){9,9,&k.P[0][0]};
    for(int i=0;i<9;i++) k.P[i][i]=.01f;
    k.R[2][2]=1;
    k.S[KC_STATE_Z]=.3f;
    Axis3f gyro={0};
    flowMeasurement_t f={.dt=.005f,.stdDevX=1,.stdDevY=1,.dpixelx=1,.dpixely=20};
    assert(!kalmanCoreUpdateWithFlow(&k,&f,&gyro,conflict));
    for(int i=0;i<9;i++){
      assert(k.S[i]==(i==KC_STATE_Z?.3f:0));
      for(int j=0;j<9;j++) assert(k.P[i][j]==(i==j?.01f:0));
    }
    f.dpixely=0;
    assert(kalmanCoreUpdateWithFlow(&k,&f,&gyro,conflict));
    if(!conflict) normal=k.S[KC_STATE_PX];
    else assert(k.S[KC_STATE_PX]>0 && k.S[KC_STATE_PX]<normal);
  }
  assert(flowRejected==2 && flowSoftened==1);
  for(int axis=KC_STATE_Z;axis<=KC_STATE_PY;axis++) {
    kalmanCoreData_t s={0};
    s.Pm=(Mat){9,9,&s.P[0][0]};
    for(int i=0;i<9;i++) s.P[i][i]=1;
    s.P[0][axis]=s.P[axis][0]=.5f;
    s.P[1][axis]=s.P[axis][1]=-.5f;
    float h[9]={0};
    h[axis]=1;
    Mat H={1,9,h};
    scalarUpdateChecked(&s,&H,1,1,axis!=KC_STATE_Z,true);
    assert(s.S[0]==0 && s.S[1]==0 && s.S[axis]==.5f);
    assert(s.P[0][0]==1 && s.P[1][1]==1 && s.P[axis][axis]==.5f);
    assert(s.P[0][axis]==.25f && s.P[axis][0]==.25f);
    h[axis]=0; h[0]=1;
    scalarUpdateChecked(&s,&H,1,1,false,false);
    assert(s.S[0]==.5f && s.P[0][0]==.5f);
  }
}
"""
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run(["cc", "-std=c11", "-I" + str(CORE / "modules/interface"),
                            "-x", "c", "-", "-lm", "-o", "test"], cwd=folder,
                           input=source, text=True, check=True)
            subprocess.run(["./test"], cwd=folder, check=True)

    @unittest.skipUnless((CORE / "modules/interface/litewing_yaw.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_yaw_survives_ground_leveling(self):
        source = r"""
#include "litewing_yaw.h"
#include <assert.h>
int main(void) {
  assert(lwYawGain(.75f,true,true)==0);
  assert(lwYawGain(.75f,false,true)==.75f);
  assert(lwYawGain(-.25f,true,false)==-.25f);
  assert(lwGroundYawRate(.003f,true)==0);
  assert(lwGroundYawRate(-.003f,false)==-.003f);
  assert(lwGroundYawRate(.01f,true)==.01f && lwGroundYawRate(-.01f,true)==-.01f);
  for (int h=-180;h<=180;h+=15) {
    const float yaw=h*.01745329252f, a=cosf(yaw/2), b=sinf(yaw/2);
    // Rotate a tilted pose into each heading. Both pitch and roll are nonzero.
    float w=a*.99f-b*.02f, x=a*.10f-b*.07f, y=b*.10f+a*.07f, z=b*.99f+a*.02f;
    float original=atan2f(2*(x*y+w*z),w*w+x*x-y*y-z*z);
    for(int i=0;i<6000;i++) {
      lwLevelTilt(&w,&x,&y,&z,.001f);
      float n=sqrtf(w*w+x*x+y*y+z*z);
      w/=n;x/=n;y/=n;z/=n;
      float actual=atan2f(2*(x*y+w*z),w*w+x*x-y*y-z*z);
      assert(fabsf(remainderf(actual-original,6.283185307f))<.0005f);
    }
    assert(hypotf(x,y)<.001f);
  }
  for(int sign=-1;sign<=1;sign+=2) {
    float w=1,x=0,y=0,z=0;
    for(int i=0;i<400;i++) {
      float half=sign*.00785398163f;
      float next=cosf(half)*w-sinf(half)*z;
      z=sinf(half)*w+cosf(half)*z; w=next;
      lwLevelTilt(&w,&x,&y,&z,.001f);
      float actual=atan2f(2*w*z,w*w-z*z);
      assert(fabsf(remainderf(actual-2*half*(i+1),6.283185307f))<.0005f);
    }
  }
}
"""
        with tempfile.TemporaryDirectory() as folder:
            Path(folder, "test.c").write_text(source)
            subprocess.run(["cc", "-std=c11", "-I" + str(CORE / "modules/interface"),
                            "test.c", "-lm", "-o", "test"], cwd=folder, check=True)
            subprocess.run(["./test"], cwd=folder, check=True)

    @unittest.skipUnless((CORE / "modules/interface/litewing_ground.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_ground_origin_and_release(self):
        source = r"""
#include <assert.h>
#include <string.h>
#define GRAVITY_MAGNITUDE 9.81f
#define M2T(x) (x)
typedef struct {float x,y,z;} Axis3f;
enum {KC_STATE_X,KC_STATE_Y,KC_STATE_Z,KC_STATE_PX,KC_STATE_PY,KC_STATE_PZ,KC_STATE_D0,KC_STATE_D1,KC_STATE_D2,KC_STATE_DIM};
typedef struct {float S[9],P[9][9],q[4],R[3][3];} kalmanCoreData_t;
#include "litewing_ground.h"
ROTATION_IMPLEMENTATION
int main(void) {
  Axis3f gyro={0}, acc={0,0,9.81f};
  kalmanCoreData_t k={.S={-34.83f,-27.28f,.03f,1,-2,.01f,.1f,.2f,.3f}};
  for(int i=0;i<9;i++) for(int j=0;j<9;j++) k.P[i][j]=i==j?1:.1f;
  kalmanCoreData_t before=k;
  LwGround clearance={0};
  assert(!lwFlowUsable(&clearance,0));
  lwGroundRange(&clearance,10,.03f);
  lwGroundRange(&clearance,60,.14f);
  assert(!lwFlowUsable(&clearance,61));
  lwGroundRange(&clearance,110,.15f);
  assert(lwFlowUsable(&clearance,111));
  lwGroundRange(&clearance,160,.11f);
  assert(lwFlowUsable(&clearance,161));
  assert(!lwFlowUsable(&clearance,311));
  lwGroundRange(&clearance,320,.12f);
  assert(!lwFlowUsable(&clearance,321));
  lwGroundRange(&clearance,370,.30f);
  lwGroundRange(&clearance,420,.09f);
  assert(!lwFlowUsable(&clearance,421));
  lwGroundRange(&clearance,470,NAN);
  assert(!lwFlowUsable(&clearance,471));
  lwGroundRange(&clearance,UINT32_MAX-20,.30f);
  assert(lwFlowUsable(&clearance,10));
  LwGround g={0};
  for(int i=0;i<200;i++) lwGroundObserve(&g,i*10,true,&gyro,&acc);
  assert(!g.phase); // no distance readings
  unsigned now=UINT32_MAX-450;
  for(int i=0;i<=100;i++,now+=10) {
    if(i%5==0) lwGroundRange(&g,now,.027f);
    lwGroundFlow(&g,now,0,0);
    lwGroundObserve(&g,now,true,&gyro,&acc);
    assert(g.phase==(i<100?1:2));
  }
  lwGroundAnchor(&k);
  for(int i=0;i<9;i++) {
    int reset=i==0||i==1||i==3||i==4;
    assert(k.S[i]==(reset?0:before.S[i]));
    for(int j=0;j<9;j++) {
      if(reset) assert(i==j?k.P[i][i]>0:k.P[i][j]==0);
      else if(j!=0&&j!=1&&j!=3&&j!=4) assert(k.P[i][j]==before.P[i][j]);
      assert(k.P[i][j]==k.P[j][i]);
    }
  }
  // A tilted frame must keep world vertical speed without XY leakage.
  k.S[3]=.5f; k.S[4]=-.1f; k.S[5]=.2f;
  float vz=k.R[2][0]*k.S[3]+k.R[2][1]*k.S[4]+k.R[2][2]*k.S[5];
  lwSpoolAnchor(&k);
  for(int axis=0;axis<3;axis++) {
    float v=0;
    for(int i=0;i<3;i++) v+=k.R[axis][i]*k.S[3+i];
    assert(fabsf(v-(axis==2?vz:0))<1e-5f);
  }
  assert(k.S[0]==0 && k.S[1]==0 && k.S[2]==before.S[2]);
  LwGround locked=g;
  // Gravity measured on a pitched and rolled support. Preserve world yaw,
  // including the wrap boundary. Reuse the firmware rotation conversion.
  for(int heading=-180;heading<=180;heading+=15) {
    for(int side=-1;side<=1;side+=2) {
      LwGround slope={0};
      float yaw=heading*.01745329252f;
      k.R[0][0]=cosf(yaw); k.R[1][0]=sinf(yaw);
      for(int i=0;i<=100;i++) {
        Axis3f a={.5f,side*.9f+(i%2?.04f:-.04f),9.75f};
        if(i%5==0) lwGroundRange(&slope,i*10,.03f);
        lwGroundObserve(&slope,i*10,true,&gyro,&a);
        if(i<100) assert(!lwGravityAttitude(&slope,&k));
      }
      assert(lwGravityAttitude(&slope,&k));
      kalmanCoreRefreshRotation(&k);
      float norm=sqrtf(.5f*.5f+.9f*.9f+9.75f*9.75f);
      assert(fabsf(k.R[2][0]-.5f/norm)<.0001f);
      assert(fabsf(k.R[2][1]-side*.9f/norm)<.0001f);
      assert(fabsf(k.R[2][2]-9.75f/norm)<.0001f);
      assert(fabsf(k.R[1][0]*cosf(yaw)-k.R[0][0]*sinf(yaw))<1e-5f);
      assert(k.R[1][0]*sinf(yaw)+k.R[0][0]*cosf(yaw)>.99f);
      assert(k.S[2]==before.S[2] && k.S[8]==before.S[8]);
      lwGroundObserve(&slope,1010,false,&gyro,&acc);
      assert(!lwGravityAttitude(&slope,&k));
    }
  }
  lwGroundObserve(&g,now,false,&gyro,&acc); assert(!g.phase);
  g=locked; gyro.z=1; lwGroundObserve(&g,now,true,&gyro,&acc); assert(!g.phase);
  g=locked; gyro.z=0; acc.x=2; lwGroundObserve(&g,now,true,&gyro,&acc); assert(!g.phase);
  g=locked; lwGroundFlow(&g,now,25,0); assert(g.phase==2);
  for(int i=0;i<12;i++) lwGroundFlow(&g,now+5*i,0,-1);
  assert(!g.phase); // sustained gentle lateral slide
  g=locked;
  for(int i=0;i<4;i++) lwGroundFlow(&g,now+5*i,4,0);
  assert(!g.phase);
  g=locked; lwGroundFlow(&g,now,NAN,0); assert(!g.phase);
  g=locked; lwGroundFlow(&g,now,0,-33); assert(!g.phase);
  g=locked;
  for(int i=0;i<12;i++) lwGroundFlow(&g,now+5*i,i%2?13:-13,0);
  assert(!g.phase); // excessive scatter
  g=(LwGround){0};
  acc=(Axis3f){1.19f,0,9.737f}; // steady seven-degree slope
  for(int i=0;i<=120;i++) {
    unsigned t=now+10*i;
    lwGroundRange(&g,t,.03f);
    lwGroundObserve(&g,t,true,&gyro,&acc);
    lwGroundFlow(&g,t,i%2?7:-7,i%2?-5:5);
  }
  assert(g.phase==2);
  acc=(Axis3f){0,0,9.81f};
  lwGroundObserve(&g,now+1210,true,&gyro,&acc); assert(!g.phase);
  acc=(Axis3f){1.1f,1.1f,9.68f}; // excessive combined slope
  for(int i=0;i<=120;i++) {
    lwGroundRange(&g,now,.03f);
    lwGroundObserve(&g,now,true,&gyro,&acc);
    assert(!g.phase);
    now+=10;
  }
  acc=(Axis3f){0,0,9.81f};
  g=locked; lwGroundRange(&g,now,.3f); assert(!g.phase);
  g=locked; lwGroundRange(&g,now,NAN); assert(!g.phase);
  g=locked; lwGroundExpire(&g,now+50); assert(!g.phase);
  g=locked; now=g.imuAt+10; acc.x=0;
  for(int i=0;i<20;i++) lwGroundObserve(&g,now+10*i,true,&gyro,&acc);
  assert(!g.phase); // stale range even with continuous IMU
  for(int i=0;i<200;i++) {
    lwGroundRange(&g,now,.03f);
    lwGroundObserve(&g,now,false,&gyro,&acc);
    assert(!g.phase); now+=10;
  }
}
"""
        core = (CORE / "modules/src/kalman_core.c").read_text()
        rotation = core[core.index("void kalmanCoreRefreshRotation("):core.index("void kalmanCoreFinalize(")]
        source = source.replace("ROTATION_IMPLEMENTATION", rotation)
        with tempfile.TemporaryDirectory() as folder:
            Path(folder, "test.c").write_text(source)
            subprocess.run(["cc", "-std=c11", "-I" + str(CORE / "modules/interface"),
                            "test.c", "-lm", "-o", "test"], cwd=folder, check=True)
            subprocess.run(["./test"], cwd=folder, check=True)


    @unittest.skipUnless((CORE / "modules/interface/litewing_guard.h").exists(),
                         "set LITEWING_FIRMWARE to the patched firmware checkout")
    def test_outer_loops_and_sensor_guards(self):
        self.run_controller(PLATFORM + CHECKS)


if __name__ == "__main__":
    unittest.main()
