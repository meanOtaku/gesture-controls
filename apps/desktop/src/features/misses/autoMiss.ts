import type { MissKind, MissSpan } from "./missApi";

/**
 * Saving misses by itself, with the camera as the judge. The camera sees the hand; the models see only the watch. When
 * the camera sees a gesture (a pinch starting, say) and the model for that label says nothing, that is a miss; when the
 * model fires with the camera watching a hand and the camera saw nothing of the kind, the model fired by itself. Only
 * those moments are saved, so a session of gestures that went right stores nothing.
 *
 * Everything is on the browser's clock: the camera by when its picture was taken, a detection by when it arrived.
 */

/** A detection this much before the camera's moment still counts (the camera confirms a pose a moment after it began). */
export const LEAD_MS = 300;
/** A detection this long after the camera's moment still counts as the same gesture. */
export const LAG_MS = 2000;
/** A detection is judged this long after it arrived, once the camera has had time to report what it saw then. */
export const SETTLE_MS = 1000;
/** Moments are forgotten this long after they were judged. */
const KEEP_MS = 10_000;

export interface Finding {
  kind: Extract<MissKind, "missed" | "falseActivation">;
  label: string;
  atMs: number;
}

interface Moment {
  startMs: number;
  /** When a held pose let go; the same as the start for a moment over at once (a pinch's start); null while held. */
  endMs: number | null;
  judged: boolean;
  matched: boolean;
}

interface Detection {
  atMs: number;
  judged: boolean;
  matched: boolean;
}

export class MissWatcher {
  private moments = new Map<string, Moment[]>();
  private detections = new Map<string, Detection[]>();
  /** When the camera started watching a hand and when it stopped, in order. */
  private view: { ms: number; seen: boolean }[] = [];

  /** Whether the camera sees a hand, as it changes. With the camera off, it sees none. */
  setHandInView(atMs: number, seen: boolean): void {
    const last = this.view[this.view.length - 1];
    if (last && last.seen === seen) return;
    this.view.push({ ms: atMs, seen });
  }

  private seenAt(ms: number): boolean {
    let seen = false;
    for (const change of this.view) {
      if (change.ms > ms) break;
      seen = change.seen;
    }
    return seen;
  }

  /** The camera saw `label` happen: a moment (`endMs` the same as `startMs`), or a pose that started and is held. */
  cameraStart(label: string, startMs: number, held = false): void {
    const list = this.moments.get(label) ?? [];
    list.push({ startMs, endMs: held ? null : startMs, judged: false, matched: false });
    this.moments.set(label, list);
  }

  /** A held pose the camera saw let go. */
  cameraEnd(label: string, endMs: number): void {
    const list = this.moments.get(label) ?? [];
    for (let i = list.length - 1; i >= 0; i -= 1) {
      if (list[i].endMs === null) {
        list[i].endMs = endMs;
        return;
      }
    }
  }

  modelRise(label: string, atMs: number): void {
    const list = this.detections.get(label) ?? [];
    list.push({ atMs, judged: false, matched: false });
    this.detections.set(label, list);
  }

