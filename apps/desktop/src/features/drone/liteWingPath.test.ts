import { describe, expect, it } from "vitest";
import { extendPath, mapReach } from "./liteWingPath";

describe("extendPath", () => {
  it("adds movement, ignores jitter and starts over when the estimate restarts", () => {
    const start = extendPath([], { x: 0, y: 0 });
    expect(extendPath(start, { x: 0.004, y: 0 })).toBe(start);
    const moved = extendPath(start, { x: 0.05, y: 0 });
    expect(moved).toEqual([{ x: 0, y: 0 }, { x: 0.05, y: 0 }]);
    expect(extendPath(moved, { x: 3, y: 0 })).toEqual([{ x: 3, y: 0 }]);
  });

  it("keeps only the recent path", () => {
    let path = extendPath([], { x: 0, y: 0 });
    for (let step = 1; step <= 700; step += 1) path = extendPath(path, { x: step * 0.02, y: 0 });
    expect(path).toHaveLength(600);
    expect(path.at(-1)?.x).toBeCloseTo(14);
  });
});

describe("mapReach", () => {
  it("fits the fence and the farthest point, in half-metre steps", () => {
    const centre = { x: 0, y: 0 };
    expect(mapReach(centre, [], 0.3)).toBe(0.5);
    expect(mapReach(centre, [], 0.5)).toBe(1);
    expect(mapReach(centre, [{ x: 1.5, y: 0 }], 0.5)).toBe(2);
  });
});
