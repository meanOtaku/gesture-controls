import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Recipe } from "../../../shared/protocol/events";
import { snapPointerRecipe } from "../recipeModel";
import { PointerSimulator, pointerLabels } from "./PointerSimulator";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));

const recipe: Recipe = { ...snapPointerRecipe([]), id: "snap", enabled: true };

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === "get_pointer_simulation") return Promise.resolve({ on: false, x: 0.5, y: 0.5, held: [] });
    if (command === "set_pointer_simulation") return Promise.resolve({ on: args?.on === true, x: 0.5, y: 0.5, held: [] });
    if (command === "simulate_labels") return Promise.resolve({ on: true, x: 0.5, y: 0.5, held: args?.held ?? [] });
    return Promise.resolve(null);
  });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("the pointer simulator", () => {
  it("reads the labels a pointer recipe listens for", () => {
    expect(pointerLabels(recipe)).toEqual({ switches: ["snap_fingers"], press: "pinch_in", hold: "pinch_hold", release: "pinch_out" });
  });

  it("asks for a pointer recipe when none is on", () => {
    render(<PointerSimulator recipes={[{ ...recipe, enabled: false }]} />);
    expect(screen.getByRole("switch")).toBeDisabled();
    expect(screen.getByText(/Switch on a mouse pointer recipe/)).toBeInTheDocument();
  });

  it("stands in for the devices: the pad says where the head looks, the buttons are the pinches, leaving stops it", async () => {
    const { unmount } = render(<PointerSimulator recipes={[recipe]} />);
    fireEvent.click(screen.getByRole("switch"));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_pointer_simulation", { on: true }));
    const pad = await screen.findByRole("application", { name: "Where the head looks" });
    pad.getBoundingClientRect = () => ({ left: 0, top: 0, width: 200, height: 100, right: 200, bottom: 100, x: 0, y: 0, toJSON: () => ({}) });
    fireEvent.pointerDown(pad, { clientX: 150, clientY: 25, pointerId: 1 });
    expect(invoke).toHaveBeenCalledWith("simulate_look", { x: 0.75, y: 0.25 });
    fireEvent.keyDown(pad, { key: "ArrowRight" });
    expect(invoke).toHaveBeenLastCalledWith("simulate_look", { x: 0.77, y: 0.25 });
    // Presses quicker than the page redraws each move on from the last.
    fireEvent.keyDown(pad, { key: "ArrowRight" });
    fireEvent.keyDown(pad, { key: "ArrowRight" });
    expect(invoke).toHaveBeenLastCalledWith("simulate_look", { x: expect.closeTo(0.81), y: 0.25 });

    fireEvent.click(screen.getByRole("button", { name: "Switch (snap_fingers)" }));
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: ["snap_fingers"], held: [] });
    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "Tap" }));
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: ["pinch_in"], held: [] });
    act(() => { vi.advanceTimersByTime(200); });
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: ["pinch_out"], held: [] });
    vi.useRealTimers();

    fireEvent.click(screen.getByRole("button", { name: "Hold (pinch_hold)" }));
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: [], held: ["pinch_hold"] });
    expect(await screen.findByRole("button", { name: "Let go of the hold" })).toBeInTheDocument();

    // From the keyboard too: I, H and O.
    fireEvent.keyDown(pad, { key: "i" });
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: ["pinch_in"], held: ["pinch_hold"] });
    fireEvent.keyDown(pad, { key: "o" });
    expect(invoke).toHaveBeenLastCalledWith("simulate_labels", { risen: ["pinch_out"], held: ["pinch_hold"] });

    unmount();
    expect(invoke).toHaveBeenLastCalledWith("set_pointer_simulation", { on: false });
  });
});
