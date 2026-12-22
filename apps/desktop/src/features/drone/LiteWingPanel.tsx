import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { SectionHeader } from "../../components/app/SectionHeader";
import { Alert, AlertDescription } from "../../components/ui/alert";
import { Button } from "../../components/ui/button";
import { Card, CardContent, CardHeader } from "../../components/ui/card";
import { Input } from "../../components/ui/input";
import { fixed, isLiteWingState, type LiteWingPhase, type LiteWingSetting, type LiteWingState } from "./liteWing";
import { isStill, type Share } from "./liteWingSteering";
import { LiteWingCalibrate } from "./LiteWingCalibrate";
import { LiteWingChecklist } from "./LiteWingChecklist";
import { Reading, Section, Toggle } from "./LiteWingFields";
import { LiteWingGraphs } from "./LiteWingGraphs";
import { LiteWingLeds } from "./LiteWingLeds";
import { LiteWingLog } from "./LiteWingLog";
import { LiteWingMap } from "./LiteWingMap";
import { LiteWingOptions } from "./LiteWingOptions";
import { LiteWingSensors } from "./LiteWingSensors";
import { LiteWingSteps } from "./LiteWingSteps";

const POLL_MS = 150;
/** The link lands the drone if this page stops checking in for a second. */
const HEARTBEAT_MS = 150;

const PHASE_LABEL: Record<LiteWingPhase, string> = {
  disarmed: "On the ground",
  ready: "Armed",
  takingOff: "Taking off",
  flying: "Flying",
  landing: "Landing",
};

/** Headings for the drone's settings, by the first part of their names. */
const TUNING_GROUPS: [string, string][] = [
  ["flowCal", "Optical-flow calibration · ground only"],
  ["posCtlPid", "Height and position"],
  ["velCtlPid", "Speed"],
  ["pid_attitude", "Lean and heading"],
  ["pid_rate", "Turn rate"],
];
/** These have their own switches under Sensors. */
const UNDER_SENSORS = ["motion.disable", "range.disable", "motion.autoRestart", "motion.restart", "motion.adaptive", "motion.measured", "motion.factoryCal", "kalman.resetEstimation"];

/** The fence sizes offered on the page, in metres. */
export const FENCES = [0.3, 0.5, 1.0];

const OUTCOME_LABEL = { applied: "applied", refused: "refused by the drone", noAnswer: "no answer from the drone" };

function describe(state: LiteWingState | null) {
  if (!state) return "Only available in the desktop app";
  if (state.declined) return "Disconnected";
  if (state.searching) return "Looking for the LiteWing through flipzero on USB, on its own Wi-Fi and as litewing.local";
  if (!state.connected) return `Not answering at ${state.host ?? "?"}`;
  const rtt = state.roundTripMs === null ? "" : ` · ${state.roundTripMs} ms`;
  return `${PHASE_LABEL[state.phase]} · ${state.host ?? ""}${rtt}`;
}

function SettingRow({ setting, disabled, onSet }: { setting: LiteWingSetting; disabled: boolean; onSet: (value: number) => void }) {
  const [draft, setDraft] = useState("");
  const writable = setting.min !== null && setting.max !== null;
  const parsed = Number(draft);
  const valid = draft.trim() !== "" && Number.isFinite(parsed)
    && setting.min !== null && setting.max !== null && parsed >= setting.min && parsed <= setting.max;
  return (
    <div className="flex flex-wrap items-center gap-2" role="group" aria-label={setting.name}>
      <div className="flex flex-col" style={{ minWidth: "16rem", flex: 1 }}>
        <code>{setting.name}</code>
        <span className="subtitle" style={{ margin: 0 }}>{setting.about}</span>
      </div>
      <span style={{ fontVariantNumeric: "tabular-nums", minWidth: "6rem" }} aria-label={`${setting.name} value`}>
        {setting.value === null ? "—" : String(Number(setting.value.toPrecision(6)))}
      </span>
      {writable && (
        <>
          <Input
            aria-label={`New ${setting.name}`}
            inputMode="decimal"
            placeholder={`${setting.min}–${setting.max}`}
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && valid && !disabled) {
                onSet(parsed);
                setDraft("");
              }
            }}
            style={{ width: "9rem" }}
          />
          <Button
            variant="outline"
            aria-label={`Set ${setting.name}`}
            disabled={disabled || !valid}
            onClick={() => {
              onSet(parsed);
              setDraft("");
            }}
          >
            Set
          </Button>
        </>
      )}
    </div>
  );
}

