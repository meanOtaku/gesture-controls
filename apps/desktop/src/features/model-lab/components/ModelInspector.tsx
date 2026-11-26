import { AnimatedNumber, AnimatedText } from "../../../components/app/AnimatedNumber";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { SectionHeader } from "../../../components/app/SectionHeader";
import { Alert, AlertDescription } from "../../../components/ui/alert";
import { Badge } from "../../../components/ui/badge";
import { Button } from "../../../components/ui/button";
import { Card, CardContent, CardHeader } from "../../../components/ui/card";
import { modelName, type LabelModel } from "../labelModels";
import { currentInspection, type ModelInspectionView } from "../inspection";
import { CNN_MODEL, modelDescription } from "../training";
import { DeclaredFacts, DeclaredInputs, InspectInputs } from "./InspectInputs";
import { InspectEvaluation } from "./InspectEvaluation";
import { InspectResearch } from "./InspectResearch";
import { ConfusionMatrices } from "./ConfusionMatrices";
import { ModelStages } from "./ModelStages";

const asStrings = (value: unknown): string[] => (Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : []);

/** Looks inside one model: what it reads, what it leans on, and how well it works on recordings it never trained on. */
export function ModelInspector({ id, onClose, models = [] }: { id: string; onClose: () => void; /** The registered models, to offer another of the same label to compare with. */ models?: LabelModel[] }) {
  const [view, setView] = useState<ModelInspectionView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [compareId, setCompareId] = useState("");
  const [compare, setCompare] = useState<ModelInspectionView | null>(null);
  const [compareError, setCompareError] = useState<string | null>(null);
  // A multi-gesture model: which of its gestures is looked at (its own label when "").
  const [output, setOutput] = useState("");
  const registered = models.find((model) => model.id === id) ?? null;
  const outputs = registered?.outputs ?? [];
  const chosenOutput = outputs.find((o) => o.label === output) ?? null;

  useEffect(() => {
    let stale = false;
    setView(null);
    setError(null);
    setCompareId("");
    void (async () => {
      try {
        const next = await invoke<ModelInspectionView>("inspect_label_model", { id, ...(output ? { output } : {}) });
        if (!stale) setView(next);
      } catch (err) {
        if (!stale) setError(String(err));
      }
    })();
    return () => { stale = true; };
  }, [id, output]);
  useEffect(() => setOutput(""), [id]);

  useEffect(() => {
    let stale = false;
    setCompare(null);
    setCompareError(null);
    if (compareId === "") return;
    void (async () => {
      try {
        const next = await invoke<ModelInspectionView>("inspect_label_model", { id: compareId });
        if (!stale) setCompare(next);
      } catch (err) {
        if (!stale) setCompareError(String(err));
      }
    })();
    return () => { stale = true; };
  }, [compareId]);

  const inspection = currentInspection(view?.inspection);
  const other = currentInspection(compare?.inspection);
  const sameLabel = view ? models.filter((model) => model.label === view.label && model.id !== view.id) : [];
  const manifestInput = (view?.manifest?.input ?? {}) as { features?: unknown };
  const monitorOnly = models.find((model) => model.id === id)?.monitorOnly ?? false;
  const nameOf = (modelId: string) => modelName(models.find((model) => model.id === modelId) ?? { id: modelId });
  const auc = inspection?.evaluation.metrics.rocAuc;
  // Models trained before motion read the pulse alone.
  const readsMotion = inspection?.sources?.includes("watchOrientation") ?? false;
  const isCnn = inspection?.kind === "cnn";
  // The manifest says what kind of model it is; an inspection stands in for a manifest that does not.
  const declaredKind = (view?.manifest?.preprocessing as { kind?: unknown } | undefined)?.kind;
  const description = modelDescription(declaredKind) ?? modelDescription(isCnn ? "ppg_imu_cnn" : readsMotion ? "ppg_imu_onset" : inspection ? "ppg_multiscale_onset" : null);
  const howItWorks = description && (
    <section aria-label="How this model works" className="flex flex-col gap-2">
      <h3 className="text-base font-semibold">How this model works</h3>
      <p className="field-hint">{description.summary}</p>
      <ModelStages stages={description.stages} />
    </section>
  );

  return (
    <Card id="lab-inspect" role="region" aria-label={`Inspect ${id}`} className="min-w-0">
      <CardHeader>
        <SectionHeader
          title={view ? `Inspect: ${view.label}` : "Inspect a model"}
          description={view ? `${nameOf(view.id)}${nameOf(view.id) === view.id ? "" : ` (${view.id})`} · ${view.origin === "trained" ? "trained in this app" : "imported"}` : "Loading…"}
          status={<Button type="button" variant="outline" onClick={onClose}>Close</Button>}
          help={{
            label: "About inspecting a model",
            content: "Everything here comes from the recordings the model was tested on, never the ones it trained on: every score is one the model gave a moment it had not seen.",
          }}
        />
      </CardHeader>
      <CardContent className="flex flex-col gap-6">
        {error && <Alert variant="destructive" role="alert"><AlertDescription>{error}</AlertDescription></Alert>}
        {!view && !error && <p className="hint" role="status">Loading the model…</p>}
        {view && !inspection && (
          <>
            <Alert role="note"><AlertDescription>
              {view.origin === "imported"
                ? "This model was imported, so the app has only what it declares. The charts of its scores on test recordings are not available."
                : "This model's inspection could not be made, so only what it declares is shown."}
            </AlertDescription></Alert>
            {howItWorks}
            {view.manifest && <DeclaredFacts manifest={view.manifest} />}
            <DeclaredInputs names={asStrings(manifestInput.features)} />
          </>
        )}
        {inspection && (
          <>
            <div className="flex flex-wrap items-center gap-2" role="status" aria-label="Model summary">
              <Badge variant="outline">{description?.name}</Badge>
              <Badge variant="outline"><AnimatedText>{inspection.inputCount.toLocaleString("en-US")}</AnimatedText> {readsMotion ? "pulse and motion" : "pulse"} inputs · {isCnn ? <><AnimatedNumber value={CNN_MODEL.networks} />{" networks"}</> : <><AnimatedNumber value={inspection.trees} />{" trees"}</>}{readsMotion ? " · fires on the peak" : ""}</Badge>
              <Badge variant="outline">Trained on {<AnimatedNumber value={inspection.examples.trainStarts} />} starts among <AnimatedText>{inspection.examples.train.toLocaleString("en-US")}</AnimatedText> moments</Badge>
              {typeof auc === "number" && <Badge variant="outline">Held-out ROC AUC {<AnimatedNumber value={auc} digits={2} />}</Badge>}
              {monitorOnly && <Badge variant="secondary">Monitor only</Badge>}
            </div>
            {outputs.length > 1 && (
              <label className="flex items-center gap-2 text-sm">
                Gesture
                <select className="recipe-select" aria-label="Gesture to look at" value={output || registered?.label} onChange={(event) => setOutput(event.target.value === registered?.label ? "" : event.target.value)}>
                  {outputs.map((o) => <option key={o.label} value={o.label}>{o.label} (cut-off {Math.round(o.activation * 100)}%)</option>)}
                </select>
                <span className="field-hint">Each gesture of this model has its own scores and cut-off.</span>
              </label>
            )}
            {sameLabel.length > 0 && (
              <div className="flex flex-wrap items-center gap-2">
                <label className="flex items-center gap-2 text-sm">
                  Compare with
                  <select className="recipe-select" aria-label="Compare with another model" value={compareId} onChange={(event) => setCompareId(event.target.value)}>
                    <option value="">No other model</option>
                    {sameLabel.map((model) => <option key={model.id} value={model.id}>{modelName(model)} ({model.state})</option>)}
                  </select>
                </label>
                {compareError && <span className="field-error" role="alert">{compareError}</span>}
                {compare && !other && <span className="hint" role="status">{nameOf(compare.id)} has no saved inspection, so there is nothing to compare.</span>}
              </div>
            )}
            {howItWorks}
            <InspectEvaluation key={output || "own"} inspection={inspection} other={other} otherName={compare ? nameOf(compare.id) : undefined} model={registered}
              output={chosenOutput && output ? { label: chosenOutput.label, activation: chosenOutput.activation } : undefined} desktopAvailable />
            {inspection.multiGesture && (
              <section aria-label="Which gesture is mistaken for which" className="flex flex-col gap-2">
                <h3 className="label">Which gesture is mistaken for which</h3>
                <p className="field-hint">This model reads one output of a network that learnt {inspection.multiGesture.gestures.join(", ")} together. On the test recordings:</p>
                <ConfusionMatrices confusion={inspection.multiGesture.confusion} current={inspection.target} />
              </section>
            )}
            <InspectResearch inspection={inspection} />
            <InspectInputs inspection={inspection} />
          </>
        )}
      </CardContent>
    </Card>
  );
}
