import type { NumberSpec } from "../../shared/forms/numberField";
import type { CalibrationLocation, HeuristicGesture, PointerMode, PointerSource, Recipe, RecipeAction, RecipeStage, ScreenAnchor } from "../../shared/protocol/events";

export const MAX_RECIPE_NAME_CHARS = 40;
export const MAX_STAGES = 6;

export type DeviceKind = "rotationKnob" | "horizontalFader" | "verticalFader" | "stepKnob";
export type Axis = "roll" | "pitch" | "yaw";
export type HoldKind = "stemButton" | "shake" | "shakeAlong" | "shakeVertical" | "shakeSideways" | "wiggle" | "hammer" | "swipeLeft" | "swipeRight" | "swipeUp" | "swipeDown" | "tap" | "doubleTap" | "rollClockwise" | "rollCounterClockwise" | "pitchUp" | "pitchDown";

export const DEVICE_KINDS: ReadonlyArray<{ kind: DeviceKind; label: string; summary: string }> = [
  { kind: "rotationKnob", label: "Rotation knob", summary: "Endless: every degree you turn changes the value." },
  { kind: "horizontalFader", label: "Horizontal fader", summary: "A slider with end stops; suits a yaw (left-right) movement." },
  { kind: "verticalFader", label: "Vertical fader", summary: "A slider with end stops; suits a pitch (up-down) movement." },
  { kind: "stepKnob", label: "Step knob", summary: "Moves in whole steps, like a detented dial." },
];

/** What a recipe can control. `scale` turns the engine's fraction of the range into the unit shown (points, percent, pixels). */
export const ACTIONS: ReadonlyArray<{ value: RecipeAction; label: string; unit: string; scale: number; trigger: boolean; summary: string }> = [
  { value: "volume", label: "Volume", unit: "pts", scale: 100, trigger: false, summary: "The system output volume. Shows the knob on screen while you use it." },
  { value: "brightness", label: "Brightness", unit: "%", scale: 100, trigger: false, summary: "Display brightness. On a Mac's built-in display it moves in one-percent steps; on a display macOS cannot set directly it presses the brightness keys (sixteenth steps), which needs Accessibility permission." },
  { value: "scroll", label: "Scroll", unit: "px", scale: 1000, trigger: false, summary: "Scrolls the window under the pointer. Turn one way to scroll down, the other to scroll up. A Mac needs Accessibility permission." },
  { value: "playPause", label: "Play / pause", unit: "", scale: 1, trigger: true, summary: "Presses the play/pause media key once each time your steps all hold. There is no wrist rotation: it is a button, not a dial." },
  { value: "nextTrack", label: "Next track", unit: "", scale: 1, trigger: true, summary: "Presses the next-track media key once each time your steps all hold." },
  { value: "previousTrack", label: "Previous track", unit: "", scale: 1, trigger: true, summary: "Presses the previous-track media key once each time your steps all hold." },
  { value: "mute", label: "Mute", unit: "", scale: 1, trigger: true, summary: "Toggles the system mute each time your steps all hold." },
  { value: "shortcut", label: "Keyboard shortcut", unit: "", scale: 1, trigger: true, summary: "Presses a keyboard shortcut once each time your steps all hold, so a gesture can do anything a key can. A Mac needs Accessibility permission." },
  { value: "pointer", label: "Mouse pointer", unit: "px", scale: 1, trigger: false, summary: "Your hand moves the mouse pointer while your steps hold: point your forearm left and right, raise and lower your hand. A quick pinch clicks; a pinch held presses the button for dragging, and the release lets go. A Mac needs Accessibility permission." },
];

/** A pointer recipe ends with the pointer step instead of a wrist rotation, and has no virtual device. */
export function isPointer(action: RecipeAction): boolean {
  return action === "pointer";
}

export type PointerStage = Extract<RecipeStage, { kind: "pointer" }>;

export const POINTER_SPEED_SPEC: NumberSpec = {
  label: "Speed", unit: "px/°", min: 1, max: 200, step: 1, defaultValue: 25,
  description: "How far the pointer moves for each degree you move your hand at a steady pace. Slow movement moves it less, for precision; fast movement more",
};

