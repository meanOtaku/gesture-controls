import { type PointerEvent, useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/button";
import { Choice, NumberField, Toggle } from "./LiteWingFields";
import type { LiteWingState, LiteWingStep } from "./liteWing";
import { add, isStill, readPad, type Share, STILL } from "./liteWingSteering";

type Move = { label: string; key: string; hint: string; way: LiteWingStep };

/** Turning is counter-clockwise, so to the left. */
const MOVES: Move[][] = [
  [
    { label: "Forward", key: "ArrowUp", hint: "↑", way: { forward: 1 } },
    { label: "Back", key: "ArrowDown", hint: "↓", way: { forward: -1 } },
    { label: "Left", key: "ArrowLeft", hint: "←", way: { left: 1 } },
    { label: "Right", key: "ArrowRight", hint: "→", way: { left: -1 } },
  ],
  [
    { label: "Up", key: "w", hint: "W", way: { up: 1 } },
    { label: "Down", key: "s", hint: "S", way: { up: -1 } },
    { label: "Turn left", key: "a", hint: "A", way: { turn: 1 } },
    { label: "Turn right", key: "d", hint: "D", way: { turn: -1 } },
  ],
];

const BY_KEY = new Map(MOVES.flat().map((move) => [move.key, move]));
const STEPS = [5, 10, 20, 50, 100].map((cm) => ({ value: cm, label: `${cm} cm` }));
/** The drone stops moving when steering is older than 200 ms. */
const STEER_MS = 80;

const typing = (event: KeyboardEvent) => event.target instanceof HTMLElement
  && (event.target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(event.target.tagName));

const keyOf = (event: KeyboardEvent) => (event.key.length === 1 ? event.key.toLowerCase() : event.key);

/** A step of this many centimetres. Up and down go half as far, and turns are always 15°. */
function stepFor({ way }: Move, cm: number): LiteWingStep {
  const across = cm / 100;
  if (way.forward) return { forward: way.forward * across };
  if (way.left) return { left: way.left * across };
  if (way.up) return { up: way.up * Math.min(across / 2, 0.3) };
  return { turn: (way.turn ?? 0) * 15 };
}

function nameFor(move: Move, cm: number, steer: boolean) {
  if (steer) return `Hold to go ${move.label.toLowerCase()}`;
  if (move.way.turn) return `${move.label} 15 degrees`;
  return `Step ${move.label.toLowerCase()} ${move.way.up ? Math.min(cm / 2, 30) : cm} cm`;
}

/** Moves the drone: steps, hold-to-steer with keys, buttons or a gamepad, and a square. */
export function LiteWingSteps({ state, onStep, onStay, onSteer, onRoute, onStop, onLand }: {
  state: LiteWingState;
  onStep: (step: LiteWingStep) => void;
  onStay: () => void;
  onSteer: (share: Share) => void;
  onRoute: (steps: LiteWingStep[]) => void;
  onStop: () => void;
  onLand: () => void;
}) {
  const [steer, setSteer] = useState(true);
  const [requested, setRequested] = useState<Share>(STILL);
  const [pad, setPad] = useState(false);
  const [padFound, setPadFound] = useState(false);
  const [cm, setCm] = useState(10);
  const [side, setSide] = useState(0.4);
  const flying = !state.options.hoverTest && state.connected && state.phase === "flying";
  const ready = flying && (steer || state.spot !== null);
  const pointer = useRef<(id: number, way?: LiteWingStep) => void>(() => {});
  const send = useRef({ onStep, onSteer, onStop, onLand, cm });
  send.current = { onStep, onSteer, onStop, onLand, cm };
  const airborne = state.airborne;

  useEffect(() => {
    const held = new Map<string, LiteWingStep>();
    let moving = false;
    let pressed = { stop: false, land: false };
    let suspended = document.hidden;
    // Dispatch on transitions. The timer only renews the command or polls a pad.
    const publish = () => {
      if (!flying) return;
      const share = add([...held.values()]);
      const still = isStill(share);
      if (!still || moving) {
        send.current.onSteer(still ? STILL : share);
        setRequested((last) => last.forward === share.forward && last.left === share.left
          && last.up === share.up && last.turn === share.turn ? last : share);
      }
      moving = !still;
    };
    const change = (source: string, way?: LiteWingStep) => {
      if (way) {
        if (suspended || held.has(source)) return;
        held.set(source, way);
      } else if (!held.delete(source)) return;
      publish();
    };
    pointer.current = (id, way) => {
      if (ready && steer) change(`pointer-${id}`, way);
    };
    const down = (event: KeyboardEvent) => {
      if (!ready || suspended || event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey || typing(event)) return;
      const move = BY_KEY.get(keyOf(event));
      if (!move) return;
      event.preventDefault();
      // A repeat after a blur or flight transition must not restart a command.
      if (event.repeat) return;
      if (steer) change(move.key, move.way);
      else send.current.onStep(stepFor(move, send.current.cm));
    };
    const up = (event: KeyboardEvent) => change(keyOf(event));
    const release = () => {
      held.clear();
      publish();
    };
    const blur = () => { suspended = true; release(); };
    const focus = () => { suspended = document.hidden; };
    const visibility = () => { if (document.hidden) blur(); else focus(); };
    const endPointer = (event: globalThis.PointerEvent) => change(`pointer-${event.pointerId}`);
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("pointerup", endPointer);
    window.addEventListener("pointercancel", endPointer);
    window.addEventListener("blur", blur);
    window.addEventListener("focus", focus);
    document.addEventListener("visibilitychange", visibility);

    const timer = (steer && flying) || pad ? window.setInterval(() => {
      if (pad) {
        const found = navigator.getGamepads?.().find((found) => found?.connected);
        setPadFound(Boolean(found));
        held.delete("gamepad");
        if (found) {
          const now = readPad(found);
          if (airborne && now.stop && !pressed.stop) send.current.onStop();
          else if (airborne && now.land && !pressed.land) send.current.onLand();
          pressed = now;
          if (airborne && (now.stop || now.land)) { release(); return; }
          if (!suspended) held.set("gamepad", now.share);
        }
      }
      publish();
    }, STEER_MS) : undefined;
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("pointerup", endPointer);
      window.removeEventListener("pointercancel", endPointer);
      window.removeEventListener("blur", blur);
      window.removeEventListener("focus", focus);
      document.removeEventListener("visibilitychange", visibility);
      pointer.current = () => {};
      release();
    };
  }, [ready, steer, pad, flying, airborne]);

  if (state.options.hoverTest) return (
    <p className="subtitle">Steering and routes are locked during the hover test. Land and Emergency Stop remain available.</p>
  );

  const releasePointer = (event: PointerEvent<HTMLButtonElement>) => pointer.current(event.pointerId);
  const holding = (move: Move) => steer && {
    onPointerDown: (event: PointerEvent<HTMLButtonElement>) => {
      if (event.button > 0) return;
      pointer.current(event.pointerId, move.way);
    },
    onPointerUp: releasePointer,
    onPointerLeave: releasePointer,
    onPointerCancel: releasePointer,
    onLostPointerCapture: releasePointer,
  };
  const active = ({ way }: Move) => flying && (
    requested.forward * (way.forward ?? 0) + requested.left * (way.left ?? 0)
    + requested.up * (way.up ?? 0) + requested.turn * (way.turn ?? 0) > 0
  );
  const square: LiteWingStep[] = [{ left: -side }, { forward: side }, { left: side }, { forward: -side }];
  const { steerSpeed, stepSpeed } = state.options;

  return (
    <div className="flex flex-col gap-2" role="group" aria-label="Move it">
      <strong>Move it</strong>
      <Choice
        label="How to move it"
        value={steer ? "steer" : "step"}
        options={[{ value: "steer", label: "Hold to steer" }, { value: "step", label: "One step a press" }]}
        onSet={(way) => setSteer(way === "steer")}
      />
      {!steer && <Choice label="Step size" value={cm} options={STEPS} onSet={setCm} />}
      <p className="subtitle" style={{ margin: 0 }}>
        {steer
          ? `Hold a button or key to steer at up to ${Math.round(steerSpeed * 100)} cm/s. Highlighted directions show your input. Release to end steering.`
          : `Each press moves the spot it holds, at ${Math.round(stepSpeed * 100)} cm/s. Up and down go half as far; a turn is 15°.`}
        {" "}Directions are the way the drone faces. It stays within {state.room} m of where it took off.
      </p>
      {MOVES.map((row) => (
        <div key={row[0].key} className="flex flex-wrap gap-2">
          {row.map((move) => (
            <Button
              key={move.key}
              size="sm"
              variant={active(move) ? "default" : "outline"}
              aria-pressed={steer ? active(move) : undefined}
              aria-label={nameFor(move, cm, steer)}
              className="touch-none select-none"
              disabled={!ready}
              onClick={steer ? undefined : () => onStep(stepFor(move, cm))}
              {...holding(move)}
            >
              {move.label} <span aria-hidden="true" style={{ opacity: 0.6 }}>{move.hint}</span>
            </Button>
          ))}
        </div>
      ))}
      <div className="flex flex-wrap items-end gap-2">
        <NumberField label="Square, each side" unit="cm" per={100} min={10} max={100} value={side} onSet={setSide} />
        <Button size="sm" variant="outline" disabled={!flying || state.spot === null || state.route !== null} onClick={() => onRoute(square)}>Fly a square</Button>
        <Button size="sm" variant="outline" disabled={!flying || (state.goal === null && state.route === null)} onClick={onStay}>Stay here</Button>
      </div>
      <p className="subtitle" style={{ margin: 0 }}>
        {state.route
          ? `Side ${state.route.done + 1} of ${state.route.sides}`
          : "The square goes right, forward, left and back. Its far corner is 1.4 sides away, which must fit the room limit."}
      </p>
      <Toggle
        label="Steer with a gamepad"
        on={pad}
        hint={pad && !padFound
          ? "No gamepad yet: plug it in and press a button on it."
          : "Left stick: up, down and turn. Right stick: move. A or cross: land. B or circle: emergency stop."}
        onSet={(on) => { setPad(on); setPadFound(false); }}
      />
    </div>
  );
}
