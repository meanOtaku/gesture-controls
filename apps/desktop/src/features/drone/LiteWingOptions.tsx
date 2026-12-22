import { Choice, Grid, NumberField, Section, Toggle } from "./LiteWingFields";
import type { FlightOptions, HoldMode, LaptopHold, LiteWingState } from "./liteWing";

const HOLDS: { value: HoldMode; label: string; summary: string; about: string }[] = [
  { value: "spot", label: "Spot", summary: "the drone holds its spot", about: "The drone holds its spot with its own position estimate, which uses the flow, gyro and accelerometer together. The steadiest choice." },
  { value: "laptop", label: "Spot, by this computer", summary: "this computer holds its spot", about: "Experimental. This computer uses cumulative flow and gyro readings to steer back. Compare both tracks in Sensors first. If tracking drops out, hold stays onboard until landing." },
  { value: "speed", label: "Speed only", summary: "only its speed is held", about: "The drone only tries not to move, so it slowly wanders. The room limit still lands it." },
  { value: "height", label: "Height only", summary: "only its height is held", about: "It stays level at its height and drifts freely, and steering leans it. The position is not used at all, so no fence or room limit can stop it: keep a hand on Stop. The only choice with the optical flow switched off." },
];

/** How the drone flies. Everything here is set on the ground and remembered. */
export function LiteWingOptions({ state, onSet }: { state: LiteWingState; onSet: (options: FlightOptions) => void }) {
  const { options, airborne } = state;
  const set = (patch: Partial<FlightOptions>) => onSet({ ...options, ...patch });
  const hold = HOLDS.find((choice) => choice.value === options.hold) ?? HOLDS[0];
  const common = { disabled: airborne };
  return (
    <Section title="How it flies" summary={options.hoverTest ? (options.altitudeTest ? "Height only · 30 cm · 3 seconds" : "Hover test · 30 cm · 5 seconds") : `Takes off to ${options.takeoffHeight.toFixed(2)} m; ${hold.summary}`}>
      {airborne && <p className="subtitle">Land to change these.</p>}
      <Toggle {...common} label="Hover stability test" on={options.hoverTest}
        hint="Locks steering, records the flight and climbs gently to 30 cm. Spot mode starts landing after 5 seconds. Turn off to restore your settings."
        onSet={(hoverTest) => set({ hoverTest, altitudeTest: false })} />
      {options.hoverTest && <Toggle {...common} label="Height only" on={options.altitudeTest}
        hint="No sideways correction. The drone can drift. Landing starts after 3 seconds or at the estimated drift limit. Use only in a contained test area."
        onSet={(altitudeTest) => set({ altitudeTest })} />}
      <Toggle {...common} label="Land when the floor is too dark" on={options.landWhenDark}
        hint="When the flow sensor cannot see the floor, the position is wrong. On: it comes down level. Off: it flies level and drifts, and steering leans it by the steering lean."
        onSet={(landWhenDark) => set({ landWhenDark })} />
      {!options.hoverTest && <>
      <div className="flex flex-col gap-2">
        <strong>What it holds</strong>
        <Choice label="What it holds" value={options.hold} options={HOLDS} disabled={airborne} onSet={(hold) => set({ hold })} />
        <p className="subtitle" style={{ margin: 0 }}>{hold.about}</p>
      </div>

      <strong>Takeoff and landing</strong>
      <Grid label="Takeoff and landing">
        <NumberField {...common} label="Takeoff height" unit="cm" per={100} min={20} max={100} value={options.takeoffHeight} onSet={(takeoffHeight) => set({ takeoffHeight })} />
        <NumberField {...common} label="Landing speed" unit="cm/s" per={100} min={10} max={40} value={options.landingSpeed} onSet={(landingSpeed) => set({ landingSpeed })} />
        <NumberField {...common} label="Land by itself after" unit="s" min={0} max={600} value={options.autoLandSeconds} hint="0 never does." onSet={(autoLandSeconds) => set({ autoLandSeconds })} />
        <Toggle {...common} label="Gentle takeoff" on={options.gentleClimb} hint="Lifts off to 20 cm first, then climbs." onSet={(gentleClimb) => set({ gentleClimb })} />
      </Grid>

      <strong>Trim against a steady drift</strong>
      <Grid label="Trim">
        <NumberField {...common} label="Forward trim" unit="cm/s" per={100} min={-15} max={15} value={options.trimForward} hint="While steering, or holding by speed or by this computer." onSet={(trimForward) => set({ trimForward })} />
        <NumberField {...common} label="Left trim" unit="cm/s" per={100} min={-15} max={15} value={options.trimLeft} onSet={(trimLeft) => set({ trimLeft })} />
        <NumberField {...common} label="Forward lean" unit="°" min={-5} max={5} value={options.leanForward} hint="While only the height is held, and as it lifts off." onSet={(leanForward) => set({ leanForward })} />
        <NumberField {...common} label="Left lean" unit="°" min={-5} max={5} value={options.leanLeft} onSet={(leanLeft) => set({ leanLeft })} />
      </Grid>

      <strong>Steering and steps</strong>
      <Grid label="Steering and steps">
        <NumberField {...common} label="Steering speed" unit="cm/s" per={100} min={5} max={50} value={options.steerSpeed} onSet={(steerSpeed) => set({ steerSpeed })} />
        <NumberField {...common} label="Turning speed" unit="°/s" min={5} max={120} value={options.turnSpeed} onSet={(turnSpeed) => set({ turnSpeed })} />
        <NumberField {...common} label="Climbing speed" unit="cm/s" per={100} min={5} max={50} value={options.climbSpeed} onSet={(climbSpeed) => set({ climbSpeed })} />
        <NumberField {...common} label="Steering lean" unit="°" min={1} max={8} value={options.steerLean} hint="Full steering while only the height is held." onSet={(steerLean) => set({ steerLean })} />
        <NumberField {...common} label="Step speed" unit="cm/s" per={100} min={5} max={40} value={options.stepSpeed} onSet={(stepSpeed) => set({ stepSpeed })} />
        <NumberField {...common} label="Room limit" unit="m" min={0.3} max={3} value={options.room} hint="Furthest from takeoff. It lands 25 cm past this." onSet={(room) => set({ room })} />
        <Toggle {...common} label="Fly back after steering" on={options.returnAfterSteering} hint="Back to where it took off, instead of holding where you let go." onSet={(returnAfterSteering) => set({ returnAfterSteering })} />
      </Grid>

      <strong>Routes</strong>
      <Grid label="Routes">
        <NumberField {...common} label="Corner counts within" unit="cm" per={100} min={3} max={30} value={options.arriveWithin} onSet={(arriveWithin) => set({ arriveWithin })} />
        <NumberField {...common} label="Settle at each corner" unit="s" min={0} max={10} value={options.settleSeconds} onSet={(settleSeconds) => set({ settleSeconds })} />
        <NumberField {...common} label="Give up a side after" unit="s" min={5} max={300} value={options.sideSeconds} onSet={(sideSeconds) => set({ sideSeconds })} />
      </Grid>

      <Toggle {...common} label="Record every flight" on={options.recordFlights} hint="One CSV file per flight, for tuning." onSet={(recordFlights) => set({ recordFlights })} />

      {options.hold === "laptop" && <Laptop laptop={options.laptop} disabled={airborne} onSet={(patch) => set({ laptop: { ...options.laptop, ...patch } })} />}
      </>}
    </Section>
  );
}

