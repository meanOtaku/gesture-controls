import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { SectionHeader } from "../../../components/app/SectionHeader";
import { Badge } from "../../../components/ui/badge";
import { Button } from "../../../components/ui/button";
import { Card, CardContent, CardHeader } from "../../../components/ui/card";

export type PermissionKind = "accessibility" | "bluetooth" | "motion" | "camera";
export type PermissionState = "granted" | "denied" | "notAsked" | "unknown" | "notNeeded";
export interface Permission {
  kind: PermissionKind;
  state: PermissionState;
}

/** What each permission is for, in the order the card lists them. */
export const PERMISSION_TEXT: Record<PermissionKind, { name: string; detail: string }> = {
  accessibility: { name: "Accessibility", detail: "Clicks, key presses and scrolling: the mouse pointer, the app's own pointer, and recipes that press keys." },
  bluetooth: { name: "Bluetooth", detail: "Connecting to the watch." },
  motion: { name: "Motion", detail: "Where the headphones face: head locations and the head pointer." },
  camera: { name: "Camera", detail: "Finding your hand for camera gestures and labelling recordings." },
};

const STATE_TEXT: Record<PermissionState, string> = {
  granted: "Allowed",
  denied: "Not allowed",
  notAsked: "Not asked yet",
  unknown: "Unknown",
  notNeeded: "Not needed",
};

/** How often the card checks again while it is on screen: a switch turned on in System Settings shows up by itself. */
const RECHECK_MS = 3000;

/** Asks for the camera the way the app uses it, so macOS shows its dialog; the camera stops at once. */
async function askForCamera(): Promise<void> {
  const stream = await navigator.mediaDevices.getUserMedia({ video: true });
  stream.getTracks().forEach((track) => track.stop());
}

/**
 * What macOS lets the app do, and a way back if a permission is turned off later (a reset, a new copy of the app):
 * "Ask" shows macOS's own dialog where it still can, and "Open System Settings" goes to the switch.
 */
export function PermissionsSection() {
  const [permissions, setPermissions] = useState<Permission[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const check = useCallback(() => {
    void invoke<Permission[]>("get_permissions").then(setPermissions).catch(() => setPermissions(null));
  }, []);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    check();
    const interval = window.setInterval(check, RECHECK_MS);
    window.addEventListener("focus", check);
    return () => {
      window.clearInterval(interval);
      window.removeEventListener("focus", check);
    };
  }, [check]);

  const ask = async (kind: PermissionKind) => {
    setError(null);
    try {
      if (kind === "camera" && permissions?.find((p) => p.kind === "camera")?.state === "notAsked") {
        await askForCamera();
        check();
        return;
      }
      setPermissions(await invoke<Permission[]>("request_permission", { kind }));
    } catch (reason) {
      setError(String(reason));
    }
  };

  const reset = async () => {
    setError(null);
    try {
      setPermissions(await invoke<Permission[]>("reset_accessibility"));
    } catch (reason) {
      setError(String(reason));
    }
  };

  const open = (kind: PermissionKind) => {
    setError(null);
    void invoke("open_permission_settings", { kind }).catch((reason: unknown) => setError(String(reason)));
  };

  const missing = permissions?.filter((p) => p.state === "denied" || p.state === "notAsked").length ?? 0;

  return (
    <Card role="region" aria-label="Permissions">
      <CardHeader>
        <SectionHeader
          title="Permissions"
          description={permissions === null ? "What macOS lets the app do" : missing === 0 ? "Everything the app uses is allowed" : `${missing} not allowed`}
          help={{
            label: "About permissions",
            content:
              "macOS asks once for each. Accessibility is turned on in System Settings itself: Ask adds the app to the list and offers to open it. A permission that was refused, reset, or given to an older copy of the app is changed in System Settings; this card checks again by itself, and the app asks for Accessibility the first time an action is refused.",
          }}
        />
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {permissions === null ? (
          <p className="field-hint">Permissions can only be read in the desktop app.</p>
        ) : (
          <ul className="flex flex-col gap-3" aria-label="Permissions">
            {permissions.map(({ kind, state }) => (
              <li key={kind} className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex min-w-0 flex-col gap-1">
                  <span className="text-sm">
                    {PERMISSION_TEXT[kind].name}{" "}
                    <Badge variant={state === "granted" ? "secondary" : state === "denied" ? "destructive" : "outline"}>{STATE_TEXT[state]}</Badge>
                  </span>
                  <small className="text-xs text-muted-foreground">{PERMISSION_TEXT[kind].detail}</small>
                  {kind === "accessibility" && state === "denied" && (
                    <small className="text-xs text-muted-foreground">
                      If its switch in System Settings is already on, it was turned on for an earlier copy of the app: each new build is a new copy to macOS. Reset and ask
                      again clears that entry and asks afresh; then turn the new switch on.
                    </small>
                  )}
                </div>
                {state !== "granted" && state !== "notNeeded" && (
                  <div className="flex gap-2">
                    {(state === "notAsked" || kind === "accessibility") && (
                      <Button type="button" onClick={() => void ask(kind)}>Ask</Button>
                    )}
                    {kind === "accessibility" && state === "denied" && (
                      <Button type="button" variant="outline" onClick={() => void reset()}>Reset and ask again</Button>
                    )}
                    <Button type="button" variant="outline" onClick={() => open(kind)}>Open System Settings</Button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}
        {error && <p className="field-hint" role="alert">{error}</p>}
      </CardContent>
    </Card>
  );
}
