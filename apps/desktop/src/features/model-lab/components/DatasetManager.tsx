import { AnimatedNumber } from "../../../components/app/AnimatedNumber";
import { describeContext } from "../../telemetry/sessionContext";
import { invoke } from "@tauri-apps/api/core";
import { ChevronRightIcon } from "lucide-react";
import { memo, useMemo, useRef, useState, type ChangeEvent, type ReactNode } from "react";
import { SectionHeader } from "../../../components/app/SectionHeader";
import { SuggestInput } from "../../../components/app/SuggestInput";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "../../../components/ui/alert-dialog";
import { Alert, AlertDescription } from "../../../components/ui/alert";
import { Button } from "../../../components/ui/button";
import { Card, CardContent, CardHeader } from "../../../components/ui/card";
import { Input } from "../../../components/ui/input";
import { Badge } from "../../../components/ui/badge";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../../../components/ui/select";
import { Checkbox } from "../../../components/ui/checkbox";
import { afterUndoWindow } from "../../../components/app/OperationFeedback";
import { appNavigation } from "../../../shared/navigation/appNavigation";
import { extraCopies, filterRecordings, groupNames, groupRecordings, MAX_GROUP_NAME, NO_FILTER, sessionCopies, type RecordingFilter, type SessionCopies } from "../recordingFilters";
import { LabelSwatch } from "../../labels/labelColor";
import { choiceFor, DEFAULT_CHOICE, LABEL_COLUMN_CHOICES, type GroupSettings, type LabelColumnsChoice } from "../labelColumns";
import { formatTime } from "../labelModels";
import { defaultTitle, labelsFromText, recordingName, recordingTitle } from "../recordingNames";
import { datasetLabels, describeGaps, describeQuality, recordingDay, recordingNumber, type DatasetLabel, type DatasetSummary } from "../types";

function readFileAsText(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error("failed to read dataset CSV"));
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.readAsText(file);
  });
}

type DatasetManagerProps = {
  desktopAvailable: boolean;
  datasets: DatasetSummary[];
  loading: boolean;
  importing: boolean;
  error: string | null;
  pendingDeleteIds: Set<string>;
  onImport: (args: { filename: string; csvContent: string }) => Promise<void>;
  /** Chooses and imports a recording folder (`ppg.csv` and `imu.csv`). */
  onImportFolder?: () => Promise<void>;
  /** Called after recordings were converted, so the list reloads. */
  onConverted?: () => void;
  onDelete: (id: string) => Promise<void>;
  /** Seals (or unseals) recordings for the final test. */
  onSeal?: (ids: string[], sealed: boolean) => Promise<void>;
  /** Puts recordings in a group, or takes them out of theirs (`group` null). */
  onGroup?: (ids: string[], group: string | null) => Promise<void>;
  /** What each group trains from (`get_group_settings`); null while unknown. */
  groupSettings?: GroupSettings | null;
  /** Sets the label columns a group trains from (null: back to recorded labels). */
  onGroupColumns?: (group: string, columns: string[] | null, quiet?: boolean) => Promise<void>;
  /** Names a recording, or takes its name away (`name` null). */
  onRename?: (id: string, name: string | null) => Promise<void>;
  /** The Labels list, for each label's colour. */
  labels?: DatasetLabel[];
};

/** One session's recordings: choose the one to keep, and delete the rest. */
function SessionCopiesCard({ copies, number, disabled, onDelete }: { copies: SessionCopies; number: number; disabled: boolean; onDelete: (ids: string[]) => void }) {
  const { recordings, keep: suggested, why, sameLabels } = copies;
  const [chosen, setChosen] = useState<string | null>(null);
  const keep = chosen ?? suggested;
  const others = recordings.filter((dataset) => dataset.id !== keep);
  const sealedOthers = others.filter((dataset) => dataset.sealed);
  return (
    <fieldset className="flex flex-col gap-2 rounded-md border p-3 text-sm">
      <legend className="px-1 font-medium">Session {<AnimatedNumber value={number} />}</legend>
      <p className="m-0">
        {sameLabels ? "The same data and labels, more than once." : "The same watch data with different labels: check which labels you want, as the others are lost."}
      </p>
      {recordings.map((dataset) => {
        const facts = [describeQuality(dataset.quality)?.text, labelsFromText(dataset), dataset.derivedFrom ? "Saved from the Labelling page" : null].filter(Boolean);
        return (
          <label key={dataset.id} className="flex items-start gap-2">
            <input type="radio" name={`keep-session-${number}`} className="mt-1" checked={keep === dataset.id} disabled={disabled} onChange={() => setChosen(dataset.id)} />
            <span className="flex min-w-0 flex-col gap-1">
              <span className="flex flex-wrap items-center gap-2">
                <strong>{recordingName(dataset)}</strong>
                {dataset.sealed && <Badge variant="secondary">Sealed</Badge>}
                {dataset.review?.status === "reviewed" && <Badge variant="secondary">Labels reviewed</Badge>}
                {dataset.camera && <Badge variant="secondary">Camera</Badge>}
                {suggested === dataset.id && <Badge variant="outline">Suggested: {why}</Badge>}
              </span>
              {facts.length > 0 && <span className="text-muted-foreground">{facts.join(" · ")}</span>}
            </span>
          </label>
        );
      })}
      <div className="flex flex-wrap items-center gap-2">
        <ConfirmButton
          label={keep ? `Keep the selected one (delete ${others.length})` : "Choose one to keep"}
          title="Delete the other copies?"
          description={`This permanently deletes ${others.map(recordingName).join(", ")}.${sealedOthers.length > 0 ? ` ${sealedOthers.map(recordingName).join(", ")} ${sealedOthers.length === 1 ? "is" : "are"} sealed for the final test.` : ""} This cannot be undone.`}
          disabled={disabled || !keep}
          onConfirm={() => onDelete(others.map((dataset) => dataset.id))}
        />
      </div>
    </fieldset>
  );
}

