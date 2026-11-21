import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Settings } from "./Settings";
import type { AppSettings } from "../../../shared/protocol/events";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

const settings: AppSettings = {
  headphonesEnabled: true,
  headphonesRateHz: 60,
  recordingRateHz: 30,
  graphRefreshRateHz: 15,
  watchOrientationRateHz: 50,
  watchAccelerationRateHz: 50,
  watchGyroscopeRateHz: 50,
  watchPpgFlushRateHz: 10,
  watchHeartRateAcceptanceRateHz: 200,
  watchSkinTemperatureAcceptanceRateHz: 200,
  watchEdaAcceptanceRateHz: 200,
  shakePeakThreshold: 6,
  shakeStrokes: 4,
  swipePeakThreshold: 8,
  tapPeakThreshold: 12, wigglePeakRate: 250, hammerPeakThreshold: 25,
  rollAngleDegrees: 60,
  pitchAngleDegrees: 40,
  watchWrist: "left",
  heuristicGestures: { shake: true, swipe: true, tap: true, roll: true, pitch: true, wiggle: true, hammer: true },
  crownSide: "right",
  wristMaxAngularVelocityDegreesPerSecond: 360,
  wristMaxVolumePointsPerSecond: 30,
  watchSensorsEnabled: { orientation: true, acceleration: true, gyroscope: true },
  watchTransport: "bluetooth",
  steadyStartsOnly: false,
  buzzWhenReady: false,
  readinessMotion: "anyFastTurn",
};

describe("Settings page layout", () => {
  afterEach(cleanup);

  it("groups the sections by what they affect, in a fixed order", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    const groups = screen.getAllByRole("region").filter((region) => region.id.startsWith("settings-group-"));
    expect(groups.map((group) => group.id)).toEqual(["settings-group-watch", "settings-group-gestures", "settings-group-headphones", "settings-group-appearance", "settings-group-permissions"]);
    const sectionsIn = (group: string) => within(screen.getByRole("region", { name: group })).getAllByRole("region").map((region) => region.getAttribute("aria-label"));
    expect(sectionsIn("Watch")).toEqual(["Watch transport", "Watch orientation", "Watch sensor enable switches"]);
    expect(sectionsIn("Gestures")).toEqual(["Built-in gestures", "Still hand", "Gesture sensitivity"]);
    expect(sectionsIn("Headphones")).toEqual(["Headphones settings"]);
    expect(sectionsIn("Display")).toEqual(["Appearance"]);
  });

  it("folds the rarely changed rates and limits under Advanced, closed at first", async () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    expect(screen.queryByLabelText("Recording rate")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("Max angular velocity")).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("Advanced", { selector: ".advanced-title" }));
    await screen.findByRole("region", { name: "Watch sensor rates" });
    for (const name of ["Watch sensor rates", "Samsung health delivery controls", "Recording and graph settings", "Wrist rotation controls"]) {
      expect(screen.getByRole("region", { name })).toBeInTheDocument();
    }
    // A Galaxy Watch4 delivers at most 100 Hz, so the form stops there.
    expect(screen.getByLabelText("Orientation")).toHaveAccessibleDescription(/Allowed: 1–100 Hz/);
  });

  it("opens Advanced to show an invalid field that was folded away when applying", async () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    const summary = screen.getByText("Advanced", { selector: ".advanced-title" });
    fireEvent.click(summary);
    fireEvent.change(await screen.findByLabelText("Recording rate"), { target: { value: "0" } });
    fireEvent.click(summary);
    await waitFor(() => expect(screen.queryByLabelText("Recording rate")).not.toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    await waitFor(() => expect(screen.getByLabelText("Recording rate")).toHaveFocus());
  });

  it("has an index that scrolls to a group and marks it as the current one", () => {
    const scrolled = vi.fn();
    Element.prototype.scrollIntoView = scrolled;
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    const index = screen.getByRole("navigation", { name: "Settings sections" });
    expect(within(index).getByRole("button", { name: "Watch" })).toHaveAttribute("aria-current", "true");
    fireEvent.click(within(index).getByRole("button", { name: "Gestures" }));
    expect(scrolled).toHaveBeenCalled();
    expect(within(index).getByRole("button", { name: "Gestures" })).toHaveAttribute("aria-current", "true");
    expect(within(index).getByRole("button", { name: "Watch" })).not.toHaveAttribute("aria-current");
  });
});

