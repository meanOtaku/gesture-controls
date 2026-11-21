import { describe, expect, it } from "vitest";
import { blankDefinition, type GestureDefinition } from "./definition";
import { edgeGestures, edgeId, parseEdgeId } from "./edges";
import type { DatasetLabel } from "../model-lab/types";

describe("a gesture's start and end", () => {
  const pinch: GestureDefinition = { ...blankDefinition(), id: "gesture-1", name: "PINCH", labelId: "pinch", conditions: [{ measure: "pinch.index", direction: "below", enter: 0.3, exit: 0.5 }] };
  const fist: GestureDefinition = { ...pinch, id: "gesture-2", name: "Fist", labelId: "fist" };
  const empty: GestureDefinition = { ...blankDefinition(), id: "gesture-3", name: "Empty" };
  const label = (id: string, parent: string | null, phase: "start" | "end" | null) => ({ id, parent, phase, archivedAt: null }) as unknown as DatasetLabel;

  it("are gestures of their own, named after the phase labels where there are some", () => {
    const edges = edgeGestures([pinch, fist, empty], [label("pinch_in", "pinch", "start"), label("pinch_out", "pinch", "end")]);
    expect(edges.map(({ id, name, labelId }) => ({ id, name, labelId }))).toEqual([
      { id: "gesture-1__start", name: "PINCH in (pinch_in)", labelId: "pinch_in" },
      { id: "gesture-1__end", name: "PINCH out (pinch_out)", labelId: "pinch_out" },
      { id: "gesture-2__start", name: "Fist starts", labelId: null },
      { id: "gesture-2__end", name: "Fist ends", labelId: null },
    ]);
  });

  it("have ids that say which gesture and which moment, and that recipes accept", () => {
    expect(parseEdgeId(edgeId("gesture-1", "end"))).toEqual({ gestureId: "gesture-1", edge: "end" });
    expect(parseEdgeId("gesture-1")).toBeNull();
    expect(parseEdgeId("__start")).toBeNull();
    expect(edgeId("gesture-6d83f929", "start")).toMatch(/^[A-Za-z0-9_-]{1,64}$/);
  });
});
