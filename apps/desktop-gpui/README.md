# GPUI spike (branch `gpui-port`)

Step 1 of porting the desktop app from Tauri + React to native [GPUI](https://gpui.rs): prove the two riskiest parts,
**windowing** and **drawing live 100 Hz telemetry**, before anything else is ported.

It uses the same `watch-bridge` and `spatial-protocol` crates as the Tauri app, unchanged.

## Run

Close the Tauri app first: both bind the watch listener (port 8766) and the Bluetooth link.

```bash
cargo run -p spatial-gesture-gpui
```

```bash
SPIKE_SOURCE=wifi cargo run -p spatial-gesture-gpui
```

```bash
SPIKE_SOURCE=demo cargo run -p spatial-gesture-gpui
```

`demo` makes up 100 Hz motion (a slow wander, a wrist roll, a jolt every 3 s), so no watch is needed.

## What is in it

| Tauri window (`tauri.conf.json`) | Here | Notes |
|---|---|---|
| `main` | `MainView`: link state, motion rate, UI fps, battery, yaw/pitch/roll, accelerometer and gyroscope charts (last 5 s) | Charts are painted paths (`chart.rs`), not a widget library |
| `overlay` (320×320, transparent, on top, no focus) | `OverlayView`: a volume knob driven by wrist roll | `WindowKind::PopUp` + `WindowBackgroundAppearance::Transparent` |
| `pointer` (40×40, transparent, on top, click-through) | `PointerView`: a dot that follows wrist yaw/pitch; "Recenter" sets the middle | Click-through and moving need `platform.rs` |

## Findings so far

- **GPUI 0.2.2 (crates.io) cannot move a window, hide one, or make one click-through.** `platform.rs` does the
  first and last on macOS through the native `NSWindow` (`setFrameTopLeftPoint:`, `setIgnoresMouseEvents:`); showing
  and hiding is done by opening and closing the window. Windows and Linux need their own versions (Wayland cannot
  position windows at all without layer-shell).
- **Moving a window from inside a render re-enters GPUI.** AppKit calls GPUI's `windowDidMove:` straight away, which
  borrows the app state the render already holds ("RefCell already borrowed", every frame). The move is queued on the
  main dispatch queue instead (`platform.rs`). Any future native-window shim has to do the same.
- **Builds need no full Xcode.** `gpui`'s `runtime_shaders` feature compiles the Metal shaders at start-up; without it
  the build needs Xcode's `metal` tool, which the Command Line Tools do not have.
- **Measured (release, Apple Silicon, demo source, 2026-11-27):** all three windows up; overlay and pointer at window
  level 101 (above other apps); the pointer moves with the wrist. 8.9 MB binary. About 24% CPU and 220 MB with the main
  window alone, 30% and 250 MB with all three. The charts redraw every frame because 100 Hz data changes every frame;
  thinning the paths to one point per pixel is the obvious next step.
- **The watch bridge drops in as is.** It runs on its own Tokio runtime thread; the windows poll a shared buffer once a
  frame (16 ms) and redraw only when it changed. No Tauri events, no JSON over IPC.
- Not covered yet: Windows/Linux, the camera (MediaPipe), the widget set (`gpui-component`), the global shortcut, and
  the file dialog.
