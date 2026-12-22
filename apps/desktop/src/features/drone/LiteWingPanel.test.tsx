import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LiteWingState } from "./liteWing";
import { LiteWingPanel } from "./LiteWingPanel";
import { add, readPad, stick } from "./liteWingSteering";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const onGround: LiteWingState = {
  searching: false,
  declined: false,
  host: "192.168.1.14",
  connected: true,
  phase: "disarmed",
  airborne: false,
  failsafeTripped: false,
  cutout: null,
  targetHeight: 0,
  spot: null,
  home: null,
  goal: null,
  room: 1,
  strayed: null,
  offSpot: null,
  drifted: null,
  fence: 0.5,
  telemetry: {
    battery: 4.05,
    height: 0.03,
    range: 0.03,
    x: 0.1,
    y: -0.2,
    climb: 0,
    roll: 0.4,
    pitch: 1.2,
    yaw: 3,
    flowQuality: 58,
    motors: [0, 0, 0, 0],
    thrust: 0,
    vx: 0,
    vy: 0,
    ax: 0.01,
    ay: 0,
    az: 0,
    gyroZ: 0.1,
    flowDx: 1,
    flowDy: -2,
    shutter: 400,
    brightest: 120,
    darkest: 30,
    flowRestarts: 0,
    flowNoise: 1.5,
  },
  telemetryStreaming: true,
  settings: [
    { name: "stabilizer.estimator", about: "State estimator", value: 2, min: null, max: null },
    { name: "posCtlPid.thrustBase", about: "Motor power for a steady hover", value: 36000, min: 20000, max: 50000 },
    { name: "motion.disable", about: "Flow off", value: 0, min: 0, max: 1 },
    { name: "motion.restart", about: "Restart the flow", value: 0, min: 0, max: 1 },
    { name: "range.disable", about: "Distance off", value: null, min: 0, max: 1 },
  ],
  settingsRead: true,
  writesPending: 0,
  lastWrite: null,
  roundTripMs: 8,
  packetsReceived: 100,
  badChecksums: 0,
  recording: null,
  recordingNow: false,
  preflight: null,
  checks: [
    { name: "Link", ok: true, detail: "answering" },
    { name: "Battery", ok: true, detail: "4.05 V" },
  ],
  hoverThrust: null,
  console: [],
  options: {
    hold: "spot",
    takeoffHeight: 0.3,
    gentleClimb: false,
    hoverTest: false,
    altitudeTest: false,
    landingSpeed: 0.25,
    autoLandSeconds: 0,
    trimForward: 0,
    trimLeft: 0,
    leanForward: 0,
    leanLeft: 0,
    steerLean: 4,
    steerSpeed: 0.3,
    turnSpeed: 45,
    climbSpeed: 0.25,
    returnAfterSteering: false,
    room: 1,
    stepSpeed: 0.2,
    arriveWithin: 0.1,
    settleSeconds: 0.5,
    sideSeconds: 60,
    recordFlights: true,
    landWhenDark: true,
    laptop: {
      positionP: 1, positionI: 0.03, positionD: 0, speedP: 0.7, speedI: 0.01, speedD: 0, limit: 0.3, smoothing: 0.85,
      stillBelow: 0.005, pullBack: 0.004, restartSeconds: 90, farthest: 2, scale: 1, invert: false, useHeight: true, flatScale: 4.4,
    },
  },
  leds: { mode: "status", brightness: 0.3, colours: [[0, 120, 255], [0, 120, 255], [0, 120, 255], [0, 120, 255]], blink: false, onMs: 500, offMs: 500 },
  ledCount: 4,
  dryRun: false,
  timeUp: false,
  landedInDark: false,
  tooDark: false,
  route: null,
  routeAbandoned: false,
  asked: { forward: null, left: null, leanForward: null, leanLeft: null, turn: null },
  reckoned: null,
  ground: { busy: false, failed: null, lines: [], separated: [] },
  events: [],
};

async function show(state: Partial<LiteWingState>) {
  const full = { ...onGround, ...state };
  invoke.mockImplementation(() => Promise.resolve(full));
  render(<LiteWingPanel />);
  await act(async () => { await Promise.resolve(); });
  return full;
}

const open = (title: string) => fireEvent.click(screen.getByText(title));
const sent = (command: string) => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);

const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;

