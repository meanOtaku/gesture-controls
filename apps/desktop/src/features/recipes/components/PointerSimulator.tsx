import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { Button } from "../../../components/ui/button";
import { Switch } from "../../../components/ui/switch";
import type { Recipe } from "../../../shared/protocol/events";

export interface SimulationStatus {
  on: boolean;
  x: number;
  y: number;
  held: string[];
}

/** How far an arrow key moves where the head looks, as a fraction of the screen. */
const ARROW_STEP = 0.02;
/** A tap's pinch in and pinch out are this far apart, about as quick as a real one. */
const TAP_GAP_MS = 150;

/** The labels a pointer recipe listens for: what switches it on, and its pinch in, hold and pinch out. */
export function pointerLabels(recipe: Recipe): { switches: string[]; press: string; hold: string; release: string } | null {
  const pointer = recipe.stages.find((stage) => stage.kind === "pointer");
  if (!pointer || pointer.kind !== "pointer") return null;
  const switches = recipe.stages.flatMap((stage) => (stage.kind === "model" ? [stage.label] : []));
  return { switches, press: pointer.pressLabel, hold: pointer.holdLabel, release: pointer.releaseLabel };
}

const clamp = (value: number) => Math.min(1, Math.max(0, value));

/**
 * Tries a pointer recipe with no watch and no headphones: the pad is the screen, where the head looks; the buttons are
 * the model detections. While it is on the real devices are ignored.
 */
export function PointerSimulator({ recipes }: { recipes: Recipe[] }) {
  const [status, setStatus] = useState<SimulationStatus>({ on: false, x: 0.5, y: 0.5, held: [] });
  const [error, setError] = useState<string | null>(null);
  const pad = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const pending = useRef<number | null>(null);
  /** Where the head looks now, ahead of the next render: key presses faster than renders each move from the last. */
  const spot = useRef({ x: 0.5, y: 0.5 });
  const recipe = recipes.find((candidate) => candidate.enabled && pointerLabels(candidate) !== null) ?? null;
  const labels = recipe ? pointerLabels(recipe) : null;

  useEffect(() => {
    void invoke<SimulationStatus>("get_pointer_simulation")
      .then((next) => {
        spot.current = { x: next.x, y: next.y };
        setStatus(next);
      })
      .catch(() => undefined);
    return () => {
      // Leaving the page stops it: the real devices take over again.
      void invoke("set_pointer_simulation", { on: false }).catch(() => undefined);
    };
  }, []);

  const call = useCallback(<T,>(command: string, args: Record<string, unknown>) => {
    setError(null);
    return invoke<T>(command, args).catch((reason: unknown) => {
      setError(String(reason));
      return null;
    });
  }, []);

  const look = useCallback((x: number, y: number) => {
    const next = { x: clamp(x), y: clamp(y) };
    spot.current = next;
    setStatus((current) => ({ ...current, ...next }));
    void call("simulate_look", next);
  }, [call]);

  const lookAtPointer = (event: PointerEvent<HTMLDivElement>) => {
    const box = pad.current?.getBoundingClientRect();
    if (!box || box.width === 0 || box.height === 0) return;
    look((event.clientX - box.left) / box.width, (event.clientY - box.top) / box.height);
  };

  const fire = (risen: string[], held = status.held) => {
    void call<SimulationStatus>("simulate_labels", { risen, held }).then((next) => next && setStatus(next));
  };

  const tap = () => {
    if (!labels) return;
    fire([labels.press]);
    if (pending.current !== null) window.clearTimeout(pending.current);
    pending.current = window.setTimeout(() => {
      pending.current = null;
      fire([labels.release]);
    }, TAP_GAP_MS);
  };

  const toggleHold = () => {
    if (!labels) return;
    const holding = status.held.includes(labels.hold);
    fire([], holding ? status.held.filter((label) => label !== labels.hold) : [...status.held, labels.hold]);
  };

  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const moves: Record<string, [number, number]> = { ArrowLeft: [-ARROW_STEP, 0], ArrowRight: [ARROW_STEP, 0], ArrowUp: [0, -ARROW_STEP], ArrowDown: [0, ARROW_STEP] };
    const move = moves[event.key];
    if (move) {
      event.preventDefault();
      look(spot.current.x + move[0], spot.current.y + move[1]);
    } else if (event.key === " ") {
      event.preventDefault();
      tap();
    } else if (labels && (event.key === "i" || event.key === "o")) {
      // Keys, so a drag can be made without the mouse, which the drag itself moves.
      event.preventDefault();
      fire([event.key === "i" ? labels.press : labels.release]);
    } else if (event.key === "h") {
      event.preventDefault();
      toggleHold();
    }
  };

  const holding = labels !== null && status.held.includes(labels.hold);

  return (
    <div className="flex flex-col gap-3" aria-label="Pointer simulator" role="group">
      <label className="recipe-switch">
        <Switch
          checked={status.on}
          disabled={!recipe}
          onCheckedChange={(on) => void call<SimulationStatus>("set_pointer_simulation", { on }).then((next) => next && setStatus(next))}
        />
        <span>Stand in for the watch and headphones</span>
      </label>
      {!recipe ? (
        <p className="field-hint">Switch on a mouse pointer recipe to try it here.</p>
      ) : (
        <p className="field-hint">
          Trying “{recipe.name}”. While this is on the watch and headphones are ignored. Press or drag in the pad to look at that spot of the screen (it is the
          main screen, shrunk), or use the arrow keys with the pad selected; Space is a tap, and I, H and O are pinch in, hold and pinch out, so a drag can be made from the keyboard. Switch pointer mode on with the switch button first.
        </p>
      )}
      {status.on && labels && (
        <>
          <div
            ref={pad}
            role="application"
            aria-label="Where the head looks"
            tabIndex={0}
            className="pointer-simulator-pad"
            onKeyDown={onKey}
            onPointerDown={(event) => {
              dragging.current = true;
              event.currentTarget.setPointerCapture?.(event.pointerId);
              lookAtPointer(event);
            }}
            onPointerMove={(event) => { if (dragging.current) lookAtPointer(event); }}
            onPointerUp={() => { dragging.current = false; }}
          >
            <span className="pointer-simulator-spot" style={{ left: `${status.x * 100}%`, top: `${status.y * 100}%` }} />
          </div>
          <div className="flex flex-wrap gap-2">
            {labels.switches.map((label) => (
              <Button key={label} type="button" variant="outline" onClick={() => fire([label])}>Switch ({label})</Button>
            ))}
            <Button type="button" onClick={tap}>Tap</Button>
            <Button type="button" variant="outline" onClick={() => fire([labels.press])}>Pinch in ({labels.press})</Button>
            <Button type="button" variant="outline" aria-pressed={holding} onClick={toggleHold}>{holding ? "Let go of the hold" : `Hold (${labels.hold})`}</Button>
            <Button type="button" variant="outline" onClick={() => fire([labels.release])}>Pinch out ({labels.release})</Button>
          </div>
        </>
      )}
      {error && <p className="field-hint" role="alert">{error}</p>}
    </div>
  );
}