function Laptop({ laptop, disabled, onSet }: { laptop: LaptopHold; disabled: boolean; onSet: (patch: Partial<LaptopHold>) => void }) {
  const gain = (label: string, name: keyof LaptopHold, max: number) => (
    <NumberField key={name} label={label} unit="" min={0} max={max} value={laptop[name] as number} disabled={disabled} onSet={(value) => onSet({ [name]: value })} />
  );
  return (
    <>
      <strong>Position hold by this computer</strong>
      <Grid label="Position hold by this computer">
        {gain("Position P", "positionP", 3)}
        {gain("Position I", "positionI", 1)}
        {gain("Position D", "positionD", 1)}
        {gain("Speed P", "speedP", 3)}
        {gain("Speed I", "speedI", 1)}
        {gain("Speed D", "speedD", 1)}
        <NumberField label="Fastest correction" unit="cm/s" per={100} min={5} max={70} value={laptop.limit} disabled={disabled} onSet={(limit) => onSet({ limit })} />
        <NumberField label="Newest reading's share" unit="" min={0.05} max={1} value={laptop.smoothing} hint="Lower is smoother and later." disabled={disabled} onSet={(smoothing) => onSet({ smoothing })} />
        <NumberField label="Standing still below" unit="cm/s" per={100} min={0} max={5} value={laptop.stillBelow} hint="A drift slower than this is not seen." disabled={disabled} onSet={(stillBelow) => onSet({ stillBelow })} />
        <NumberField label="Pull to the spot when still" unit="per s" min={0} max={1} value={laptop.pullBack} disabled={disabled} onSet={(pullBack) => onSet({ pullBack })} />
        <NumberField label="Count from the spot again every" unit="s" min={0} max={600} value={laptop.restartSeconds} hint="0 never does." disabled={disabled} onSet={(restartSeconds) => onSet({ restartSeconds })} />
        <NumberField label="Furthest position believed" unit="m" min={0.2} max={5} value={laptop.farthest} disabled={disabled} onSet={(farthest) => onSet({ farthest })} />
        <NumberField label="Distance scale" unit="×" min={0.1} max={5} value={laptop.scale} hint="Real distance divided by the distance shown." disabled={disabled} onSet={(scale) => onSet({ scale })} />
        <NumberField label="Speed per count" unit="cm/s" min={0.1} max={20} value={laptop.flatScale} hint="At one count per 10 ms, used only without height scaling." disabled={disabled || laptop.useHeight} onSet={(flatScale) => onSet({ flatScale })} />
        <Toggle label="Allow for the height" on={laptop.useHeight} disabled={disabled} hint="The same movement looks smaller from higher up." onSet={(useHeight) => onSet({ useHeight })} />
        <Toggle label="Turn the flow round" on={laptop.invert} disabled={disabled} hint="If its track goes the opposite way to the drone's." onSet={(invert) => onSet({ invert })} />
      </Grid>
    </>
  );
}
