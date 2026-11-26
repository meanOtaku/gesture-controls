import { describe, expect, it } from "vitest";
import { CNN_METHOD, CNN_V2_METHOD, CNN_V2_MODEL, MAX_LOG_LINES, modelDescription, TREES_METHOD, appendLog, buildRequest, defaultStages, describeEvents, earlierRecordings, describeMetrics, hasLabel, newStage, otherLabels, recordingsWithLabel, stagesForRequest, thresholdNote, unstaged } from "./training";
import type { DatasetSummary } from "./types";

const dataset = (id: string, labels: string[]): DatasetSummary => ({ id, originalFilename: `${id}.csv`, importedAt: "", label: labels.join(", "), labels, rowCount: 10 });
const data = [dataset("a", ["snap"]), dataset("b", ["idle", "walking"]), dataset("c", ["typing"])];

describe("otherLabels", () => {
  it("lists the other labels on the chosen recordings only, sorted", () => {
    expect(otherLabels(data, new Set(["a", "b"]), "snap")).toEqual(["idle", "walking"]);
    expect(otherLabels(data, new Set(["a"]), "snap")).toEqual([]);
    expect(otherLabels(data, new Set(), "snap")).toEqual([]);
  });

  it("leaves out stretches left out on the Labelling page: they are always excluded, so need no role", () => {
    expect(otherLabels([dataset("d", ["snap", "left_out", "idle"])], new Set(["d"]), "snap")).toEqual(["idle"]);
  });

  it("knows which recordings have a label", () => {
    expect(hasLabel(data[1], "walking")).toBe(true);
    expect(hasLabel(data[0], "idle")).toBe(false);
  });
});

describe("the v2 CNN", () => {
  it("is asked for by its own method, and trains on everything at once", () => {
    const stages = [{ name: "A", datasetIds: ["a"], rehearse: false }];
    const request = buildRequest({ label: "pinch_in", datasetIds: ["a"], others: [], roles: {}, method: CNN_V2_METHOD, stages });
    expect(request.method).toBe("ppg-imu-cnn-v2");
    expect(request).not.toHaveProperty("stages");
    expect(buildRequest({ label: "pinch_in", datasetIds: ["a"], others: [], roles: {}, method: CNN_METHOD, stages }).stages).toEqual(stages);
  });
  it("describes a bundle of its kind", () => {
    expect(modelDescription("ppg_imu_cnn_v2")).toBe(CNN_V2_MODEL);
    expect(CNN_V2_MODEL.inputs).toBe(1000);
  });
});

describe("buildRequest", () => {
  it("sends a CNN v2's rate only when it is not the default, and never another model's", () => {
    const base = { label: "snap", datasetIds: ["a"], others: [], roles: {} };
    expect(buildRequest({ ...base, method: CNN_V2_METHOD, motionHz: 25 }).motionHz).toBe(25);
    expect(buildRequest({ ...base, method: CNN_V2_METHOD, motionHz: 100 })).not.toHaveProperty("motionHz");
    expect(buildRequest({ ...base, method: CNN_METHOD, motionHz: 25 })).not.toHaveProperty("motionHz");
  });

  it("makes every other label a negative unless it was set aside", () => {
    const request = buildRequest({ label: "snap", datasetIds: ["a", "b"], others: ["idle", "walking"], roles: { walking: "exclude" } });
    expect(request).toEqual({ label: "snap", datasetIds: ["a", "b"], negatives: ["idle"], excludes: ["walking"] });
  });

  it("asks for the research checks and a label offset only when chosen", () => {
    const request = buildRequest({ label: "snap", datasetIds: ["a"], others: [], roles: {}, research: true, labelOffsetMs: -250 });
    expect(request).toMatchObject({ research: true, labelOffsetMs: -250 });
    expect(buildRequest({ label: "snap", datasetIds: ["a"], others: [], roles: {}, labelOffsetMs: 0 })).not.toHaveProperty("labelOffsetMs");
  });

  it("asks to learn from its own false alarms only when chosen", () => {
    expect(buildRequest({ label: "snap", datasetIds: ["a"], others: [], roles: {}, hardNegatives: true })).toMatchObject({ hardNegatives: true });
    expect(buildRequest({ label: "snap", datasetIds: ["a"], others: [], roles: {} })).not.toHaveProperty("hardNegatives");
  });
});