beforeEach(() => {
  invoke.mockReset();
  Object.defineProperty(window, "__TAURI_INTERNALS__", { configurable: true, value: {} });
});

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
});

describe("LiteWingPanel", () => {
  it("calibrates on the ground, then offers to measure it turned round", async () => {
    await show({});
    expect(screen.queryByRole("button", { name: /turned it round/ })).toBeNull();
    fireEvent.click(button("Calibrate"));
    expect(sent("litewing_calibrate")).toEqual([{ turnedRound: false }]);
    cleanup();

    await show({ ground: { busy: false, failed: null, lines: [{ name: "Tilt", ok: false, detail: "5.0° nose up" }], separated: [] } });
    expect(screen.getByRole("listitem", { name: "Tilt: look at this, 5.0° nose up" })).toBeTruthy();
    fireEvent.click(button("I turned it round: measure again"));
    expect(sent("litewing_calibrate")).toContainEqual({ turnedRound: true });
  });

  it("cannot calibrate while measuring, and says why it failed", async () => {
    await show({ ground: { busy: true, failed: null, lines: [], separated: [] } });
    expect(button("Measuring: keep it still…").disabled).toBe(true);
    cleanup();
    await show({ settingsRead: false });
    expect(button("Calibrate").disabled).toBe(true);
    cleanup();
    await show({ ground: { busy: false, failed: "it moved", lines: [], separated: [] } });
    expect(screen.getByRole("alert").textContent).toContain("it moved");
  });

  it("shows the connection, telemetry and a ready Take off", async () => {
    await show({});
    expect(screen.getByText("On the ground · 192.168.1.14 · 8 ms")).toBeTruthy();
    expect(within(screen.getByRole("group", { name: "Battery" })).getByText("4.05 V")).toBeTruthy();
    expect(within(screen.getByRole("group", { name: "Roll, pitch" })).getByText("0.4°, 1.2°")).toBeTruthy();
    expect(button("Take off the LiteWing").disabled).toBe(false);
    expect(button("Land the LiteWing").disabled).toBe(true);
    expect(button("Emergency stop: cut the LiteWing motors").disabled).toBe(false);
  });

  it("keeps the emergency stop live whenever a session is open, and only then", async () => {
    await show({ connected: false });
    expect(button("Emergency stop: cut the LiteWing motors").disabled).toBe(false);
    cleanup();
    await show({ searching: true, connected: false, host: null });
    expect(button("Emergency stop: cut the LiteWing motors").disabled).toBe(true);
  });

  it("checks in with the backend so the failsafe stays quiet", async () => {
    await show({});
    expect(invoke).toHaveBeenCalledWith("litewing_heartbeat");
  });

  it("says why it may not take off, and blocks the button", async () => {
    await show({ preflight: "battery 3.60 V is below 3.8 V: charge it" });
    expect(screen.getByRole("status").textContent).toContain("battery 3.60 V");
    expect(button("Take off the LiteWing").disabled).toBe(true);
  });

  it("takes off, and offers Land and Stop while flying", async () => {
    await show({});
    fireEvent.click(button("Take off the LiteWing"));
    expect(invoke).toHaveBeenCalledWith("litewing_take_off", undefined);
    cleanup();
    await show({ phase: "flying", airborne: true, targetHeight: 0.3 });
    expect(button("Land the LiteWing").disabled).toBe(false);
    expect(button("Emergency stop: cut the LiteWing motors").disabled).toBe(false);
    expect(button("Take off the LiteWing").disabled).toBe(true);
    fireEvent.click(button("Emergency stop: cut the LiteWing motors"));
    expect(invoke).toHaveBeenCalledWith("litewing_stop", undefined);
  });

  it("writes a setting only within its range", async () => {
    await show({});
    open("Tuning");
    const input = screen.getByLabelText("New posCtlPid.thrustBase") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "60000" } });
    expect(button("Set posCtlPid.thrustBase").disabled).toBe(true);
    fireEvent.change(input, { target: { value: "37000" } });
    fireEvent.click(button("Set posCtlPid.thrustBase"));
    expect(invoke).toHaveBeenCalledWith("litewing_set_setting", { name: "posCtlPid.thrustBase", value: 37000 });
    expect(screen.queryByLabelText("New stabilizer.estimator")).toBeNull();
  });

  it("reports how the last change went", async () => {
    await show({ lastWrite: { name: "posCtlPid.thrustBase", value: 37000, outcome: "applied" } });
    open("Tuning");
    expect(screen.getByText("posCtlPid.thrustBase = 37000: applied")).toBeTruthy();
  });

  it("shows the spot it holds and how far off it is", async () => {
    await show({ phase: "flying", airborne: true, targetHeight: 0.3, spot: { x: 0.1, y: -0.2, yaw: 3 }, offSpot: 0.072 });
    expect(within(screen.getByRole("group", { name: "Holding spot" })).getByText("0.10, -0.20 m")).toBeTruthy();
    expect(within(screen.getByRole("group", { name: "Off the spot" })).getByText("7 cm")).toBeTruthy();
  });

  it("explains a landing after drifting too far", async () => {
    await show({ drifted: 1.23 });
    expect(screen.getByRole("alert").textContent).toContain("1.23 m from its spot, past the 0.5 m fence");
  });

  it("shows the fence and changes it", async () => {
    await show({});
    const fence = within(screen.getByRole("group", { name: "Fence" }));
    expect(fence.getByRole("button", { name: "0.5 m" }).getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(fence.getByRole("button", { name: "0.3 m" }));
    expect(invoke).toHaveBeenCalledWith("litewing_set_fence", { metres: 0.3 });
  });

  it("explains a motor cut", async () => {
    await show({ cutout: "tilted 34°" });
    expect(screen.getByText("Motors cut: tilted 34°.")).toBeTruthy();
  });

  it("ignores an answer that is not the LiteWing's", async () => {
    invoke.mockImplementation(() => Promise.resolve({ phase: "disconnected" }));
    render(<LiteWingPanel />);
    await act(async () => { await Promise.resolve(); });
    expect(screen.getByText("Only available in the desktop app")).toBeTruthy();
  });

  it("lists what is ready and what is not", async () => {
    await show({
      preflight: "battery 3.73 V is below 3.9 V",
      checks: [
        { name: "Link", ok: true, detail: "answering" },
        { name: "Battery", ok: false, detail: "battery 3.73 V is below 3.9 V" },
        { name: "Level", ok: null, detail: "" },
      ],
    });
    const items = within(screen.getByRole("list", { name: "Ready to fly" })).getAllByRole("listitem");
    expect(items.map((item) => item.getAttribute("aria-label"))).toEqual([
      "Link: ready, answering",
      "Battery: not ready, battery 3.73 V is below 3.9 V",
      "Level: not known yet",
    ]);
  });

  it("puts the checklist away in the air", async () => {
    await show({ phase: "flying", airborne: true });
    expect(screen.queryByRole("list", { name: "Ready to fly" })).toBeNull();
  });

  it("keeps a hover thrust for every restart, within the setting's range, and stops", async () => {
    await show({});
    const input = screen.getByLabelText("Hover thrust to keep") as HTMLInputElement;
    expect(input.value).toBe("33000");
    fireEvent.change(input, { target: { value: "60000" } });
    expect(button("Keep it").disabled).toBe(true);
    fireEvent.change(input, { target: { value: "32500" } });
    fireEvent.click(button("Keep it"));
    expect(invoke).toHaveBeenCalledWith("litewing_keep_hover_thrust", { value: 32500 });
    cleanup();
    await show({ hoverThrust: 32500 });
    fireEvent.click(button("Stop keeping it"));
    expect(invoke).toHaveBeenCalledWith("litewing_keep_hover_thrust", { value: null });
  });

  it("draws the map once there is a position, and says so when there is none", async () => {
    await show({});
    expect(screen.getByRole("img", { name: /^Map from above/ })).toBeTruthy();
    cleanup();
    await show({ telemetry: { ...onGround.telemetry, x: null, y: null } });
    expect(screen.queryByRole("img", { name: /^Map from above/ })).toBeNull();
    expect(screen.getByText("No position yet")).toBeTruthy();
  });

  const flying: Partial<LiteWingState> = { phase: "flying", airborne: true, targetHeight: 0.3, spot: { x: 0.1, y: -0.2, yaw: 0 }, home: { x: 0.1, y: -0.2, yaw: 0 } };
  const steps = () => invoke.mock.calls.filter(([command]) => command === "litewing_step").map(([, args]) => args.step);

  it("moves the held spot one step per button press", async () => {
    await show(flying);
    fireEvent.click(button("One step a press"));
    fireEvent.click(button("Step forward 10 cm"));
    fireEvent.click(button("Step right 10 cm"));
    fireEvent.click(button("Step up 5 cm"));
    fireEvent.click(button("Turn left 15 degrees"));
    expect(steps()).toEqual([{ forward: 0.1 }, { left: -0.1 }, { up: 0.05 }, { turn: 15 }]);
  });

  it("steps with the keys, once per press, and not while typing or with a shortcut", async () => {
    await show(flying);
    fireEvent.click(button("One step a press"));
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    fireEvent.keyDown(window, { key: "ArrowLeft", repeat: true });
    fireEvent.keyDown(window, { key: "D" });
    fireEvent.keyDown(window, { key: "s", metaKey: true });
    fireEvent.keyDown(screen.getByLabelText("Hover thrust to keep"), { key: "ArrowUp" });
    const used = new KeyboardEvent("keydown", { key: "ArrowUp", cancelable: true });
    used.preventDefault();
    window.dispatchEvent(used);
    expect(steps()).toEqual([{ left: 0.1 }, { turn: -15 }]);
  });

  it("takes no steps unless it is flying and holding a spot", async () => {
    for (const state of [{}, { ...flying, phase: "landing" as const }, { ...flying, spot: null }, { ...flying, connected: false }]) {
      await show(state);
      fireEvent.click(button("One step a press"));
      expect(button("Step forward 10 cm").disabled).toBe(true);
      fireEvent.keyDown(window, { key: "ArrowUp" });
      expect(steps()).toEqual([]);
      cleanup();
    }
  });

  it("offers to stay put only while it is on its way somewhere", async () => {
    await show(flying);
    expect(button("Stay here").disabled).toBe(true);
    cleanup();
    await show({ ...flying, goal: { x: 0.3, y: -0.2, yaw: 0 } });
    fireEvent.click(button("Stay here"));
    expect(invoke).toHaveBeenCalledWith("litewing_stay", undefined);
  });

  it("explains a landing after leaving the room", async () => {
    await show({ strayed: 1.31 });
    expect(screen.getByRole("alert").textContent).toContain("1.31 m from where it took off, past the 1 m limit");
  });

  it("warns while it is too dark, and says so after landing for it", async () => {
    await show({ tooDark: true });
    expect(screen.getByRole("alert").textContent).toContain("Too dark here to hold a position");
    cleanup();
    await show({ tooDark: true, landedInDark: true });
    expect(screen.getByRole("alert").textContent).toContain("too dark for the flow sensor, so it landed");
  });

  it("can be told not to land in the dark", async () => {
    const { options } = await show({});
    open("How it flies");
    fireEvent.click(screen.getByRole("switch", { name: "Land when the floor is too dark" }));
    expect(sent("litewing_set_options")).toEqual([{ options: { ...options, landWhenDark: false } }]);
  });

  it("prepares a hover test without starting the drone", async () => {
    const { options } = await show({});
    open("How it flies");
    fireEvent.click(screen.getByRole("switch", { name: "Hover stability test" }));
    expect(sent("litewing_set_options")).toEqual([{ options: { ...options, hoverTest: true } }]);
    expect(sent("litewing_take_off")).toEqual([]);
  });

  it("offers height isolation only inside the hover test", async () => {
    const options = { ...onGround.options, hoverTest: true };
    await show({ options });
    open("How it flies");
    fireEvent.click(screen.getByRole("switch", { name: "Height only" }));
    expect(sent("litewing_set_options")).toEqual([{ options: { ...options, altitudeTest: true } }]);
    expect(sent("litewing_take_off")).toEqual([]);
  });

  it("changes one flight option and sends them all", async () => {
    const { options } = await show({});
    open("How it flies");
    const height = screen.getByLabelText("Takeoff height") as HTMLInputElement;
    expect(height.value).toBe("30");
    fireEvent.change(height, { target: { value: "500" } });
    fireEvent.blur(height);
    expect(sent("litewing_set_options")).toEqual([]);
    expect(height.value).toBe("30");
    fireEvent.change(height, { target: { value: "45" } });
    fireEvent.keyDown(height, { key: "Enter" });
    fireEvent.click(button("Height only"));
    fireEvent.click(screen.getByRole("switch", { name: "Gentle takeoff" }));
    expect(sent("litewing_set_options")).toEqual([
      { options: { ...options, takeoffHeight: 0.45 } },
      { options: { ...options, hold: "height" } },
      { options: { ...options, gentleClimb: true } },
    ]);
    expect(screen.queryByText("Position hold by this computer")).toBeNull();
  });

  it("shows this computer's hold settings only when it holds, and locks them in the air", async () => {
    await show({ ...flying, options: { ...onGround.options, hold: "laptop" } });
    open("How it flies");
    expect((screen.getByLabelText("Position P") as HTMLInputElement).disabled).toBe(true);
    expect(button("Height only").disabled).toBe(true);
  });

  it("explains when onboard hold takes over", async () => {
    await show({ ...flying, laptopFallback: true });
    expect(screen.getByText(/handle position hold until landing/)).toBeTruthy();
  });

  it("switches sensors, where the firmware can", async () => {
    await show({});
    open("Sensors");
    const flow = screen.getByRole("switch", { name: "Optical flow" });
    expect(flow.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(flow);
    fireEvent.click(button("Restart the flow sensor"));
    expect(sent("litewing_set_setting")).toEqual([{ name: "motion.disable", value: 1 }, { name: "motion.restart", value: 1 }]);
    expect((screen.getByRole("switch", { name: "Distance sensor" }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button("Record without flying"));
    expect(sent("litewing_record")).toEqual([{ on: true }]);
    fireEvent.click(button("Start both from here"));
    expect(sent("litewing_match_tracks")).toHaveLength(1);
  });

  it("sets the lights", async () => {
    const { leds } = await show({});
    open("Lights");
    fireEvent.click(button("Off"));
    expect(sent("litewing_set_leds")).toEqual([{ leds: { ...leds, mode: "off" } }]);
    cleanup();
    await show({ leds: { ...leds, mode: "chosen" } });
    open("Lights");
    fireEvent.change(screen.getByLabelText("Second light"), { target: { value: "#ff0010" } });
    expect(sent("litewing_set_leds").at(-1).leds.colours).toEqual([[0, 120, 255], [255, 0, 16], [0, 120, 255], [0, 120, 255]]);
  });

  const neutral = { forward: 0, left: 0, up: 0, turn: 0 };
  const command = (direction = {}) => ({ share: { ...neutral, ...direction } });

  it("defaults to immediate steering, combines keys and releases even before the first timer tick", async () => {
    await show(flying);
    expect(button("Hold to steer").getAttribute("aria-pressed")).toBe("true");
    expect(button("Hold to go forward").disabled).toBe(false);
    fireEvent.keyDown(window, { key: "ArrowUp" });
    expect(button("Hold to go forward").getAttribute("aria-pressed")).toBe("true");
    fireEvent.keyDown(window, { key: "ArrowUp", repeat: true });
    fireEvent.keyDown(window, { key: "a" });
    fireEvent.keyUp(window, { key: "ArrowUp" });
    fireEvent.keyUp(window, { key: "a" });
    expect(button("Hold to go forward").getAttribute("aria-pressed")).toBe("false");
    expect(sent("litewing_command")).toEqual([
      command({ forward: 1 }), command({ forward: 1, turn: 1 }), command({ turn: 1 }), command(),
    ]);
    expect(steps()).toEqual([]);
  });

  it("renews while held, releases immediately on blur and ignores stale repeats", async () => {
    vi.useFakeTimers();
    try {
      await show(flying);
      fireEvent.keyDown(window, { key: "ArrowUp" });
      act(() => { vi.advanceTimersByTime(170); });
      expect(sent("litewing_command")).toEqual(Array(3).fill(command({ forward: 1 })));
      fireEvent.blur(window);
      expect(sent("litewing_command").at(-1)).toEqual(command());
      fireEvent.focus(window);
      expect(button("Hold to go forward").getAttribute("aria-pressed")).toBe("false");
      fireEvent.keyDown(window, { key: "ArrowUp", repeat: true });
      act(() => { vi.advanceTimersByTime(400); });
      expect(sent("litewing_command")).toHaveLength(4);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps keyboard and pointer holds separate and releases on cancel and mode switch", async () => {
    await show(flying);
    const right = button("Hold to go right");
    fireEvent.pointerDown(right);
    fireEvent.keyDown(window, { key: "ArrowRight" });
    fireEvent.pointerCancel(right);
    expect(sent("litewing_command").at(-1)).toEqual(command({ left: -1 }));
    fireEvent.keyUp(window, { key: "ArrowRight" });
    expect(sent("litewing_command").at(-1)).toEqual(command());
    fireEvent.pointerDown(right);
    fireEvent.click(button("One step a press"));
    expect(sent("litewing_command").slice(-2)).toEqual([command({ left: -1 }), command()]);
  });

  it("ignores steering outside flight, during hover tests and while editing", async () => {
    for (const state of [{}, { ...flying, connected: false }, { ...flying, phase: "landing" as const },
      { ...flying, options: { ...onGround.options, hoverTest: true } }]) {
      await show(state);
      fireEvent.keyDown(window, { key: "ArrowLeft" });
      cleanup();
    }
    await show(flying);
    fireEvent.keyDown(screen.getByLabelText("Hover thrust to keep"), { key: "ArrowUp" });
    fireEvent.keyDown(window, { key: "ArrowLeft", metaKey: true });
    expect(sent("litewing_command")).toEqual([]);
  });

  it("surfaces refused steering commands", async () => {
    await show(flying);
    invoke.mockRejectedValueOnce("Connection lost");
    await act(async () => { fireEvent.keyDown(window, { key: "ArrowLeft" }); });
    expect(screen.getByRole("alert").textContent).toContain("Steering failed. Connection lost");
  });

  it("reads a gamepad like a drone controller", () => {
    expect(stick(0.1)).toBe(0);
    expect(stick(-1)).toBe(-1);
    const pad = readPad({ axes: [0, -1, 1, 0.05], buttons: [{ pressed: false }, { pressed: true }] });
    expect(pad).toEqual({ share: { forward: 0, left: -1, up: 1, turn: 0 }, stop: true, land: false });
    expect(add([{ forward: 1 }, { forward: 0.5, turn: -0.2 }])).toEqual({ forward: 1, left: 0, up: 0, turn: -0.2 });
  });

  it("changes the step size, and flies a square", async () => {
    await show(flying);
    fireEvent.click(button("One step a press"));
    fireEvent.click(button("50 cm"));
    fireEvent.click(button("Step back 50 cm"));
    fireEvent.click(button("Step up 25 cm"));
    expect(steps()).toEqual([{ forward: -0.5 }, { up: 0.25 }]);
    fireEvent.click(button("Fly a square"));
    expect(sent("litewing_route")).toEqual([{ steps: [{ left: -0.4 }, { forward: 0.4 }, { left: 0.4 }, { forward: -0.4 }] }]);
  });

  it("goes into a dry run on the ground", async () => {
    await show({});
    fireEvent.click(screen.getByRole("switch", { name: "Dry run" }));
    expect(sent("litewing_set_dry_run")).toEqual([{ on: true }]);
    cleanup();
    await show({ ...flying, dryRun: true });
    expect(button("Take off the LiteWing").textContent).toBe("Start dry run");
    expect((screen.getByRole("switch", { name: "Dry run" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("draws the graphs that are picked", async () => {
    await show({});
    open("Graphs");
    expect(screen.getByRole("img", { name: /^Height\. Now: Height 0\.03/ })).toBeTruthy();
    expect(screen.queryByRole("img", { name: /^Motors\./ })).toBeNull();
    fireEvent.click(button("Motors"));
    expect(screen.getByRole("img", { name: /^Motors\./ })).toBeTruthy();
  });

  it("lists, clears and saves the log", async () => {
    await show({ events: [{ number: 1, seconds: 0.5, text: "phase Disarmed" }, { number: 2, seconds: 3, text: "drone: hello" }] });
    open("Log");
    const lines = () => within(screen.getByRole("list", { name: "Log" })).queryAllByRole("listitem").map((line) => line.textContent);
    expect(lines()).toEqual(["3.0 s · drone: hello", "0.5 s · phase Disarmed"]);
    invoke.mockImplementationOnce(() => Promise.resolve("/flights/log.txt"));
    await act(async () => { fireEvent.click(button("Save log")); });
    expect(screen.getByText("Saved to /flights/log.txt")).toBeTruthy();
    fireEvent.click(button("Clear log"));
    expect(lines()).toEqual([]);
  });

  it("puts the drone's settings back", async () => {
    await show({});
    open("Tuning");
    expect(screen.queryByLabelText("New motion.disable")).toBeNull();
    fireEvent.click(button("Put them all back as they were when it connected"));
    expect(sent("litewing_put_settings_back")).toHaveLength(1);
  });
});
