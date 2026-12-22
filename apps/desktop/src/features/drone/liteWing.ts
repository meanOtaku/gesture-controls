/** What the app's backend says about the LiteWing, as `get_litewing_state` answers. */

export type LiteWingPhase = "disarmed" | "ready" | "takingOff" | "flying" | "landing";

export type LiteWingTelemetry = {
  battery: number | null;
  height: number | null;
  range: number | null;
  x: number | null;
  y: number | null;
  climb: number | null;
  roll: number | null;
  pitch: number | null;
  yaw: number | null;
  flowQuality: number | null;
  motors: [number | null, number | null, number | null, number | null];
  thrust: number | null;
  vx: number | null;
  vy: number | null;
  /** Acceleration with gravity taken out, in g. */
  ax: number | null;
  ay: number | null;
  az: number | null;
  gyroZ: number | null;
  flowDx: number | null;
  flowDy: number | null;
  shutter: number | null;
  brightest: number | null;
  darkest: number | null;
  /** How often the firmware restarted the flow sensor. Only our firmware reports it. */
  flowRestarts: number | null;
  groundPhase?: number | null;
  launchPhase?: number | null;
  velocityError?: number | null;
  xyConflict?: number | null;
  xyLimited?: number | null;
  driftRoll?: number | null;
  /** How much the flow counts jump about. Only our firmware reports it. */
  flowNoise: number | null;
  flowRejects?: number | null;
  flowSoftened?: number | null;
  tofRejects?: number | null;
  tofAgeMs?: number | null;
  pidLimited?: number | null;
  flowCorrX?: number | null;
  flowCorrY?: number | null;
  tofCorrX?: number | null;
  tofCorrY?: number | null;
  pidIvz?: number | null;
  targetVz?: number | null;
};

export type HoldMode = "spot" | "laptop" | "speed" | "height";

/** The position hold worked out on this computer. */
export type LaptopHold = {
  positionP: number;
  positionI: number;
  positionD: number;
  speedP: number;
  speedI: number;
  speedD: number;
  limit: number;
  smoothing: number;
  stillBelow: number;
  pullBack: number;
  restartSeconds: number;
  farthest: number;
  scale: number;
  invert: boolean;
  useHeight: boolean;
  flatScale: number;
};

/** How it flies: metres, degrees and seconds. */
export type FlightOptions = {
  hold: HoldMode;
  takeoffHeight: number;
  gentleClimb: boolean;
  hoverTest: boolean;
  altitudeTest: boolean;
  landingSpeed: number;
  autoLandSeconds: number;
  trimForward: number;
  trimLeft: number;
  leanForward: number;
  leanLeft: number;
  steerLean: number;
  steerSpeed: number;
  turnSpeed: number;
  climbSpeed: number;
  returnAfterSteering: boolean;
  room: number;
  stepSpeed: number;
  arriveWithin: number;
  settleSeconds: number;
  sideSeconds: number;
  recordFlights: boolean;
  /** Lands when the floor is too dark for the optical flow. */
  landWhenDark: boolean;
  laptop: LaptopHold;
};

export type Rgb = [number, number, number];

export type LedOptions = {
  mode: "status" | "chosen" | "off";
  /** 0 to 1. */
  brightness: number;
  colours: Rgb[];
  blink: boolean;
  onMs: number;
  offMs: number;
};

export type LiteWingEvent = { number: number; seconds: number; text: string };

export type LiteWingSetting = {
  name: string;
  about: string;
  value: number | null;
  min: number | null;
  max: number | null;
};

export type GroundLine = { name: string; ok: boolean; detail: string };

/** What calibrating on the ground found. */
export type LiteWingGround = { busy: boolean; failed: string | null; lines: GroundLine[]; separated: GroundLine[] };

export type LiteWingCheck = { name: string; ok: boolean | null; detail: string };

/** One nudge of the held spot, as the drone faces: metres, and degrees counter-clockwise. */
export type LiteWingStep = { forward?: number; left?: number; up?: number; turn?: number };

export type LiteWingState = {
  searching: boolean;
  declined: boolean;
  host: string | null;
  connected: boolean;
  phase: LiteWingPhase;
  airborne: boolean;
  failsafeTripped: boolean;
  cutout: string | null;
  targetHeight: number;
  /** The spot being held, by the drone's own position estimate. */
  spot: { x: number; y: number; yaw: number } | null;
  /** Where the current or last flight took off from. */
  home: { x: number; y: number; yaw: number } | null;
  /** Where steps have asked the held spot to glide to, until it is there. */
  goal: { x: number; y: number; yaw: number } | null;
  /** How far from takeoff steps may go, in metres. */
  room: number;
  /** It got this far from takeoff, in metres, so it landed. */
  strayed: number | null;
  /** How far it is from that spot now, in metres. */
  offSpot: number | null;
  /** It drifted this far from its spot, so it stopped holding it and landed. */
  drifted: number | null;
  /** How far from its spot it may get before it lands, in metres. */
  fence: number;
  telemetry: LiteWingTelemetry;
  telemetryStreaming: boolean;
  settings: LiteWingSetting[];
  settingsRead: boolean;
  writesPending: number;
  lastWrite: { name: string; value: number; outcome: "applied" | "refused" | "noAnswer" } | null;
  roundTripMs: number | null;
  packetsReceived: number;
  badChecksums: number;
  recording: string | null;
  recordingNow: boolean;
  preflight: string | null;
  /** Everything checked before takeoff. `ok` is null when it cannot be told yet. */
  checks: LiteWingCheck[];
  /** The hover thrust sent after each restart of the drone, if one was chosen. */
  hoverThrust: number | null;
  console: string[];
  options: FlightOptions;
  leds: LedOptions;
  /** The LEDs this firmware says it drives, or null when it does not say. */
  ledCount: number | null;
  /** The motors are kept stopped, whatever is flown. */
  dryRun: boolean;
  /** It landed because the set flight time was up. */
  timeUp: boolean;
  /** It landed because the floor was too dark for the optical flow. */
  landedInDark: boolean;
  /** The floor is too dark for the optical flow right now, held by hand or flying. */
  tooDark: boolean;
  route: { done: number; sides: number } | null;
  /** The last route was given up because a side took too long. */
  routeAbandoned: boolean;
  /** What the drone was last asked to do: metres a second, degrees, degrees a second. */
  asked: {
    forward: number | null;
    left: number | null;
    leanForward: number | null;
    leanLeft: number | null;
    turn: number | null;
  };
  /** The position this computer works out from the raw flow. */
  laptopFallback?: boolean;
  reckoned: { x: number; y: number; vx: number; vy: number } | null;
  /** Null until a session is open. */
  ground: LiteWingGround | null;
  events: LiteWingEvent[];
};

export const settingValue = (state: LiteWingState, name: string) =>
  state.settings.find((setting) => setting.name === name)?.value ?? null;

/** Guards against anything that is not this backend's answer, such as another command's mock. */
export function isLiteWingState(value: unknown): value is LiteWingState {
  return typeof value === "object" && value !== null && "telemetryStreaming" in value && "options" in value && Array.isArray((value as LiteWingState).settings);
}

export function fixed(value: number | null, digits: number, unit = "") {
  return value === null ? "—" : `${value.toFixed(digits)}${unit}`;
}
