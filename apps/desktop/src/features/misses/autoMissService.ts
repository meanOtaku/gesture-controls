import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { CameraController } from "../camera/cameraController";
import type { CameraSlot } from "../camera/handTypes";
import { CombinedGestureDetector } from "../gestureLibrary/combinedDetector";
import type { GestureDefinition } from "../gestureLibrary/definition";
import type { GestureEvent } from "../gestureLibrary/detector";
import { phaseLabels } from "../gestureLibrary/edges";
import { GESTURE_LIBRARY_CHANGED, listGestureDefinitions } from "../gestureLibrary/gestureLibraryApi";
import { LABEL_DETECTIONS_EVENT, type DetectionReport, type LabelRuntimeStatus } from "../model-lab/labelModels";
import type { DatasetLabel } from "../model-lab/types";
import { MissSaver, MissWatcher, type PlannedSave } from "./autoMiss";

const ENABLED_KEY = "autoMissEnabled";
/** How often findings are judged and saved. */
const TICK_MS = 250;
/** How often the labels the models run are read again. */
const STATUS_MS = 5000;

type Listener = (enabled: boolean) => void;
const listeners = new Set<Listener>();

/** Whether misses are saved by themselves while the camera is on. Off unless switched on; remembered on this computer. */
export function autoMissEnabled(): boolean {
  try {
    return window.localStorage.getItem(ENABLED_KEY) === "true";
  } catch {
    return false;
  }
}

export function setAutoMissEnabled(enabled: boolean): void {
  try {
    window.localStorage.setItem(ENABLED_KEY, String(enabled));
  } catch {
    // Not remembered, but it still takes effect now.
  }
  listeners.forEach((listener) => listener(enabled));
}

export function subscribeAutoMiss(listener: Listener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Which label each camera gesture's start and end are: its own label for the held pose, its phases for the moments. */
export interface GestureLabels {
  held: string | null;
  start: string | null;
  end: string | null;
}

export function gestureLabels(definitions: GestureDefinition[], catalogue: DatasetLabel[]): Map<string, GestureLabels> {
  return new Map(
    definitions
      .filter((definition) => definition.conditions.length > 0)
      .map((definition) => {
        const phases = phaseLabels(catalogue, definition.labelId);
        return [definition.id, { held: definition.labelId, start: phases.start ?? null, end: phases.end ?? null }];
      }),
  );
}

/** Passes the camera's starts and ends to the watcher, as the labels they are. */
export function feedCameraEvents(watcher: MissWatcher, labels: Map<string, GestureLabels>, events: GestureEvent[]): void {
  for (const event of events) {
    const own = labels.get(event.gestureId);
    if (!own) continue;
    if (event.kind === "onset") {
      if (own.held) watcher.cameraStart(own.held, event.atMs, true);
      if (own.start) watcher.cameraStart(own.start, event.atMs);
    } else {
      if (own.held) watcher.cameraEnd(own.held, event.atMs);
      if (own.end) watcher.cameraStart(own.end, event.atMs);
    }
  }
}

/** Every label the camera can judge. */
export function judgedLabels(labels: Map<string, GestureLabels>): Set<string> {
  const all = new Set<string>();
  for (const own of labels.values()) for (const label of [own.held, own.start, own.end]) if (label) all.add(label);
  return all;
}

export interface AutoMissDeps {
  cameras: Record<CameraSlot, CameraController>;
  save: (planned: PlannedSave) => Promise<unknown>;
  clock?: () => number;
}

/**
 * Watches the cameras and the models' detections and saves a miss each time they disagree, for as long as it runs.
 * Returns the function that stops it.
 */
export function startAutoMiss({ cameras, save, clock = () => performance.now() }: AutoMissDeps): () => void {
  const watcher = new MissWatcher();
  const saver = new MissSaver();
  const detector = new CombinedGestureDetector([]);
  let labels = new Map<string, GestureLabels>();
  let loaded = new Set<string>();
  let modelsOn = false;
  let disposed = false;
  const stops: (() => void)[] = [];
  const seesHand: Record<CameraSlot, boolean> = { primary: false, secondary: false };
  const running: Record<CameraSlot, boolean> = { primary: false, secondary: false };

  const reload = () => {
    void Promise.all([
      listGestureDefinitions(),
      invoke<DatasetLabel[]>("list_model_labels").then((all) => (Array.isArray(all) ? all : [])).catch(() => [] as DatasetLabel[]),
    ])
      .then(([definitions, catalogue]) => {
        if (disposed) return;
        const usable = definitions.filter((definition) => definition.conditions.length > 0);
        detector.setDefinitions(usable);
        labels = gestureLabels(usable, catalogue);
      })
      .catch(() => undefined);
  };
  const readStatus = () => {
    void invoke<LabelRuntimeStatus>("get_label_runtime_status")
      .then((status) => {
        loaded = new Set(status.loadedLabels ?? []);
        modelsOn = status.mode !== "off";
      })
      .catch(() => { modelsOn = false; });
  };
  reload();
  readStatus();
  window.addEventListener(GESTURE_LIBRARY_CHANGED, reload);
  stops.push(() => window.removeEventListener(GESTURE_LIBRARY_CHANGED, reload));

  for (const slot of ["primary", "secondary"] as const) {
    const camera = cameras[slot];
    const follow = () => {
      const on = camera.getSnapshot().status === "on";
      if (on === running[slot]) return;
      running[slot] = on;
      if (!on) seesHand[slot] = false;
      feedCameraEvents(watcher, labels, detector.setSlotRunning(slot, on, clock()));
      watcher.setHandInView(clock(), seesHand.primary || seesHand.secondary);
    };
    stops.push(camera.subscribe(follow));
    stops.push(camera.subscribeFrames((frame) => {
      if (!running[slot]) return;
      seesHand[slot] = frame.hands.length > 0;
      feedCameraEvents(watcher, labels, detector.update(slot, frame.captureMs, frame.hands));
      watcher.setHandInView(frame.captureMs, seesHand.primary || seesHand.secondary);
    }));
    follow();
  }

  void Promise.resolve(
    listen<DetectionReport>(LABEL_DETECTIONS_EVENT, ({ payload }) => {
      const now = clock();
      for (const event of payload.events) if (event.kind === "rising") watcher.modelRise(event.label, now);
    }),
  )
    .then((stop) => { if (disposed) stop?.(); else if (stop) stops.push(stop); })
    .catch(() => undefined);

  let saving = false;
  const tick = window.setInterval(() => {
    const now = clock();
    const cameraOn = running.primary || running.secondary;
    // Only labels the camera can see and a running model is loaded for are judged, and only with a camera on.
    const both = cameraOn && modelsOn ? new Set([...judgedLabels(labels)].filter((label) => loaded.has(label))) : new Set<string>();
    saver.add(watcher.judge(now, both), now);
    if (saving) return;
    const planned = saver.due(now);
    if (!planned) return;
    saving = true;
    void save(planned).catch(() => undefined).finally(() => { saving = false; });
  }, TICK_MS);
  const status = window.setInterval(readStatus, STATUS_MS);
  stops.push(() => window.clearInterval(tick), () => window.clearInterval(status));

  return () => {
    disposed = true;
    stops.forEach((stop) => stop());
    watcher.reset();
    saver.reset();
  };
}