describe("recordingsWithLabel", () => {
  it("counts the chosen recordings that have the label", () => {
    expect(recordingsWithLabel(data, ["a", "b", "c"], "snap")).toBe(1);
    expect(recordingsWithLabel(data, ["b", "c"], "snap")).toBe(0);
    expect(recordingsWithLabel(data, ["a", "ghost"], "snap")).toBe(1);
  });
});

describe("describeMetrics", () => {
  it("says what was found, what was right and how often it was wrong", () => {
    const text = describeMetrics({ windows: 100, positiveWindows: 40, negativeWindows: 60, precision: 0.9, recall: 0.8, f1: 0.85, falseActivationRate: 0.05, rocAuc: 0.97, activationThreshold: 0.6 });
    expect(text).toContain("80% of the 40 gesture starts");
    expect(text).toContain("90% of what it flagged");
    expect(text).toContain("5% of the 60 other moments");
  });
});

describe("appendLog", () => {
  it("keeps only the latest lines", () => {
    let log: string[] = [];
    for (let i = 0; i < MAX_LOG_LINES + 20; i += 1) log = appendLog(log, `line ${i}`);
    expect(log).toHaveLength(MAX_LOG_LINES);
    expect(log[log.length - 1]).toBe(`line ${MAX_LOG_LINES + 19}`);
    expect(log[0]).toBe("line 20");
  });
});

describe("describeEvents", () => {
  it("says what someone using it would notice: gestures caught, how soon, and false alarms over the time without one", () => {
    const text = describeEvents({ recordings: 2, gestures: 12, caught: 11, gestureRecall: 11 / 12, repeats: 0, medianLatencyMs: 240.4, falseActivations: 2, negativeSeconds: 300, falseActivationsPerHour: 24 });
    expect(text).toContain("caught 11 of 12 gestures, typically 240 ms after each began");
    expect(text).toContain("went off 2 times in 5.0 minutes with no gesture under way (about 24 an hour)");
    expect(text).not.toContain("also went off");
  });

  it("names the camera-timed recordings it was judged on, its repeats and late firings, and the estimated ones apart", () => {
    const estimated = { recordings: 1, gestures: 30, caught: 26, gestureRecall: 26 / 30, repeats: 0, medianLatencyMs: 900, falseActivations: 0, negativeSeconds: 200, falseActivationsPerHour: 0 };
    const text = describeEvents({ recordings: 3, gestures: 93, caught: 50, gestureRecall: 50 / 93, repeats: 1, late: 2, medianLatencyMs: 900, falseActivations: 18, negativeSeconds: 500, falseActivationsPerHour: 129.6, cohort: "camera", byLabelTiming: { estimated } });
    expect(text).toContain("Played through the camera-timed test recordings");
    expect(text).toContain("It also went off 1 more time during gestures it had caught and 2 times too late to catch one.");
    expect(text).toContain("labels estimated from motion it caught 26 of 30: shown, but not judged on");
  });

  it("leaves out the gestures when the test recordings hold none", () => {
    const text = describeEvents({ recordings: 1, gestures: 0, caught: 0, gestureRecall: null, repeats: 0, medianLatencyMs: null, falseActivations: 0, negativeSeconds: 45, falseActivationsPerHour: 0 });
    expect(text).toBe("Played through the test recordings as it would run live, it went off 0 times in 45 seconds with no gesture under way (about 0 an hour).");
  });
});

describe("thresholdNote", () => {
  const metrics = { windows: 100, positiveWindows: 40, negativeWindows: 60, precision: 0.9, recall: 0.8, f1: 0.85, falseActivationRate: 0.05, rocAuc: 0.97, activationThreshold: 0.6 };

  it("calls the numbers fair when the cut-off came from the training recordings", () => {
    expect(thresholdNote({ ...metrics, thresholdSource: "trainingRecordings", thresholdChosenOnEvaluationRecordings: false })).toContain("chosen on the training recordings");
  });

  it("keeps the old caveat for a run from before, which chose it on the test recordings", () => {
    expect(thresholdNote(metrics)).toContain("chosen using those same test recordings");
  });
});