describe("Settings", () => {
  // Most of these use the rates under Advanced; it is remembered open, as after a first visit.
  beforeEach(() => window.localStorage.setItem("advanced.settings", "open"));

  it("renders every numeric control with its current value, unit and allowed range", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    expect(screen.getByLabelText("Headphone sample rate")).toHaveValue(60);
    expect(screen.getByLabelText("Max angular velocity")).toHaveValue(360);
    expect(screen.getByLabelText("Raw PPG flush")).toHaveValue(10);
    // The range and default are stated up front, not discovered by failing.
    expect(screen.getByLabelText("Headphone sample rate")).toHaveAccessibleDescription(/Allowed: 1–200 Hz.*default 60 Hz/);
  });

  it("shows the settings error near the affected controls", () => {
    render(<Settings settings={settings} error="Settings write failed" onUpdate={() => {}} onReset={() => {}} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Settings write failed");
  });

  it("starts with nothing to apply, and says so", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    expect(screen.getByRole("button", { name: "Apply changes" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Discard changes" })).toBeDisabled();
    expect(screen.getByText("All changes are applied.")).toBeInTheDocument();
  });

  it("applies every edited value together", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);

    fireEvent.change(screen.getByLabelText("Headphone sample rate"), { target: { value: "90" } });
    fireEvent.change(screen.getByLabelText("Max angular velocity"), { target: { value: "500" } });
    expect(screen.getByText("2 changes not applied yet.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));

    expect(updates).toHaveLength(1);
    expect(updates[0].headphonesRateHz).toBe(90);
    expect(updates[0].wristMaxAngularVelocityDegreesPerSecond).toBe(500);
    // A field nobody touched keeps its exact saved value, not the rounded text shown for it.
    expect(updates[0].wristMaxVolumePointsPerSecond).toBe(30);
  });

  it("refuses an out-of-range value, says why, and applies nothing", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);

    fireEvent.change(screen.getByLabelText("Headphone sample rate"), { target: { value: "999" } });
    fireEvent.change(screen.getByLabelText("Max angular velocity"), { target: { value: "500" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));

    expect(updates).toHaveLength(0); // the old behaviour silently applied 60 for the bad field
    const input = screen.getByLabelText("Headphone sample rate");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(input).toHaveAccessibleDescription("Too high: the maximum is 200 Hz.");
    expect(screen.getByText("1 field needs attention before it can be applied.")).toBeInTheDocument();
    // What was typed is kept, so it can be corrected rather than retyped.
    expect(input).toHaveValue(999);
    // The valid edit beside it is not lost.
    expect(screen.getByLabelText("Max angular velocity")).toHaveValue(500);
  });

  it("moves focus to the first invalid field when applying fails", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    fireEvent.change(screen.getByLabelText("Headphone sample rate"), { target: { value: "0" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(screen.getByLabelText("Headphone sample rate")).toHaveFocus();
  });

  it("holds back an error until the field is left, so typing is not scolded mid-word", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    const input = screen.getByLabelText("Headphone sample rate");
    fireEvent.change(input, { target: { value: "" } });
    expect(input).toHaveAttribute("aria-invalid", "false");
    fireEvent.blur(input);
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(input).toHaveAccessibleDescription("Enter a value.");
  });

  it("submits from the keyboard: Enter in a field applies, like the button", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    fireEvent.change(screen.getByLabelText("Recording rate"), { target: { value: "45" } });
    fireEvent.submit(screen.getByRole("form", { name: "Settings" }));
    expect(updates[0].recordingRateHz).toBe(45);
  });

  it("discards edits and their errors", () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    fireEvent.change(screen.getByLabelText("Headphone sample rate"), { target: { value: "999" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
    expect(screen.getByLabelText("Headphone sample rate")).toHaveValue(60);
    expect(screen.getByLabelText("Headphone sample rate")).toHaveAttribute("aria-invalid", "false");
    expect(screen.getByText("All changes are applied.")).toBeInTheDocument();
  });

  it("marks an edited field, and resets a field to its default as a pending edit", () => {
    render(<Settings settings={{ ...settings, headphonesRateHz: 120 }} onUpdate={() => {}} onReset={() => {}} />);
    expect(screen.queryByText("Edited")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Reset Headphone sample rate to its default, 60 Hz" }));
    expect(screen.getByLabelText("Headphone sample rate")).toHaveValue(60);
    expect(screen.getByText("Edited")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply changes" })).toBeEnabled();
  });

  it("keeps a half-typed value when a switch elsewhere changes the saved settings", () => {
    const { rerender } = render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    fireEvent.change(screen.getByLabelText("Headphone sample rate"), { target: { value: "75" } });
    rerender(
      <Settings
        settings={{ ...settings, watchSensorsEnabled: { ...settings.watchSensorsEnabled, orientation: false } }}
        onUpdate={() => {}}
        onReset={() => {}}
      />,
    );
    expect(screen.getByLabelText("Headphone sample rate")).toHaveValue(75);
  });

  it("shows the shake sensitivity with its range and applies a change", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    expect(screen.getByLabelText("Shake strength")).toHaveValue(6);
    expect(screen.getByLabelText("Shake strokes")).toHaveValue(4);
    expect(screen.getByLabelText("Shake strength")).toHaveAccessibleDescription(/Allowed: 2–30 m\/s²/);

    fireEvent.change(screen.getByLabelText("Shake strength"), { target: { value: "4" } });
    fireEvent.change(screen.getByLabelText("Shake strokes"), { target: { value: "3" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(updates[0]).toMatchObject({ shakePeakThreshold: 4, shakeStrokes: 3 });

    // Strokes are whole numbers within 3 to 10; the box says so instead of repairing the value.
    fireEvent.change(screen.getByLabelText("Shake strokes"), { target: { value: "2" } });
    fireEvent.blur(screen.getByLabelText("Shake strokes"));
    expect(screen.getByLabelText("Shake strokes")).toHaveAttribute("aria-invalid", "true");

  });

  it("sets the crown side and the wrist, and tunes swipe strength", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    expect(screen.getByLabelText("Swipe strength")).toHaveValue(8);

    const orientation = within(screen.getByRole("region", { name: "Watch orientation" }));
    expect(orientation.getByRole("radio", { name: /Crown on the right/ })).toBeChecked();
    fireEvent.click(orientation.getByRole("radio", { name: /Crown on the left/ }));
    expect(updates).toEqual([{ ...settings, crownSide: "left" }]);
    fireEvent.click(orientation.getByRole("radio", { name: /Right wrist/ }));
    expect(updates[1]).toEqual({ ...settings, watchWrist: "right" });

    fireEvent.change(screen.getByLabelText("Swipe strength"), { target: { value: "5" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(updates[2]).toMatchObject({ swipePeakThreshold: 5 });
  });

  it("tunes the pitch angle", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    expect(screen.getByLabelText("Pitch angle")).toHaveValue(40);
    fireEvent.change(screen.getByLabelText("Pitch angle"), { target: { value: "30" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(updates[0]).toMatchObject({ pitchAngleDegrees: 30 });
    fireEvent.change(screen.getByLabelText("Pitch angle"), { target: { value: "10" } });
    fireEvent.blur(screen.getByLabelText("Pitch angle"));
    expect(screen.getByLabelText("Pitch angle")).toHaveAttribute("aria-invalid", "true");
  });

  it("switches a built-in gesture off and on without touching the others", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    const section = within(screen.getByRole("region", { name: "Built-in gestures" }));
    for (const name of ["Shake", "Swipe", "Tap", "Roll", "Pitch"]) {
      expect(section.getByRole("switch", { name: `${name} gesture on` })).toBeChecked();
    }
    fireEvent.click(section.getByRole("switch", { name: "Swipe gesture on" }));
    expect(updates).toEqual([{ ...settings, heuristicGestures: { ...settings.heuristicGestures, swipe: false } }]);
  });

  it("tunes tap strength", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    expect(screen.getByLabelText("Tap strength")).toHaveValue(12);
    fireEvent.change(screen.getByLabelText("Tap strength"), { target: { value: "9" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(updates[0]).toMatchObject({ tapPeakThreshold: 9 });
  });

  it("tunes the roll angle and refuses one out of range", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    expect(screen.getByLabelText("Roll angle")).toHaveValue(60);
    fireEvent.change(screen.getByLabelText("Roll angle"), { target: { value: "45" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply changes" }));
    expect(updates[0]).toMatchObject({ rollAngleDegrees: 45 });
    fireEvent.change(screen.getByLabelText("Roll angle"), { target: { value: "20" } });
    fireEvent.blur(screen.getByLabelText("Roll angle"));
    expect(screen.getByLabelText("Roll angle")).toHaveAttribute("aria-invalid", "true");
  });

  it("toggles a watch sensor switch immediately without a confirmation dialog", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    fireEvent.click(screen.getByRole("switch", { name: /Orientation \(rotation vector\) enabled by default/ }));
    expect(updates).toEqual([{ ...settings, watchSensorsEnabled: { ...settings.watchSensorsEnabled, orientation: false } }]);
  });

  it("requires confirmation before resetting to defaults, and does nothing on cancel", () => {
    let resetCount = 0;
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => resetCount++} />);

    fireEvent.click(screen.getByRole("button", { name: "Reset to defaults" }));
    expect(screen.getByText("Reset all settings to defaults?")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Keep current settings" }));
    expect(resetCount).toBe(0);
  });

  it("resets to defaults only after the destructive action is confirmed", async () => {
    let resetCount = 0;
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => resetCount++} />);

    fireEvent.click(screen.getByRole("button", { name: "Reset to defaults" }));
    const confirmButtons = await screen.findAllByRole("button", { name: "Reset to defaults" });
    fireEvent.click(confirmButtons[confirmButtons.length - 1]);
    expect(resetCount).toBe(1);
  });

  it("explains the difference between recording and graph refresh rate via help", async () => {
    render(<Settings settings={settings} onUpdate={() => {}} onReset={() => {}} />);
    fireEvent.focus(screen.getByRole("button", { name: "About recording and graph rates" }));
    expect(await screen.findByText(/does not affect what gets saved/i)).toBeInTheDocument();
  });

  it("shows pending feedback and disables both apply and reset while either is in flight", () => {
    render(
      <Settings
        settings={settings}
        isPending={(key) => key === "settings:apply"}
        onUpdate={() => {}}
        onReset={() => {}}
      />,
    );
    const applyButton = screen.getByRole("button", { name: "Applying…" });
    expect(applyButton).toBeDisabled();
    expect(screen.getByRole("button", { name: "Reset to defaults" })).toBeDisabled();
  });

  it("switches the still-hand rule on and off, off by default", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    fireEvent.click(screen.getByRole("switch", { name: "Only start gestures from a still hand off" }));
    expect(updates.at(-1)?.steadyStartsOnly).toBe(true);
    cleanup();
    render(<Settings settings={{ ...settings, steadyStartsOnly: true }} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    fireEvent.click(screen.getByRole("switch", { name: "Only start gestures from a still hand on" }));
    expect(updates.at(-1)?.steadyStartsOnly).toBe(false);
  });

  it("switches the head pose display and recording at once", () => {
    const updates: AppSettings[] = [];
    render(<Settings settings={settings} onUpdate={(next) => updates.push(next)} onReset={() => {}} />);
    fireEvent.click(screen.getByRole("switch", { name: "Show and record head pose on" }));
    expect(updates).toEqual([{ ...settings, headphonesEnabled: false }]);
  });
});
