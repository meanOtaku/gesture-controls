import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invokeMock(...args) }));
// Undo on a message: the latest one's, to press in a test.
const undo = vi.hoisted(() => ({ last: null as null | (() => void) }));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { success: vi.fn((_t: string, options?: { action?: { onClick: () => void } }) => { undo.last = options?.action?.onClick ?? null; }), error: vi.fn(), info: vi.fn(), warning: vi.fn(), dismiss: vi.fn() }) }));
import { UNDO_MS } from "../../../components/app/OperationFeedback";
import type { DatasetSummary } from "../types";
import { formatTime } from "../labelModels";
import { DatasetManager } from "./DatasetManager";
import * as recordingNames from "../recordingNames";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** Lets the undo window pass, after which a delete goes ahead. */
const letUndoPass = () => act(() => vi.advanceTimersByTime(UNDO_MS));

const dataset: DatasetSummary = { id: "d1", originalFilename: "session-1.csv", importedAt: "2026-10-01", label: "pinch_start", rowCount: 42 };

function setup(over: Partial<React.ComponentProps<typeof DatasetManager>> = {}) {
  const props: React.ComponentProps<typeof DatasetManager> = {
    desktopAvailable: true, datasets: [dataset], loading: false, importing: false, error: null, pendingDeleteIds: new Set(),
    onImport: vi.fn().mockResolvedValue(undefined), onDelete: vi.fn().mockResolvedValue(undefined), ...over,
  };
  render(<DatasetManager {...props} />);
  return props;
}

