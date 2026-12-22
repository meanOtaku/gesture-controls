import { afterEach, describe, expect, it } from "vitest";
import { droneDevice, firmwareVersion, getDroneSnapshot, publishDroneState, type DroneState, type DroneStatus } from "./droneStatus";
import type { LiteWingState } from "./liteWing";

const state: DroneState = {
  phase: "open",
  armed: false,
  failsafeTripped: false,
  steering: false,
  watchStreaming: false,
  framesSent: 0,
  videoFrames: 0,
  videoSkipped: 0,
  videoDamaged: 0,
  videoRestarts: 0,
  videoRepeats: 0,
  unknownPackets: 0,
  report: null,
  statusMessages: 0,
  unknownPacketsFile: null,
  sendErrors: 0,
  flow: null,
  driftX: 0,
  driftY: 0,
  holding: false,
  holdPhase: "off",
  holdFault: null,
  correction: null,
  heightRate: 0,
  manualSteering: false,
  tookOff: false,
  headless: false,
  returning: false,
  flightLog: null,
  pageAlive: false,
  onNetwork: false,
  hasHoldCalibration: false,
  firmware: null,
};

const status = (over: Partial<DroneStatus>): DroneStatus => ({ ...state, videoRate: null, ...over });

const liteWing = (over: Partial<LiteWingState>) => ({
  searching: false, declined: false, connected: true, failsafeTripped: false, phase: "disarmed", ...over,
}) as LiteWingState;

afterEach(() => publishDroneState(null));

describe("droneDevice with a LiteWing", () => {
  it("shows the LiteWing when it is there, though the Wi-Fi drone is not", () => {
    const none = status({ phase: "disconnected" });
    expect(droneDevice(none, liteWing({}))).toEqual({ tone: "active", text: "ONLINE" });
    expect(droneDevice(null, liteWing({ phase: "flying" })).text).toBe("FLYING");
    expect(droneDevice(none, liteWing({ connected: false })).text).toBe("NO ANSWER");
  });

  it("leaves the Wi-Fi drone alone while the LiteWing is away", () => {
    expect(droneDevice(status({}), liteWing({ connected: false, searching: true })).text).toBe("ONLINE");
    expect(droneDevice(status({}), liteWing({ connected: false })).text).toBe("ONLINE");
    expect(droneDevice(null, liteWing({ connected: false, searching: true })).text).toBe("OFFLINE");
    expect(droneDevice(null, liteWing({ connected: false, declined: true })).text).toBe("OFFLINE");
  });
});

describe("droneDevice", () => {
  it("is offline with no link", () => {
    expect(droneDevice(null)).toEqual({ tone: "offline", text: "OFFLINE" });
    expect(droneDevice(status({ phase: "disconnected" })).tone).toBe("offline");
    expect(droneDevice(status({ phase: "closed" })).tone).toBe("offline");
  });

  it("is live when connected", () => {
    expect(droneDevice(status({}))).toEqual({ tone: "active", text: "ONLINE" });
    expect(droneDevice(status({ phase: "opening" }))).toEqual({ tone: "unknown", text: "CONNECTING" });
  });

  it("warns whenever the drone could move or something went wrong", () => {
    expect(droneDevice(status({ armed: true }))).toEqual({ tone: "caution", text: "ARMED" });
    expect(droneDevice(status({ armed: true, holding: true }))).toEqual({ tone: "caution", text: "HOLDING" });
    expect(droneDevice(status({ armed: true, holding: true, holdPhase: "calibrating" }))).toEqual({ tone: "caution", text: "CALIBRATING" });
    expect(droneDevice(status({ failsafeTripped: true }))).toEqual({ tone: "caution", text: "FAILSAFE" });
    expect(droneDevice(status({ phase: "failed" }))).toEqual({ tone: "caution", text: "NO ANSWER" });
  });
});

describe("firmwareVersion", () => {
  it("picks the version out of the full name", () => {
    expect(firmwareVersion("(NOFLOW)FLOW_720P_V1.4.17_20250520")).toBe("V1.4.17");
  });

  it("falls back to the whole name, and to nothing", () => {
    expect(firmwareVersion("something else")).toBe("something else");
    expect(firmwareVersion(null)).toBeNull();
  });
});

describe("publishDroneState", () => {
  it("works out the frame rate once a second has passed", () => {
    publishDroneState({ ...state, videoFrames: 100 }, 0);
    expect(getDroneSnapshot()?.videoRate).toBeNull();
    publishDroneState({ ...state, videoFrames: 108 }, 500);
    expect(getDroneSnapshot()?.videoRate).toBeNull();
    publishDroneState({ ...state, videoFrames: 116 }, 1000);
    expect(getDroneSnapshot()?.videoRate).toBe(16);
  });

  it("starts the rate again after a new connection resets the count", () => {
    publishDroneState({ ...state, videoFrames: 500 }, 0);
    publishDroneState({ ...state, videoFrames: 516 }, 1000);
    publishDroneState({ ...state, videoFrames: 3 }, 1500);
    expect(getDroneSnapshot()?.videoRate).toBeNull();
  });

  it("forgets everything when the app cannot read the drone", () => {
    publishDroneState(state, 0);
    publishDroneState(null);
    expect(getDroneSnapshot()).toBeNull();
  });
});
