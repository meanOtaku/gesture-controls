import { useEffect, useRef, useState } from "react";
import type { LiteWingState } from "./liteWing";
import { apart, extendPath, mapReach, type Point } from "./liteWingPath";

const SIZE = 300;
const MIDDLE = SIZE / 2;
/** The tallest height the bar shows, in metres. */
const TALLEST = 1;
const HELD = "#4ade80";
const EDGE = "#f87171";
const RECKONED = "#60a5fa";
/** The held spot glides when stepped. Jumping this far at once, in metres, means steering was let go there. */
const LET_GO = 0.1;

/** The drone from above, with the spot it holds, its fence and where it has been, and its height beside it. */
export function LiteWingMap({ state }: { state: LiteWingState }) {
  const { x, y, yaw, height } = state.telemetry;
  const [path, setPath] = useState<Point[]>([]);
  const [reckonedPath, setReckonedPath] = useState<Point[]>([]);
  const [released, setReleased] = useState<Point[]>([]);
  const lastPhase = useRef(state.phase);
  const lastSpot = useRef(state.spot);
  const reckonedX = state.reckoned?.x ?? null;
  const reckonedY = state.reckoned?.y ?? null;

  useEffect(() => {
    const tookOff = state.phase === "takingOff" && lastPhase.current !== "takingOff";
    lastPhase.current = state.phase;
    if (!state.connected || x === null || y === null) return;
    setPath((path) => extendPath(tookOff ? [] : path, { x, y }));
    if (tookOff) setReleased([]);
    if (reckonedX !== null && reckonedY !== null) {
      setReckonedPath((path) => extendPath(tookOff ? [] : path, { x: reckonedX, y: reckonedY }));
    }
  }, [state.connected, state.phase, x, y, reckonedX, reckonedY]);

  const { spot, phase } = state;
  useEffect(() => {
    const before = lastSpot.current;
    lastSpot.current = spot;
    if (phase === "flying" && before && spot && apart(before, spot) > LET_GO) setReleased((points) => [...points, spot]);
  }, [spot, phase]);

  if (x === null || y === null) {
    return (
      <div className="subtitle" style={{ width: SIZE, maxWidth: "100%", aspectRatio: "1", margin: 0, display: "grid", placeItems: "center", border: "1px dashed var(--border)" }}>
        No position yet
      </div>
    );
  }

  const here = { x, y };
  const home = state.airborne ? state.home : null;
  // In the air the map stays put around takeoff, with the whole room in view, so a step shows as movement.
  const centre = home ?? here;
  const reach = mapReach(centre, [here, ...path], home ? state.room : state.fence);
  const scale = MIDDLE / reach;
  // The drone's x is forward and its y is left, as it faced when it was switched on. Forward is up on the map.
  const place = (point: Point) => ({ left: MIDDLE - (point.y - centre.y) * scale, top: MIDDLE - (point.x - centre.x) * scale });
  const drone = place(here);
  const held = place(state.spot ?? here);
  const goal = state.goal && place(state.goal);
  const grid: number[] = [];
  for (let metres = 0.5; metres < reach; metres += 0.5) grid.push(metres * scale, -metres * scale);
  const barTop = (metres: number) => SIZE - (Math.min(Math.max(metres, 0), TALLEST) / TALLEST) * SIZE;
  const off = state.offSpot === null ? "" : `, ${Math.round(state.offSpot * 100)} cm off its spot`;

  return (
    <figure style={{ margin: 0 }}>
      <div className="flex gap-2">
        <svg
          viewBox={`0 0 ${SIZE} ${SIZE}`}
          role="img"
          aria-label={`Map from above${off}`}
          style={{ width: SIZE, maxWidth: "100%", border: "1px solid var(--border)", opacity: state.connected ? 1 : 0.4 }}
        >
          <g stroke="currentColor" strokeOpacity="0.12">
            {[0, ...grid].map((offset) => (
              <path key={offset} d={`M${MIDDLE + offset} 0V${SIZE}M0 ${MIDDLE + offset}H${SIZE}`} />
            ))}
          </g>
          {home && <circle cx={MIDDLE} cy={MIDDLE} r={state.room * scale} fill="none" stroke={EDGE} strokeOpacity="0.9" />}
          <circle cx={held.left} cy={held.top} r={state.fence * scale} fill="none" stroke={EDGE} strokeDasharray="5 4" strokeOpacity={state.spot ? 0.9 : 0.4} />
          <polyline
            points={path.map((point) => { const at = place(point); return `${at.left},${at.top}`; }).join(" ")}
            fill="none"
            stroke="currentColor"
            strokeOpacity="0.55"
            strokeWidth="1.5"
          />
          <polyline
            points={reckonedPath.map((point) => { const at = place(point); return `${at.left},${at.top}`; }).join(" ")}
            fill="none"
            stroke={RECKONED}
            strokeDasharray="2 2"
            strokeWidth="1.5"
          />
          {released.map((point) => (
            <circle key={`${point.x},${point.y}`} cx={place(point).left} cy={place(point).top} r="3" fill={HELD}><title>Let go here</title></circle>
          ))}
          {home && (
            <rect x={place(home).left - 4} y={place(home).top - 4} width="8" height="8" fill="none" stroke="currentColor" strokeWidth="1.5" />
          )}
          {state.spot && <path d={`M${held.left - 8} ${held.top}h16M${held.left} ${held.top - 8}v16`} stroke={HELD} strokeWidth="2" />}
          {goal && <path d={`M${held.left} ${held.top}L${goal.left} ${goal.top}m-4 0a4 4 0 1 0 8 0a4 4 0 1 0 -8 0`} fill="none" stroke={HELD} strokeDasharray="3 2" />}
          <path
            d="M0 -10L7 8L0 4L-7 8Z"
            fill="currentColor"
            transform={`translate(${drone.left} ${drone.top}) rotate(${-(yaw ?? 0)})`}
          />
        </svg>
        <svg viewBox={`0 0 44 ${SIZE}`} role="img" aria-label={`Height ${height === null ? "unknown" : `${height.toFixed(2)} m`}`} style={{ width: 44 }}>
          <rect x="0.5" y="0.5" width="13" height={SIZE - 1} fill="none" stroke="var(--border)" />
          {height !== null && <rect x="1" y={barTop(height)} width="12" height={SIZE - barTop(height)} fill="currentColor" fillOpacity="0.5" />}
          {state.airborne && <path d={`M0 ${barTop(state.targetHeight)}h18`} stroke={HELD} strokeWidth="2" />}
          {[0.25, 0.5, 0.75, 1].map((metres) => (
            <text key={metres} x="18" y={barTop(metres) + (metres === TALLEST ? 10 : 4)} fontSize="10" fill="currentColor" fillOpacity="0.6">{metres}</text>
          ))}
        </svg>
      </div>
      <figcaption className="subtitle" style={{ margin: "0.5rem 0 0", maxWidth: SIZE + 52 }}>
        {reach * 2} m across. Up is the way the drone faced when switched on.
        {home ? " Green cross: the held spot. Square: takeoff. Solid ring: the limit." : ""} Dashed ring: the fence.
        {state.reckoned ? " Blue dots: where this computer thinks it has been." : ""}{released.length ? " Green dots: where you let go." : ""} Bar: height in metres.
      </figcaption>
    </figure>
  );
}