export const HEAD_RANGE_ACROSS_SPEC: NumberSpec = {
  label: "Head range across", unit: "°", min: 5, max: 180, step: 1, defaultValue: 40,
  description: "How far you turn your head, left to right, to take the pointer from one side of the screen to the other",
};

export const HEAD_RANGE_UP_SPEC: NumberSpec = {
  label: "Head range up and down", unit: "°", min: 5, max: 180, step: 1, defaultValue: 25,
  description: "How far you look up and down to take the pointer from the top of the screen to the bottom",
};

export const POINTER_LOOKBACK_SPEC: NumberSpec = {
  label: "Click look-back", unit: "ms", min: 0, max: 1500, step: 50, defaultValue: 400,
  description: "When a pinch is detected, the pointer goes back to where it was this long before, so the click lands where you were pointing and not where the pinch nudged it. About the model's delay; 0 switches it off",
};

/** The pointer step of a recipe, or a fresh one with the pinch labels. */
export function pointerStage(recipe: Recipe): PointerStage {
  const found = recipe.stages.find((stage): stage is PointerStage => stage.kind === "pointer");
  return found ?? {
    kind: "pointer",
    pixelsPerDegree: POINTER_SPEED_SPEC.defaultValue,
    pressLabel: "pinch_in",
    holdLabel: "pinch_hold",
    releaseLabel: "pinch_out",
    lookbackMs: POINTER_LOOKBACK_SPEC.defaultValue,
    mode: "trackpad",
  };
}

/** What can move the pointer, for the recipe editor. */
export const POINTER_SOURCES: ReadonlyArray<{ value: PointerSource; label: string; detail: string }> = [
  { value: "watch", label: "Hand", detail: "Point your forearm left and right to move the pointer across, and raise or lower your hand to move it up and down; rolling the wrist does not move it. Which way is up depends on Settings → Watch orientation (which wrist, and which side the crown is on)." },
  { value: "head", label: "Head", detail: "Turn your head left and right to move the pointer across, and look up and down to move it up and down. It needs the headphones connected; the watch still switches pointer mode on and off and clicks with a pinch. Set how far you turn your head to cross the screen below, or calibrate it; if the pointer goes the wrong way, reverse that direction." },
];

/** The ways the hand can move the pointer, for the recipe editor. */
export const POINTER_MODES: ReadonlyArray<{ value: PointerMode; label: string; detail: string }> = [
  {
    value: "trackpad",
    label: "Trackpad",
    detail: "Moves the pointer only with your palm facing down. Turn the palm to the side to lift, move your arm back or rest it, and turn it down again to carry on.",
  },
  { value: "mouse", label: "Mouse", detail: "Your hand always moves the pointer while pointer mode is on." },
];

/** The model labels a step needs. */
export function stageLabels(stage: RecipeStage): string[] {
  switch (stage.kind) {
    case "model":
      return [stage.label];
    case "modelPair":
      return [stage.startLabel, stage.endLabel];
    case "pointer":
      return [stage.pressLabel, stage.holdLabel, stage.releaseLabel];
    default:
      return [];
  }
}

/** Why a pointer step's labels cannot be saved, or null. The backend checks the same things. */
export function pointerLabelsProblem(stage: Pick<PointerStage, "pressLabel" | "holdLabel" | "releaseLabel">): string | null {
  if (![stage.pressLabel, stage.holdLabel, stage.releaseLabel].every(isValidLabel)) {
    return "Each click label needs lowercase letters, digits and underscores, starting with a letter.";
  }
  if (stage.pressLabel === stage.releaseLabel) return "The press and release labels must be different.";
  return null;
}

/** Whether a recipe has a step that needs this model label. */
export function recipeUsesLabel(recipe: Recipe, label: string): boolean {
  return recipe.stages.some((stage) => stageLabels(stage).includes(label));
}

