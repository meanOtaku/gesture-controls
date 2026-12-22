import { Button } from "../../components/ui/button";
import { Grid, Reading, Section, Toggle } from "./LiteWingFields";
import { fixed, type LiteWingState, settingValue } from "./liteWing";

const NEEDS_FIRMWARE = "This drone's firmware does not have this.";

/** Which sensors the drone uses, what they read, and a way to record and compare them without flying. */
export function LiteWingSensors({ state, onSetting, onRecord, onMatch }: {
  state: LiteWingState;
  onSetting: (name: string, value: number) => void;
  onRecord: (on: boolean) => void;
  onMatch: () => void;
}) {
  const t = state.telemetry;
  const { reckoned, airborne, connected } = state;
  /** The firmware's switches for a sensor say "disable", so on here is 0 there. */
  const toggle = (label: string, name: string, onValue: 0 | 1, hint: string, fixedInFlight = false) => {
    const value = settingValue(state, name);
    const missing = state.settingsRead && value === null;
    return (
      <Toggle
        label={label}
        on={value !== null && (onValue === 1 ? value !== 0 : value === 0)}
        disabled={value === null || !connected || (fixedInFlight && airborne)}
        hint={missing ? NEEDS_FIRMWARE : hint}
        onSet={(on) => onSetting(name, on === (onValue === 1) ? 1 : 0)}
      />
    );
  };
  const apart = reckoned && t.x !== null && t.y !== null ? Math.hypot(reckoned.x - t.x, reckoned.y - t.y) : null;
  return (
    <Section title="Sensors" summary="Switch them on and off, and test them without flying">
      <Grid label="Sensor switches">
        {toggle("Optical flow", "motion.disable", 0, "Off: no position. It can then only hold its height, and drifts.", true)}
        {toggle("Distance sensor", "range.disable", 0, "Off: no height, so takeoff is refused. For tests on the ground.", true)}
        {toggle("Restart the flow sensor when it fails", "motion.autoRestart", 1, "After a second without a picture.")}
        {toggle("Use the flow sensor's factory calibration", "motion.factoryCal", 1, "Changing it restarts the flow sensor.", true)}
        {toggle("Trust the flow less when it jumps about", "motion.measured", 1, "The drone measures the jumps, such as from the motors, as it flies.")}
        {toggle("Trust the flow less in poor light", "motion.adaptive", 1, "On when the drone starts. Off: the same trust in any light.")}
      </Grid>
      <p className="subtitle" style={{ margin: 0 }}>The drone goes back to its own choices when it restarts.</p>
      {t.tofAgeMs != null && <Grid label="Estimator diagnostics">
        <Reading label="Age of valid range" value={fixed(t.tofAgeMs, 0, " ms")} />
        <Reading label="Rejected range samples" value={fixed(t.tofRejects ?? null, 0)} />
        <Reading label="Reduced flow weight" value={fixed(t.flowSoftened ?? null, 0)} />
        <Reading label="Rejected flow updates" value={fixed(t.flowRejects ?? null, 0)} />
        <Reading label="PID integral limits reached" value={fixed(t.pidLimited ?? null, 0)} />
      </Grid>}
      <Grid label="Sensor readings">
        <Reading label="Distance" value={fixed(t.range, 3, " m")} />
        <Reading label="Flow counts" value={`${fixed(t.flowDx, 0)}, ${fixed(t.flowDy, 0)}`} />
        <Reading label="Flow jumps" value={fixed(t.flowNoise, 1, " counts")} />
        <Reading label="Flow picture quality" value={fixed(t.flowQuality, 0)} />
        <Reading label="Flow brightness, darkest to brightest" value={`${fixed(t.darkest, 0)} to ${fixed(t.brightest, 0)}`} />
        <Reading label="Flow shutter" value={fixed(t.shutter, 0)} />
        <Reading label="Ground reference" value={connected && t.groundPhase != null ? (["Free", "Settling", "X/Y fixed at home"][t.groundPhase] ?? "—") : "—"} />
        <Reading label="Flow sensor restarts" value={fixed(t.flowRestarts, 0)} />
        <Reading label="Speed" value={`${fixed(t.vx, 2)}, ${fixed(t.vy, 2)} m/s`} />
        <Reading label="Acceleration" value={`${fixed(t.ax, 2)}, ${fixed(t.ay, 2)}, ${fixed(t.az, 2)} g`} />
        <Reading label="Turning" value={fixed(t.gyroZ, 1, " °/s")} />
      </Grid>
      <div className="flex flex-wrap gap-2">
        <Button
          variant="outline"
          disabled={!connected || airborne || settingValue(state, "motion.restart") === null}
          onClick={() => onSetting("motion.restart", 1)}
        >
          Restart the flow sensor
        </Button>
        <Button variant="outline" disabled={!connected || airborne} onClick={() => onRecord(!state.recordingNow)}>
          {state.recordingNow ? "Stop recording" : "Record without flying"}
        </Button>
      </div>

      <div className="flex flex-col gap-2" role="group" aria-label="Compare positions">
        <strong>Compare the two positions</strong>
        <p className="subtitle" style={{ margin: 0 }}>
          Both tracks use the same optical sensor. The computer needs fresh distance and gyro readings,
          cumulative flow counts and at least 15 cm of clearance to start tracking.
        </p>
        <p className="subtitle" style={{ margin: 0 }}>
          Remove the props and keep the drone disarmed. Hold it level 30 cm above a patterned surface.
          Start both tracks here, then record without flying. Carry it straight forward 50 cm without turning.
          Stop recording before lowering it. Repeat to the left in a separate recording.
          Compare the tracks with the tape measure. The laptop scale only affects laptop mode.
        </p>
        <Grid label="Positions">
          <Reading label="The drone says" value={`${fixed(t.x, 2)}, ${fixed(t.y, 2)} m`} />
          <Reading label="This computer says" value={reckoned ? `${reckoned.x.toFixed(2)}, ${reckoned.y.toFixed(2)} m` : "—"} />
          <Reading label="Apart" value={apart === null ? "—" : `${Math.round(apart * 100)} cm`} />
        </Grid>
        <div>
          <Button variant="outline" disabled={!connected || airborne} onClick={onMatch}>Start both from here</Button>
        </div>
      </div>
    </Section>
  );
}