  /**
   * What went wrong among the labels the camera and the models both watch (`labels`), now that enough time has passed
   * to tell. Each moment and detection is judged once; the rest of the labels are forgotten.
   */
  judge(nowMs: number, labels: ReadonlySet<string>): Finding[] {
    const findings: Finding[] = [];
    for (const label of new Set([...this.moments.keys(), ...this.detections.keys()])) {
      const moments = this.moments.get(label) ?? [];
      const detections = this.detections.get(label) ?? [];
      if (!labels.has(label)) {
        this.moments.delete(label);
        this.detections.delete(label);
        continue;
      }
      // A detection starting near a moment is that moment found.
      for (const moment of moments) {
        if (moment.matched) continue;
        const hit = detections.find((d) => !d.matched && d.atMs >= moment.startMs - LEAD_MS && d.atMs <= moment.startMs + LAG_MS);
        if (hit) {
          hit.matched = true;
          moment.matched = true;
        }
      }
      for (const moment of moments) {
        if (moment.judged || nowMs - moment.startMs < LAG_MS) continue;
        moment.judged = true;
        if (!moment.matched) findings.push({ kind: "missed", label, atMs: moment.startMs });
      }
      for (const detection of detections) {
        if (detection.judged || nowMs - detection.atMs < SETTLE_MS) continue;
        detection.judged = true;
        if (detection.matched) continue;
        // A repeat while a pose is held, or just after, is the same gesture.
        const during = moments.some((m) => detection.atMs >= m.startMs - LEAD_MS && detection.atMs <= (m.endMs ?? Infinity) + LAG_MS);
        // With no hand in view the camera cannot say, so nothing is claimed.
        if (!during && this.seenAt(detection.atMs)) findings.push({ kind: "falseActivation", label, atMs: detection.atMs });
      }
      const fresh = (at: number, judged: boolean) => !judged || nowMs - at < KEEP_MS;
      this.moments.set(label, moments.filter((m) => m.endMs === null || fresh(m.startMs, m.judged)));
      this.detections.set(label, detections.filter((d) => fresh(d.atMs, d.judged)));
    }
    const cut = nowMs - KEEP_MS - LAG_MS;
    // Keep the last change before the cut, which says whether a hand was in view from then on.
    let lastBefore = -1;
    this.view.forEach((change, i) => { if (change.ms <= cut) lastBefore = i; });
    if (lastBefore > 0) this.view = this.view.slice(lastBefore);
    return findings.sort((a, b) => a.atMs - b.atMs);
  }

  reset(): void {
    this.moments.clear();
    this.detections.clear();
    this.view = [];
  }
}

/** Findings are gathered this long before they are saved, so a few in a row make one saved miss. */
export const GATHER_MS = 3000;
/** Saves are at least this far apart, so a burst of findings is one recording rather than many short ones. */
export const COOLDOWN_MS = 5000;
/** A save starts this long before its first finding: the CNN scores nothing until it has 11 s of signal. */
export const CONTEXT_MS = 12_000;
/** And ends this long after its last one, to hold the whole gesture. */
export const AFTER_MS = 2000;
/** The recorder keeps no more than this. */
const KEPT_MS = 45_000;

export interface PlannedSave {
  kind: Finding["kind"];
  /** What the camera and the models disagreed on, in words, saved with the miss. */
  note: string;
  /** Only the seconds around the findings, not the whole 45. */
  span: MissSpan;
}

const seconds = (ms: number) => `${(ms / 1000).toFixed(1)} s`;

/** Describes findings in words, newest last, timed from the moment the miss is saved. */
export function describeFindings(findings: Finding[], nowMs: number): string {
  return findings
    .map((f) =>
      f.kind === "missed"
        ? `The camera saw ${f.label} ${seconds(nowMs - f.atMs)} before; the model did not fire.`
        : `The model fired ${f.label} ${seconds(nowMs - f.atMs)} before; the camera saw a hand but no ${f.label}.`,
    )
    .join(" ");
}

/** Turns findings into saved misses: a few at a time, and not too often. */
export class MissSaver {
  private pending: Finding[] = [];
  private firstPendingMs: number | null = null;
  private lastSavedMs = -Infinity;

  add(findings: Finding[], nowMs: number): void {
    if (findings.length === 0) return;
    this.pending.push(...findings);
    this.firstPendingMs ??= nowMs;
  }

  /** The miss to save now, if one is due. */
  due(nowMs: number): PlannedSave | null {
    if (this.firstPendingMs === null || this.pending.length === 0) return null;
    if (nowMs - this.firstPendingMs < GATHER_MS || nowMs - this.lastSavedMs < COOLDOWN_MS) return null;
    const findings = this.pending;
    this.pending = [];
    this.firstPendingMs = null;
    this.lastSavedMs = nowMs;
    // A gesture that did nothing is the more useful one to label, so it names the miss when there are both.
    const kind = findings.some((f) => f.kind === "missed") ? "missed" : "falseActivation";
    const times = findings.map((f) => f.atMs);
    const span = {
      startMsAgo: Math.round(Math.min(KEPT_MS, Math.max(0, nowMs - Math.min(...times) + CONTEXT_MS))),
      endMsAgo: Math.round(Math.max(0, nowMs - Math.max(...times) - AFTER_MS)),
    };
    return { kind, note: `Saved automatically: ${describeFindings(findings, nowMs)}`, span };
  }

  reset(): void {
    this.pending = [];
    this.firstPendingMs = null;
  }
}