/** A trigger fires once when its steps all hold, instead of following your wrist. It has no wrist rotation or device. */
export function isTrigger(action: RecipeAction): boolean {
  return actionInfo(action).trigger;
}

export function actionInfo(action: RecipeAction) {
  return ACTIONS.find((candidate) => candidate.value === action) ?? ACTIONS[0];
}

export const AXES: ReadonlyArray<{ value: Axis; label: string }> = [
  { value: "roll", label: "Roll" },
  { value: "pitch", label: "Pitch" },
  { value: "yaw", label: "Yaw" },
];

export const HOLDS: ReadonlyArray<{ value: HoldKind; label: string }> = [
  { value: "stemButton", label: "Hold STEM button" },
  { value: "shake", label: "Shake wrist (any direction)" },
  { value: "shakeVertical", label: "Shake up and down" },
  { value: "shakeSideways", label: "Shake side to side" },
  { value: "shakeAlong", label: "Shake along the forearm" },
  { value: "wiggle", label: "Wiggle wrist (twist back and forth)" },
  { value: "hammer", label: "Hammer on palm" },
  { value: "swipeLeft", label: "Swipe left" },
  { value: "swipeRight", label: "Swipe right" },
  { value: "swipeUp", label: "Swipe up" },
  { value: "swipeDown", label: "Swipe down" },
  { value: "tap", label: "Tap watch" },
  { value: "doubleTap", label: "Double-tap watch" },
  { value: "rollClockwise", label: "Roll wrist clockwise" },
  { value: "rollCounterClockwise", label: "Roll wrist counter-clockwise" },
  { value: "pitchUp", label: "Pitch hand up" },
  { value: "pitchDown", label: "Pitch hand down" },
];

/** The built-in gesture switch a hold step depends on, or null for the STEM button (which has none). */
export function heuristicOf(hold: HoldKind): HeuristicGesture | null {
  if (hold === "stemButton") return null;
  if (hold.startsWith("shake")) return "shake";
  if (hold === "wiggle") return "wiggle";
  if (hold === "hammer") return "hammer";
  if (hold.startsWith("swipe")) return "swipe";
  if (hold === "tap" || hold === "doubleTap") return "tap";
  if (hold.startsWith("roll")) return "roll";
  return "pitch";
}

/** The built-in gestures a recipe uses that are switched off, so it can never fire. */
export function offGesturesUsed(recipe: Recipe, enabled: Record<HeuristicGesture, boolean>): HeuristicGesture[] {
  const used = recipe.stages.flatMap((stage) => {
    if (stage.kind !== "hold") return [];
    const gesture = heuristicOf(stage.hold);
    return gesture !== null && enabled[gesture] === false ? [gesture] : [];
  });
  return [...new Set(used)];
}

/** A shake, swipe, tap, roll or pitch is over in a moment, unlike a held button. */
export function isMomentary(hold: HoldKind): boolean {
  return hold !== "stemButton";
}

/** A step that is over in a moment: it presses a button, or switches a dial on and off. */
export function isMomentaryStage(stage: RecipeStage): boolean {
  return (stage.kind === "hold" && isMomentary(stage.hold)) || ((stage.kind === "model" || stage.kind === "camera") && stage.hold === "oneShot");
}

export const MAX_LABEL_CHARS = 48;
const LABEL_PATTERN = /^[a-z][a-z0-9_]*$/;

/** The same shape a model label has everywhere: a lowercase slug. */
export function isValidLabel(label: string): boolean {
  return label.length <= MAX_LABEL_CHARS && LABEL_PATTERN.test(label);
}

/**
 * The gestures a recipe can use: all of them. In a dial recipe a momentary one (a shake, a double tap) is a switch: it
 * turns the dial on, and the next one turns it off. `trigger` is kept for callers that list them per kind of action.
 */
export function holdsFor(_trigger: boolean) {
  return HOLDS;
}

export const DEAD_ZONE_SPEC: NumberSpec = {
  label: "Dead zone", unit: "°", min: 0, max: 89, step: 0.5, defaultValue: 3,
  description: "Turning less than this from where you started does nothing",
};