/**
 * Finds recordings that hold one session. Copies of a recording (labelled alike or not) can be cut down to one; windows
 * that only overlap, like misses saved seconds apart, each hold moments of their own and train together, so they are only
 * listed. Asked for, not automatic: it reads every recording's motion rows.
 */
function SessionCopiesFinder({ datasets, disabled, onDelete }: { datasets: DatasetSummary[]; disabled: boolean; onDelete: (ids: string[]) => void }) {
  const [sets, setSets] = useState<{ copies: string[][]; overlaps: string[][] } | null>(null);
  const [looking, setLooking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const find = async () => {
    setLooking(true);
    setProblem(null);
    try {
      setSets(await invoke<{ copies: string[][]; overlaps: string[][] }>("find_same_session_recordings"));
    } catch (err) {
      setProblem(String(err));
    } finally {
      setLooking(false);
    }
  };
  const found = sets ? sessionCopies(sets.copies, datasets) : [];
  const overlapping = sets ? sessionCopies(sets.overlaps, datasets) : [];
  return (
    <div className="flex flex-col gap-2" role="group" aria-label="Duplicate sessions">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <Button type="button" variant="outline" onClick={() => void find()} disabled={looking} aria-busy={looking}>
          {looking ? "Looking for duplicates…" : "Find duplicates"}
        </Button>
        {sets && !looking && (
          <span role="status">
            {found.length === 0
              ? "No duplicates: no recording is a copy of another."
              : <><AnimatedNumber value={found.length} />{" recording"}{found.length === 1 ? " is" : "s are"}{" held more than once. Copies chosen together train as one session, so nothing is tested on what it trained on, but they take room and time: keep one."}</>}
          </span>
        )}
      </div>
      {problem && <p role="alert" className="text-sm text-destructive">Could not look for duplicates: {problem}</p>}
      {overlapping.length > 0 && (
        <div className="flex flex-col gap-1 text-sm" role="note">
          <p className="m-0">
            {"Overlapping, not copies: "}<AnimatedNumber value={overlapping.length} />{overlapping.length === 1 ? " set" : " sets"}
            {" of recordings saved seconds apart share samples (each miss keeps the 45 seconds before it). Each holds moments of its own, so keep them: they train together and each moment counts once."}
          </p>
          <ul className="m-0 list-disc pl-5 text-muted-foreground">
            {overlapping.map((set) => <li key={set.recordings.map((dataset) => dataset.id).join()}>{set.recordings.map(recordingName).join(", ")}</li>)}
          </ul>
        </div>
      )}
      {found.map((copies, index) => (
        <SessionCopiesCard key={copies.recordings.map((dataset) => dataset.id).join()} copies={copies} number={index + 1} disabled={disabled} onDelete={onDelete} />
      ))}
    </div>
  );
}

/** Imports and manages recorded session CSVs. */
export function DatasetManager({ desktopAvailable, datasets, loading, importing, error, pendingDeleteIds, onImport, onImportFolder, onConverted, onDelete, onSeal, onGroup, onRename, groupSettings = null, onGroupColumns, labels = NO_LABELS }: DatasetManagerProps) {
  const days = useMemo(() => [...new Set(datasets.map(recordingDay))].sort(), [datasets]);
  const allLabels = useMemo(() => [...new Set(datasets.flatMap(datasetLabels))].filter(Boolean).sort(), [datasets]);
  const sealedCount = useMemo(() => datasets.filter((dataset) => dataset.sealed).length, [datasets]);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [filter, setFilter] = useState<RecordingFilter>(NO_FILTER);
  const [leaving, setLeaving] = useState<Set<string>>(new Set());
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [working, setWorking] = useState(false);
  const [groupName, setGroupName] = useState("");
  // The recording being renamed, and the name typed so far.
  const [renaming, setRenaming] = useState<{ id: string; text: string } | null>(null);
  const saveName = async () => {
    if (!renaming || !onRename) return;
    await onRename(renaming.id, renaming.text.trim() || null);
    setRenaming(null);
  };
  const groups = useMemo(() => groupNames(datasets), [datasets]);
  // Worked out again only when the recordings, the search or what is leaving change, not on every tick.
  const shown = useMemo(() => filterRecordings(datasets, filter).filter((dataset) => !leaving.has(dataset.id)), [datasets, filter, leaving]);
  // Only what is still listed counts as picked.
  const chosen = datasets.filter((dataset) => picked.has(dataset.id));
  const shownGroups = useMemo(() => groupRecordings(shown), [shown]);
  const copies = useMemo(() => extraCopies(datasets.filter((dataset) => !leaving.has(dataset.id))), [datasets, leaving]);
  const setPick = (id: string, on: boolean) =>
    setPicked((previous) => {
      const next = new Set(previous);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });
  const allShownPicked = shown.length > 0 && shown.every((dataset) => picked.has(dataset.id));
  // Deleting waits a few seconds, with Undo on its message; until then the recordings are only hidden.
  const deleteAll = (ids: string[]) => {
    setLeaving((current) => new Set([...current, ...ids]));
    setPicked(new Set());
    const names = datasets.filter((dataset) => ids.includes(dataset.id)).map(recordingName);
    afterUndoWindow(
      ids.length === 1 ? "Deleting a recording" : `Deleting ${ids.length} recordings`,
      names.join(", "),
      () => {
        setWorking(true);
        void (async () => {
          try {
            for (const id of ids) await onDelete(id);
          } finally {
            setWorking(false);
            setLeaving((current) => new Set([...current].filter((id) => !ids.includes(id))));
          }
        })();
      },
      () => setLeaving((current) => new Set([...current].filter((id) => !ids.includes(id)))),
    );
  };

  const handleFileChange = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;
    await onImport({ filename: file.name, csvContent: await readFileAsText(file) });
  };

  // The handlers rows call, kept in one stable place so a row redraws only when its own props change.
  const actions = useRef<RowActions>(null as unknown as RowActions);
  actions.current = {
    setPick,
    rename: (id, text = "") => setRenaming(id === null ? null : { id, text }),
    saveName: () => void saveName(),
    seal: (ids, sealed) => void onSeal?.(ids, sealed),
    deleteAll,
  };
  // Recordings holding the same data, found once for the whole list.
  const twinsOf = useMemo(() => {
    const bySha = new Map<string, DatasetSummary[]>();
    for (const dataset of datasets) if (dataset.contentSha) bySha.set(dataset.contentSha, [...(bySha.get(dataset.contentSha) ?? []), dataset]);
    return (dataset: DatasetSummary) => (dataset.contentSha ? (bySha.get(dataset.contentSha) ?? []).filter((other) => other.id !== dataset.id) : NO_TWINS);
  }, [datasets]);
  const nameOf = useMemo(() => new Map(datasets.map((dataset) => [dataset.id, recordingName(dataset)])), [datasets]);
  const recordingItem = (dataset: DatasetSummary) => (
    <RecordingRow key={dataset.id} dataset={dataset} picked={picked.has(dataset.id)} renaming={renaming?.id === dataset.id ? renaming.text : null}
      twins={twinsOf(dataset)} sourceName={dataset.derivedFrom ? nameOf.get(dataset.derivedFrom) ?? null : null} labels={labels}
      pendingDelete={pendingDeleteIds.has(dataset.id)} canRename={Boolean(onRename)} canSeal={Boolean(onSeal)} actions={actions} />
  );

  return (
    <Card id="lab-dataset" role="region" aria-label="Recordings" className="min-w-0">
      <CardHeader>
        <SectionHeader
          title="All recordings"
          description="Every recording to label, train and test on. Recorder sessions join by themselves."
          help={{
            label: "About importing recordings",
            content: "Recorder sessions join by themselves, with the camera's hand landmarks; import is for recordings made elsewhere. Rename one to give it your own name everywhere. A recording folder exported by the Recorder keeps its camera files (hand_landmarks.csv and clock_sync.csv) when imported; a single CSV has no camera data. Only files exported from the Recorder are supported. A Quick Capture session has one label; a Timeline Capture session keeps the label of each interval and drops rows outside any interval. An import either fully succeeds or writes nothing, and a failure says exactly why so you can fix it and retry.",
          }}
        />
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <Input ref={fileInputRef} type="file" accept=".csv" hidden onChange={(event) => void handleFileChange(event)} />
        <div className="flex flex-wrap items-center gap-2">
          {onImportFolder && (
            <Button type="button" onClick={() => void onImportFolder()} disabled={!desktopAvailable || importing} aria-busy={importing}>
              {importing ? "Importing…" : "Import a recording folder"}
            </Button>
          )}
          <Button type="button" variant={onImportFolder ? "outline" : "default"} onClick={() => fileInputRef.current?.click()} disabled={!desktopAvailable || importing} aria-busy={importing}>
            {onImportFolder ? "Import a single CSV (older format)" : "Import a recording (CSV)"}
          </Button>
        </div>
        <ConvertOlderRecordings datasets={datasets} onConverted={onConverted} />
        {onSeal && datasets.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 text-sm" role="group" aria-label="Seal for the final test">
            <span>
              <strong>Final test:</strong> {<AnimatedNumber value={sealedCount} />} sealed. Seal a whole day you have not trained on; it is then never trained on, and Final test below runs a model over it.
            </span>
            <Select value="" onValueChange={(day) => void onSeal(datasets.filter((dataset) => recordingDay(dataset) === day).map((dataset) => dataset.id), true)}>
              <SelectTrigger aria-label="Seal a day" className="min-w-44">
                <SelectValue placeholder="Seal a day…" />
              </SelectTrigger>
              <SelectContent>
                {days.map((day) => (
                  <SelectItem key={day} value={day}>
                    {day} ({datasets.filter((dataset) => recordingDay(dataset) === day).length})
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
        {error && (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error} Nothing was imported or changed on disk. Fix the issue and try again.</AlertDescription>
          </Alert>
        )}
        {copies.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 text-sm" role="group" aria-label="Copies">
            <span className="text-destructive">
              <strong>{<AnimatedNumber value={copies.length} />} cop{copies.length === 1 ? "y" : "ies"}</strong> of other recordings: they count twice in training and in every test.
            </span>
            <ConfirmButton
              label={`Keep one of each (delete ${copies.length})`}
              title="Delete the copies?"
              description={`This permanently deletes ${copies.map(recordingName).join(", ")}, keeping one of each (the sealed one, else the oldest). This cannot be undone.`}
              disabled={working}
              onConfirm={() => deleteAll(copies.map((copy) => copy.id))}
            />
          </div>
        )}
        {desktopAvailable && datasets.length > 1 && (
          <SessionCopiesFinder datasets={datasets.filter((dataset) => !leaving.has(dataset.id))} disabled={working} onDelete={deleteAll} />
        )}
        {datasets.length > 0 && (
          <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label="Find recordings">
            <Input aria-label="Search recordings" placeholder="Search names, labels, session details" className="min-w-56 max-w-xl flex-1" value={filter.text} onChange={(event) => setFilter({ ...filter, text: event.target.value })} />
            <select aria-label="Day" className="recipe-select" value={filter.day} onChange={(event) => setFilter({ ...filter, day: event.target.value })}>
              <option value="">Every day</option>
              {days.map((day) => <option key={day} value={day}>{day}</option>)}
            </select>
            <select aria-label="Label" className="recipe-select" value={filter.label} onChange={(event) => setFilter({ ...filter, label: event.target.value })}>
              <option value="">Every label</option>
              {allLabels.map((label) => <option key={label} value={label}>{label.replaceAll("_", " ")}</option>)}
            </select>
            <select aria-label="Show" className="recipe-select" value={filter.show} onChange={(event) => setFilter({ ...filter, show: event.target.value as RecordingFilter["show"] })}>
              <option value="all">All</option>
              <option value="problems">With something to fix</option>
              <option value="duplicates">Copies</option>
              <option value="sealed">Sealed</option>
              <option value="unsealed">Not sealed</option>
              <option value="unreviewed">Labels not reviewed</option>
              <option value="needs_work">Labels need work</option>
            </select>
            <select aria-label="Sort" className="recipe-select" value={filter.sort} onChange={(event) => setFilter({ ...filter, sort: event.target.value as RecordingFilter["sort"] })}>
              <option value="number">By number</option>
              <option value="day">By day</option>
              <option value="name">By name</option>
              <option value="contact">Worst contact first</option>
              <option value="holds">Most holds first</option>
            </select>
            <span className="hint">{<AnimatedNumber value={shown.length} />} of {<AnimatedNumber value={datasets.length} />}</span>
          </div>
        )}
        {chosen.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 text-sm" role="group" aria-label="With the chosen recordings">
            <strong>{<AnimatedNumber value={chosen.length} />} chosen</strong>
            {onSeal && <Button type="button" size="sm" variant="outline" disabled={working} onClick={() => void onSeal(chosen.map((d) => d.id), true)}>Seal</Button>}
            {onSeal && <Button type="button" size="sm" variant="outline" disabled={working} onClick={() => void onSeal(chosen.map((d) => d.id), false)}>Unseal</Button>}
            {onGroup && (
              <form
                className="flex items-center gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (!groupName.trim()) return;
                  void onGroup(chosen.map((d) => d.id), groupName.trim()).then(() => {
                    setGroupName("");
                    setPicked(new Set());
                  });
                }}
              >
                <SuggestInput aria-label="Group name" placeholder="Group name" maxLength={MAX_GROUP_NAME} className="h-8 w-40" value={groupName} onValueChange={setGroupName} suggestions={groups} />
                <Button type="submit" size="sm" variant="outline" disabled={working || !groupName.trim()}>Move to group</Button>
              </form>
            )}
            {onGroup && chosen.some((d) => d.group) && (
              <Button type="button" size="sm" variant="outline" disabled={working} onClick={() => void onGroup(chosen.map((d) => d.id), null).then(() => setPicked(new Set()))}>Take out of group</Button>
            )}
            <ConfirmButton
              label="Delete"
              size="sm"
              title={`Delete ${chosen.length} recording${chosen.length === 1 ? "" : "s"}?`}
              description={`This permanently deletes ${chosen.map(recordingName).join(", ")} from the desktop app. This cannot be undone.`}
              disabled={working}
              onConfirm={() => deleteAll(chosen.map((d) => d.id))}
            />
            <Button type="button" size="sm" variant="ghost" onClick={() => setPicked(new Set())}>Clear</Button>
          </div>
        )}
        {loading ? (
          <p className="hint">Loading recordings&hellip;</p>
        ) : datasets.length === 0 ? (
          <p className="hint">No recordings imported yet.</p>
        ) : (
          <>
          <label className="flex items-center gap-2 text-sm">
            <Checkbox
              checked={allShownPicked}
              aria-label="Choose every recording listed"
              onCheckedChange={() => setPicked(allShownPicked ? new Set() : new Set(shown.map((dataset) => dataset.id)))}
            />
            Choose every recording listed
          </label>
          {groups.length === 0 ? (
            <ul className="flex flex-col gap-2" aria-label="Imported recordings">
              {shown.map(recordingItem)}
            </ul>
          ) : (
            shownGroups.map((group) => {
              const inGroup = group.recordings;
              const list = (
                <ul className="flex flex-col gap-2" aria-label={group.name === null ? "Recordings in no group" : `Recordings in ${group.name}`}>
                  {group.recordings.map(recordingItem)}
                </ul>
              );
              if (group.name === null) return (
                <section key="" className="flex flex-col gap-2" aria-label="In no group">
                  <h3 className="text-sm font-semibold">In no group <span className="font-normal text-muted-foreground">({<AnimatedNumber value={inGroup.length} />}) · trains from {DEFAULT_CHOICE.text.toLowerCase()}</span></h3>
                  {list}
                </section>
              );
              const groupName = group.name;
              return (
                <RecordingGroupSection
                  key={group.name}
                  name={group.name}
                  count={inGroup.length}
                  total={datasets.filter((dataset) => dataset.group === group.name).length}
                  allPicked={inGroup.every((dataset) => picked.has(dataset.id))}
                  onPickAll={(on) => setPicked((previous) => {
                    const next = new Set(previous);
                    for (const dataset of inGroup) {
                      if (on) next.add(dataset.id);
                      else next.delete(dataset.id);
                    }
                    return next;
                  })}
                  onRename={onGroup && (async (name) => {
                    await onGroup(datasets.filter((dataset) => dataset.group === groupName).map((dataset) => dataset.id), name);
                    // What the group trains from goes with its name; ungrouped recordings train from recorded labels.
                    const saved = groupSettings?.groups[groupName]?.labelColumns;
                    if (onGroupColumns && saved) {
                      if (name !== null) await onGroupColumns(name, saved, true);
                      await onGroupColumns(groupName, null, true);
                    }
                  })}
                  trainsFrom={choiceFor(groupSettings, groupName)}
                  onTrainsFrom={onGroupColumns && groupSettings ? (columns) => onGroupColumns(groupName, columns) : undefined}
                >
                  {list}
                </RecordingGroupSection>
              );
            })
          )}
          {shown.length === 0 && <p className="hint">No recording matches. <Button type="button" variant="link" className="h-auto p-0" onClick={() => setFilter(NO_FILTER)}>Show them all</Button></p>}
          </>
        )}
      </CardContent>
    </Card>
  );
}

