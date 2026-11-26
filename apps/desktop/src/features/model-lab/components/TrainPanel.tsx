import { ChevronRightIcon } from "lucide-react";
import { AnimatedNumber } from "../../../components/app/AnimatedNumber";
import { invoke } from "@tauri-apps/api/core";
import { recordingTitle } from "../recordingNames";
import { memo, useCallback, useEffect, useId, useMemo, useState } from "react";
import { SectionHeader } from "../../../components/app/SectionHeader";
import { Alert, AlertDescription, AlertTitle } from "../../../components/ui/alert";
import { Badge } from "../../../components/ui/badge";
import { Button } from "../../../components/ui/button";
import { Card, CardContent, CardHeader } from "../../../components/ui/card";
import { Checkbox } from "../../../components/ui/checkbox";
import { Label } from "../../../components/ui/label";
import { useSessionState } from "../hooks/useSessionState";
import { useTrainingRun } from "../hooks/useTrainingRun";
import { CNN_METHOD, CNN_MODEL, CNN_V2_METHOD, CNN_V2_MODEL, CNN_V3_METHOD, CNN_V3_MODEL, MAX_GESTURES_OF, learnsSeveral, PULSE_MODEL, TREES_METHOD, V2_DEFAULT_RATE, V2_RATES, V2_RATE_LABEL, buildRequest, defaultStages, hasLabel, otherLabels, recordingsWithLabel, stagesForRequest, type OtherRole, type StageDraft, type StartPoint, type TrainMethod, type TrainPlan, type TrainerEnvironment } from "../training";
import { inTreeOrder } from "../../labels/gestures";
import { GestureMultiSelect } from "./GestureMultiSelect";
import { TrainingPlanEditor } from "./TrainingPlanEditor";
import { datasetLabels, inImportOrder, recordingNumber, type DatasetLabel, type DatasetSummary } from "../types";
import { groupRecordings } from "../recordingFilters";
import { LabelTiming } from "./LabelTiming";
import { LabelSwatch } from "../../labels/labelColor";
import { splitCoverage, valueTitle, type SplitCondition } from "../../telemetry/coverage";
import { TrainingRunView } from "./TrainingRunView";

type TrainPanelProps = {
  desktopAvailable: boolean;
  labels: DatasetLabel[];
  datasets: DatasetSummary[];
  /** Shows how the model works, stage by stage ("How the models work" in Model Lab). */
  onShowPipeline?: () => void;
};

const NATIVE_SELECT = "recipe-select";

/**
 * Train a label's model from your recordings. You choose the model (the PPG + IMU trees, or the CNN), the label, the
 * recordings and what each other label means. The app picks which recordings train and which test (never the same one) and
 * shows you that before anything runs. The result is a Draft you review before it can do anything.
 */