/**
 * Each device has up to two numbers. They are shown in the unit of what the recipe controls (volume points,
 * brightness percent, scroll pixels) rather than the engine's fractions of the range, so the form speaks the same
 * units as the thing being changed. Degrees are the same for every action.
 */
export interface DeviceSpecs {
  a: NumberSpec;
  b: NumberSpec | null;
}

function scaled(spec: NumberSpec, action: RecipeAction): NumberSpec {
  const { unit, scale } = actionInfo(action);
  const factor = scale / 100;
  return {
    ...spec,
    unit: spec.unit?.replace("pts", unit),
    min: spec.min * factor,
    max: spec.max * factor,
    step: spec.step * factor,
    defaultValue: spec.defaultValue * factor,
  };
}

export function deviceSpecs(kind: DeviceKind, action: RecipeAction = "volume"): DeviceSpecs {
  switch (kind) {
    case "rotationKnob":
      return {
        a: scaled({ label: "Sensitivity", unit: "pts/°", min: 0.01, max: 5, step: 0.01, defaultValue: 1 / 3, description: "How much it changes per degree you turn" }, action),
        b: null,
      };
    case "horizontalFader":
    case "verticalFader":
      return {
        a: { label: "Travel", unit: "°", min: 1, max: 180, step: 1, defaultValue: 45, description: "How far to turn each way to reach the end of the slider" },
        b: scaled({ label: "Range", unit: "pts", min: 1, max: 100, step: 1, defaultValue: 50, description: "How much it changes from the middle to either end" }, action),
      };
    case "stepKnob":
      return {
        a: { label: "Degrees per step", unit: "°", min: 1, max: 180, step: 1, defaultValue: 15, description: "How far to turn for one step" },
        b: scaled({ label: "Per step", unit: "pts", min: 1, max: 100, step: 1, defaultValue: 5, description: "How much each step changes" }, action),
      };
  }
}

export interface DeviceNumbers {
  a: number;
  b: number;
}

/** The two numbers shown for a device, in the action's unit. A knob has only one. */
export function deviceNumbers(device: Recipe["device"], action: RecipeAction = "volume"): DeviceNumbers {
  const n = (key: string) => Number(device[key]);
  const { scale } = actionInfo(action);
  switch (device.kind) {
    case "rotationKnob":
      return { a: n("fractionPerDegree") * scale, b: 0 };
    case "horizontalFader":
    case "verticalFader":
      return { a: n("travelDegrees"), b: n("fractionPerTravel") * scale };
    case "stepKnob":
      return { a: n("degreesPerStep"), b: n("fractionPerStep") * scale };
  }
}

export function defaultNumbers(kind: DeviceKind, action: RecipeAction = "volume"): DeviceNumbers {
  const specs = deviceSpecs(kind, action);
  return { a: specs.a.defaultValue, b: specs.b?.defaultValue ?? 0 };
}

/** The device as the backend stores it, from the numbers shown in the form. */
export function buildDevice(kind: DeviceKind, { a, b }: DeviceNumbers, action: RecipeAction = "volume"): Recipe["device"] {
  const { scale } = actionInfo(action);
  switch (kind) {
    case "rotationKnob":
      return { kind, fractionPerDegree: a / scale };
    case "horizontalFader":
    case "verticalFader":
      return { kind, travelDegrees: a, fractionPerTravel: b / scale };
    case "stepKnob":
      return { kind, degreesPerStep: a, fractionPerStep: b / scale };
  }
}

export function deviceLabel(kind: string): string {
  return DEVICE_KINDS.find((device) => device.kind === kind)?.label.toLowerCase() ?? kind;
}

