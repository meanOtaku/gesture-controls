import { invoke } from "@tauri-apps/api/core";
import type { ExistingCopies, ExportOutcome } from "../../shared/tauri/exportCopies";
import type { DatasetSummary } from "../model-lab/types";
import type { CameraEvidenceFiles } from "../../shared/tauri/recordingBundle";
import type { Span } from "./labellingModel";

/** What is open for labelling: a recording in Model Lab, or a dataset folder or CSV file on disk (`labelling.rs`). */
export type LabellingSource = { kind: "dataset"; id: string } | { kind: "file"; path: string };

export interface LabellingColumn {
  name: string;
  /** One value per row; null where the cell was blank. */
  values: (number | null)[];
}

/** One sensor's rows: when each was taken (ms after the recording's first sample) and its columns. */
export interface LabellingStream {
  timesMs: number[];
  columns: LabellingColumn[];
}

export interface LabellingRecording {
  name: string;
  source: LabellingSource;
  durationMs: number;
  /** The first sample's timestamp (watch clock, ns), the zero of every time here; a string, as it is too large to be exact. */
  originNs: string;
  ppg: LabellingStream;
  imu: LabellingStream;
  /** The spans of each label the recorder or camera gave. */
  labelIntervals: Span[];
  /** The spans of each hand label already in the files. */
  manualIntervals: Span[];
  /** How the session was recorded (the Recorder's session details), if the files say. */
  context?: Record<string, string>;
}

export type ExportTarget = { kind: "folder"; parent: string; name: string } | { kind: "csv"; path: string };

const toIntervals = (spans: Span[]) => spans.map(({ startMs, endMs, label }) => ({ startMs, endMs, label }));

/** Opens a recording for labelling: read in the background and sent packed (`unpackRecording`), as a long recording was
 * tens of MB of JSON that froze the page while it was parsed. */
export async function openLabellingRecording(source: LabellingSource): Promise<LabellingRecording> {
  const bytes = await invoke<ArrayBuffer | Uint8Array | number[] | LabellingRecording>("open_labelling_recording_packed", { source });
  // A recording already as an object (a stand-in for the desktop) is taken as it is.
  if (!(bytes instanceof ArrayBuffer) && !(bytes instanceof Uint8Array) && !Array.isArray(bytes)) return bytes;
  return unpackRecording(bytes);
}

/** A recording from `labelling::pack_recording`'s bytes: a JSON header, then each stream's f64 times and f32 columns. */
export function unpackRecording(raw: ArrayBuffer | Uint8Array | number[]): LabellingRecording {
  const bytes = raw instanceof Uint8Array ? raw : raw instanceof ArrayBuffer ? new Uint8Array(raw) : Uint8Array.from(raw);
  // Typed views need their own aligned buffer when the bytes sit at an odd offset in a larger one.
  const buffer = bytes.byteOffset % 8 === 0 ? bytes.buffer : bytes.slice().buffer;
  const base = bytes.byteOffset % 8 === 0 ? bytes.byteOffset : 0;
  const length = new DataView(buffer, base, 4).getUint32(0, true);
  const header = JSON.parse(new TextDecoder().decode(new Uint8Array(buffer, base + 4, length)));
  let at = base + Math.ceil((4 + length) / 8) * 8;
  const stream = (shape: { rows: number; columns: string[] }): LabellingStream => {
    const timesMs = Array.from(new Float64Array(buffer, at, shape.rows));
    at += shape.rows * 8;
    const columns = shape.columns.map((name) => {
      const raw32 = new Float32Array(buffer, at, shape.rows);
      at += shape.rows * 4;
      const values: (number | null)[] = new Array(shape.rows);
      for (let i = 0; i < shape.rows; i += 1) values[i] = Number.isNaN(raw32[i]) ? null : raw32[i];
      return { name, values };
    });
    at = base + Math.ceil((at - base) / 8) * 8;
    return { timesMs, columns };
  };
  const ppg = stream(header.ppg);
  const imu = stream(header.imu);
  return { ...header, ppg, imu } as LabellingRecording;
}

/** The camera's hand landmarks saved inside the opened folder (an exported recording), or null when it holds none. */
export function labellingCameraEvidence(source: LabellingSource): Promise<CameraEvidenceFiles | null> {
  return invoke<CameraEvidenceFiles | null>("labelling_camera_evidence", { source });
}

/** One vibration the desktop sent to the watch during the recording (`haptics.csv`), on the watch clock. */
export interface LabellingHaptic {
  /** Watch-clock ns, a string as it is too large to be exact. */
  timestampNs: string;
  durationMs: number;
  /** What sent it: knob, ready, cue, noise-session, manual or other. */
  source: string;
}

/** The vibrations saved with the recording; empty when it has none (made before they were saved, or none were sent). */
export function labellingHaptics(source: LabellingSource): Promise<LabellingHaptic[]> {
  return invoke<LabellingHaptic[]>("labelling_haptics", { source });
}

/** The vibrations as spans on the recording's timeline (ms from `originNs`), labelled by what sent them. */
export function hapticSpans(haptics: LabellingHaptic[], originNs: string): Span[] {
  let origin: bigint;
  try {
    origin = BigInt(originNs);
  } catch {
    return [];
  }
  return haptics.flatMap((haptic) => {
    try {
      const startMs = Number(BigInt(haptic.timestampNs) - origin) / 1e6;
      return [{ startMs, endMs: startMs + haptic.durationMs, label: haptic.source }];
    } catch {
      return [];
    }
  });
}

/** Saves the hand labels as a new recording in Model Lab; the source is left as it was. */
export function saveLabellingVersion(source: LabellingSource, spans: Span[]): Promise<DatasetSummary> {
  return invoke<DatasetSummary>("save_labelling_version", { source, intervals: toIntervals(spans) });
}

/**
 * Exports the recording with the hand labels. An earlier export of it in the folder is replaced (`existing` says what to do
 * when one may hold newer hand labels: unset, the outcome lists them and nothing is written).
 */
export function exportLabellingRecording(source: LabellingSource, spans: Span[], target: ExportTarget, existing?: ExistingCopies): Promise<ExportOutcome | string> {
  return invoke<ExportOutcome | string>("export_labelling_recording", { source, intervals: toIntervals(spans), target, ...(existing ? { existing } : {}) });
}

/** One active model run over the recording as the app runs it live (`labelling.rs`). */
export interface ModelReplay {
  label: string;
  version: string;
  threshold: number;
  timesMs: number[];
  scores: number[];
  detections: Span[];
  rejections: string[];
  /** Where detections would start at other thresholds (the same scores through the same rule). */
  sweep?: { threshold: number; risesMs: number[] }[];
  /** When its detections catch a start: from its kind and decision delay (`sealed_test::CatchWindow`). */
  catchWindow?: CatchWindow;
}

/** A detection `fromMs` to `toMs` after a start catches it. */
export interface CatchWindow {
  fromMs: number;
  toMs: number;
  atMs: number;
}

/** Runs every active model over the recording, in Monitor; read-only. */
export function replayActiveModels(source: LabellingSource): Promise<ModelReplay[]> {
  return invoke<ModelReplay[]>("labelling_model_replay", { source });
}

/** Applies manual labels to the opened source in place. */
export function saveLabellingOriginal(source: LabellingSource, spans: Span[]): Promise<void> {
  return invoke<void>("save_labelling_original", { source, intervals: toIntervals(spans) });
}