export const TrainPanel = memo(function TrainPanel({ desktopAvailable, labels, datasets, onShowPipeline }: TrainPanelProps) {
  const uid = useId();
  const run = useTrainingRun(desktopAvailable);
  const running = run.running;
  const [target, setTarget] = useSessionState("train.target", "");
  const [selected, setSelected] = useSessionState<Set<string>>("train.selected", new Set());
  const [roles, setRoles] = useSessionState<Record<string, OtherRole>>("train.roles", {});
  const [research, setResearch] = useSessionState("train.research", false);
  const [hardNegatives, setHardNegatives] = useSessionState("train.hardNegatives", false);
  const [labelOffset, setLabelOffset] = useSessionState("train.labelOffset", 0);
  const [method, setMethod] = useSessionState<TrainMethod>("train.method", CNN_METHOD);
  const [staged, setStaged] = useSessionState("train.staged", false);
  const [stages, setStages] = useSessionState<StageDraft[]>("train.stages", []);
  // CNN v2: the model to continue training from ("" trains a new one from scratch).
  const [startFrom, setStartFrom] = useSessionState("train.startFrom", "");
  const [startPoints, setStartPoints] = useState<StartPoint[]>([]);
  // CNN v2: the other gestures one network learns with the target (a multi-gesture model).
  const [alsoGestures, setAlsoGestures] = useSessionState<string[]>("train.gestures", []);
  // CNN v2: the rate its grid reads the motion and pulse at.
  const [v2Rate, setV2Rate] = useSessionState<number>("train.motionHz", V2_DEFAULT_RATE);
  // CNN v3: labels that train as one of its gestures, by that gesture (one gesture from two datasets).
  const [merge, setMerge] = useSessionState<Record<string, string[]>>("train.merge", {});
  const [plan, setPlan] = useState<TrainPlan | null>(null);
  const [environment, setEnvironment] = useState<TrainerEnvironment | null>(null);
  const [error, setError] = useState<string | null>(null);

  // A standard label is never trained: it shows a model what is not a gesture.
  const usable = labels.filter((label) => label.archivedAt === null && !label.standard);
  const isStandard = (id: string) => labels.some((label) => label.id === id && label.standard);
  // Sealed recordings are kept for the final test: never trained on, nor used to choose anything.
  const candidates = useMemo(() => inImportOrder(datasets.filter((dataset) => datasetLabels(dataset).length > 0 && !dataset.sealed)), [datasets]);
  const sealedCount = useMemo(() => datasets.filter((dataset) => dataset.sealed).length, [datasets]);
  // The gestures ticked to teach: the target first, then the others one CNN v2 learns with it (a stable list, so the
  // recordings list is not drawn again for nothing).
  const usableKey = usable.map((label) => label.id).join(",");
  const alsoTicked = useMemo(() => alsoGestures.filter((id) => id !== target && usableKey.split(",").includes(id)), [alsoGestures, target, usableKey]);
  const chosenGestures = useMemo(() => (target === "" ? [] : [target, ...alsoTicked]), [target, alsoTicked]);
  const learnt = useMemo(() => (learnsSeveral(method) ? alsoTicked : []), [method, alsoTicked]);
  const multi = learnt.length > 0;
  // Several ticked with a model that learns one gesture: only the first is taught.
  const ignoredGestures = learnsSeveral(method) ? [] : alsoTicked;
  const mostGestures = MAX_GESTURES_OF[method];
  // CNN v3: the merges for the gestures being learnt, and every label merged into one of them.
  const merges = useMemo(() => {
    if (method !== CNN_V3_METHOD) return {};
    return Object.fromEntries(chosenGestures.map((g) => [g, (merge[g] ?? []).filter((l) => !chosenGestures.includes(l))] as const).filter(([, l]) => l.length > 0));
  }, [method, merge, chosenGestures]);
  const mergedLabels = useMemo(() => Object.values(merges).flat(), [merges]);
  // A gesture learnt too, or a label merged into one, is not "something else": it has no role to choose.
  const inRecordings = useMemo(() => otherLabels(datasets, selected, target).filter((label) => !learnt.includes(label)), [datasets, selected, target, learnt]);
  const others = useMemo(() => inRecordings.filter((label) => !mergedLabels.includes(label)), [inRecordings, mergedLabels]);
  const chosen = useMemo(() => candidates.filter((dataset) => selected.has(dataset.id)), [candidates, selected]);
  const planStages = useMemo(() => (staged && method === CNN_METHOD ? stagesForRequest(stages, selected) : undefined), [staged, method, stages, selected]);
  const startPoint = method === CNN_V2_METHOD && !multi ? startPoints.find((point) => point.versionId === startFrom) ?? null : null;
  const continuedFrom = startPoint?.versionId;
  // A model continued from keeps the rate it was trained at.
  const rate = startPoint?.motionHz ?? ((V2_RATES as readonly number[]).includes(v2Rate) ? v2Rate : V2_DEFAULT_RATE);
  const motionHz = method === CNN_V2_METHOD ? rate : undefined;
  const request = useMemo(() => target === "" ? null : buildRequest({ label: target, datasetIds: [...selected], others, roles, research, labelOffsetMs: labelOffset, method, hardNegatives, stages: planStages, startFrom: continuedFrom, gestures: learnt, motionHz, merge: merges }), [target, selected, others, roles, research, labelOffset, method, hardNegatives, planStages, continuedFrom, learnt, motionHz, merges]);
  // What the model continued from trained on and is not chosen now: left out, it may forget what it learnt there.
  const dropped = startPoint ? startPoint.trainedOn.filter((id) => !selected.has(id)).length : 0;
  const requestKey = JSON.stringify(request);
  const coverage = useMemo(() => plan ? splitCoverage(datasets, plan.train, plan.evaluation, target) : [], [datasets, plan, target]);
  const sessionsKey = JSON.stringify(plan?.sessions ?? []);
  const sessionOf = useMemo(() => {
    const sets: string[][] = JSON.parse(sessionsKey);
    return new Map(sets.flatMap((set, index) => set.map((id) => [id, { number: index + 1, size: set.length }] as const)));
  }, [sessionsKey]);

  useEffect(() => {
    if (!desktopAvailable) return;
    void invoke<TrainerEnvironment>("check_label_trainer").then(setEnvironment).catch(() => undefined);
  }, [desktopAvailable]);

  // What the app would do with this choice, shown before anything runs.
  useEffect(() => {
    if (!desktopAvailable || request === null || selected.size === 0) {
      setPlan(null);
      return;
    }
    let stale = false;
    setPlan(null);
    const timer = window.setTimeout(() => { void invoke<TrainPlan>("plan_label_training", { request })
      .then((next) => { if (!stale) setPlan(next); })
      .catch((err) => { if (!stale) setPlan({ train: [], evaluation: [], problem: String(err), inputs: method === CNN_METHOD ? CNN_MODEL.inputs : method === CNN_V2_METHOD ? CNN_V2_MODEL.inputs : method === CNN_V3_METHOD ? CNN_V3_MODEL.inputs : PULSE_MODEL.inputs }); });
    }, 150);
    return () => { stale = true; window.clearTimeout(timer); };
    // `requestKey` stands for every part of `request`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [desktopAvailable, requestKey]);

  // The v2 CNNs of this label that a new model can continue from.
  useEffect(() => {
    setStartPoints([]);
    if (!desktopAvailable || target === "" || method !== CNN_V2_METHOD) return;
    let live = true;
    void invoke<StartPoint[]>("list_training_start_points", { label: target })
      .then((points) => { if (live) setStartPoints(points); })
      .catch(() => undefined);
    return () => { live = false; };
  }, [desktopAvailable, target, method]);

  const chooseStartFrom = (versionId: string) => {
    setStartFrom(versionId);
    const point = startPoints.find((entry) => entry.versionId === versionId);
    // What it learnt from goes in again, so it is rehearsed as the new recordings are learnt.
    if (point) setSelected((previous) => new Set([...previous, ...point.trainedOn.filter((id) => candidates.some((dataset) => dataset.id === id))]));
  };

  const chooseRecordings = useCallback((ids: string[], on: boolean) =>
    setSelected((previous) => {
      const next = new Set(previous);
      for (const id of ids) {
        if (on) next.add(id);
        else next.delete(id);
      }
      return next;
    }), [setSelected]);

  const toggleRecording = useCallback((id: string) =>
    setSelected((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    }), [setSelected]);

  /** The gestures ticked: the first is the target; ticking a second makes the model CNN v2, which can learn several. */
  const chooseGestures = (next: string[]) => {
    if (next.length === 0) {
      chooseTarget("");
      return;
    }
    if (target === "") chooseTarget(next[0]);
    else if (next[0] !== target) {
      setTarget(next[0]);
      setStartFrom("");
      run.clearResult();
    }
    setAlsoGestures(next.slice(1));
    // More than v2 can learn at once: CNN v3, which has no limit of six.
    if (next.length > (MAX_GESTURES_OF[CNN_V2_METHOD] ?? 6) && method !== CNN_V3_METHOD) setMethod(CNN_V3_METHOD);
    else if (next.length > 1 && !learnsSeveral(method)) setMethod(CNN_V2_METHOD);
  };

  const chooseTarget = (label: string) => {
    setTarget(label);
    setStartFrom("");
    setAlsoGestures([]);
    run.clearResult();
    setStaged(false);
    setStages([]);
    // Start from every recording, so what to leave out is a decision rather than something to remember.
    setSelected(new Set(candidates.map((dataset) => dataset.id)));
  };

  const toggleStaged = () => {
    if (!staged && stages.length === 0) setStages(defaultStages(chosen.map((dataset) => dataset.id), datasets, target));
    setStaged((value) => !value);
  };

  const start = async () => {
    if (request === null) return;
    setError(null);
    run.reset();
    try {
      await invoke<string>("start_label_training", { request });
    } catch (err) {
      setError(String(err));
    }
  };

  /** The options that are on, named for the folded Options line. */
  const optionsOn = [
    ...(staged && method === CNN_METHOD ? ["training in stages"] : []),
    ...(labelOffset !== 0 ? [`labels moved ${Math.abs(labelOffset)} ms ${labelOffset < 0 ? "earlier" : "later"}`] : []),
    ...(hardNegatives ? ["learning from its false alarms"] : []),
    ...(research ? ["research checks"] : []),
  ];
  const canStart = desktopAvailable && request !== null && plan !== null && plan.problem === null && running === null && environment?.available !== false;
  const name = (id: string) => {
    const dataset = datasets.find((entry) => entry.id === id);
    return dataset ? [recordingNumber(dataset), recordingTitle(dataset)].filter(Boolean).join(" ") : id;
  };

  return (
    <Card id="lab-train" role="region" aria-label="Train a model" className="min-w-0">
      <CardHeader>
        <SectionHeader
          title="Train a model"
          description="Teach the app a label from your recordings."
          help={{
            label: "About training",
            content: "You choose the label, the recordings and what each other label means. The app decides which recordings train and which test, never the same one, so the score is about recordings the model has not seen. The result does nothing until you activate it under Label models, in one click. A model that does not pass the checks for going live can still be activated, but it only runs in Monitor. Training runs on this computer and needs uv; running a model does not.",
          }}
        />
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {environment?.available === false && (
          <Alert variant="destructive" role="alert">
            <AlertTitle>Training is not available here</AlertTitle>
            <AlertDescription>{environment.detail}</AlertDescription>
          </Alert>
        )}
        {error && <Alert variant="destructive" role="alert"><AlertDescription>{error}</AlertDescription></Alert>}

        <section aria-label="The model" className="flex flex-col gap-2 rounded-md border p-3 text-sm">
          <div className="field">
            <div className="field-head"><Label htmlFor={`${uid}-method`}>Model</Label></div>
            <select id={`${uid}-method`} className={NATIVE_SELECT} value={method} disabled={running !== null} onChange={(event) => setMethod(event.target.value as TrainMethod)}>
              <optgroup label="CNNs">
                <option value={CNN_METHOD}>{CNN_MODEL.name}</option>
                <option value={CNN_V2_METHOD}>{CNN_V2_MODEL.name}</option>
                <option value={CNN_V3_METHOD}>{CNN_V3_MODEL.name}</option>
              </optgroup>
              <optgroup label="Older">
                <option value={TREES_METHOD}>{PULSE_MODEL.name} (trees)</option>
              </optgroup>
            </select>
          </div>
          {method === CNN_V2_METHOD && (
            <div className="field">
              <div className="field-head"><Label htmlFor={`${uid}-rate`}>Sample rate</Label></div>
              <select id={`${uid}-rate`} className={NATIVE_SELECT} value={rate} disabled={running !== null || startPoint !== null} onChange={(event) => setV2Rate(Number(event.target.value))}>
                {V2_RATES.map((hz) => <option key={hz} value={hz}>{V2_RATE_LABEL[hz]}</option>)}
              </select>
              <p className="field-hint">
                {startPoint
                  ? `It continues from ${startPoint.name}, so it reads at that model's ${startPoint.motionHz} Hz.`
                  : rate === V2_DEFAULT_RATE
                    ? "It sees the last second of motion and pulse at the watch's full 100 Hz. Its research figures are for this rate."
                    : `It sees the same last second, scaled against the same 10 s, in ${rate} ticks instead of 100: lighter to run, but quick detail in the wrist's motion is smoothed away. Compare it with a 100 Hz model on the same recordings before relying on it.`}
              </p>
            </div>
          )}
          <p className="field-hint">{(method === CNN_V3_METHOD ? CNN_V3_MODEL : method === CNN_V2_METHOD ? CNN_V2_MODEL : method === CNN_METHOD ? CNN_MODEL : PULSE_MODEL).tagline}{method === CNN_V3_METHOD ? <> <Badge variant="outline">new</Badge></> : null}</p>
          {/* Always drawn, so the details read the same whether open or not. */}
          <details className="inline-menu">
            <summary>About this model</summary>
            <div className="inline-menu-body flex-col items-start">
              {method === CNN_V3_METHOD ? (
                <>
                  <p className="field-hint">{CNN_V3_MODEL.summary} {CNN_V3_MODEL.trainingNote}</p>
                  <p className="field-hint">
                    In the offline test, trained with OpenWatch and tested on your sessions it never saw, it caught {<AnimatedNumber value={Math.round(CNN_V3_MODEL.research.snapCaught * 100)} />}% of snaps at 2 false activations an hour, against {Math.round(CNN_V3_MODEL.research.baselineSnapCaught * 100)}% for CNN v2, with pinch in about the same and pinch out a little lower. On OpenWatch people it never saw, it named the right one of {CNN_V3_MODEL.research.gestures} gestures {Math.round(CNN_V3_MODEL.research.otherPeopleTop1 * 100)}% of the time. Training one does not change the models you have.
                  </p>
                </>
              ) : method === CNN_V2_METHOD ? (
                <>
                  <p className="field-hint">{CNN_V2_MODEL.summary} {CNN_V2_MODEL.trainingNote}</p>
                  <p className="field-hint">
                    On the research sessions it never trained on, at the cut-off it chose itself, it caught {<AnimatedNumber value={CNN_V2_MODEL.research.liveCaught} />} of {CNN_V2_MODEL.research.live} live pinches and {<AnimatedNumber value={CNN_V2_MODEL.research.movingCaught} />} of {CNN_V2_MODEL.research.moving} made with the arm moving, with no false activation in everyday activity; the CNN caught {CNN_V2_MODEL.research.baselineLiveCaught} and {CNN_V2_MODEL.research.baselineMovingCaught}, with {CNN_V2_MODEL.research.baselineFalsePerHour} an hour. Training one does not change the models you have: activate it in Models when you want to try it.
                  </p>
                </>
              ) : method === CNN_METHOD ? (
                <>
                  <p className="field-hint">{CNN_MODEL.summary} {CNN_MODEL.trainingNote}</p>
                  <p className="field-hint">
                    Compared with the trees on the same pinch recordings, with the hand still before each pinch, it caught about {<AnimatedNumber value={Math.round(CNN_MODEL.research.recall * 100)} />}% of pinch starts at {<AnimatedNumber value={CNN_MODEL.research.falsePerMinute} digits={0} />} false alarm a minute or fewer (the trees: 64%), about {<AnimatedNumber value={CNN_MODEL.research.delayMs} />} ms after the pinch began.
                  {" "}
                    {onShowPipeline ? <Button type="button" variant="link" className="h-auto p-0" onClick={onShowPipeline}>See how it works</Button> : null}
                  </p>
                </>
              ) : (
                <>
                  <p className="field-hint">{PULSE_MODEL.summary}</p>
                  <p className="field-hint">
                    In the research (37 recordings, 20 tests on recordings it never saw) it scored a worst-case AUC of {<AnimatedNumber value={PULSE_MODEL.research.worstAuc} />} and caught about {<AnimatedNumber value={Math.round(PULSE_MODEL.research.recall * 100)} />}% of gesture starts, with about {<AnimatedNumber value={PULSE_MODEL.research.falsePerMinute} digits={1} />} false alarms a minute.{" "}
                    {onShowPipeline ? <Button type="button" variant="link" className="h-auto p-0" onClick={onShowPipeline}>See how it works</Button> : null}
                  </p>
                </>
              )}
            </div>
          </details>
        </section>

        <div className="field">
          <div className="field-head"><Label required>Gestures to teach</Label></div>
          <GestureMultiSelect label="Gestures to teach" placeholder="Choose one or more…" catalogue={labels} disabled={running !== null}
            options={inTreeOrder(usable).map(({ label, depth }) => ({ id: label.id, displayName: label.displayName, depth }))} value={chosenGestures} onChange={chooseGestures} />
          {usable.length === 0 ? (
            <p className="field-hint">Add a label on the Labels page first.</p>
          ) : mostGestures !== undefined && chosenGestures.length > mostGestures ? (
            <p className="field-hint"><strong>{method === CNN_V2_METHOD ? "CNN v2" : "This model"} learns at most {mostGestures} gestures at once.</strong> Untick some{method === CNN_V2_METHOD ? ", or choose CNN v3, which learns up to 64" : ""}.</p>
          ) : multi ? (
            <p className="field-hint">One network learns {chosenGestures.join(", ")} together: they compete, so one movement is taken for one of them at most. Each gets its own model under Models, with its own cut-off, to activate on its own, and each is tested on the same recordings; Inspect shows which gesture is mistaken for which. It trains from scratch.</p>
          ) : ignoredGestures.length > 0 ? (
            <p className="field-hint"><strong>Only CNN v2 and v3 learn several gestures in one model:</strong> with this model only {target} is taught. Choose one of them to teach {chosenGestures.join(", ")} together.</p>
          ) : (
            <p className="field-hint">Tick one gesture for a model of its own, or several for one CNN v2 that learns them together, so they compete instead of all going off on one movement.</p>
          )}
        </div>
        {method === CNN_V3_METHOD && target !== "" && (
          <section aria-label="Merged labels" className="flex flex-col gap-2 rounded-md border p-3 text-sm">
            <div className="field-head"><Label>Also learn each gesture from</Label></div>
            <p className="field-hint">The same gesture from another dataset, under its own label (OpenWatch's ow_snap is your snap): merged, it trains as your gesture, so the model learns the gesture and not whose watch recorded it.</p>
            {chosenGestures.map((gesture) => {
              const taken = Object.entries(merges).filter(([g]) => g !== gesture).flatMap(([, l]) => l);
              const options = inRecordings.filter((label) => !taken.includes(label));
              return (
                <div key={gesture} className="field">
                  <div className="field-head"><span>{labels.find((l) => l.id === gesture)?.displayName ?? gesture}</span></div>
                  <GestureMultiSelect label={`Labels that train as ${gesture}`} placeholder="Only its own label" catalogue={labels} disabled={running !== null}
                    options={options.map((id) => ({ id, displayName: labels.find((l) => l.id === id)?.displayName ?? id }))}
                    value={merges[gesture] ?? []} onChange={(next) => setMerge((was) => ({ ...was, [gesture]: next }))} />
                </div>
              );
            })}
          </section>
        )}

        {target !== "" && method === CNN_V2_METHOD && !multi && (
          <div className="field">
            <div className="field-head"><Label htmlFor={`${uid}-start-from`}>Start from</Label></div>
            <select id={`${uid}-start-from`} className={NATIVE_SELECT} value={startPoint?.versionId ?? ""} disabled={running !== null} onChange={(event) => chooseStartFrom(event.target.value)}>
              <option value="">A new model, trained from scratch</option>
              {startPoints.map((point) => <option key={point.versionId} value={point.versionId}>Continue training {point.name}</option>)}
            </select>
            {startPoint ? (
              <p className="field-hint">
                It trains on from {startPoint.name} instead of from scratch: fewer passes at a lower learning rate, so the new recordings adjust what it learnt. The {startPoint.trainedOn.length} recordings it trained on are chosen again, so it keeps what it learnt from them; they only train, never test. Add the new recordings. Both models are then tested on the same recordings neither trained on, side by side, and {startPoint.name} is not changed.
                {dropped > 0 && <strong> {dropped} of the recordings it trained on are not chosen: it may forget what it learnt from them.</strong>}
                {startPoint.missing > 0 && ` ${startPoint.missing} of the recordings it trained on are no longer in Model Lab.`}
              </p>
            ) : (
              <p className="field-hint">{startPoints.length === 0 ? "No CNN v2 for this label to continue from yet." : "Or continue training a CNN v2 you have, with new recordings added, instead of training from scratch."}</p>
            )}
          </div>
        )}

        {target !== "" && (
          <>
            <TrainingRecordings candidates={candidates} selected={selected} disabled={running !== null} labels={labels} gestures={chosenGestures} sealedCount={sealedCount} sessionOf={sessionOf} toggleRecording={toggleRecording} chooseRecordings={chooseRecordings} />

            {others.length > 0 && (
              <fieldset className="flex flex-col gap-2">
                <legend className="label">What the other labels mean</legend>
                <p className="field-hint">“Something else” teaches the model what is not the gesture: their starts are the hardest thing for it to tell apart. “Leave out” ignores that part of the recordings. Nothing is assumed: each label here has a role.</p>
                <ul className="flex flex-col gap-2" aria-label="Roles of the other labels">
                  {others.map((other) => (
                    <li key={other} className="flex flex-wrap items-center gap-2 text-sm">
                      <span className="min-w-32"><LabelSwatch label={other} catalogue={labels} /><code>{other}</code></span>
                      <select aria-label={`Role of ${other}`} className={NATIVE_SELECT} value={roles[other] ?? "negative"} disabled={running !== null} onChange={(event) => setRoles((previous) => ({ ...previous, [other]: event.target.value as OtherRole }))}>
                        <option value="negative">Something else (not {target})</option>
                        <option value="exclude">Leave out</option>
                      </select>
                      {isStandard(other) && <small className="text-muted-foreground">Standard label: something else for every model unless you leave it out.</small>}
                    </li>
                  ))}
                </ul>
              </fieldset>
            )}

            {plan && (
              <div role="status" aria-label="Training plan">
                {plan.problem ? (
                  <Alert variant="destructive"><AlertDescription>{plan.problem}</AlertDescription></Alert>
                ) : (
                  <>
                    <p className="field-hint">
                      It will train on {<AnimatedNumber value={plan.train.length} />} recording{plan.train.length === 1 ? "" : "s"} ({plan.train.map(name).join(", ")}) and test on {<AnimatedNumber value={plan.evaluation.length} />} it never trains on ({plan.evaluation.map(name).join(", ")}).
                    </p>
                    {plan.stages && plan.stages.length > 0 && (
                      <ol className="field-hint flex list-decimal flex-col gap-1 pl-5" aria-label="Stages as they will run">
                        {plan.stages.map((stage, index) => {
                          const rehearsed = planStages?.[index]?.rehearse
                            ? [...new Set(plan.stages!.slice(0, index).flatMap((earlier) => earlier.train))].filter((id) => !stage.train.includes(id))
                            : [];
                          return (
                            <li key={index}>
                              {stage.name}: trains on {stage.train.length ? stage.train.map(name).join(", ") : "nothing"}
                              {rehearsed.length ? `, rehearsing ${rehearsed.map(name).join(", ")} from earlier stages` : ""}
                              {stage.heldOut.length ? `; ${stage.heldOut.map(name).join(", ")} ${stage.heldOut.length === 1 ? "is" : "are"} held out for testing` : ""}.
                            </li>
                          );
                        })}
                      </ol>
                    )}
                    <SplitCoverageTable rows={coverage} label={target} />
                    {recordingsWithLabel(datasets, plan.train, target) < 2 && (
                      <Alert role="note">
                        <AlertDescription>
                          Only {<AnimatedNumber value={recordingsWithLabel(datasets, plan.train, target)} />} recording with {target} to train on. A model trained on a single session usually memorises it and fails on the next. Three or more recordings, in different positions, work much better.
                        </AlertDescription>
                      </Alert>
                    )}
                  </>
                )}
              </div>
            )}


            {/* Set rarely, so folded; always drawn, so what is set applies whether it is open or not. */}
            <details className="advanced-section">
              <summary>
                <ChevronRightIcon className="advanced-chevron size-4" aria-hidden="true" />
                <span className="advanced-title">Options</span>
                <span className="advanced-summary">{optionsOn.length === 0 ? "Training in stages, label timing, learning from its false alarms, research checks: none on" : `On: ${optionsOn.join(", ")}`}</span>
              </summary>
              <div className="flex flex-col gap-4 advanced-body">
                {method === CNN_METHOD && (
                  <fieldset className="flex flex-col gap-2">
                    <legend className="label">Training plan</legend>
                    <div className="flex items-start gap-2 text-sm">
                      <Checkbox checked={staged} disabled={running !== null} onCheckedChange={toggleStaged} aria-label="Train in stages" />
                      <span><strong>Train in stages</strong> <small className="text-muted-foreground">Choose the order it learns from the recordings, such as the gesture, then everyday noise, then the gesture again. Each stage carries on from where the one before left it. Off, it learns from all of them at once.</small></span>
                    </div>
                    {staged && <TrainingPlanEditor stages={stages} onChange={setStages} chosen={chosen} datasets={datasets} target={target} disabled={running !== null} />}
                  </fieldset>
                )}

                <LabelTiming request={request} offset={labelOffset} onOffset={setLabelOffset} disabled={running !== null} />

                <div className="flex items-start gap-2 text-sm">
                  <Checkbox checked={hardNegatives} disabled={running !== null} onCheckedChange={() => setHardNegatives((value) => !value)} aria-label="Learn from its own false alarms" />
                  <span><strong>Learn from its own false alarms</strong> <small className="text-muted-foreground">After training, run the model over its training recordings, add every moment it fired with no gesture under way as an example of what is not the gesture, and train it again. Everyday-noise recordings (Recorder → Everyday noise) teach it most. It takes about twice as long.</small></span>
                </div>

                <div className="flex items-start gap-2 text-sm">
                  <Checkbox checked={research} disabled={running !== null} onCheckedChange={() => setResearch((value) => !value)} aria-label="Also run research checks" />
                  <span><strong>Also run research checks</strong> <small className="text-muted-foreground">After training, retrain the same model on a quarter, half and three quarters of the data, and on all but one recording at a time, to see how far its score can be trusted. It takes several times longer, and the results are in the model&apos;s Inspect view.</small></span>
                </div>
              </div>
            </details>

            <div className="flex flex-wrap items-center gap-2">
              {running === null && <Button type="button" disabled={!canStart} onClick={() => void start()}>Train model</Button>}
              {/* Not training after all: clears the gestures chosen, which folds the card back to choosing them. */}
              {running === null && <Button type="button" variant="outline" onClick={() => { chooseTarget(""); setPlan(null); }}>Close</Button>}
            </div>
          </>
        )}

        {running !== null && target === "" && run.runningLabel && (
          <p role="status" aria-label="Run in progress">
            Training a model for <strong>{run.runningLabel}</strong>. Its progress is below.
          </p>
        )}
        <TrainingRunView run={run} />
      </CardContent>
    </Card>
  );
});

/** Holds of the label by arm and wrist on each side of the split, with what only one side has called out. */
function SplitCoverageTable({ rows, label }: { rows: SplitCondition[]; label: string }) {
  if (rows.length === 0) return null;
  const onlyTested = rows.filter((row) => row.train === 0);
  const onlyTrained = rows.filter((row) => row.test === 0);
  const name = (row: SplitCondition) => `${valueTitle("arm", row.arm)}, ${valueTitle("wrist", row.wrist)}`;
  return (
    <div className="flex flex-col gap-1">
      <table className="coverage-grid" aria-label={`Holds of ${label} on each side, by arm and wrist`}>
        <thead>
          <tr><th>Arm, wrist</th><th>Trains on</th><th>Tests on</th></tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={`${row.arm}-${row.wrist}`}>
              <th>{name(row)}</th>
              <td className={row.train === 0 ? "coverage-none" : undefined}>{<AnimatedNumber value={row.train} />}</td>
              <td className={row.test === 0 ? "coverage-thin" : undefined}>{<AnimatedNumber value={row.test} />}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {onlyTested.length > 0 && <p className="field-hint">The test has {onlyTested.map(name).join("; ")}, which it never trains on: its score there is about something new to it.</p>}
      {onlyTrained.length > 0 && <p className="field-hint">It trains on {onlyTrained.map(name).join("; ")}, which the test lacks: the score says nothing of how it does there.</p>}
    </div>
  );
}


/** Progress and runtime polling must not rebuild the recording checkboxes and swatches. */
/** At most this many of a recording's labels are named in the list; the rest are counted. */
const LABELS_SHOWN = 6;

const TrainingRecordings = memo(function TrainingRecordings({ candidates, selected, disabled, labels, gestures, sealedCount, sessionOf, toggleRecording, chooseRecordings }: {
  candidates: DatasetSummary[]; selected: Set<string>; disabled: boolean; labels: DatasetLabel[];
  /** The gestures being taught: each recording says which of them it holds. */
  gestures: string[]; sealedCount: number;
  /** For a chosen recording that shares a session with others: which set (from 1), and how many are in it. */
  sessionOf: ReadonlyMap<string, { number: number; size: number }>;
  toggleRecording: (id: string) => void;
  /** Chooses or leaves out every recording of a group at once. */
  chooseRecordings: (ids: string[], on: boolean) => void;
}) {
  const row = (dataset: DatasetSummary) => {
    const all = datasetLabels(dataset);
    const shown = all.slice(0, LABELS_SHOWN);
    return (
      <li key={dataset.id} className="flex flex-wrap items-center gap-2 text-sm">
        <Checkbox checked={selected.has(dataset.id)} disabled={disabled} onCheckedChange={() => toggleRecording(dataset.id)} aria-label={`Use ${dataset.originalFilename}`} />
        <span>{dataset.sequence ? <strong className="mr-2 font-mono">{recordingNumber(dataset)}</strong> : null}{recordingTitle(dataset)}{dataset.camera ? "" : <span className="text-muted-foreground"> · no camera</span>}{dataset.labelsFrom === "motion" ? <span className="text-muted-foreground"> · estimated labels</span> : null}</span>
        <small className="text-muted-foreground" title={all.length > shown.length ? all.join(", ") : undefined}>
          {shown.map((label) => <LabelSwatch key={label} label={label} catalogue={labels} />)}{shown.join(", ")}{all.length > shown.length ? ` and ${all.length - shown.length} more` : ""}
        </small>
        {gestures.filter((gesture) => hasLabel(dataset, gesture)).slice(0, LABELS_SHOWN).map((gesture) => <Badge key={gesture} variant="secondary">has {gesture}</Badge>)}
        {sessionOf.has(dataset.id) && (
          <Badge variant="outline" className="session-badge" data-session={(sessionOf.get(dataset.id)!.number - 1) % 6}
            title={`Shares watch samples with ${sessionOf.get(dataset.id)!.size - 1} other chosen recording${sessionOf.get(dataset.id)!.size === 2 ? "" : "s"}: they train or test together, and each moment counts once.`}>
            Session {sessionOf.get(dataset.id)!.number}
          </Badge>
        )}
      </li>
    );
  };
  return (
            <fieldset className="flex flex-col gap-2">
              <legend className="label">Recordings to use</legend>
              {candidates.length === 0 ? (
                <p className="field-hint">No recordings imported yet.</p>
              ) : (
                <div className="flex flex-col gap-1" aria-label="Recordings to use">
                  {/* One folded section per group, so a long library does not make the card endless. */}
                  {groupRecordings(candidates).map((group) => {
                    const name = group.name ?? "In no group";
                    const ids = group.recordings.map((dataset) => dataset.id);
                    const chosenHere = ids.filter((id) => selected.has(id)).length;
                    const holding = gestures.filter((gesture) => group.recordings.some((dataset) => hasLabel(dataset, gesture)));
                    return (
                      <details key={name} className="recording-group" aria-label={`Recordings in ${name}`}>
                        <summary>
                          <ChevronRightIcon className="advanced-chevron size-4" aria-hidden="true" />
                          <span className="advanced-title">{name}</span>
                          <span className="advanced-summary">
                            {chosenHere} of {ids.length} chosen{holding.length > 0 ? ` · has ${holding.slice(0, LABELS_SHOWN).join(", ")}${holding.length > LABELS_SHOWN ? ` and ${holding.length - LABELS_SHOWN} more` : ""}` : ""}
                          </span>
                        </summary>
                        <div className="flex flex-col gap-1 pt-2">
                          <label className="flex items-center gap-2 text-sm">
                            <Checkbox checked={chosenHere === ids.length ? true : chosenHere === 0 ? false : "indeterminate"} disabled={disabled}
                              aria-label={`Use every recording in ${name}`} onCheckedChange={() => chooseRecordings(ids, chosenHere < ids.length)} />
                            Use every one
                          </label>
                          <ul className="flex flex-col gap-1">{group.recordings.map(row)}</ul>
                        </div>
                      </details>
                    );
                  })}
                </div>
              )}
              {sessionOf.size > 0 && (
                <p className="field-hint">
                  Recordings marked Session share watch samples, as misses saved seconds apart do. Each session trains or is tested
                  as one, and a moment two of them hold counts once, so there is nothing to leave out.
                </p>
              )}
              {sealedCount > 0 && <p className="field-hint">{<AnimatedNumber value={sealedCount} />} sealed recording{sealedCount === 1 ? " is" : "s are"} kept out for the final test.</p>}
            </fieldset>
  );
});