function stageLabel(stage: RecipeStage, locationName: (id: string) => string, gestureName: (id: string) => string): string {
  switch (stage.kind) {
    case "headAt":
      return `Look at ${locationName(stage.location)}`;
    case "hold":
      return HOLDS.find((hold) => hold.value === stage.hold)?.label ?? stage.hold;
    case "modelPair":
      return `${stage.startLabel} to grab, ${stage.endLabel} to release`;
    case "model":
      return `Model “${stage.label}”${stage.hold === "oneShot" ? " (once)" : ""}`;
    case "camera":
      return `Camera “${gestureName(stage.gesture)}”${stage.hold === "oneShot" ? " (once)" : ""}`;
    case "drive":
      return `${AXES.find((axis) => axis.value === stage.axis)?.label ?? stage.axis} wrist`;
    case "pointer":
      return `${stage.source !== "head" ? "Hand moves the pointer" : stage.ownPointer ? "Head moves the app's own pointer" : "Head moves the pointer"} (${stage.pressLabel} then ${stage.releaseLabel} clicks, ${stage.holdLabel} drags)`;
  }
}

/** "Look at Top right → Pinch and hold → Roll wrist → rotation knob → Volume" */
export function describeRecipe(recipe: Recipe, locationName: (id: string) => string, gestureName: (id: string) => string = (id) => id): string {
  return [
    ...recipe.stages.map((stage) => stageLabel(stage, locationName, gestureName)),
    ...(isTrigger(recipe.action) || isPointer(recipe.action) ? [] : [deviceLabel(recipe.device.kind)]),
    recipe.action === "shortcut" && recipe.keys ? `Press ${recipe.keys}` : actionInfo(recipe.action).label,
  ].join(" → ") + (recipe.apps && recipe.apps.length > 0 ? ` (only in ${recipe.apps.join(", ")})` : "");
}

export type LeadingStage = Exclude<RecipeStage, { kind: "drive" } | { kind: "pointer" }>;

/** The steps before the wrist rotation or pointer step, which every continuous recipe ends with. */
export function leadingStages(recipe: Recipe): LeadingStage[] {
  return recipe.stages.filter((stage): stage is LeadingStage => stage.kind !== "drive" && stage.kind !== "pointer");
}

export function driveStage(recipe: Recipe): Extract<RecipeStage, { kind: "drive" }> {
  const drive = recipe.stages.find((stage): stage is Extract<RecipeStage, { kind: "drive" }> => stage.kind === "drive");
  return drive ?? { kind: "drive", axis: "roll", deadZoneDegrees: DEAD_ZONE_SPEC.defaultValue, invert: false };
}

/** A blank recipe to start from: look at the first location you added, then roll. Off until you switch it on. */
export function blankRecipe(locations: CalibrationLocation[], kind: DeviceKind = "rotationKnob"): Recipe {
  const first = locations.find((location) => !location.builtin) ?? locations[0];
  return {
    id: "",
    name: "",
    enabled: false,
    action: "volume",
    stages: [
      ...(first ? [{ kind: "headAt", location: first.id } as const] : []),
      { kind: "drive", axis: "roll", deadZoneDegrees: DEAD_ZONE_SPEC.defaultValue, invert: false },
    ],
    device: buildDevice(kind, defaultNumbers(kind)),
  };
}

const sameStage = (a: RecipeStage, b: RecipeStage) => JSON.stringify(a) === JSON.stringify(b);