/** The LiteWing: connection, flight buttons, map, checks, live telemetry and live tuning. */
export function LiteWingPanel({ onBusy }: { onBusy?: (busy: boolean) => void }) {
  const [state, setState] = useState<LiteWingState | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let live = true;
    const refresh = () => {
      void Promise.resolve(invoke<LiteWingState>("get_litewing_state"))
        .then((next) => { if (live) setState(isLiteWingState(next) ? next : null); })
        .catch(() => { if (live) setState(null); });
    };
    refresh();
    const timer = window.setInterval(refresh, POLL_MS);
    return () => { live = false; window.clearInterval(timer); };
  }, []);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    const beat = () => { void Promise.resolve(invoke("litewing_heartbeat")).catch(() => undefined); };
    beat();
    const timer = window.setInterval(beat, HEARTBEAT_MS);
    return () => window.clearInterval(timer);
  }, []);

  const run = useCallback((command: string, args?: Record<string, unknown>) => {
    setError(null);
    void Promise.resolve(invoke<LiteWingState>(command, args))
      .then((next) => { if (isLiteWingState(next)) setState(next); })
      .catch((reason: unknown) => setError(String(reason)));
  }, []);

  // A final neutral command may arrive just after Land or Stop.
  const steer = useCallback((share: Share) => {
    void Promise.resolve(invoke("litewing_command", { share })).catch((reason: unknown) => {
      if (!isStill(share)) setError(`Steering failed. ${String(reason)}`);
    });
  }, []);

  const busy = state !== null && state.phase !== "disarmed";
  useEffect(() => { onBusy?.(busy); }, [busy, onBusy]);

  const t = state?.telemetry;
  const connected = state?.connected ?? false;
  const airborne = state?.airborne ?? false;
  /** A session is open, even if the drone has gone quiet: the stop packets are still worth sending. */
  const hasSession = state !== null && !state.searching && !state.declined;
  const writable = state?.settings.filter((setting) => setting.min !== null && !UNDER_SENSORS.includes(setting.name)) ?? [];
  const grouped = [
    ...TUNING_GROUPS.map(([prefix, title]) => ({ title, settings: writable.filter((setting) => setting.name.startsWith(`${prefix}.`)) })),
    { title: "Other", settings: writable.filter((setting) => !TUNING_GROUPS.some(([prefix]) => setting.name.startsWith(`${prefix}.`))) },
  ].filter((group) => group.settings.length > 0);
  const readOnly = state?.settings.filter((setting) => setting.min === null) ?? [];

  return (
    <Card role="region" aria-label="LiteWing">
      <CardHeader>
        <SectionHeader
          title="LiteWing"
          description={describe(state)}
          help={{
            label: "About the LiteWing",
            content: "The LiteWing holds its own height with its distance sensor and its position with optical flow, and reports back. The app finds it by itself and never arms or starts it. Take off checks the battery, that it sits level on the ground and that its sensors read, then climbs to the takeoff height and holds the spot it took off from. How it flies, its sensors and its lights can be changed further down. If it gets further from the spot than the fence, it lands at once. This page must stay open while it flies: if it stops checking in for a second, the drone lands. Emergency stop, or Esc anywhere in the app, cuts the motors at once, even in the air.",
          }}
        />
      </CardHeader>

      {error && <CardContent><Alert variant="destructive" role="alert"><AlertDescription>{error}</AlertDescription></Alert></CardContent>}
      {state?.cutout && state.phase === "disarmed" && (
        <CardContent><Alert role="status"><AlertDescription>Motors cut: {state.cutout}.</AlertDescription></Alert></CardContent>
      )}
      {airborne && state?.laptopFallback && (
        <CardContent><Alert role="status"><AlertDescription>
          Desktop tracking lost continuity. The drone will handle position hold until landing.
        </AlertDescription></Alert></CardContent>
      )}
      {state?.drifted != null && (
        <CardContent>
          <Alert variant="destructive" role="alert">
            <AlertDescription>
              It got {state.drifted.toFixed(2)} m from its spot, past the {state.fence.toFixed(1)} m fence, so it landed.
            </AlertDescription>
          </Alert>
        </CardContent>
      )}
      {state?.strayed != null && (
        <CardContent>
          <Alert variant="destructive" role="alert">
            <AlertDescription>
              It got {state.strayed.toFixed(2)} m from where it took off, past the {state.room} m limit, so it landed.
            </AlertDescription>
          </Alert>
        </CardContent>
      )}
      {state?.options.hoverTest && (
        <CardContent><Alert role="status"><AlertDescription>
          {state.options.altitudeTest ? "Height test · 30 cm · no sideways correction · landing after 3 seconds." : "Hover stability test · 30 cm · landing starts after 5 seconds."} {state.dryRun ? "Dry run, motors off." : "Live mode. Takeoff starts the motors."}
        </AlertDescription></Alert></CardContent>
      )}
      {state?.landedInDark ? (
        <CardContent><Alert variant="destructive" role="alert"><AlertDescription>
          The floor was too dark for the flow sensor, so {airborne ? "it is landing" : "it landed"}. Light the floor brightly before the next flight.
        </AlertDescription></Alert></CardContent>
      ) : state?.tooDark && state.options.hold !== "height" && (
        <CardContent><Alert variant="destructive" role="alert"><AlertDescription>
          Too dark here to hold a position: the flow sensor cannot see the floor.{" "}
          {airborne
            ? "It is not holding its spot and will drift. Keep steering it, or land."
            : "Add light until this goes away."}
        </AlertDescription></Alert></CardContent>
      )}
      {state?.timeUp && (
        <CardContent><Alert role="status"><AlertDescription>The set flight time was up, so it landed.</AlertDescription></Alert></CardContent>
      )}
      {state?.routeAbandoned && (
        <CardContent><Alert role="status"><AlertDescription>One side of the route took too long, so it was given up.</AlertDescription></Alert></CardContent>
      )}
      {state?.failsafeTripped && (
        <CardContent>
          <Alert variant="destructive" role="alert">
            <AlertDescription>The link or this page went quiet, so the drone was told to land.</AlertDescription>
          </Alert>
        </CardContent>
      )}

      <CardContent className="flex flex-col gap-1">
        <Button
          aria-label="Emergency stop: cut the LiteWing motors"
          variant="destructive"
          size="lg"
          disabled={!hasSession}
          onClick={() => run("litewing_stop")}
          style={{ height: "3.5rem", fontSize: "1.1rem", fontWeight: 700, letterSpacing: "0.08em" }}
        >
          EMERGENCY STOP
        </Button>
        <p className="subtitle" style={{ margin: 0 }}>
          Cuts the motors at once, even in the air: it falls. Esc does the same from any page of the app.
        </p>
      </CardContent>

      <CardContent className="flex flex-wrap items-center gap-2">
        {state?.declined || !state
          ? <Button aria-label="Connect the LiteWing" variant="outline" disabled={!state} onClick={() => run("litewing_connect")}>Connect</Button>
          : <Button aria-label="Disconnect the LiteWing" variant="outline" onClick={() => run("litewing_disconnect")}>Disconnect</Button>}
        <Button aria-label="Take off the LiteWing" disabled={!connected || airborne || state?.preflight !== null} onClick={() => run("litewing_take_off")}>
          {state?.dryRun ? "Start dry run" : "Take off"}
        </Button>
        <Button aria-label="Land the LiteWing" variant="outline" disabled={!airborne} onClick={() => run("litewing_land")}>Land</Button>
        {connected && !airborne && state?.preflight && <p className="subtitle" role="status">Not ready: {state.preflight}</p>}
        {state && (
          <Toggle
            label="Dry run"
            on={state.dryRun}
            disabled={!connected || airborne}
            hint={state.dryRun ? "The motors stay off. Carry it by hand to see what it would do." : "Try everything with the motors off."}
            onSet={(on) => run("litewing_set_dry_run", { on })}
          />
        )}
      </CardContent>

      {state && (
        <CardContent className="flex flex-wrap items-start gap-6">
          <LiteWingMap state={state} />
          <div className="flex flex-col gap-4" style={{ flex: 1, minWidth: "16rem" }}>
            <LiteWingSteps
              state={state}
              onStep={(step) => run("litewing_step", { step })}
              onStay={() => run("litewing_stay")}
              onSteer={steer}
              onRoute={(steps) => run("litewing_route", { steps })}
              onStop={() => run("litewing_stop")}
              onLand={() => run("litewing_land")}
            />
            {!airborne && <LiteWingCalibrate state={state} onCalibrate={(turnedRound) => run("litewing_calibrate", { turnedRound })} />}
            <LiteWingChecklist state={state} onKeepThrust={(value) => run("litewing_keep_hover_thrust", { value })} />
          </div>
        </CardContent>
      )}

      {state && (
        <CardContent className="flex flex-wrap items-center gap-2" role="group" aria-label="Fence">
          <span className="subtitle" style={{ margin: 0 }}>Land if it gets further from its spot than</span>
          {FENCES.map((metres) => (
            <Button
              key={metres}
              disabled={state.options.hoverTest}
              size="sm"
              variant={Math.abs(state.fence - metres) < 0.001 ? "default" : "outline"}
              aria-pressed={Math.abs(state.fence - metres) < 0.001}
              onClick={() => run("litewing_set_fence", { metres })}
            >
              {metres.toFixed(1)} m
            </Button>
          ))}
          <span className="subtitle" style={{ margin: 0 }}>This uses estimated position. It cannot detect walls.</span>
        </CardContent>
      )}

      {state && (
        <CardContent>
          <div className="grid gap-3" style={{ gridTemplateColumns: "repeat(auto-fill, minmax(8.5rem, 1fr))" }} aria-label="LiteWing telemetry">
            <Reading label="Battery" value={fixed(t?.battery ?? null, 2, " V")} />
            <Reading label="Height" value={`${fixed(t?.height ?? null, 2, " m")}${airborne ? ` → ${state.targetHeight.toFixed(2)}` : ""}`} />
            <Reading label="Distance sensor" value={fixed(t?.range ?? null, 2, " m")} />
            <Reading label="Climb" value={fixed(t?.climb ?? null, 2, " m/s")} />
            <Reading label="Position" value={`${fixed(t?.x ?? null, 2)}, ${fixed(t?.y ?? null, 2)} m`} />
            <Reading label="Holding spot" value={state.spot ? `${state.spot.x.toFixed(2)}, ${state.spot.y.toFixed(2)} m` : "—"} />
            <Reading label="Off the spot" value={state.offSpot === null ? "—" : `${(state.offSpot * 100).toFixed(0)} cm`} />
            <Reading label="Roll, pitch" value={`${fixed(t?.roll ?? null, 1, "°")}, ${fixed(t?.pitch ?? null, 1, "°")}`} />
            <Reading label="Yaw" value={fixed(t?.yaw ?? null, 0, "°")} />
            <Reading label="Flow quality" value={fixed(t?.flowQuality ?? null, 0)} />
            <Reading label="Motors" value={t ? t.motors.map((motor) => (motor === null ? "—" : Math.round(motor / 655.35).toString())).join(" ") + " %" : "—"} />
            <Reading label="Thrust asked" value={t?.thrust == null ? "—" : `${Math.round(t.thrust / 655.35)} %`} />
          </div>
          {state.recording && (
            <p className="subtitle">{state.recordingNow ? "Recording to " : "Last recorded to "}{state.recording}</p>
          )}
        </CardContent>
      )}

      {state && (
        <CardContent className="flex flex-col gap-2">
          <LiteWingOptions state={state} onSet={(options) => run("litewing_set_options", { options })} />
          <LiteWingSensors
            state={state}
            onSetting={(name, value) => run("litewing_set_setting", { name, value })}
            onRecord={(on) => run("litewing_record", { on })}
            onMatch={() => run("litewing_match_tracks")}
          />
          <LiteWingLeds state={state} onSet={(leds) => run("litewing_set_leds", { leds })} />
          <LiteWingGraphs state={state} />
          <LiteWingLog state={state} onSave={() => invoke<string>("litewing_save_log")} />
        </CardContent>
      )}

      {state && (
        <CardContent>
          <Section title="Tuning" summary={state.settingsRead ? "Change the drone's settings live; they last until it restarts" : "Read once telemetry is streaming"}>
            <div className="flex flex-col gap-3">
              <p className="subtitle">
                Changes take effect at once, even in the air, and go back to the firmware's values when the drone restarts. Each
                change is written into the flight recording. Change one thing at a time and in small steps.
              </p>
              <div>
                <Button variant="outline" disabled={!state.settingsRead || !connected || airborne} onClick={() => run("litewing_put_settings_back")}>
                  Put them all back as they were when it connected
                </Button>
              </div>
              {grouped.map((group) => (
                <div key={group.title} className="flex flex-col gap-3" role="group" aria-label={group.title}>
                  <strong>{group.title}</strong>
                  {group.settings.map((setting) => (
                    <SettingRow
                      key={setting.name}
                      setting={setting}
                      disabled={!state.settingsRead || !connected || (airborne && setting.name.startsWith("flowCal."))}
                      onSet={(value) => run("litewing_set_setting", { name: setting.name, value })}
                    />
                  ))}
                </div>
              ))}
              {readOnly.length > 0 && (
                <p className="subtitle">
                  {readOnly.map((setting) => `${setting.name} = ${setting.value ?? "—"}`).join(" · ")}
                </p>
              )}
              {(state.writesPending > 0 || state.lastWrite) && (
                <p className="subtitle" role="status">
                  {state.writesPending > 0
                    ? `Sending ${state.writesPending} change${state.writesPending === 1 ? "" : "s"}…`
                    : state.lastWrite && `${state.lastWrite.name} = ${state.lastWrite.value}: ${OUTCOME_LABEL[state.lastWrite.outcome]}`}
                </p>
              )}
            </div>
          </Section>
        </CardContent>
      )}
    </Card>
  );
}
