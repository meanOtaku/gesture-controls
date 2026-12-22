# Drone control

How the desktop flies a Wi-Fi toy drone: what exists, how it fits together, what has been tested, and what to do next.
The goal is a demonstration: a person moves a hovering drone from one point to another with a watch gesture.

- The bytes on the wire: [WIFI UAV drone protocol](../protocols/wifi-uav-drone.md)
- The second drone, a LiteWing that reports back and holds its own position: [LiteWing CRTP](../protocols/litewing-crtp.md)
- The rules that keep it safe: [Safety §7](safety-and-fail-closed-behavior.md#7-the-drone)
- How to use it: [Using the application](../using-the-application.md)

## The drone

A DM002HW, a small toy quadcopter with brushed motors that pairs with the WIFI UAV phone app.

| Fact | Value |
| --- | --- |
| Firmware | `(NOFLOW)FLOW_720P_V1.4.17_20250520`, shown on the Drone page. `NOFLOW`, against `FLOW` on a related drone, suggests no optical flow |
| Wi-Fi | Open access point, 2.4 GHz, channel 4 when last checked, at `192.168.169.1` |
| Camera | Front-facing, 640 × 360, about 15 frames a second, JPEG |
| Reports back | Video and a firmware name. No battery, height, attitude or acknowledgement seen |
| Height | Probably held by the drone: the app's throttle self-centres. Unconfirmed in flight |
| Position | Not held. It drifts, and that is what camera hold is for |

## The LiteWing

A second drone, an ESP32-S3 LiteWing with an optical-flow and distance module, in `crates/drone-link/src/litewing/`. It
speaks the Crazyflie protocol, reports battery, height, position, attitude and its controllers' outputs, and holds its
own height and position, so it needs no camera hold. It runs a home-Wi-Fi build of ESP-Drone (see
[LiteWing CRTP](../protocols/litewing-crtp.md)), and has hovered for a few seconds; it still drifts.

**In the app.** `apps/desktop/src-tauri/src/litewing.rs` (`LiteWingRuntime`) looks for the drone every 5 seconds:
through a flipzero plugged in by USB, then on its own Wi-Fi at `192.168.43.42`, then on the home network as
`litewing.local`. It opens a session with the first that has the drone, and keeps to it until it goes quiet. Over USB
the app holds flipzero's port, so press Disconnect before flashing flipzero by USB. If flipzero is unplugged in
flight, nothing can reach the drone: its firmware levels it after 0.5 s and stops its motors after 2 s. It never arms or
takes off by itself. The Drone page shows one drone at a time, chosen at the top; it will not switch while that drone is
armed, because hiding its controls stops the heartbeat and would land it. The **LiteWing** section
(`apps/desktop/src/features/drone/LiteWingPanel.tsx`) shows live telemetry, a map from
above (held spot, takeoff point, fence, recent path and height) and the ready-to-fly checklist, and has Take off, Land
and Stop. Folded below are How it flies, Sensors, Lights, Graphs, Log and Tuning.

**What is chosen on the page** (`litewing_options.rs`, kept in `litewing.json`, and limited to safe values by
`FlightConfig::sane`):

| Choice | What it does |
| --- | --- |
| Spot | The default. The drone holds a spot by its own estimate |
| Spot, by this computer | `litewing/reckoning.rs`: CircuitDigest's `dead-reckoning-maneuvers.py`, with its gains. The raw flow and height give a speed, that adds up to a position, and two controllers ask the drone for speeds. Corrections are limited to 0.3 m/s rather than 0.7. A drift slower than 5 mm/s is below its threshold and never seen. If the flow stops coming, the drone's own hold takes over. **Not flown** |
| Speed only | Zero speed, so it wanders. The room limit still lands it |
| Height only | Level, with no position control. Steering leans it by **Steering lean**. The position is not used, so there is no fence and no room limit: in the dark a false position would cancel steering or land it. Only the height-only hover test keeps them. With the flow switched off this is what is flown whatever is chosen |

Also there: takeoff height, a gentle takeoff (20 cm at once, then a climb; never a ramp from the ground), landing speed,
landing by itself after a time, trim, steering, step and turning speeds, the room limit, flying back after steering, and
when a route's corner counts as reached. They are refused in the air.

**Trying things without flying.** A dry run goes through everything with only stop packets sent, so the motors stay off
and the drone can be carried by hand. Sensors has a recording without flying, and a comparison of the drone's position with
this computer's; do that before flying with the second one, as a flow sign that is wrong would push the drone away.

**From CircuitDigest's repository.** Everything in `Python-Scripts/Flight_Positioning_Module` is covered. Left out: the
webcam script that follows an orange object, the readers for two particular USB joysticks (any gamepad the browser knows
works instead), the Bluetooth tilt controller, which needs its own hardware, and the copy of the Crazyflie desktop client.
The scripts' momentum settings are read by nothing in them, so there was nothing to copy.

| Command | Does |
| --- | --- |
| `get_litewing_state` | Connection, flight phase, telemetry, settings, recording and why takeoff would be refused |
| `litewing_calibrate` | Measures the sensors at rest for 3 s with the motors off, then makes that spot home (0, 0). With `turnedRound`, compares with the last measurement to tell the floor's slope from the sensor's own tilt (`ground.rs`) |
| `litewing_connect`, `litewing_disconnect` | Searches again, or closes the session (landing first) and stops searching |
| `litewing_heartbeat` | The page checking in, several times a second. Without it the link lands the drone after 1 s |
| `litewing_take_off` | Pre-flight checks (battery at least 3.9 V, as below that the takeoff surge resets the drone's chip, level within 8°, on the ground, flow and position readings), then arms, notes the x, y and yaw it sits at, and climbs to the takeoff height (0.3 m) holding that spot. Flow quality must be 10 or more and the position still, unless the flow is switched off; with the distance sensor switched off it is refused. Past the fence (0.5 m by default; 0.3, 0.5 or 1 m on the page) it lands at once, by speed, in case the estimate is what went wrong |
| `litewing_set_fence` | Sets the fence, 0.2–2 m. Applies at once, even in the air, and is remembered |
| `litewing_step` | Moves the held spot as the drone faces: the page's buttons and keys ask for 5 cm to 1 m, half as much height, or 15°. The spot glides there at 0.2 m/s, waiting if the drone falls behind. Refused past 1 m from where it took off (`room_limit`); a drone that gets 1.25 m away lands |
| `litewing_stay` | Drops any steps or route still to be flown |
| `litewing_route` | Flies up to 20 steps, settling after each. Refused whole if any would leave the room. The page offers a square |
| `litewing_command` | Hold to steer is the desktop default. Key and pointer changes send immediately. The page renews held inputs and samples the optional gamepad every 80 ms. Release, focus loss or mode change clears the request. The backend expires stale motion after 200 ms. Highlighted directions indicate input only. The hover test locks steering |
| `litewing_set_options`, `litewing_set_leds` | Change and remember the choices above and the lights |
| `litewing_set_dry_run` | Keeps the motors stopped, whatever is flown. Off again with each new connection |
| `litewing_match_tracks` | Starts this computer's position again from the drone's |
| `litewing_record` | Records without flying, or ends that |
| `litewing_put_settings_back` | Puts the drone's settings back to what they were when the session read them |
| `litewing_save_log` | Writes the session's events next to the recordings and returns the path |
| `litewing_land` | Lands |
| `litewing_keep_hover_thrust` | Keeps a hover thrust (`posCtlPid.thrustBase`) in `litewing.json` in the data folder, or stops with null. It is sent each time the drone's settings are read anew, so after each restart, never in flight. Takeoff waits until the drone has taken it |
| `litewing_stop` | Emergency stop: cuts the motors at once, even in the air, and sends stop packets even if the app thinks it is on the ground. The page's Emergency stop button and Esc on any page of the app call it |
| `litewing_set_setting` | Changes a tuning setting live, within its range (`drone_link::litewing::SETTINGS`). It lasts until the drone restarts |

**Recordings.** While armed, every telemetry update (about 20 a second) goes to
`drone-flights/litewing-<date>-<time>.csv` in the app's data folder: flight phase, target height, the spot being held, measured height, position,
attitude, motor outputs and controller terms. The settings in force start the file, and each change made during the
flight is a `#` line at the moment it applied. `cargo run -p drone-link --example litewing_hop` writes the same format
to `target/litewing_hop.csv`.

## How it fits together

```text
 watch ──orientation, button──┐
                              ▼
 Drone page ──commands,   desktop drone.rs ──sticks──► Pilot ──► Link thread ──20 Hz UDP──► drone
             heartbeat──►  (DroneRuntime)                ▲                                    │
                              ▲                          │ corrections                        │ video
                              │ network check         Hold                                    │
                     drone-network thread                ▲                                    ▼
                                                      Vision thread ◄── JPEG frames ◄── Link thread
```

- **`Pilot`** decides what may be sent. Nothing reaches the drone except through it.
- **`Autopilot`** measures the drone, then works out corrections. It only ever suggests: the `Pilot` decides whether they are used.
- **Link thread** sends one frame every 50 ms, and asks for video in each.
- **Vision thread** decodes frames and measures movement. It drops frames rather than queueing them, and it can never
  delay a command.
- **`drone-network` thread** checks each second whether this computer is on the drone's Wi-Fi.

## Code map

| Where | What |
| --- | --- |
| `crates/drone-link/src/frame.rs` | The wire format: control frames, opening frames, video reassembly |
| `crates/drone-link/src/pilot.rs` | Arming, button presses, stick limits, the failsafe |
| `crates/drone-link/src/link.rs` | The session, the 20 Hz sender, the vision thread, detecting the drone's network |
| `crates/drone-link/src/vision.rs` | JPEG decoding, image motion and the reference-frame tracker |
| `crates/drone-link/src/hold.rs` | The autopilot: calibration and the PID loops |
| `crates/drone-link/src/flight_log.rs` | The flight recorder |
| `crates/drone-link/src/steering.rs` | Turning wrist tilt into sticks |
| `crates/drone-link/src/jpeg_header.bin` | The quality 50 JPEG header the drone's video leaves off |
| `apps/desktop/src-tauri/src/drone.rs` | `DroneRuntime`, auto-connect, and the Tauri commands |
| `apps/desktop/src/features/drone/DronePage.tsx` | The Drone page, live view and heartbeat |
| `apps/desktop/src/features/drone/droneStatus.ts` | Shared status for the top and bottom bars and the telemetry panel |

### Commands

| Command | Does |
| --- | --- |
| `get_drone_state` | The current `DroneState` |
| `drone_connect`, `drone_disconnect` | Opens or closes the link. Disconnect also stops auto-connect until the network changes |
| `drone_arm` | Allows flight, if video is moving and the watch or page is checking in |
| `drone_take_off`, `drone_land`, `drone_stop` | Presses Up, Down or Stop |
| `drone_calibrate_gyro` | Presses GyroCheck. Refused while armed |
| `drone_heartbeat` | The page saying it is still open, with what its Climb, Descend and steering buttons ask for |
| `drone_set_hold` | Calibrates and starts hold, or stops it |
| `drone_set_headless` | Turns headless mode on or off. It reaches the drone only while armed, and Stop turns it off |
| `drone_set_return` | Starts the one-key return, only once taken off, or cancels it. Ends hold |
| `drone_reset_drift` | Makes the current view the centre |
| `drone_frame` | Waits up to 500 ms for a frame newer than the one shown, then returns its number and the JPEG |

### Settings in the code

There is no settings screen yet. These are the values to change while tuning.

| Value | Default | In |
| --- | --- | --- |
| Tilt and yaw stick limit | ±38 | `PilotConfig::stick_limit` |
| Throttle limit | ±64 | `PilotConfig::throttle_limit` |
| Sticks centre after silence | 200 ms | `PilotConfig::stale_after` |
| Land after silence | 1 s | `PilotConfig::land_after` |
| Up and Down held for | 1.1 s | `PilotConfig::press_hold` |
| Stop held for | 0.5 s | `PilotConfig::stop_hold` |
| Return sent for at most | 10 s | `PilotConfig::return_limit` |
| Correction dropped after | 300 ms | `PilotConfig::correction_stale_after` |
| Hold gains | P 0.5, I 0.08, D 0.4, in calibration pushes, gentle so the drone's IMU leads | `HoldConfig` |
| Hold after takeoff | 3 s after Up, giving up at 10 s | `AUTO_HOLD_AFTER`, `AUTO_HOLD_GIVE_UP` in `link.rs` |
| Trim | ±20 steps on aileron, elevator and rudder | `MAX_TRIM` in `drone.rs` |
| Largest correction | 12 steps | `HoldConfig::max_correction` |
| Calibration push | 12 steps for 0.6 s each way, 0.5 s settling | `HoldConfig` |
| Least response to a push | 0.8 pixels, 0.4% zoom | `HoldConfig` |
| Hold gives up without a picture | 1 s | `HoldConfig::picture_lost_after` |
| Height button | ±30 steps, at most ±40 | `HEIGHT_RATE` in `DronePage.tsx`, `MAX_HEIGHT_RATE` in `drone.rs` |
| Steering button and arrow key | ±25 steps, at most ±30 | `NUDGE` in `DronePage.tsx`, `MAX_NUDGE` in `drone.rs` |
| Steady picture before test pushes | 2 s | `HoldConfig::steady_before_pushing` |
| Break that ends test pushes | One untrusted frame, or 250 ms | `HoldConfig::probe_gap` |
| Wrist dead zone, full tilt | 8°, 35° | `SteeringConfig` |
| Ask again for a frame stuck partway | 15 ms | `REPEAT_REQUEST_AFTER` in `link.rs` |
| Give up on a video frame | 500 ms | `SKIP_FRAME_AFTER` in `link.rs` |
| Restart video after silence | 1 s | `RESTART_VIDEO_AFTER` in `link.rs` |
| Least tracking agreement | 25% | `vision::MIN_CONFIDENCE` |

The gains were tuned in simulation only, and not on the drone.

## Flight recordings

Arming starts a recording of every control frame, in `drone-flights/flight-<date>-<time>.csv` in the app's data folder. The page
shows the path. Each row has the time, sticks, flags, hold phase, picture movement, confidence, drift and correction. These files
are how hold gets tuned, and they can feed the simulator's physics with real numbers.

**Unknown packets.** Anything the drone sends that is neither video nor the firmware name, on either port, is appended to
`drone-unknown-packets.txt` in the app's data folder: one `# session` line per connection, then one line per packet with the
time, port, length and hex bytes, up to 200 a session. The page counts them. The DM002HW has sent none so far; one appearing
would be the first sign of status or sensor data. A status message is read too: the page then shows the drone's own fly
state, raw battery number, speed and headless, and the file marks its line `status`.

## Connecting

When this computer joins the drone's Wi-Fi, the app opens a session by itself within about a second. It checks by asking
the system for a route to the drone, which sends nothing. A drone that does not answer is tried again every 5 seconds.

Auto-connect only opens a session. It never arms or takes off. Disconnect holds until you choose Connect or leave the Wi-Fi,
and leaving the Wi-Fi closes the link.

The watch must use Bluetooth, because the computer's Wi-Fi is taken by the drone. Internet needs another connection.

## Camera hold

The aim is that a person only takes off. The drone's own takeoff sets the height and its altitude hold keeps it, and hold keeps
the other two axes.

**Two loops.** The drone's IMU runs the fast inner loop on board: it keeps the drone level and at height many times a second.
The app cannot read the IMU, because the drone sends no telemetry. So the camera loop is a slow, gentle outer loop that only
leans against drift, and **trim** removes any steady lean so the inner loop has less to fight.

**After takeoff**, if **Hold position after takeoff** is on and a measurement is saved, the app waits 3 seconds for the drone's
own climb to settle, then holds that spot with the saved measurement and no test pushes. It needs a steady picture, tries until
10 seconds after takeoff, and runs once per takeoff. Steering by hand ends it.

**The saved measurement** comes from the first time **Hold position** finishes its test pushes, and is kept in
`drone-hold-calibration.txt` in the app's data folder. Its sign belongs to the drone and is reliable. Its size depends on the
distance to the scene, so it is only roughly right elsewhere; in simulation, a measurement taken 1 to 4 m from the scene and
reused at 1 to 4 m held within 0.3 m. A damaged file is ignored.

**Measuring movement** works like a mouse's optical sensor, using the drone's own camera.

1. Each frame is shrunk to 160 × 90 greyscale.
2. Fifteen patches of a saved **reference frame** are searched for in each new frame, ±10 pixels around where they are
   expected, ignoring brightness changes.
3. The median of the patches that agree gives sideways and vertical movement, and their spread gives zoom.
4. The reference is replaced when the view moves more than 30 pixels or 15% zoom from it, or cannot be found. The movement
   since the last frame then comes from the frame before.

Comparing with one fixed frame matters because adding up movement between neighbouring frames adds up their errors too, so a
still drone appears to creep. Against a reference, it does not. On captured frames of a still drone, false movement over 10
seconds fell about threefold, as below.

| False movement over 10 s, on average | Adding up frames | Against a reference | At 2 m |
| --- | --- | --- | --- |
| Sideways | 1.63 px | 0.51 px | 2.9 cm to 0.9 cm |
| Zoom, for forward and back | 0.051 | 0.018 | 10 cm to 3.5 cm |

These are from a small bench sample in one dim scene, with the drone still. Flight will be worse.

**Calibrating** happens every time hold starts, and takes about nine seconds. Which way a stick moves the picture, and how far,
depends on the drone and on how far away the scene is, so neither is assumed. For each axis the autopilot pushes one way, stops,
then pushes the other way, and takes the difference. Steady drift is the same in both, so it cancels. Measuring one push alone
was tried first: in simulation, a drifting drone read as the wrong direction and hold flew it 44 m away.

If a push shows no clear change, or drift swamps it, hold refuses and centres the sticks. So calibration also proves the drone
is flying and can see something, and a drone sitting on a table cannot pass.

**Holding** is a PID loop on each axis, scaled by what calibration measured, so it behaves the same near a wall or far from one.

| Picture does | Could mean | Hold does |
| --- | --- | --- |
| Slides sideways | Drifting sideways, or turning | Steers aileron |
| Grows or shrinks | Flying forward or back | Steers elevator. The faintest signal, but tilting and turning barely change it |
| Slides up or down | Climbing, or tilting | Nothing: the drone holds its own height |

**Trim** shifts aileron, elevator and rudder by a few steps for the whole flight, as the phone app's trim does. It is
remembered on the page and sent with every heartbeat.

**Height** comes from the **Climb** and **Descend** buttons, which work while holding. They move only the throttle, and are sent
with every heartbeat, so a stuck button or frozen page cannot keep the drone climbing.

**Steering by hand** uses the Left, Right, Forward and Back buttons or the arrow keys. It is sent the same way and ends hold at
once, so a person always wins over the autopilot. Which way each goes has not been checked, so the page can reverse either axis,
and remembers it.

**Hold only starts once flying**, after Take off, and only when the picture has been trusted for 2 seconds without a break.
During the test pushes, a single untrusted frame stops them. In the first flights, pushes on a poor picture moved the drone
into something.

### Simulated flights

`crates/drone-link/tests/hold_flight.rs` flies the autopilot in a simulated room with video delay, noise, a steady lean and
gusts. Across 270 combinations of scene distance, drone response, drag, lean and stick direction, hold stayed within 1 m in 182
and refused in 88. It never ran away. Refusals rise with distance, because a far wall gives a weaker signal.

The physics are estimates, not measurements of the real drone. This shows the loop is stable across a wide range and fails safely.
It does not show how well it will hold on the real drone.

### What to expect

On the bench, with the drone still, frame-to-frame movement had a median of 0.02 pixels and 99% of frames stayed under 0.26. Decoding
takes about 1 ms and measuring about 2 ms. Vibration in flight will make the noise worse, by an unknown amount.

A forward camera cannot lock a position the way a downward sensor can, and calibration does not change that:

- It cannot tell a drift from a turn, or a climb from a tilt, and the drone reports no attitude to separate them.
- It does not know how far away the scene is, so the same picture shift means different real distances.
- It needs light and detail. A plain wall gives nothing to follow, and people walking past look like movement.

Holding within about a metre is an estimate, not a measurement. If that is not enough, a cheap downward optical-flow sensor or
a fixed external camera would do better.

## What has been tested

| What | Real drone | Stand-in or unit tests |
| --- | --- | --- |
| Session and idle frames, in Rust | Yes | Yes |
| Live video and tracking in the app | Yes: about 16 frames a second, 0 damaged, 3% skipped, 53% agreement | Yes |
| Carrying the drone moves the marker, and it returns | Yes, seen by eye | |
| Up starts the motors | Python script only, props off | Yes |
| Down stops the motors | Python script only, props off, on the bench | Yes |
| Arming, Up, Down and Stop from the Rust link | **Yes**, in the first flights. What Stop did was not recorded | Yes |
| Auto-connect | **No** | Policy only |
| Stop (`44`) | **Never sent** | Yes |
| Gyro calibration (`c0`) | **Never sent** | Yes |
| Firmware name in the app | **No**: the reply was read by hand earlier | Yes |
| Stick movement | **Never sent** | Yes |
| Calibration and hold reaching the sticks | **Yes, once**: pushes ran on a poor picture and the drone hit something, which led to the steady-picture rule | Yes, in simulated flights |
| Video in flight | Dropouts of 1 to 8 s, about every 10 to 20 s, after the freeze was fixed | Yes |
| Manual steering | **No** | Yes |
| Height buttons | **No** | Yes |
| Flight recording | **No** | Yes |
| Which way tilt pushes the drone | **Unknown** | Calibration measures this for hold |
| What the drone does when commands stop | **Unknown** | |
| Flights with the props on | Five on 2026-11-07, one ending in a collision | |

## Next steps, in order

Each stage needs a person's go before anything is sent to the drone.

1. **Check the drone** after the collision: props, motors, frame and battery. Calibrate its gyro on a flat surface.
2. **Manual flight, hold off.** Open space, a metre or more from anything, low and short. Nudge each way gently to learn the
   directions, and reverse an axis if needed. Watch the video rate and restarts count.
3. **Phone app video in flight.** If the phone's video also drops out, the drone's Wi-Fi is the limit, and camera hold is not
   workable on this drone without another sensor.
4. **Lost-link test, props off.** With the motors running, stop sending and time what the drone does.
5. **Hold in flight**, only if video stays steady. In good light, facing a detailed scene, a metre clear all round.
5. **Tune from recordings.** Put real numbers into the simulator, then adjust the gains.
6. **One-button hover.** Start hold by itself after takeoff, once it has proven reliable.
7. **Watch control.** Let the watch move the point being held.

## Tools

| Tool | Use | Sends |
| --- | --- | --- |
| `scripts/drone_probe.py` | Check a drone answers | Start packets only |
| `scripts/drone_neutral_test.py` | Check the drone reads our frames | Idle frames |
| `scripts/drone_motor_test.py --props-off` | Start and stop the motors | Up, Down, Stop |
| `scripts/drone_stick_test.py --props-off` | Move each axis in turn | Up, sticks, Down |
| `cargo run -p drone-link --example drone_check` | Check the Rust link | Idle frames, never arms |
| `cargo run --release -p drone-link --example flow_frames -- <folder>` | Measure tracking noise on saved frames, with and without a reference | Nothing |

Those that talk to the drone refuse to run unless the computer is on its network, and the Python motor and stick tools send
Down then Stop on Ctrl-C. Press Ctrl-C once only: a second press cuts that sequence short.

## Finding out more about the drone

**Capture the phone app.** The drone's Wi-Fi is open, so a Mac can record the phone's traffic over the air. In Wireless
Diagnostics, open Window → Sniffer, set the drone's channel and 20 MHz, and start before opening the app. Do one action at a
time, 5 seconds apart, and note the order. PCAPdroid on Android stopped the app from working, probably through its VPN.

The capture also holds the phone's unrelated traffic, so keep it out of the repository.

**Read the app.** The app is `com.lcfld.fldpublic`. `jadx` decompiles it well. The control frame is built in `defpackage.qx`,
its fields are set in `ActCtrlN`, and native code in `libuav_lib.so` handles sending and video. These names belong to version
2026.09.17 and can change.

**Run the tests without a drone.** `crates/drone-link/tests/link.rs` has a stand-in drone that behaves as the real one did.

## Troubleshooting

| You see | Likely cause |
| --- | --- |
| "Waiting for the drone's Wi-Fi" | This computer is not on it, or the drone is off |
| "No answer from the drone" | The drone stopped responding. Power-cycle it. Early tools found it could need that after a bad session |
| Connected, but no video | The phone may still be connected to the drone. Disconnect it |
| Arm is disabled | Video has not reached frame 5, or the page is not open |
| Drone told to land by itself | Nothing checked in for a second, usually from leaving the Drone page |
| Hold says "no clear change" | The drone is not flying, or the scene is too plain or far away |
| Hold says it is drifting too much | The drone is too unsteady to measure. Land, choose **Calibrate gyro** on a flat surface, and try again |
| Marker is red | The view is too dark or plain to follow. Add light, or face something with detail |
| Video lags but frames a second is about 15 | Before this was fixed the page checked for frames every 60 ms; it now shows each as soon as it is decoded. If it still lags, the delay is in the drone's camera, which cannot be measured |
| Video freezes for seconds in flight | Likely radio noise from the motors losing pieces of frames. Check whether the phone app's video freezes too |
| Picture is very dark | The camera is dim indoors. The app brightens the display, not the measurement |

### LiteWing hover stability test

Under **Drone → LiteWing → How it flies**, enable **Hover stability test**.
It persists until turned off. It overrides the normal flight options without replacing them.
Switching the profile on never arms the aircraft. Check the Dry run indicator before each test.
Dry run substitutes Stop packets and cannot demonstrate stability.

The profile locks out steering, steps and routes. It uses Spot, begins with a 20 cm
height request, then increases the target at 12 cm/s after liftoff to 30 cm. It
requests landing five seconds after the takeoff command. Land and Emergency Stop
remain available. It requests flight recording and caps the estimated drift fence at
30 cm. Neither the fence nor the Hold error graph measures actual room coordinates.
Check against an independent physical reference. The graph uses range minus target
and estimated X/Y minus the held spot. Compare steady errors only after the climb.

Range/XYZ and attitude/velocity log blocks must each be younger than 500 ms with
the default configuration. Motor packets cannot refresh either. Ground calibration
uses separate raw accelerometer samples. A yaw-only command in Spot changes the
heading while preserving XY. Translation still captures a new spot on release.

For offline analysis run `python3 scripts/litewing_hover.py <flight.csv> ...`.
Dry runs are excluded. Thrust uses the median of flight medians from low-speed,
near-level samples. Older files lack steering and freshness fields. A climb apex
can resemble hover, so verify sustained hover before changing thrust. The tool
never writes settings.

To check optical scale, use **Sensors → Record without flying**. Remove propellers,
keep the drone disarmed, level and at a steady height around 30 cm. Start recording
at the beginning of a marked 50 cm path and stop before lowering the drone.
Record a separate forward and left pass, keeping the same heading. Run
`python3 scripts/litewing_hover.py --carry forward --metres 0.5 <forward.csv>`
and repeat with `--carry left`. The ratio is measured tape distance divided by the
distance inferred from cumulative body-axis counts using the firmware's 4.2°/30 model.
Repeat before interpreting any scale error. This does not calibrate room position.

### Separating altitude and horizontal control

The optional **Height only** switch inside **Hover stability test** selects
level attitude without lateral position correction. Landing starts at three
seconds. It still requires flow and uses the estimated home fence. It can drift
and is intended for a contained test area. Turning the main test off restores
ordinary options. The Spot test retains its five-second timer. Neither switch
arms the aircraft. Review the mode before each takeoff.

The outer PID loops limit accumulated bias and inhibit integration into
saturation. Horizontal integrators are cleared when level mode bypasses them.
The original attitude and rate PID gains are unchanged. Host checks compile
the actual outer controller and filters with simplified platform types. Run
`python3 -m unittest discover -s scripts -p 'test_litewing*.py'` with
`LITEWING_FIRMWARE` pointing at the firmware checkout if outside the default path.

Use `scripts/litewing_hover.py --calibrate-thrust` on independent, comparable CSVs.
It requires a continuous second of level, low-speed, unsteered flight near a
fixed height in each of three recordings and a spread within 5%. The result
is a candidate, never automatically sent. Avoid pooling different batteries,
payloads or modes. The default report's low-speed median is exploratory.

For rotational calibration remove props, stay disarmed, and use a fixture
centred on the flow sensor above a textured surface. Record one slow rotation
from rest to rest through 8–35 degrees per file. Use
`scripts/litewing_hover.py --rotation roll --scale <left-scale> file.csv`
or `--rotation pitch --scale <forward-scale>`. Use the absolute count scales
from the corresponding carry tests. Compare both directions and axes. Translation,
counter resets and gyro sampling error can invalidate the fit. Do not change
the common factor if the estimates disagree. Check the CSV with
`python3 scripts/litewing_estimator.py file.csv > report.html` for correction
totals and the difference between displacement and integrated velocity.

### LiteWing launch reference

Before takeoff with optical flow, the app and link reject nonfinite X/Y or a
horizontal estimate over 2 m from the local origin, even when speed is zero.
This is a preflight sanity check independent of the in-flight fence. If the
firmware advertises `kalman.ground`, a fresh anchored reading (under 500 ms old)
is required too. Check **Sensors → Ground reference**. On older firmware the
reference is unavailable and Calibrate resets home. Dry runs do not arm motors.
For a ground regression check, record at rest, turn the disarmed aircraft on the
same spot, and let it settle. Check that the reference releases and returns,
X/Y return to zero, height remains continuous, and heading is preserved as tilt settles. For flight drift,
compare against an independent physical reference.

### Gravity alignment and lateral damping (LiteWing firmware)

The patched firmware averages the mounting-corrected accelerometer over a
stationary second (at least 80 predictions). The ground anchor uses that
gravity vector for roll and pitch and keeps the current yaw. A sloping
support can therefore give a nonzero resting roll or pitch. The existing
8° maximum slope, fresh range, gyro, motion and motor checks still apply.
This alignment does not identify a sensor mounting offset independently
of the slope. A full estimator reset is separate and can reset yaw.

In fixed XYZ position hold, extra lateral damping requires recent accepted
optical flow (at most 50 ms old, quality at least 10), usable downward range,
estimated and requested heights at least 15 cm, and six consecutive 100 Hz
controller samples consistent with drift. It checks body-relative displacement
over 5 mm, outward speed between 4 and 50 cm/s, and an existing PID request
in the corrective direction. The extra roll ramps at up to 5°/s, caps at
0.75°, and clears on lost eligibility, steering, changed targets or return
motion. The firmware exposes this term as `posCtl.driftRoll` in degrees.
Older flight CSVs do not contain this term or the full-rate gravity samples.

Run `python3 scripts/test_litewing_firmware.py -v` with the firmware checkout
at `~/esp/litewing-firmware` or set `LITEWING_FIRMWARE` to its path.
Use `python3 scripts/litewing_launch.py <flight.csv> ...` to compare launch
timing. Timing is based on separately sampled desktop telemetry.

### Motor startup and liftoff

The launch guard in the LiteWing firmware remembers the most recent verified
stationary floor reference. A thrust request starts a contact check. While
contact is likely, the estimator keeps the horizontal origin and projects
velocity onto world vertical, preserving height, vertical speed and attitude.
It releases on a 2 cm rise with upward speed above 0.10 m/s or two distinct
raised range samples, an 8 cm absolute range, or three consecutive 100 Hz
samples above 1.2 m/s² of horizontal acceleration. A stale or invalid range,
loss of power or 800 ms timeout also releases it. This constraint cannot be
reapplied in flight without a new stationary lock. A release indicates that
contact can no longer be assumed. It does not prove liftoff.

The estimator compares horizontal velocity change with integrated world
acceleration over 150 ms. The two estimates share IMU and attitude errors.
A discrepancy above 0.16 m/s holds the warning for at least 350 ms of
continued powered operation. Automatic absolute XY hold limits each roll
and pitch demand to 4° or the configured limit, whichever is smaller, while
waiting for a comparison, during conflict, when flow is unsuitable, or
when the launch reference was missing. The extra lateral damping is
disabled during limiting. Manual velocity commands and altitude control
are separate. The limit cannot guarantee containment or detect a common
sign error in both estimates.

Flight CSVs append an optional 10 Hz block with these columns.

| Column | Meaning |
| --- | --- |
| launch_phase | 0 free, 1 verified stationary reference, 2 motor startup with likely contact, 3 released |
| velocity_error | Magnitude of velocity disagreement in m/s at the last completed comparison |
| xy_conflict | Velocity disagreement warning |
| xy_limited | Guard requests limited automatic corrections, including during startup |
| drift_roll | Additional roll demand in degrees |
| flow_softened | Count of flow pairs assigned increased measurement variance since boot |
| launch_age_ms | Time since the desktop received this diagnostic block |

Older builds leave these fields empty. Run
`python3 scripts/litewing_contact_replay.py <recordings...>` to compare
the pitch-only launch model using the firmware contact check. Ground lock
is inferred only from the first recorded row. When it is missing, a second
hypothetical case shows sensitivity to that assumption. The log cannot
reproduce sensor bursts, the full estimator or physical motion.


### Too dark for the optical flow

The flow sensor needs a brightly lit floor. At its longest shutter (8191) it matches its picture whole pixels off and
reports movement that never happened: on 20 December a drone sitting still with its motors off jumped by 10 counts with
its lights off, as much as in flight, and by 2 with them on. Its lights only reach the floor while it stands on it, so
the readings look fine before takeoff.

`Telemetry::too_dark` is a shutter of 8000 or more, jumps (`motion.noise`) of 8 counts or more and a range of 15 cm or
more. The page warns whenever it is true, also while the drone is held by hand, which is how to check a room.

After 0.2 s of it in the air the app stops using the position and speed: the drone flies level, steering leans it by
**Steering lean**, and the fence and room limit pause, as both would act on wrong readings. Before this, the drone
fought the steering: holding back on 20 December, it leaned forward, as the flow claimed it was already going back
faster than asked. After half a second the drone lands. **How it flies → Land when the floor is too dark** turns that
landing off; it then keeps flying level and drifts until steered. Once the floor has been light enough for a second it
takes a new spot where it is. Holding only the height does not use the flow, so it never lands for this.

`python3 scripts/litewing_slip.py <flight.csv> ...` measures how badly the flow slipped in recordings.

### Optical-flow confidence and replay

The PMW3901 driver uses each axis's previous jitter estimate alongside the
shutter estimate when the corresponding noise options are enabled. Low-quality
readings do not train the jitter estimate. The camera restart clears it.
Raw cumulative counts remain available for the desktop track.

Before updating either axis, the onboard Kalman filter compares both errors
with the full two-axis innovation covariance, including altitude and velocity
cross terms. A squared Mahalanobis distance above 16 or invalid covariance
rejects the pair. Above 6, the filter multiplies both measurement variances
by the squared distance divided by 6. During a measured IMU disagreement it
also doubles those variances. Neither adjustment widens the rejection gate.
The scalar updates retain their individual five-sigma checks. The existing
`flow_rejects` counter includes failed pair checks and scalar rejections.
`flow_softened` counts pairs selected for reduced weight. Both are cumulative.
These checks cannot detect every consistent sensor bias or axis error.

Run `python3 scripts/litewing_flow_replay.py <recordings...>` with
`LITEWING_FIRMWARE` pointing to the firmware checkout (default
`~/esp/litewing-firmware`). It compiles the actual flow and scalar updates
with host matrix operations. Each distinct fresh recorded residual starts
a separate update with nominal 5 ms timing, diagonal velocity covariance,
level orientation, and the larger jitter value for both axes. The old scalar
gain and new update share those assumptions. The tool varies the noise
standard deviation by ±20%. Missing bursts, asynchronous telemetry and
unrecorded covariance prevent a full trajectory or flight replay.