describe("training plans", () => {
  const ds = (id: string, labels: string[]) => ({ id, originalFilename: `${id}.csv`, importedAt: "", label: labels.join(", "), labels, rowCount: 10 });
  const all = [ds("p1", ["pinch"]), ds("n1", ["everyday_noise"]), ds("p2", ["pinch"])];

  it("starts from the recordings with the label, then everything else", () => {
    const stages = defaultStages(["p1", "n1", "p2"], all, "pinch");
    expect(stages.map((s) => [s.name, s.datasetIds, s.rehearse, s.epochs])).toEqual([
      ["Recordings with pinch", ["p1", "p2"], true, null],
      ["Everything else", ["n1"], true, null],
    ]);
    expect(defaultStages(["n1"], all, "pinch").map((s) => s.name)).toEqual(["Everything else"]);
  });

  it("sends only chosen recordings, trimmed names and passes that were set", () => {
    const [first, second] = [newStage(" Pinches ", ["p1", "gone"]), { ...newStage("Noise", ["n1"]), rehearse: false, epochs: 4 }];
    expect(stagesForRequest([first, second], new Set(["p1", "n1"]))).toEqual([
      { name: "Pinches", datasetIds: ["p1"], rehearse: true },
      { name: "Noise", datasetIds: ["n1"], rehearse: false, epochs: 4 },
    ]);
    expect(unstaged([first], new Set(["p1", "n1"]))).toEqual(["n1"]);
  });

  it("puts a plan in the request only for the CNN", () => {
    const stages = [{ name: "A", datasetIds: ["p1"], rehearse: true }];
    const base = { label: "pinch", datasetIds: ["p1"], others: [], roles: {}, stages };
    expect(buildRequest({ ...base, method: CNN_METHOD }).stages).toEqual(stages);
    expect(buildRequest({ ...base, method: TREES_METHOD }).stages).toBeUndefined();
    expect(buildRequest({ ...base, method: CNN_METHOD, stages: [] }).stages).toBeUndefined();
  });

  it("lists the recordings earlier stages used, with which stages", () => {
    const plan = [{ datasetIds: ["p1", "p2"] }, { datasetIds: ["n1", "n1"] }, { datasetIds: ["p1"] }, { datasetIds: ["x"] }];
    expect(earlierRecordings(plan, 0)).toEqual([]);
    expect(earlierRecordings(plan, 1)).toEqual([{ id: "p1", stages: [1] }, { id: "p2", stages: [1] }]);
    expect(earlierRecordings(plan, 3)).toEqual([{ id: "p1", stages: [1, 3] }, { id: "p2", stages: [1] }, { id: "n1", stages: [2] }]);
  });
});

describe("the v3 CNN", () => {
  it("sends its gestures and only the merges that apply", async () => {
    const { CNN_V3_METHOD, CNN_V3_MODEL, mergedOf } = await import("./training");
    expect(modelDescription("ppg_imu_cnn_v3")).toBe(CNN_V3_MODEL);
    const request = buildRequest({
      label: "snap_fingers", datasetIds: ["a"], others: ["everyday_noise"], roles: {}, method: CNN_V3_METHOD,
      gestures: ["pinch_in", "ow_pinch"],
      merge: { snap_fingers: ["ow_snap", "pinch_in"], fist: ["ow_fist"] },
    });
    expect(request.method).toBe(CNN_V3_METHOD);
    expect(request.gestures).toEqual(["pinch_in", "ow_pinch"]);
    // A label that is a gesture itself, or a merge into a gesture not learnt, is not sent.
    expect(request.merge).toEqual({ snap_fingers: ["ow_snap"] });
    expect(mergedOf({ fist: ["ow_fist"] }, ["pinch_in"], "snap_fingers")).toBeUndefined();
    // v2 never merges.
    expect(buildRequest({ label: "snap_fingers", datasetIds: ["a"], others: [], roles: {}, method: CNN_V2_METHOD, gestures: ["pinch_in"],
      merge: { snap_fingers: ["ow_snap"] } }).merge).toBeUndefined();
  });
});

describe("training progress lines", () => {
  it("replace the progress line before them, and show without their mark", async () => {
    const { PROGRESS_PREFIX, shownLogLine } = await import("./training");
    let log = appendLog([], "Training one v3 CNN");
    log = appendLog(log, `${PROGRESS_PREFIX}Training the model, network 1 of 3: pass 1 of 20 done`);
    log = appendLog(log, `${PROGRESS_PREFIX}Training the model, network 1 of 3: pass 2 of 20 done`);
    expect(log).toHaveLength(2);
    expect(shownLogLine(log[1])).toBe("… Training the model, network 1 of 3: pass 2 of 20 done");
    // A plain line after it stays, and the next progress line starts a new one.
    log = appendLog(log, "Choosing each gesture's cut-off");
    log = appendLog(log, `${PROGRESS_PREFIX}Cut-off model 1 of 5: pass 1 of 20 done`);
    expect(log).toHaveLength(4);
  });
});