/** What a recording row asks the list to do. */
interface RowActions {
  setPick: (id: string, on: boolean) => void;
  /** Starts or changes renaming `id` (null stops). */
  rename: (id: string | null, text?: string) => void;
  saveName: () => void;
  seal: (ids: string[], sealed: boolean) => void;
  deleteAll: (ids: string[]) => void;
}

const NO_TWINS: DatasetSummary[] = [];
const NO_LABELS: DatasetLabel[] = [];
/** At most this many of a recording's labels are named in its row; the rest are counted. */
const LABELS_SHOWN = 6;

/** One recording in the list. Memoized: with a hundred recordings, every row redrawing on each tick or keystroke made the
 * page lag, so a row redraws only when its own recording, choice or name changes. */
const RecordingRow = memo(function RecordingRow({ dataset, picked, renaming, twins, sourceName, labels, pendingDelete, canRename, canSeal, actions }: {
  dataset: DatasetSummary;
  picked: boolean;
  /** The name being typed, while this row is renamed. */
  renaming: string | null;
  /** Other recordings with the same data. */
  twins: DatasetSummary[];
  /** The name of the recording this one is a new version of, if it still exists. */
  sourceName: string | null;
  labels: DatasetLabel[];
  pendingDelete: boolean;
  canRename: boolean;
  canSeal: boolean;
  actions: { current: RowActions };
}) {
  const allLabels = datasetLabels(dataset);
  const shownLabels = allLabels.slice(0, LABELS_SHOWN);
  return (
    <li key={dataset.id} className="recipe-item">
      <Checkbox checked={picked} aria-label={`Choose ${recordingName(dataset)}`} onCheckedChange={(on) => actions.current.setPick(dataset.id, Boolean(on))} />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="text-sm">
          {dataset.sequence ? <strong className="mr-2 font-mono" aria-label={`Recording ${dataset.sequence}`}>{recordingNumber(dataset)}</strong> : null}
          {renaming !== null ? (
            <form className="inline-flex flex-wrap items-center gap-2" onSubmit={(event) => { event.preventDefault(); actions.current.saveName(); }}>
              <Input
                aria-label={`Name of ${defaultTitle(dataset)}`}
                className="h-8 w-64"
                autoFocus
                maxLength={80}
                placeholder={defaultTitle(dataset)}
                value={renaming}
                onChange={(event) => actions.current.rename(dataset.id, event.target.value)}
                onKeyDown={(event) => { if (event.key === "Escape") actions.current.rename(null); }}
              />
              <Button type="submit" size="sm">Save</Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => actions.current.rename(null)}>Cancel</Button>
            </form>
          ) : (
            <span className="font-medium">{recordingTitle(dataset)}</span>
          )}
          {dataset.camera ? <Badge variant="secondary" className="ml-2">Camera</Badge> : <Badge variant="outline" className="ml-2" title="No hand landmarks: the Labelling page cannot draw the hand">No camera</Badge>}
          {dataset.sealed && <Badge variant="outline" className="ml-2">Sealed for the final test</Badge>}
          {dataset.review?.status === "reviewed" && <Badge variant="secondary" className="ml-2">Labels reviewed</Badge>}
          {dataset.review?.status === "needs_work" && <Badge variant="destructive" className="ml-2">Labels need work</Badge>}
        </span>
        <span className="break-all text-xs text-muted-foreground">{dataset.name ? `${defaultTitle(dataset)} · ` : ""}{dataset.originalFilename}</span>
        {labelsFromText(dataset) && <small className={dataset.labelsFrom === "motion" ? "text-xs text-amber-600 dark:text-amber-400" : "text-xs text-muted-foreground"}>{labelsFromText(dataset)}</small>}
        <small className="text-xs text-muted-foreground" title={allLabels.length > shownLabels.length ? dataset.label : undefined}>{shownLabels.map((label) => <LabelSwatch key={label} label={label} catalogue={labels} />)}{allLabels.length > shownLabels.length ? `${shownLabels.join(", ").replaceAll("_", " ")} and ${allLabels.length - shownLabels.length} more` : dataset.label.replaceAll("_", " ")} · {dataset.rowCount.toLocaleString("en-US")} rows{dataset.twoFiles ? " · two files" : ""}{dataset.importedAt ? ` · imported ${formatTime(dataset.importedAt)}` : ""}</small>
        {(() => {
          const quality = describeQuality(dataset.quality);
          return quality && <small className={quality.warn ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>{quality.text}</small>;
        })()}
        {(() => {
          return twins.length > 0 && (
            <small className="text-xs text-destructive" role="note">
              Same data as {twins.map(recordingName).join(", ")}: delete one, or it counts twice in training and in every test.
            </small>
          );
        })()}
        {dataset.review?.status === "needs_work" && dataset.review.note && <small className="text-xs text-destructive">To do: {dataset.review.note}</small>}
        {dataset.context && Object.keys(dataset.context).length > 0 && (
          <small className="text-xs text-muted-foreground">Recorded: {describeContext(dataset.context)}</small>
        )}
        {dataset.derivedFrom && (
          <small className="text-xs text-muted-foreground">
            New version of {sourceName ?? "a recording since deleted"}, labelled by hand
          </small>
        )}
        {(() => {
          const gaps = describeGaps(dataset.gaps);
          return gaps && <small className={gaps.warn ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>{gaps.warn ? "Watch stream stalled: " : ""}{gaps.text}</small>;
        })()}
      </div>
      {canRename && renaming === null && (
        <Button type="button" variant="outline" aria-label={`Rename ${recordingName(dataset)}`} onClick={() => actions.current.rename(dataset.id, dataset.name ?? "")}>Rename</Button>
      )}
      <Button type="button" variant="outline" onClick={() => appNavigation.openInLabelling({ datasetId: dataset.id, atMs: 0 })}>Label</Button>
      {canSeal && (
        <Button type="button" variant="outline" onClick={() => actions.current.seal([dataset.id], !dataset.sealed)}>
          {dataset.sealed ? "Unseal" : "Seal"}
        </Button>
      )}
      <AlertDialog>
        <AlertDialogTrigger asChild><Button type="button" variant="outline" disabled={pendingDelete}>Delete</Button></AlertDialogTrigger>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete this recording?</AlertDialogTitle>
            <AlertDialogDescription>
              This permanently deletes {recordingName(dataset)} ({dataset.rowCount.toLocaleString("en-US")} rows) from the desktop app. This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep it</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={() => actions.current.deleteAll([dataset.id])}>Delete</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </li>);
});

/** Whether a group of recordings was left open, remembered per group name; a browser that will not say means closed. */
function readGroupOpen(name: string): boolean {
  try {
    return window.localStorage.getItem(`recordingGroup.${name}`) === "open";
  } catch {
    return false;
  }
}

/** One named group of recordings, folded away until opened; whether it was left open is remembered. */
function RecordingGroupSection({ name, count, total, allPicked, onPickAll, onRename, trainsFrom = DEFAULT_CHOICE, onTrainsFrom, children }: {
  name: string;
  /** How many of its recordings are listed under the current search. */
  count: number;
  total: number;
  allPicked: boolean;
  onPickAll: (on: boolean) => void;
  /** Renames the group (null takes its recordings out of it). */
  onRename?: (name: string | null) => Promise<void>;
  /** The label columns its recordings train from. */
  trainsFrom?: LabelColumnsChoice;
  /** Changes them (null: back to recorded labels). */
  onTrainsFrom?: (columns: string[] | null) => Promise<void>;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(() => readGroupOpen(name));
  const [renaming, setRenaming] = useState<string | null>(null);
  return (
    <details
      className="recording-group"
      open={open}
      aria-label={`Group ${name}`}
      onToggle={(event) => {
        const now = (event.currentTarget as HTMLDetailsElement).open;
        setOpen(now);
        try {
          window.localStorage.setItem(`recordingGroup.${name}`, now ? "open" : "closed");
        } catch {
          // Remembering is a convenience.
        }
      }}
    >
      <summary>
        <ChevronRightIcon className="advanced-chevron size-4" aria-hidden="true" />
        <span className="advanced-title">{name}</span>
        <span className="advanced-summary">{count === total ? <><AnimatedNumber value={total} />{" recording"}{total === 1 ? "" : "s"}</> : <><AnimatedNumber value={count} />{" of "}<AnimatedNumber value={total} />{" match"}</>}{` · trains from ${trainsFrom.text.toLowerCase()}`}</span>
      </summary>
      {open && (
        <div className="flex flex-col gap-2 pt-2">
          <div className="flex flex-wrap items-center gap-2 text-sm" role="group" aria-label={`With group ${name}`}>
            <label className="flex items-center gap-2">
              <Checkbox checked={allPicked} aria-label={`Choose every recording listed in ${name}`} onCheckedChange={(on) => onPickAll(Boolean(on))} />
              Choose every one listed
            </label>
            {onTrainsFrom && (
              <label className="flex items-center gap-2">
                Trains from
                <Select
                  value={trainsFrom.id}
                  onValueChange={(id) => {
                    const choice = LABEL_COLUMN_CHOICES.find((c) => c.id === id);
                    if (choice) void onTrainsFrom(choice.id === DEFAULT_CHOICE.id ? null : choice.columns);
                  }}
                >
                  <SelectTrigger aria-label={`What ${name} trains from`} className="h-8 min-w-52">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {[...LABEL_COLUMN_CHOICES, ...(LABEL_COLUMN_CHOICES.some((c) => c.id === trainsFrom.id) ? [] : [trainsFrom])].map((choice) => (
                      <SelectItem key={choice.id} value={choice.id}>{choice.text}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </label>
            )}
            {onRename && renaming === null && (
              <>
                <Button type="button" size="sm" variant="ghost" onClick={() => setRenaming(name)}>Rename group</Button>
                <Button type="button" size="sm" variant="ghost" onClick={() => void onRename(null)}>Ungroup</Button>
              </>
            )}
            {onRename && renaming !== null && (
              <form
                className="flex items-center gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (!renaming.trim()) return;
                  void onRename(renaming.trim()).then(() => setRenaming(null));
                }}
              >
                <Input aria-label={`New name for ${name}`} maxLength={MAX_GROUP_NAME} className="h-8 w-40" value={renaming} autoFocus onChange={(event) => setRenaming(event.target.value)} onKeyDown={(event) => { if (event.key === "Escape") setRenaming(null); }} />
                <Button type="submit" size="sm" variant="outline" disabled={!renaming.trim()}>Save name</Button>
                <Button type="button" size="sm" variant="ghost" onClick={() => setRenaming(null)}>Cancel</Button>
              </form>
            )}
          </div>
          {children}
        </div>
      )}
    </details>
  );
}

/** A destructive button that asks first. */
function ConfirmButton({ label, title, description, disabled, onConfirm, size }: { label: string; title: string; description: string; disabled?: boolean; onConfirm: () => void; size?: "sm" }) {
  return (
    <AlertDialog>
      <AlertDialogTrigger asChild><Button type="button" size={size} variant="outline" disabled={disabled}>{label}</Button></AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Keep them</AlertDialogCancel>
          <AlertDialogAction variant="destructive" onClick={onConfirm}>Delete</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** What happened to one recording when converting (see `ConversionResult` in model_lab.rs). */
interface ConversionResult {
  id: string;
  originalFilename: string;
  outcome: "converted" | "failed";
  message: string;
}

/**
 * Recordings imported before the two-file format are one file with blank cells. This offers to convert them, one at a time,
 * to a folder of two dense files; the data is the same and a model trained on a recording stays tied to it.
 */
function ConvertOlderRecordings({ datasets, onConverted }: { datasets: DatasetSummary[]; onConverted?: () => void }) {
  const older = datasets.filter((dataset) => !dataset.twoFiles);
  const [working, setWorking] = useState(false);
  const [results, setResults] = useState<ConversionResult[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const convert = async () => {
    setWorking(true);
    setError(null);
    try {
      const done = await invoke<ConversionResult[]>("convert_datasets_to_folders");
      setResults(Array.isArray(done) ? done : []);
      onConverted?.();
    } catch (err) {
      setError(String(err));
    } finally {
      setWorking(false);
    }
  };

  if (older.length === 0 && results === null) return null;
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-input p-3" role="group" aria-label="Older recordings">
      {older.length > 0 && (
        <>
          <p className="text-sm">
            <strong>{<AnimatedNumber value={older.length} />} recording{older.length === 1 ? " is" : "s are"} in the older single-file format</strong>, with blank cells wherever the other sensor had no sample.
            Converting writes each as two dense files (pulse and motion) holding the same samples; models trained on them stay tied to the same data.
          </p>
          <div><Button type="button" variant="outline" disabled={working} onClick={() => void convert()}>{working ? "Converting…" : "Convert to two files"}</Button></div>
        </>
      )}
      {error && <Alert variant="destructive" role="alert"><AlertDescription>{error}</AlertDescription></Alert>}
      {results !== null && results.length > 0 && (
        <ul className="flex flex-col gap-1 text-sm" aria-label="Conversion results">
          {results.map((result) => <li key={result.id}><code>{result.originalFilename}</code>: {result.outcome === "converted" ? "converted" : "left as it was"}. <span className="text-muted-foreground">{result.message}</span></li>)}
        </ul>
      )}
    </div>
  );
}