describe("DatasetManager finding duplicates", () => {
  const original: DatasetSummary = { ...dataset, id: "a", sequence: 1, name: "Original", contentSha: "1", quality: { poorContactShare: 0, holds: { pinch_in: 20 }, shortHolds: 0 } };
  const relabelled: DatasetSummary = { ...dataset, id: "b", sequence: 2, name: "Relabelled", contentSha: "2", quality: { poorContactShare: 0, holds: { pinch_in: 13 }, shortHolds: 0 } };
  const alone: DatasetSummary = { ...dataset, id: "c", sequence: 3, name: "Alone", contentSha: "3" };

  it("lists overlapping windows, like misses saved seconds apart, without offering to delete them", async () => {
    invokeMock.mockResolvedValueOnce({ copies: [], overlaps: [["a", "b"]] });
    setup({ datasets: [original, relabelled, alone] });
    fireEvent.click(screen.getByRole("button", { name: "Find duplicates" }));
    const note = await screen.findByRole("note");
    expect(note).toHaveTextContent(/Overlapping, not copies/);
    expect(note).toHaveTextContent(/#1 Original, #2 Relabelled/);
    expect(screen.queryByRole("group", { name: "Session 1" })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("No duplicates");
  });

  it("says when there are none", async () => {
    invokeMock.mockResolvedValueOnce({ copies: [], overlaps: [] });
    setup({ datasets: [original, alone] });
    fireEvent.click(screen.getByRole("button", { name: "Find duplicates" }));
    expect(await screen.findByRole("status")).toHaveTextContent("No duplicates");
    expect(invokeMock).toHaveBeenCalledWith("find_same_session_recordings");
  });

  it("makes you choose between copies labelled differently, then deletes the rest after the undo window", async () => {
    invokeMock.mockResolvedValueOnce({ copies: [["a", "b"]], overlaps: [] });
    const onDelete = vi.fn().mockResolvedValue(undefined);
    setup({ datasets: [original, relabelled, alone], onDelete });
    fireEvent.click(screen.getByRole("button", { name: "Find duplicates" }));
    const group = await screen.findByRole("group", { name: "Session 1" });
    expect(within(group).getByText(/different labels/)).toBeInTheDocument();
    expect(within(group).getByText(/20 pinch in/)).toBeInTheDocument();
    expect(within(group).getByText(/13 pinch in/)).toBeInTheDocument();
    expect(within(group).getByRole("button", { name: "Choose one to keep" })).toBeDisabled();
    fireEvent.click(within(group).getByRole("radio", { name: /Relabelled/ }));
    fireEvent.click(within(group).getByRole("button", { name: "Keep the selected one (delete 1)" }));
    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    letUndoPass();
    await act(async () => { await Promise.resolve(); });
    expect(onDelete).toHaveBeenCalledTimes(1);
    expect(onDelete).toHaveBeenCalledWith("a");
  });

  it("suggests the sealed copy and warns before a sealed one is deleted", async () => {
    invokeMock.mockResolvedValueOnce({ copies: [["a", "b"]], overlaps: [] });
    setup({ datasets: [original, { ...relabelled, sealed: true }] });
    fireEvent.click(screen.getByRole("button", { name: "Find duplicates" }));
    const group = await screen.findByRole("group", { name: "Session 1" });
    expect(within(group).getByRole("radio", { name: /Relabelled/ })).toBeChecked();
    expect(within(group).getByText(/Suggested: sealed for the final test/)).toBeInTheDocument();
    fireEvent.click(within(group).getByRole("radio", { name: /Original/ }));
    fireEvent.click(within(group).getByRole("button", { name: "Keep the selected one (delete 1)" }));
    expect(await screen.findByText(/is sealed for the final test/)).toBeInTheDocument();
  });

  it("tells you when looking failed", async () => {
    invokeMock.mockRejectedValueOnce("no recordings folder");
    setup({ datasets: [original, alone] });
    fireEvent.click(screen.getByRole("button", { name: "Find duplicates" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("no recordings folder");
  });
});

describe("DatasetManager", () => {
  it("renames a recording, shows the name with when and what beside it, and takes the name away when cleared", async () => {
    const onRename = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(<DatasetManager desktopAvailable datasets={[{ ...dataset, sequence: 7 }]} loading={false} importing={false} error={null} pendingDeleteIds={new Set()} onImport={vi.fn()} onDelete={vi.fn()} onRename={onRename} />);
    fireEvent.click(screen.getByRole("button", { name: /^Rename #7 / }));
    fireEvent.change(screen.getByRole("textbox", { name: /^Name of / }), { target: { value: "  Monday pinches " } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("d1", "Monday pinches"));
    rerender(<DatasetManager desktopAvailable datasets={[{ ...dataset, sequence: 7, name: "Monday pinches" }]} loading={false} importing={false} error={null} pendingDeleteIds={new Set()} onImport={vi.fn()} onDelete={vi.fn()} onRename={onRename} />);
    expect(screen.getByText("Monday pinches")).toBeInTheDocument();
    expect(screen.getByText(/session-1\.csv/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Rename #7 Monday pinches" }));
    fireEvent.change(screen.getByRole("textbox", { name: /^Name of / }), { target: { value: "" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenLastCalledWith("d1", null));
  });

  it("lists recordings plainly, with no training-role or selection leftovers", () => {
    setup();
    expect(screen.getByText("session-1.csv")).toBeInTheDocument();
    expect(screen.getByText(/pinch start · 42 rows/)).toBeInTheDocument();
    expect(screen.queryByText(/training role/i)).not.toBeInTheDocument();
  });

  it("numbers each recording by when it was imported", () => {
    setup({ datasets: [{ ...dataset, id: "d1", originalFilename: "first.csv", sequence: 1, importedAt: "2026-10-01T09:30:00Z" }, { ...dataset, id: "d4", originalFilename: "fourth.csv", sequence: 4 }] });
    expect(screen.getByLabelText("Recording 1")).toHaveTextContent("#1");
    expect(screen.getByLabelText("Recording 4")).toHaveTextContent("#4");
    expect(screen.getByText(new RegExp(`imported ${formatTime("2026-10-01T09:30:00Z")}`))).toBeInTheDocument();
  });

  it("names a recording by when it was recorded and what it holds, with whether the camera is there", () => {
    setup({
      datasets: [
        { ...dataset, id: "a", sequence: 30, originalFilename: "recorder-94faf83c-60-intervals.csv", recordedAt: "2026-11-03T01:05:59Z", camera: true, labelsFrom: "camera", quality: { poorContactShare: 0, holds: { pinch_in: 17, pinch_hold: 20, pinch_out: 20 }, shortHolds: 0 } },
        { ...dataset, id: "b", sequence: 27, originalFilename: "gesture-dataset-pinch-2026-10-11T12-08-32.241Z.csv", labelsFrom: "motion" },
      ],
    });
    const [motion, camera] = within(screen.getByRole("list", { name: "Imported recordings" })).getAllByRole("listitem"); // by number
    expect(camera).toHaveTextContent(`${formatTime("2026-11-03T01:05:59Z")} · 20 pinches`);
    expect(within(camera).getByText("Camera")).toBeInTheDocument();
    expect(camera).toHaveTextContent("recorder-94faf83c-60-intervals.csv");
    expect(camera).toHaveTextContent("Labels marked by the camera");
    expect(motion).toHaveTextContent(formatTime("2026-10-11T12:08:32.241Z"));
    expect(within(motion).getByText("No camera")).toBeInTheDocument();
    expect(motion).toHaveTextContent("estimated from the watch's motion");
  });

  it("imports a chosen CSV", async () => {
    const props = setup({ datasets: [] });
    expect(screen.getByText("No recordings imported yet.")).toBeInTheDocument();
    const input = document.querySelector('input[type="file"]') as HTMLInputElement;
    const file = new File(["a,b\n1,2"], "new.csv", { type: "text/csv" });
    fireEvent.change(input, { target: { files: [file] } });
    await vi.waitFor(() => expect(props.onImport).toHaveBeenCalledWith({ filename: "new.csv", csvContent: "a,b\n1,2" }));
  });

  it("asks before deleting, and shows an import failure with its cause", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const props = setup({ error: "unknown label 'x'" });
    expect(screen.getByRole("alert")).toHaveTextContent("unknown label 'x' Nothing was imported");
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(props.onDelete).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Keep it" }));
    expect(props.onDelete).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    const buttons = await screen.findAllByRole("button", { name: "Delete" });
    fireEvent.click(buttons[buttons.length - 1]);
    // It waits, with Undo, before deleting; the recording is hidden meanwhile.
    expect(props.onDelete).not.toHaveBeenCalled();
    expect(screen.queryByText("session-1.csv")).toBeNull();
    letUndoPass();
    expect(props.onDelete).toHaveBeenCalledWith("d1");
  });

  const gaps = (share: number, count: number) => ({ samples: 500, durationS: 30, rateHz: 25, gaps: count, longestGapS: 4.6, shareInGaps: share });

  it("imports a recording folder as the main way, keeps the single CSV as an older-format choice, and shows how dense each stream is", () => {
    const onImportFolder = vi.fn().mockResolvedValue(undefined);
    setup({
      onImportFolder,
      datasets: [
        { ...dataset, id: "a", originalFilename: "steady", twoFiles: true, gaps: { ppg: gaps(0, 0), imu: gaps(0, 0) } },
        { ...dataset, id: "b", originalFilename: "stalled", twoFiles: true, gaps: { ppg: gaps(0.4, 15), imu: gaps(0.4, 15) } },
      ],
    });
    fireEvent.click(screen.getByRole("button", { name: "Import a recording folder" }));
    expect(onImportFolder).toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Import a single CSV (older format)" })).toBeInTheDocument();
    expect(screen.getByText(/pulse steady at 25 Hz · motion steady at 25 Hz/)).toBeInTheDocument();
    expect(screen.getByText(/Watch stream stalled: pulse: 15 stalls, longest 4.6 s, 40% of the time/)).toBeInTheDocument();
    expect(screen.getAllByText(/two files/)).toHaveLength(2);
  });

  it("offers to convert recordings in the older format, says what happened to each, and reloads", async () => {
    const onConverted = vi.fn();
    invokeMock.mockResolvedValue([
      { id: "old", originalFilename: "old.csv", outcome: "converted", message: "now two dense files" },
      { id: "bad", originalFilename: "bad.csv", outcome: "failed", message: "the split did not keep every row" },
    ]);
    setup({ onConverted, datasets: [{ ...dataset, id: "old", originalFilename: "old.csv" }, { ...dataset, id: "new", originalFilename: "new", twoFiles: true }] });
    const group = screen.getByRole("group", { name: "Older recordings" });
    expect(group).toHaveTextContent("1 recording is in the older single-file format");
    fireEvent.click(within(group).getByRole("button", { name: "Convert to two files" }));
    const results = await screen.findByRole("list", { name: "Conversion results" });
    expect(results).toHaveTextContent("old.csv: converted");
    expect(results).toHaveTextContent("bad.csv: left as it was. the split did not keep every row");
    await waitFor(() => expect(onConverted).toHaveBeenCalled());
    expect(invokeMock).toHaveBeenCalledWith("convert_datasets_to_folders");
  });

  it("says nothing about converting when every recording is already two files", () => {
    setup({ datasets: [{ ...dataset, twoFiles: true }] });
    expect(screen.queryByRole("group", { name: "Older recordings" })).toBeNull();
  });

  const quality = (poor: number) => ({ poorContactShare: poor, holds: { pinch: 5 }, shortHolds: 0 });

  it("finds recordings by words and what is wrong, and acts on the chosen ones together", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const onSeal = vi.fn().mockResolvedValue(undefined);
    const props = setup({
      onSeal,
      datasets: [
        { ...dataset, id: "a", sequence: 1, originalFilename: "monday", contentSha: "1", quality: quality(0) },
        { ...dataset, id: "b", sequence: 2, originalFilename: "tuesday", contentSha: "2", quality: quality(0.4) },
        { ...dataset, id: "c", sequence: 3, originalFilename: "wednesday", contentSha: "3", quality: quality(0) },
      ],
    });
    const list = screen.getByRole("list", { name: "Imported recordings" });
    fireEvent.change(screen.getByLabelText("Show"), { target: { value: "problems" } });
    expect(within(list).getAllByRole("listitem")).toHaveLength(1);
    expect(within(list).getByText("tuesday")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Show"), { target: { value: "all" } });
    fireEvent.change(screen.getByLabelText("Search recordings"), { target: { value: "day" } });
    expect(screen.getByText("3 of 3")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Search recordings"), { target: { value: "wed" } });
    expect(screen.getByText("1 of 3")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Search recordings"), { target: { value: "" } });

    fireEvent.click(screen.getByRole("checkbox", { name: /^Choose #1 / }));
    fireEvent.click(screen.getByRole("checkbox", { name: /^Choose #3 / }));
    const bulk = screen.getByRole("group", { name: "With the chosen recordings" });
    expect(bulk).toHaveTextContent("2 chosen");
    fireEvent.click(within(bulk).getByRole("button", { name: "Seal" }));
    expect(onSeal).toHaveBeenCalledWith(["a", "c"], true);
    fireEvent.click(within(bulk).getByRole("button", { name: "Delete" }));
    await screen.findByRole("alertdialog");
    // The dialog's Delete comes last.
    fireEvent.click(screen.getAllByRole("button", { name: "Delete" }).at(-1)!);
    letUndoPass();
    await waitFor(() => expect(props.onDelete).toHaveBeenCalledTimes(2));
    expect(props.onDelete).toHaveBeenNthCalledWith(1, "a");
    expect(props.onDelete).toHaveBeenNthCalledWith(2, "c");
  });

  it("folds a group away, remembers it open, and moves, renames and ungroups recordings", async () => {
    window.localStorage.removeItem("recordingGroup.old");
    const onGroup = vi.fn().mockResolvedValue(undefined);
    setup({
      onGroup,
      datasets: [
        { ...dataset, id: "a", sequence: 1, originalFilename: "monday", group: "old" },
        { ...dataset, id: "b", sequence: 2, originalFilename: "tuesday", group: "old" },
        { ...dataset, id: "c", sequence: 3, originalFilename: "wednesday" },
      ],
    });
    expect(within(screen.getByRole("list", { name: "Recordings in no group" })).getByText("wednesday")).toBeInTheDocument();
    expect(screen.queryByText("monday")).toBeNull(); // closed until opened
    const group = screen.getByRole("group", { name: "Group old" });
    expect(group).toHaveTextContent("2 recordings");
    fireEvent.click(within(group).getByText("old"));
    await screen.findByText("monday");
    expect(window.localStorage.getItem("recordingGroup.old")).toBe("open");

    fireEvent.click(screen.getByRole("checkbox", { name: /^Choose #3 / }));
    fireEvent.change(screen.getByLabelText("Group name"), { target: { value: " old " } });
    fireEvent.click(screen.getByRole("button", { name: "Move to group" }));
    await waitFor(() => expect(onGroup).toHaveBeenCalledWith(["c"], "old"));

    fireEvent.click(screen.getByRole("button", { name: "Rename group" }));
    fireEvent.change(screen.getByLabelText("New name for old"), { target: { value: "October" } });
    fireEvent.click(screen.getByRole("button", { name: "Save name" }));
    await waitFor(() => expect(onGroup).toHaveBeenCalledWith(["a", "b"], "October"));
    fireEvent.click(screen.getByRole("button", { name: "Ungroup" }));
    await waitFor(() => expect(onGroup).toHaveBeenCalledWith(["a", "b"], null));
  });

  it("offers to keep one of each set of copies", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const props = setup({
      datasets: [
        { ...dataset, id: "a", sequence: 1, originalFilename: "first", contentSha: "same" },
        { ...dataset, id: "b", sequence: 2, originalFilename: "copy", contentSha: "same" },
      ],
    });
    const group = screen.getByRole("group", { name: "Copies" });
    expect(group).toHaveTextContent("1 copy of other recordings");
    fireEvent.click(within(group).getByRole("button", { name: "Keep one of each (delete 1)" }));
    const confirm = await screen.findAllByRole("button", { name: "Delete" });
    fireEvent.click(confirm.at(-1)!);
    letUndoPass();
    await waitFor(() => expect(props.onDelete).toHaveBeenCalledWith("b"));
    expect(props.onDelete).toHaveBeenCalledTimes(1);
  });

  it("takes a delete back with Undo before it happens", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const props = setup();
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    const buttons = await screen.findAllByRole("button", { name: "Delete" });
    fireEvent.click(buttons.at(-1)!);
    expect(screen.queryByText("session-1.csv")).toBeNull();
    act(() => undo.last?.());
    expect(screen.getByText("session-1.csv")).toBeInTheDocument();
    letUndoPass();
    expect(props.onDelete).not.toHaveBeenCalled();
  });
});

describe("DatasetManager label columns per group", () => {
  const settings = { groups: { "Manual Verified": { labelColumns: ["manual_label", "label"] } } };
  const checked: DatasetSummary = { ...dataset, id: "m", group: "Manual Verified" };
  const theirs: DatasetSummary = { ...dataset, id: "o", group: "openwatch" };

  it("says what each group trains from, recorded labels by default", () => {
    setup({ datasets: [checked, theirs, { ...dataset, id: "n" }], groupSettings: settings, onGroupColumns: vi.fn() });
    expect(screen.getByText(/trains from hand labels, then recorded/)).toBeInTheDocument();
    expect(screen.getAllByText(/trains from recorded labels/)).toHaveLength(2);
  });

  it("moves a group's setting with it when the group is renamed", async () => {
    window.localStorage.setItem("recordingGroup.Manual Verified", "open");
    const onGroup = vi.fn().mockResolvedValue(undefined);
    const onGroupColumns = vi.fn().mockResolvedValue(undefined);
    setup({ datasets: [checked], groupSettings: settings, onGroup, onGroupColumns });
    expect(screen.getByRole("combobox", { name: "What Manual Verified trains from" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Rename group" }));
    fireEvent.change(screen.getByRole("textbox", { name: "New name for Manual Verified" }), { target: { value: "Checked" } });
    fireEvent.click(screen.getByRole("button", { name: "Save name" }));
    await waitFor(() => expect(onGroupColumns).toHaveBeenCalledTimes(2));
    expect(onGroup).toHaveBeenCalledWith(["m"], "Checked");
    expect(onGroupColumns).toHaveBeenNthCalledWith(1, "Checked", ["manual_label", "label"], true);
    expect(onGroupColumns).toHaveBeenNthCalledWith(2, "Manual Verified", null, true);
    window.localStorage.removeItem("recordingGroup.Manual Verified");
  });
});

describe("DatasetManager with many recordings", () => {
  it("redraws only the row that changed when one is chosen", () => {
    const many: DatasetSummary[] = Array.from({ length: 40 }, (_, i) => ({ ...dataset, id: `d${i}`, sequence: i + 1, originalFilename: `s${i}.csv` }));
    setup({ datasets: many });
    const boxes = screen.getAllByRole("checkbox", { name: /^Choose (?!every)/ });
    const title = vi.spyOn(recordingNames, "recordingTitle");
    fireEvent.click(boxes[3]);
    expect(boxes[3]).toBeChecked();
    // The row ticked redraws, not all forty.
    expect(title.mock.calls.length).toBeLessThan(10);
    title.mockRestore();
  });
});
