/** The LiteWing's recent path, and how to fit it on the map. Distances are metres by the drone's own estimate. */

export type Point = { x: number; y: number };

const MIN_STEP = 0.01;
const LONGEST_PATH = 600;
/** A jump this big between two readings is the drone's estimate starting over, not movement. */
const RESTARTED = 1;

export const apart = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);

/** The path with this reading added. The same array comes back if it has hardly moved. */
export function extendPath(path: Point[], next: Point): Point[] {
  const last = path.at(-1);
  if (!last) return [next];
  const moved = apart(last, next);
  if (moved >= RESTARTED) return [next];
  if (moved < MIN_STEP) return path;
  return [...path.slice(-(LONGEST_PATH - 1)), next];
}

/** Half the map's width, in metres: everything fits, in half-metre steps so the map does not keep rescaling. */
export function mapReach(centre: Point, points: Point[], fence: number): number {
  const farthest = Math.max(fence, ...points.map((point) => apart(centre, point)));
  return Math.max(0.5, Math.ceil(farthest * 1.15 * 2) / 2);
}
