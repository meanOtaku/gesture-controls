import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PermissionsSection, type Permission } from "./PermissionsSection";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));

const states: Permission[] = [
  { kind: "accessibility", state: "denied" },
  { kind: "bluetooth", state: "granted" },
  { kind: "motion", state: "notAsked" },
  { kind: "camera", state: "granted" },
];

beforeEach(() => {
  Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
  invoke.mockReset();
  invoke.mockImplementation((command: string) => {
    if (command === "get_permissions" || command === "reset_accessibility") return Promise.resolve(states);
    if (command === "request_permission") return Promise.resolve(states.map((p) => (p.kind === "accessibility" ? { ...p, state: "granted" } : p)));
    return Promise.resolve(null);
  });
});
afterEach(() => {
  cleanup();
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

describe("the permissions card", () => {
  it("says what is allowed and offers a way to each one that is not", async () => {
    render(<PermissionsSection />);
    const list = await screen.findByRole("list", { name: "Permissions" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("Accessibility Not allowed"),
      expect.stringContaining("Bluetooth Allowed"),
      expect.stringContaining("Motion Not asked yet"),
      expect.stringContaining("Camera Allowed"),
    ]);
    expect(screen.getByText("2 not allowed")).toBeInTheDocument();
    // Allowed ones have nothing to do.
    expect(within(rows[1]).queryByRole("button")).toBeNull();
    // A refused one opens System Settings; Accessibility can always be asked for, which adds the app to the list.
    fireEvent.click(within(rows[0]).getByRole("button", { name: "Open System Settings" }));
    expect(invoke).toHaveBeenCalledWith("open_permission_settings", { kind: "accessibility" });
    // A switch left on for an earlier copy of the app: the entry can be reset and asked for again.
    fireEvent.click(within(rows[0]).getByRole("button", { name: "Reset and ask again" }));
    expect(invoke).toHaveBeenCalledWith("reset_accessibility");
    fireEvent.click(within(rows[0]).getByRole("button", { name: "Ask" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("request_permission", { kind: "accessibility" }));
    await waitFor(() => expect(within(screen.getAllByRole("listitem")[0]).getByText("Allowed")).toBeInTheDocument());
    // One never asked can be asked for.
    expect(within(rows[2]).getByRole("button", { name: "Ask" })).toBeInTheDocument();
  });
});
