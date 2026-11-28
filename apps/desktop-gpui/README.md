# Desktop app on GPUI (branch `gpui-port`)

The one-to-one port of the desktop app from Tauri + React to native [GPUI](https://gpui.rs), page by page, with the
Tauri app kept working as the reference until this one matches it.

## How it fits together

```text
crates/desktop-core      the whole backend: every runtime, command and store (moved out of src-tauri)
  host.rs                Host: what the backend needs from an app (state, events, folders, main thread, windows)
  lifecycle.rs           starting and stopping the backend, the same for both apps
apps/desktop/src-tauri   Tauri shell: builds a Host from AppHandle, registers the 142 commands (`tauri` feature)
apps/desktop-gpui        this app: builds a Host from GPUI, draws the pages
```

Both apps use the same identifier, so they read and write the same settings, recordings and models. **Run one at a
time:** both own the watch link (Bluetooth and port 8766) and the same files.

## Run

```bash
cargo run -p spatial-gesture-gpui
```

Start it from a terminal app that may use Bluetooth (Terminal, or the Claude app's terminal pane). macOS ends a process
that touches Bluetooth when the app responsible for it has no Bluetooth usage description.

## What is ported

| Part | State |
|---|---|
| Backend (`desktop-core`) | Shared with the Tauri app, unchanged in behaviour |
| NERV theme | The default React look (`nerv-theme.css`): black panels in dim-orange frames with corner brackets, numbered module plates, double rules, hazard stripes, the technical grid and honeycomb, CRT scanlines (switchable), the bundled fonts |
| Top bar | Caution mark, system name, the device triangles (head, watch, camera, drone), the seven-segment clock, the page plate |
| Bottom bar and telemetry panel | Device states and pinch readiness; headphones, watch and drone readings and the event log (folds away, remembered) |
| Sidebar | Numbered pages, groups, "Make a model" fold, the Off / Monitor / Live switch (Live asks first), the readiness light, "That was wrong" |
| Command palette (⌘K), ⌘1–⌘9, ⌘,, `?` | Done |
| Overview | Done: devices, setup checklist, trained models, making a model, gesture recipes with what they did just now |
| Watch | Done, except the on-demand SpO₂ / ECG / BIA captures |
| Headphones | Done: connection help, telemetry, calibration (capture, add and remove locations, threshold and dwell) |
| Settings | Done, except the section index and the Neo-brutalism theme |
| Gestures | Done |
| Recipes | The list (switches, badges, conflicts, edit, delete) and the editor: new recipe, the pinch volume knob and snap pointer set-ups, every step kind, what it controls (apps, shortcut), the pointer's settings with the head range calibration, the wrist rotation and device with the wrist range calibration, where the knob shows. The pointer simulator and virtual devices are not ported |
| Drone | Done: live video with the drift marker, hold-to-steer buttons and arrow keys, the heartbeat, trim and flight options |
| Recordings | Done, except finding one-session sets, converting older recordings and looking inside a session |
| Duplicates | Done |
| Labels | Done, with the archive / delete preview and the typed confirmation |
| Gesture library | The list, rules and delete; everything with the camera waits for the camera port |
| Recorder, Labelling, Model Lab | Not ported: each says so |
| App-wide keys | Esc lands the drone and hides the knob; arrows and +/- change the volume while the knob shows |

Pages call the backend through `invoke.rs`, which takes the React app's command names and camelCase arguments and
returns the same JSON, so a page reads what its React version read.

## Fonts

GPUI has no letter spacing and cannot squeeze text sideways, which the NERV theme uses everywhere. `assets/fonts` holds
copies of the bundled fonts (`apps/desktop/public/fonts`, all SIL OFL) with both baked in, renamed "NERV …":

```bash
uv run --with fonttools --with brotli python tools/fonts.py ../desktop/public/fonts assets/fonts
uv run --with fonttools python tools/derive.py assets/fonts
```

(`fonts.py` writes static TTF instances, `derive.py` the spaced and squeezed families; delete the intermediate
`Oswald-*`, `JetBrainsMono-*`, `LeagueGothic-Regular` and `ShipporiMinchoB1-ExtraBold` files afterwards.)

## Differences from the Tauri app, for now

- **No global Ctrl+Alt+M** to mark a miss: GPUI has no global-shortcut API. The sidebar's buttons and the palette work.
- **The overlay places itself against the whole screen**, not the area left by the menu bar and the Dock.
- **No radial gradients** in GPUI: the page's glows are stacked translucent bands.
- **No animations** yet (page wipe, rolling numbers).
- **macOS only** for the floating windows' click-through, level and moving (`platform.rs`).

## Findings from the spike (step 0)

- GPUI 0.2.2 cannot move a window, make one click-through, or run a closure on the main thread from another thread.
  `platform.rs` does all three on macOS through libdispatch and the native `NSWindow`.
- Moving or re-levelling an NSWindow calls back into GPUI at once ("RefCell already borrowed" if done inside a render),
  so `platform.rs` queues those on the main dispatch queue, to run after the frame.
- `gpui`'s `runtime_shaders` feature compiles the Metal shaders at start-up, so a build needs only the Command Line
  Tools, not full Xcode.
- Release build with three windows and 100 Hz charts: 8.9 MB, about 30% CPU and 250 MB on Apple Silicon.
