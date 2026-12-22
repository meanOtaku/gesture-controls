import { Button } from "../../components/ui/button";
import { Choice, Grid, NumberField, Section, Toggle } from "./LiteWingFields";
import type { LedOptions, LiteWingState, Rgb } from "./liteWing";

const MODES: { value: LedOptions["mode"]; label: string; summary: string }[] = [
  { value: "status", label: "Show how it is doing", summary: "Showing how it is doing" },
  { value: "chosen", label: "My colours", summary: "Showing your colours" },
  { value: "off", label: "Off", summary: "Off" },
];
const PLACES = ["First", "Second", "Third", "Fourth"];

const toHex = (colour: Rgb) => `#${colour.map((part) => part.toString(16).padStart(2, "0")).join("")}`;
const fromHex = (hex: string): Rgb => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16)) as Rgb;

/** The four RGB lights on the positioning module. */
export function LiteWingLeds({ state, onSet }: { state: LiteWingState; onSet: (leds: LedOptions) => void }) {
  const { leds } = state;
  const set = (patch: Partial<LedOptions>) => onSet({ ...leds, ...patch });
  const missing = state.settingsRead && state.ledCount === null;
  return (
    <Section title="Lights" summary={MODES.find((mode) => mode.value === leds.mode)?.summary ?? ""}>
      {missing && (
        <p className="subtitle" style={{ margin: 0 }}>
          This drone's firmware does not say it can drive the lights. CircuitDigest's own can all the same; our earlier ones cannot.
        </p>
      )}
      <Choice label="Lights" value={leds.mode} options={MODES} onSet={(mode) => set({ mode })} />
      {leds.mode === "status" && (
        <p className="subtitle" style={{ margin: 0 }}>
          Green: ready. Amber: a check does not pass. Blue: flying, blinking as it lands. Fast amber: drifting, more than half way
          to the fence. Red: something cut the motors; blinking, charge the battery. Violet: a dry run.
        </p>
      )}
      {leds.mode !== "off" && (
        <Grid label="Brightness">
          <NumberField label="Brightness" unit="%" per={100} min={1} max={100} value={leds.brightness} hint="Full is hard to look at and uses more battery." onSet={(brightness) => set({ brightness })} />
        </Grid>
      )}
      {leds.mode === "chosen" && (
        <>
          <div className="flex flex-wrap items-end gap-4" role="group" aria-label="Colours">
            {leds.colours.map((colour, index) => (
              <label key={PLACES[index]} className="flex flex-col gap-1">
                {PLACES[index]}
                <input
                  type="color"
                  aria-label={`${PLACES[index]} light`}
                  value={toHex(colour)}
                  onChange={(event) => set({ colours: leds.colours.map((old, at) => (at === index ? fromHex(event.target.value) : old)) })}
                />
              </label>
            ))}
            <Button size="sm" variant="outline" onClick={() => set({ colours: leds.colours.map(() => leds.colours[0]) })}>All like the first</Button>
          </div>
          <Toggle label="Blink" on={leds.blink} onSet={(blink) => set({ blink })} />
          {leds.blink && (
            <Grid label="Blinking">
              <NumberField label="On for" unit="ms" min={20} max={10000} value={leds.onMs} onSet={(onMs) => set({ onMs: Math.round(onMs) })} />
              <NumberField label="Off for" unit="ms" min={20} max={10000} value={leds.offMs} onSet={(offMs) => set({ offMs: Math.round(offMs) })} />
            </Grid>
          )}
        </>
      )}
    </Section>
  );
}
