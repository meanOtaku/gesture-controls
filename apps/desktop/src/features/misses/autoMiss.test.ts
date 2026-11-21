import { describe, expect, it } from "vitest";
import { AFTER_MS, CONTEXT_MS, COOLDOWN_MS, GATHER_MS, LAG_MS, MissSaver, MissWatcher, SETTLE_MS } from "./autoMiss";
import { feedCameraEvents, gestureLabels, judgedLabels } from "./autoMissService";
import { blankDefinition, type GestureDefinition } from "../gestureLibrary/definition";
import type { DatasetLabel } from "../model-lab/types";

const PINCH = new Set(["pinch_in", "pinch_out"]);

describe("the miss watcher", () => {
  it("says nothing when the model fires for what the camera saw", () => {
    const w = new MissWatcher();
    w.setHandInView(0, true);
    w.cameraStart("pinch_in", 1000);
    w.modelRise("pinch_in", 1400);
    w.cameraStart("pinch_out", 1600);
    w.modelRise("pinch_out", 2100);
    expect(w.judge(10_000, PINCH)).toEqual([]);
  });

  it("finds a gesture the camera saw and the model missed, once its window has closed", () => {
    const w = new MissWatcher();
    w.setHandInView(0, true);
    w.cameraStart("pinch_in", 1000);
    expect(w.judge(1000 + LAG_MS - 1, PINCH)).toEqual([]);
    expect(w.judge(1000 + LAG_MS, PINCH)).toEqual([{ kind: "missed", label: "pinch_in", atMs: 1000 }]);
    expect(w.judge(1000 + LAG_MS + 500, PINCH)).toEqual([]); // judged once
  });

  it("finds a model firing by itself only with a hand in view", () => {
    const w = new MissWatcher();
    w.setHandInView(0, true);
    w.modelRise("pinch_in", 1000);
    w.setHandInView(2000, false);
    w.modelRise("pinch_in", 3000); // no hand: the camera cannot say
    expect(w.judge(1000 + SETTLE_MS, PINCH)).toEqual([{ kind: "falseActivation", label: "pinch_in", atMs: 1000 }]);
    expect(w.judge(3000 + SETTLE_MS, PINCH)).toEqual([]);
  });

  it("does not count repeats while a pose is held, and ignores labels no model is loaded for", () => {
    const w = new MissWatcher();
    w.setHandInView(0, true);
    w.cameraStart("thumbs_up", 1000, true);
    w.modelRise("thumbs_up", 1200);
    w.modelRise("thumbs_up", 2500);
    w.cameraEnd("thumbs_up", 3000);
    expect(w.judge(10_000, new Set(["thumbs_up"]))).toEqual([]);
    w.cameraStart("pinch_in", 11_000);
    expect(w.judge(20_000, new Set(["thumbs_up"]))).toEqual([]);
  });
});

describe("the miss saver", () => {
  it("gathers findings into one save and keeps saves apart", () => {
    const saver = new MissSaver();
    saver.add([{ kind: "falseActivation", label: "pinch_in", atMs: 0 }], 1000);
    saver.add([{ kind: "missed", label: "pinch_out", atMs: 500 }], 1500);
    expect(saver.due(1000 + GATHER_MS - 1)).toBeNull();
    const first = saver.due(1000 + GATHER_MS);
    expect(first?.kind).toBe("missed");
    expect(first?.note).toMatch(/camera saw pinch_out .* the model did not fire/);
    expect(first?.note).toMatch(/model fired pinch_in/);
    // Only the seconds around the two findings: the CNN's 12 s before the first, 2 s after the last.
    expect(first?.span).toEqual({ startMsAgo: 1000 + GATHER_MS + CONTEXT_MS, endMsAgo: 1000 + GATHER_MS - 500 - AFTER_MS });
    saver.add([{ kind: "falseActivation", label: "pinch_in", atMs: 5000 }], 5000);
    expect(saver.due(5000 + GATHER_MS)).toBeNull(); // too soon after the last
    expect(saver.due(1000 + GATHER_MS + COOLDOWN_MS)?.kind).toBe("falseActivation");
  });
});

describe("camera gestures as labels", () => {
  const pinch: GestureDefinition = { ...blankDefinition(), id: "gesture-1", name: "PINCH", labelId: "pinch", conditions: [{ measure: "pinch.index", direction: "below", enter: 0.3, exit: 0.5 }] };
  const label = (id: string, parent: string | null, phase: "start" | "hold" | "end" | null) => ({ id, parent, phase, archivedAt: null }) as unknown as DatasetLabel;
  const catalogue = [label("pinch", null, null), label("pinch_in", "pinch", "start"), label("pinch_hold", "pinch", "hold"), label("pinch_out", "pinch", "end")];

  it("a pinch starting is pinch_in and letting go is pinch_out", () => {
    const labels = gestureLabels([pinch], catalogue);
    expect(judgedLabels(labels)).toEqual(new Set(["pinch", "pinch_in", "pinch_out"]));
    const w = new MissWatcher();
    w.setHandInView(0, true);
    feedCameraEvents(w, labels, [{ gestureId: "gesture-1", kind: "onset", atMs: 1000 }, { gestureId: "gesture-1", kind: "release", atMs: 1500, heldMs: 500 }]);
    w.modelRise("pinch_in", 1300);
    expect(w.judge(10_000, PINCH)).toEqual([{ kind: "missed", label: "pinch_out", atMs: 1500 }]);
  });
});
