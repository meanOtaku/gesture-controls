import { CheckIcon, XIcon } from "lucide-react";
import { Button } from "../../components/ui/button";
import type { GroundLine, LiteWingState } from "./liteWing";

function Lines({ label, lines }: { label: string; lines: GroundLine[] }) {
  return (
    <ul aria-label={label} className="flex flex-col gap-1" style={{ margin: 0, padding: 0, listStyle: "none" }}>
      {lines.map((line) => {
        const Icon = line.ok ? CheckIcon : XIcon;
        return (
          <li key={line.name} aria-label={`${line.name}: ${line.ok ? "good" : "look at this"}, ${line.detail}`} className="flex items-start gap-2">
            <Icon className="size-4" aria-hidden="true" style={{ flexShrink: 0, marginTop: 3, color: line.ok ? "#4ade80" : "#f87171" }} />
            <span style={{ minWidth: "9rem" }}>{line.name}</span>
            <span className="subtitle" style={{ margin: 0 }}>{line.detail}</span>
          </li>
        );
      })}
    </ul>
  );
}

/** Measures what the sensors read at rest on the ground, and makes that spot home. */
export function LiteWingCalibrate({ state, onCalibrate }: { state: LiteWingState; onCalibrate: (turnedRound: boolean) => void }) {
  const ground = state.ground;
  const busy = ground?.busy ?? false;
  const measured = (ground?.lines.length ?? 0) > 0;
  const disabled = !state.connected || !state.settingsRead || state.phase !== "disarmed" || busy;
  return (
    <div className="flex flex-col gap-2" role="group" aria-label="Calibrate">
      <strong>Calibrate on the ground</strong>
      <p className="subtitle" style={{ margin: 0 }}>
        Leave the drone still on a firm surface. A slight slope is fine. The launch limit is 8°.
        Calibrate measures for three seconds with the motors off and sets this spot as home.
      </p>
      {state.telemetry.groundPhase === 2 && (
        <p className="subtitle" style={{ margin: 0 }}>
          The drone has set this spot as home. X and Y stay at zero while it rests, so this reading cannot measure hover accuracy.
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button disabled={disabled} onClick={() => onCalibrate(false)}>{busy ? "Measuring: keep it still…" : "Calibrate"}</Button>
        {measured && (
          <Button variant="outline" disabled={disabled} onClick={() => onCalibrate(true)}>I turned it round: measure again</Button>
        )}
      </div>
      {ground?.failed && <p role="alert" style={{ margin: 0 }}>Not calibrated: {ground.failed}.</p>}
      {measured && ground && <Lines label="What the sensors read" lines={ground.lines} />}
      {ground && ground.separated.length > 0
        ? <Lines label="Floor and drone apart" lines={ground.separated} />
        : measured && (
          <p className="subtitle" style={{ margin: 0 }}>
            The tilt is the floor's and the drone's together. To tell them apart, turn the drone to face the other way on the same
            spot, then press the second button.
          </p>
        )}
    </div>
  );
}