/** Why this chain of steps cannot be saved, or null. The backend checks the same things. */
export function chainProblem(leading: RecipeStage[], locations: CalibrationLocation[], trigger = false, pointer = false): string | null {
  const pairs = leading.filter((s) => s.kind === "modelPair");
  if (pointer && leading.length === 0) return "Add a step that switches pointer mode on, such as a snap: without one your hand would move the pointer whenever the watch is connected.";
  if (pointer && pairs.length > 0) return "The pointer clicks with its own pinch labels, so it cannot have a grab/release pair. Remove it.";
  if (pairs.length > 1 || (trigger && pairs.length > 0)) return "Use one grab/release pair with a continuous control.";
  if (pairs.some((p) => !isValidLabel(p.startLabel) || !isValidLabel(p.endLabel) || p.startLabel === p.endLabel)) return "Choose two different valid model labels for grab and release.";
  if (trigger && leading.length === 0) return "Add at least one step: something has to start it.";
  if (leading.some((stage) => stage.kind === "model" && !isValidLabel(stage.label))) {
    return "A model step needs a label: lowercase letters, digits and underscores, starting with a letter.";
  }
  if (leading.some((stage) => stage.kind === "camera" && stage.gesture.trim() === "")) {
    return "A camera step needs a gesture from the Gesture library.";
  }
  if (pairs.length > 0 && leading.some(isMomentaryStage)) {
    return "A grab/release pair already says when the dial is on, so it cannot be combined with a shake, swipe, tap, roll, pitch, wiggle, hammer or one-shot step. Remove one of them.";
  }
  const limit = trigger ? MAX_STAGES : MAX_STAGES - 1;
  if (leading.length > limit) return `A recipe can have at most ${limit} steps${trigger ? "" : " before the wrist rotation"}.`;
  for (const [index, stage] of leading.entries()) {
    if (leading.slice(0, index).some((earlier) => sameStage(earlier, stage))) {
      return "The same step is used twice. Remove one of them.";
    }
    if (stage.kind === "headAt" && !locations.some((location) => location.id === stage.location)) {
      return "A step looks at a location that no longer exists. Pick another.";
    }
  }
  return null;
}

const SHORTCUT_MODIFIERS: Record<string, string> = { cmd: "cmd", command: "cmd", meta: "cmd", super: "cmd", win: "cmd", ctrl: "ctrl", control: "ctrl", alt: "alt", option: "alt", opt: "alt", shift: "shift" };
const SHORTCUT_NAMED = ["space", "enter", "tab", "escape", "backspace", "delete", "left", "right", "up", "down", "home", "end", "pageup", "pagedown"];
const TYPING_KEYS = ["space", "enter", "tab", "backspace", "delete"];
export const MAX_KEYS_CHARS = 40;

/** Why these keys cannot be a recipe's shortcut, or null. The backend checks the same things (`system_control::KeyCombo`). */
export function shortcutProblem(keys: string): string | null {
  const parts = keys.split("+").map((part) => part.trim().toLowerCase());
  if (keys.trim() === "") return "Type the shortcut, such as cmd+shift+4.";
  if (keys.length > MAX_KEYS_CHARS) return `Too long: the maximum is ${MAX_KEYS_CHARS} characters.`;
  const modifiers = new Set<string>();
  let key: string | null = null;
  for (const part of parts) {
    const modifier = SHORTCUT_MODIFIERS[part];
    if (modifier) {
      if (modifiers.has(modifier)) return `“${part}” is there twice.`;
      modifiers.add(modifier);
      continue;
    }
    if (key !== null) return "A shortcut has one key after its modifiers, as in cmd+shift+k.";
    const named = part === "return" ? "enter" : part === "esc" ? "escape" : part;
    if (part === "") return "A shortcut needs a key, as in cmd+shift+k.";
    if (!/^[a-z0-9]$/.test(part) && !/^f([1-9]|1[0-2])$/.test(part) && !SHORTCUT_NAMED.includes(named)) {
      return `“${part}” is not a key this app can press: use a letter, a digit, f1 to f12, or one of ${SHORTCUT_NAMED.join(", ")}.`;
    }
    key = named;
  }
  if (key === null) return "A shortcut needs a key, as in cmd+shift+k.";
  const types = /^[a-z0-9]$/.test(key) || TYPING_KEYS.includes(key);
  if (types && !["cmd", "ctrl", "alt"].some((modifier) => modifiers.has(modifier))) {
    return "Add cmd, ctrl or alt: that key alone would type into whatever has the keyboard.";
  }
  return null;
}

export const MAX_APPS = 8;
export const MAX_APP_NAME_CHARS = 60;

/** The app names in what was typed: separated by commas, blanks dropped. */
export function parseApps(text: string): string[] {
  return text.split(",").map((app) => app.trim()).filter((app) => app !== "");
}

