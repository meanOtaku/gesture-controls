import { useEffect, useRef, useState } from "react";
import { LineChart } from "../../components/charts/LineChart";
import { Button } from "../../components/ui/button";
import { Section } from "./LiteWingFields";
import type { LiteWingState } from "./liteWing";

/** Seconds of readings on each graph. */
const SPAN = 30;

type Line = { name: string; read: (state: LiteWingState) => number | null };
type Graph = { name: string; unit: string; lines: Line[] };

const percent = (value: number | null) => (value === null ? null : value / 655.35);

export const GRAPHS: Graph[] = [
  { name: "Height", unit: "m", lines: [
    { name: "Height", read: (s) => s.telemetry.height },
    { name: "Distance sensor", read: (s) => s.telemetry.range },
    { name: "Asked for", read: (s) => s.targetHeight },
  ] },
  { name: "Hold error", unit: "cm", lines: [
    { name: "Height above target", read: (s) => s.airborne && s.telemetry.range !== null ? 100 * (s.telemetry.range - s.targetHeight) : null },
    { name: "Estimated X error", read: (s) => s.spot && s.telemetry.x !== null ? 100 * (s.telemetry.x - s.spot.x) : null },
    { name: "Estimated Y error", read: (s) => s.spot && s.telemetry.y !== null ? 100 * (s.telemetry.y - s.spot.y) : null },
  ] },
  { name: "Position", unit: "m", lines: [
    { name: "x", read: (s) => s.telemetry.x },
    { name: "y", read: (s) => s.telemetry.y },
    { name: "x by this computer", read: (s) => s.reckoned?.x ?? null },
    { name: "y by this computer", read: (s) => s.reckoned?.y ?? null },
  ] },
  { name: "Estimator corrections since boot", unit: "m", lines: [
    { name: "Flow X", read: (s) => s.telemetry.flowCorrX ?? null },
    { name: "Flow Y", read: (s) => s.telemetry.flowCorrY ?? null },
    { name: "Range X", read: (s) => s.telemetry.tofCorrX ?? null },
    { name: "Range Y", read: (s) => s.telemetry.tofCorrY ?? null },
  ] },
  { name: "Vertical speed", unit: "m/s", lines: [
    { name: "Requested", read: (s) => s.telemetry.targetVz ?? null },
    { name: "Estimated", read: (s) => s.telemetry.climb },
  ] },
  { name: "Speed", unit: "m/s", lines: [
    { name: "x", read: (s) => s.telemetry.vx },
    { name: "y", read: (s) => s.telemetry.vy },
    { name: "Climb", read: (s) => s.telemetry.climb },
  ] },
  { name: "Corrections", unit: "m/s", lines: [
    { name: "Forward", read: (s) => s.asked.forward },
    { name: "Left", read: (s) => s.asked.left },
  ] },
  { name: "Attitude", unit: "°", lines: [
    { name: "Roll", read: (s) => s.telemetry.roll },
    { name: "Pitch", read: (s) => s.telemetry.pitch },
  ] },
  { name: "Acceleration", unit: "g", lines: [
    { name: "x", read: (s) => s.telemetry.ax },
    { name: "y", read: (s) => s.telemetry.ay },
    { name: "Up", read: (s) => s.telemetry.az },
  ] },
  { name: "Flow", unit: "counts", lines: [
    { name: "deltaX", read: (s) => s.telemetry.flowDx },
    { name: "deltaY", read: (s) => s.telemetry.flowDy },
  ] },
  { name: "Motors", unit: "%", lines: [0, 1, 2, 3].map((motor) => ({ name: `M${motor + 1}`, read: (s: LiteWingState) => percent(s.telemetry.motors[motor]) })) },
];

const COLOURS = ["var(--chart-1)", "var(--chart-2)", "var(--chart-3)", "var(--chart-4)"];

function Graphs({ state }: { state: LiteWingState }) {
  const [samples, setSamples] = useState<{ at: number; state: LiteWingState }[]>([]);
  const [shown, setShown] = useState<string[]>(["Height", "Position", "Hold error"]);
  const started = useRef(performance.now());

  useEffect(() => {
    if (!state.connected) return;
    const at = (performance.now() - started.current) / 1000;
    setSamples((samples) => [...samples.filter((sample) => sample.at > at - SPAN), { at, state }]);
  }, [state]);

  const last = samples.at(-1)?.at ?? 0;
  return (
    <>
      <div className="flex flex-wrap items-center gap-2" role="group" aria-label="Graphs shown">
        {GRAPHS.map(({ name }) => (
          <Button
            key={name}
            size="sm"
            variant={shown.includes(name) ? "default" : "outline"}
            aria-pressed={shown.includes(name)}
            onClick={() => setShown(shown.includes(name) ? shown.filter((other) => other !== name) : [...shown, name])}
          >
            {name}
          </Button>
        ))}
        <Button size="sm" variant="outline" onClick={() => setSamples([])}>Clear graphs</Button>
      </div>
      <div className="grid gap-4" style={{ gridTemplateColumns: "repeat(auto-fit, minmax(18rem, 1fr))" }}>
        {GRAPHS.filter((graph) => shown.includes(graph.name)).map((graph) => {
          const series = graph.lines
            .map((line, index) => ({
              name: line.name,
              color: COLOURS[index],
              points: samples.flatMap((sample) => {
                const y = line.read(sample.state);
                return y === null ? [] : [{ x: sample.at - last, y }];
              }),
            }))
            .filter((line) => line.points.length > 0);
          const lows = series.flatMap((line) => line.points.map((point) => point.y));
          const now = series.map((line) => `${line.name} ${line.points.at(-1)?.y.toFixed(2)}`).join(", ");
          return (
            <div key={graph.name}>
              <strong>{graph.name}</strong>
              <LineChart
                title={graph.name}
                series={series}
                xLabel="seconds ago"
                yLabel={graph.unit}
                xRange={[-SPAN, 0]}
                summary={lows.length ? `Now: ${now} ${graph.unit}` : "No readings yet"}
              />
            </div>
          );
        })}
      </div>
    </>
  );
}

/** Live graphs of the last half minute. They start empty each time the section is opened. */
export function LiteWingGraphs({ state }: { state: LiteWingState }) {
  return <Section title="Graphs" summary="Height, position, speed, motors and more, live"><Graphs state={state} /></Section>;
}
