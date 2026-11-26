/**
 * What a group of recordings trains from: its label columns, in order (the desktop's `group_settings`). A row trains on
 * the first chosen column with a value. A group with no setting, and a recording in no group, train from the recorded
 * labels.
 */

/** Every group's columns, as `get_group_settings` returns them. A group not listed trains from recorded labels. */
export interface GroupSettings {
  groups: Record<string, { labelColumns: string[] }>;
}

export interface LabelColumnsChoice {
  id: string;
  columns: string[];
  text: string;
}

export const LABEL_COLUMN_CHOICES: LabelColumnsChoice[] = [
  { id: "recorded", columns: ["label"], text: "Recorded labels" },
  { id: "hand-then-recorded", columns: ["manual_label", "label"], text: "Hand labels, then recorded" },
  { id: "hand", columns: ["manual_label"], text: "Hand labels only" },
];

export const DEFAULT_CHOICE = LABEL_COLUMN_CHOICES[0];

/** The choice a group's saved columns make; the default when it has none. */
export function choiceFor(settings: GroupSettings | null, group: string): LabelColumnsChoice {
  const columns = settings?.groups[group]?.labelColumns;
  if (!columns?.length) return DEFAULT_CHOICE;
  return (
    LABEL_COLUMN_CHOICES.find((choice) => choice.columns.join(",") === columns.join(",")) ?? {
      id: columns.join(","),
      columns,
      text: columns.join(", then "),
    }
  );
}