/** Why these apps cannot be saved, or null. The backend checks the same things. */
export function appsProblem(apps: string[]): string | null {
  if (apps.length > MAX_APPS) return `Name at most ${MAX_APPS} apps.`;
  if (apps.some((app) => app.length > MAX_APP_NAME_CHARS)) return `An app's name can be at most ${MAX_APP_NAME_CHARS} characters.`;
  const seen = new Set<string>();
  for (const app of apps) {
    const key = app.toLowerCase();
    if (seen.has(key)) return `“${app}” is there twice.`;
    seen.add(key);
  }
  return null;
}

export function nameProblem(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return "Give the recipe a name.";
  if (trimmed.length > MAX_RECIPE_NAME_CHARS) return `Too long: the maximum is ${MAX_RECIPE_NAME_CHARS} characters.`;
  return null;
}

/** Pointer mode as a ready-to-edit recipe: snap to switch it on, the hand moves the pointer, pinches click and drag. */
export function snapPointerRecipe(locations: CalibrationLocation[]): Recipe {
  return {
    ...blankRecipe(locations),
    name: "Snap for the mouse pointer",
    action: "pointer",
    stages: [
      { kind: "model", label: "snap_fingers", hold: "oneShot" },
      pointerStage({ ...blankRecipe(locations), stages: [] }),
    ],
  };
}

/** Ready-to-edit original interaction. Saving never enables it or changes active models. */
export function pinchVolumeRecipe(locations: CalibrationLocation[]): Recipe {
  const target = locations.find((l) => l.id === "topRight") ?? locations.find((l) => !l.builtin);
  return {
    ...blankRecipe(locations), name: "Pinch volume knob",
    stages: [
      { kind: "headAt", location: target?.id ?? "topRight" },
      { kind: "modelPair", startLabel: "pinch_in", endLabel: "pinch_out" },
      { kind: "drive", axis: "roll", deadZoneDegrees: 1, invert: false },
    ],
  };
}

/** The nine places a recipe's overlay can be shown, in reading order. */
export const SCREEN_ANCHORS: { value: ScreenAnchor; label: string }[] = [
  { value: "topLeft", label: "Top left" },
  { value: "top", label: "Top" },
  { value: "topRight", label: "Top right" },
  { value: "left", label: "Left" },
  { value: "center", label: "Center" },
  { value: "right", label: "Right" },
  { value: "bottomLeft", label: "Bottom left" },
  { value: "bottom", label: "Bottom" },
  { value: "bottomRight", label: "Bottom right" },
];

/** Whether this action shows a knob or slider on screen while it runs. */
export function showsOverlay(action: RecipeAction): boolean {
  return action === "volume" || action === "brightness";
}

/**
 * The screen position a location's id names, as the app reads it (`automation::ScreenAnchor::for_location`): `topLeft`,
 * `bottom_right`, `leftEdge`, `center`. `null` when it names none, or names both top and bottom (or left and right).
 */
export function anchorForLocation(id: string): ScreenAnchor | null {
  const words = id.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase().split(/[^a-z]+/).filter(Boolean);
  const has = (word: string) => words.includes(word);
  const middle = has("center") || has("centre") || has("middle");
  if ((has("top") && has("bottom")) || (has("left") && has("right"))) return null;
  const row = has("top") ? 0 : has("bottom") ? 2 : null;
  const column = has("left") ? 0 : has("right") ? 2 : null;
  if (row === null && column === null && !middle) return null;
  return SCREEN_ANCHORS[(row ?? 1) * 3 + (column ?? 1)].value;
}

/** Where the recipe with these steps shows its overlay when it names no place itself: where it is looked at, else the top right. */
export function lookedAtAnchor(stages: RecipeStage[]): ScreenAnchor {
  for (const stage of stages) {
    if (stage.kind === "headAt") {
      const anchor = anchorForLocation(stage.location);
      if (anchor !== null) return anchor;
    }
  }
  return "topRight";
}

export function anchorLabel(anchor: ScreenAnchor): string {
  return SCREEN_ANCHORS.find((a) => a.value === anchor)?.label ?? anchor;
}
