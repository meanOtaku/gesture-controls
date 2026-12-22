import { CheckIcon, MinusIcon, XIcon } from "lucide-react";
import { useState } from "react";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import type { LiteWingState } from "./liteWing";

const THRUST_SETTING = "posCtlPid.thrustBase";
/** Between the 32,000 and 33,500 measured in this drone's hovers. */
const SUGGESTED_THRUST = 33000;

/** What the drone must pass before taking off, and the hover thrust to give it after every restart. */
export function LiteWingChecklist({ state, onKeepThrust }: { state: LiteWingState; onKeepThrust: (value: number | null) => void }) {
  const [draft, setDraft] = useState(String(state.hoverThrust ?? SUGGESTED_THRUST));
  const range = state.settings.find((setting) => setting.name === THRUST_SETTING);
  const value = Number(draft);
  const valid = draft.trim() !== "" && Number.isFinite(value)
    && value >= (range?.min ?? 0) && value <= (range?.max ?? 0);

  return (
    <div className="flex flex-col gap-4">
      {!state.airborne && (
        <div className="flex flex-col gap-2">
          <strong>Ready to fly</strong>
          <ul aria-label="Ready to fly" className="flex flex-col gap-1" style={{ margin: 0, padding: 0, listStyle: "none" }}>
            {state.checks.map((check) => {
              const verdict = check.ok === null ? "not known yet" : `${check.ok ? "ready" : "not ready"}, ${check.detail}`;
              const Icon = check.ok === null ? MinusIcon : check.ok ? CheckIcon : XIcon;
              return (
                <li key={check.name} aria-label={`${check.name}: ${verdict}`} className="flex items-start gap-2">
                  <Icon className="size-4" aria-hidden="true" style={{ flexShrink: 0, marginTop: 3, color: check.ok === null ? undefined : check.ok ? "#4ade80" : "#f87171" }} />
                  <span style={{ minWidth: "7.5rem" }}>{check.name}</span>
                  <span className="subtitle" style={{ margin: 0 }}>{check.detail || "—"}</span>
                </li>
              );
            })}
          </ul>
        </div>
      )}

      <div className="flex flex-col gap-2" role="group" aria-label="Hover thrust">
        <strong>Hover thrust</strong>
        <p className="subtitle" style={{ margin: 0 }}>
          {state.hoverThrust === null
            ? "The drone forgets this at every restart. Keep a value here and the app sends it again each time, on the ground only."
            : `Keeping ${state.hoverThrust}: sent each time the drone restarts, on the ground only.`}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <Input aria-label="Hover thrust to keep" inputMode="numeric" value={draft} onChange={(event) => setDraft(event.target.value)} style={{ width: "7rem" }} />
          <Button variant="outline" disabled={!valid || value === state.hoverThrust} onClick={() => onKeepThrust(value)}>Keep it</Button>
          {state.hoverThrust !== null && <Button variant="outline" onClick={() => onKeepThrust(null)}>Stop keeping it</Button>}
        </div>
      </div>
    </div>
  );
}
