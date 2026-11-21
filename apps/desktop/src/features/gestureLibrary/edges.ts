import type { DatasetLabel } from "../model-lab/types";
import type { GestureDefinition } from "./definition";

/**
 * The moments a held library gesture starts and ends, as gestures of their own: a pinch's start is "pinch in" and its
 * end "pinch out". They are over in a moment, so a recipe uses them once (like a snap), and they line up with the
 * models' start and end labels (`pinch_in`, `pinch_out`) where the label catalogue gives the gesture's label those phases.
 */
export type Edge = "start" | "end";
export const EDGES: readonly Edge[] = ["start", "end"];

const SUFFIX: Record<Edge, string> = { start: "__start", end: "__end" };

/** The id the camera reports an edge of a library gesture under. */
export const edgeId = (gestureId: string, edge: Edge): string => `${gestureId}${SUFFIX[edge]}`;

/** The library gesture and edge an id names, or null for a gesture's own id. */
export function parseEdgeId(id: string): { gestureId: string; edge: Edge } | null {
  for (const edge of EDGES) {
    if (id.endsWith(SUFFIX[edge]) && id.length > SUFFIX[edge].length) return { gestureId: id.slice(0, -SUFFIX[edge].length), edge };
  }
  return null;
}

export interface EdgeGesture {
  id: string;
  /** "PINCH in (pinch_in)", or "PINCH starts" with no phase label. */
  name: string;
  /** The model label of that phase (`pinch_in`), or null when the catalogue has none. */
  labelId: string | null;
  gestureId: string;
  edge: Edge;
}

/** The labels of the start and end phases of `label`, from the label catalogue. */
export function phaseLabels(labels: Pick<DatasetLabel, "id" | "parent" | "phase" | "archivedAt">[], label: string | null): Partial<Record<Edge, string>> {
  if (label === null) return {};
  const found: Partial<Record<Edge, string>> = {};
  for (const candidate of labels) {
    if (candidate.parent !== label || candidate.archivedAt !== null) continue;
    if (candidate.phase === "start" || candidate.phase === "end") found[candidate.phase] = candidate.id;
  }
  return found;
}

/** The start and end of each library gesture that the camera runs (it has conditions to check). */
export function edgeGestures(
  definitions: Pick<GestureDefinition, "id" | "name" | "labelId" | "conditions">[],
  labels: Pick<DatasetLabel, "id" | "parent" | "phase" | "archivedAt">[] = [],
): EdgeGesture[] {
  return definitions
    // A gesture with nothing to check never starts (and one read from an older file may have no list at all).
    .filter((definition) => Array.isArray(definition.conditions) && definition.conditions.length > 0)
    .flatMap((definition) => {
      const phases = phaseLabels(labels, definition.labelId);
      return EDGES.map((edge) => {
        const labelId = phases[edge] ?? null;
        const word = edge === "start" ? "in" : "out";
        return {
          id: edgeId(definition.id, edge),
          name: labelId ? `${definition.name} ${word} (${labelId})` : `${definition.name} ${edge === "start" ? "starts" : "ends"}`,
          labelId,
          gestureId: definition.id,
          edge,
        };
      });
    });
}
