import type { LiteWingStep } from "./liteWing";

/** Steering as shares of the chosen speeds, from -1 to 1. */
export type Share = Required<LiteWingStep>;

export const STILL: Share = { forward: 0, left: 0, up: 0, turn: 0 };
/** Sticks rest a little off centre. */
const DEAD_ZONE = 0.15;
const PARTS = ["forward", "left", "up", "turn"] as const;

export const isStill = (share: Share) => PARTS.every((part) => share[part] === 0);

/** Everything held at once, within full speed. */
export function add(shares: LiteWingStep[]): Share {
  const total = { ...STILL };
  for (const part of PARTS) {
    const sum = shares.reduce((sum, share) => sum + (share[part] ?? 0), 0);
    total[part] = Math.max(-1, Math.min(1, sum));
  }
  return total;
}

/** Nothing inside the dead zone, then growing smoothly from zero. */
export function stick(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value) || Math.abs(value) < DEAD_ZONE) return 0;
  return Math.sign(value) * Math.min(1, (Math.abs(value) - DEAD_ZONE) / (1 - DEAD_ZONE));
}

type Pad = { axes: readonly number[]; buttons: readonly { pressed: boolean }[] };

/** The usual drone layout: the left stick climbs and turns, the right one moves. Sticks read down and right as positive. */
export function readPad(pad: Pad): { share: Share; stop: boolean; land: boolean } {
  // `0 - value` rather than `-value`, so a centred stick gives 0 and not -0.
  return {
    share: {
      forward: 0 - stick(pad.axes[3]),
      left: 0 - stick(pad.axes[2]),
      up: 0 - stick(pad.axes[1]),
      turn: 0 - stick(pad.axes[0]),
    },
    stop: pad.buttons[1]?.pressed ?? false,
    land: pad.buttons[0]?.pressed ?? false,
  };
}
