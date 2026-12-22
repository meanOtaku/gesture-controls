# LiteWing: CRTP over UDP

How the desktop talks to a CircuitDigest LiteWing, an ESP32-S3 drone running Espressif's
[ESP-Drone](https://github.com/espressif/esp-drone) firmware. ESP-Drone is a port of the Crazyflie firmware, so it
speaks Crazyflie's packet format, CRTP, carried over Wi-Fi. The code is `crates/drone-link/src/litewing/`.

The same packets can go through a [flipzero](https://github.com/meanOtaku/flipzero) plugged in by USB, whose hub network
the drone joins (`usb.rs`, and `src/dongle.cpp` there). Each frame is `0x00 COBS(type, payload, crc16) 0x00`, CRC-16
CCITT from 0xFFFF, little-endian. Types: `0x01` hello with a 4-byte token, every 0.5 s; `0x02` CRTP to the drone; `0x81`
flipzero's status; `0x82` CRTP from the drone. CRTP crosses USB without the sum byte: flipzero adds and checks it.

Unlike the [WIFI UAV drone](wifi-uav-drone.md), the LiteWing reports back. Fitted with the positioning module (a
PMW3901 optical-flow sensor and a VL53L1X distance sensor), it holds its own height and position, so the desktop asks
for a height and speeds rather than raw sticks.

**Status:** written from the ESP-Drone source and tested against a stand-in drone on loopback
(`crates/drone-link/tests/litewing.rs`). On the real drone (2026-12-17, firmware built from CircuitDigest's source
with home Wi-Fi added, ESP-IDF v4.4.8):

- `litewing_check` (never arms) over home Wi-Fi: round trip 8–14 ms, 0 bad checksums, newer table requests answered,
  307 log variables, every wanted variable found and streaming. This confirms the framing, reply addressing, echo and
  log service.
- The first hop failed. Takeoff then ramped the height up from zero at 0.25 m/s; the drone sat on the ground for
  3 s with motors running, rolled to 19° and skidded, then jumped, read 65.535 m from its distance sensor and flipped.
  A 30° tilt check cut the motors. Takeoff now asks for the full height at once, as CircuitDigest's scripts do, and
  the flight rules below cut the motors far earlier in each of those failures. Not yet flown again.

Check a drone first with `cargo run -p drone-link --example litewing_check`, which never arms. The hop is
`cargo run -p drone-link --example litewing_hop`; run it from a terminal you can press Enter in, as Enter cuts the
motors.

## Network

| Fact | Value | Source |
| --- | --- | --- |
| Drone address | `192.168.43.42`, its own access point, handing out addresses by DHCP | `wifi_esp32.c` |
| Drone port | UDP `2390` | `wifi_esp32.c` `UDP_SERVER_PORT` |
| Replies go to | Whoever last sent a valid packet, from its source port. Only one client is tracked | `wifi_esp32.c` `sendto(... &source_addr ...)` |
| First contact | The drone sends nothing until it has received one packet with a good checksum | `wifi_esp32.c` `isUDPConnected` |
| SSID and password | Set at build time: a base name, `_`, and six hex digits of the MAC. Not confirmed for the LiteWing | `wifi_esp32.c` |

## Framing

One CRTP packet per datagram, in both directions:

```text
header (1) | data (0–30) | checksum (1)
```

- **Header:** port in the top four bits, two link bits (sent as `11`, as cflib does), channel in the low two bits.
- **Checksum:** every preceding byte added up, keeping the low eight bits. The firmware drops a packet whose checksum
  is wrong, and appends one to everything it sends. The ESP-Drone docs' example: `30 01 02` gets `33`.
- Stock Bitcraze cflib's UDP driver sends no checksum, so it cannot talk to stock ESP-Drone. If the LiteWing's
  firmware turns out to send none, `LiteWingConfig::checksum` turns it off; `litewing_check nochecksum` tries that.

## What the desktop sends

| Port.channel | Data | Meaning |
| --- | --- | --- |
| 15.0 link echo | a `u32` sequence | Sent every 200 ms. The drone echoes it back, which measures the round trip and shows it is listening |
| 7.0 generic setpoint, type 2 | roll, pitch (°), yaw rate (°/s), height (m), all `f32` | Level at a height, or leaning: no position or speed control. Forward is a negative pitch and left a negative roll. It is all that is sent when only the height is held. Sent while the distance sensor reads under 15 cm on the way up, or under 10 cm on the way down, because the optical flow cannot see the floor that close and acting on its readings threw the drone sideways at takeoff |
| 7.0 generic setpoint, type 7 | `x`, `y`, height (m), yaw (°), all `f32` | Hold a spot. The drone's position controller pulls it back to `x, y` in its own position estimate. Sent while flying and landing, at the spot it took off from or where steering stopped |
| 7.0 generic setpoint, type 5 | `vx`, `vy` (m/s, the drone's own frame), yaw rate (°/s), height (m), all `f32` | Hover. The drone holds the height with its distance sensor and the speeds with optical flow. Sent while steering, and when there is no position reading or the spot was given up |
| 7.0 generic setpoint, type 0 | nothing more | Stop: motors off at once and every controller reset. Sent each period while armed on the ground, and five times in a row after a cut or landing |

The four RGB lights on the positioning module are on port 9, with the commands of CircuitDigest's firmware (their data
pin is GPIO 20; the published source has no driver for them, so ours adds one):

| Port.channel | Data | Meaning |
| --- | --- | --- |
| 9.0 | index, red, green, blue | Set one light, or all with index `FF`. Not shown yet |
| 9.1 | nothing | Show what was set |
| 9.2 | nothing | All off, and stop blinking |
| 9.3 | on, on time, off time (ms, `u16`, **high byte first**) | Blink what is shown, or stop |

The link sends the whole state, one packet a period, and again every 2 s. Our firmware ignores a repeated blink, so it does
not stutter.

Never send a 3.0 commander packet (roll, pitch, yaw, thrust) with everything at zero, although stock Crazyflie
firmware treats it as "motors off". When ESP-Drone finds the positioning module at boot it switches that commander to
position hold (`sensors_mpu6050_hm5883L_ms5611.c`), and there the thrust field is a climb rate: zero means "hold
position and descend at 1 m/s". The motors then run on the ground, the controllers wind up against the floor, and the
mixer drops one motor to zero, so the drone cannot take off. An earlier version of this link sent that packet during
the countdown and every takeoff failed this way.

Setpoints go out every 20 ms. The firmware's own watchdog levels the drone when setpoints stop, and later cuts the
motors.

## Telemetry: the log service, port 5

1. **Reset** (channel 1, `05`): clears blocks left from an earlier session.
2. **Table size** (channel 0): `03` asks the newer form, answered `03 count:u16 crc:u32 …`. If that gets no answer after
   three tries, `01` asks the older form, answered `01 count:u8 crc:u32 …`.
3. **Table items** (channel 0): `02 id:u16`, answered `02 id:u16 type group\0name\0`; or, older, `00 id:u8`. Reading
   stops once every wanted variable has been found.
4. **Create block** (channel 1): `06 block` then, per variable, `(stored_type << 4) | 7` and `id:u16`; or, older, `00
   block` with one-byte ids. Type 7 asks the drone to send every value as an `f32`.
5. **Start block** (channel 1): `03 block period`, with the period in 10 ms units. The desktop asks for 50 ms, and 20 ms for the block with the flow counts.
6. **Data** (channel 2): `block timestamp:u24 values…`.

Each request is sent again after 250 ms without an answer, up to eight times. Variables the drone does not have are
left out.

| Block | Variables |
| --- | --- |
| 1 | `pm.vbat` (V), `stateEstimate.x`, `.y`, `.z` (m), `range.zrange` (mm, shown in m) |
| 2 | `stabilizer.roll`, `.pitch`, `.yaw` (°), `motion.squal` (optical-flow surface quality, 0–255) |
| 6 | Raw `motion.deltaX/Y`, cumulative body-axis `motion.sumX/Y`, and `gyro.x/y` in degrees/s |

The full list is `BLOCKS` in `log.rs`. Blocks 1 and 2 run every 50 ms, block 6 every 40 ms, block 8 every 70 ms, blocks 3, 4, 7 and 13 every 100 ms, and the others every 200 ms: about 145 packets a second. Asking for more than the link carries queues packets in the drone and delays everything, steering included.

### Desktop motion integration

Block 6 carries the raw readings for display. Only differences of cumulative
body-axis counts drive the desktop track. One counter interval is the unsigned
difference of 24-bit drone timestamps in milliseconds, including wrap. A late
packet cannot refresh the flow timer. The desktop rejects intervals over 100 ms,
invalid height or attitude, weak flow, sensor restarts, and inferred horizontal
speeds above 2 m/s. The comparison uses the acknowledged firmware calibration
when available, with default X and Y factors of 1 and gyro factor 1.25.

For a count difference, multiply by the corresponding axis scale and by
4.2° / 30 in radians. Add the integrated gyro Y angle to the forward axis
and subtract gyro X from the left axis, applying the gyro factor in each case.
The implementation estimates rotation from both endpoint rates. Multiply by
the mean tilt-adjusted estimated height, then rotate by the midpoint heading
using the shortest arc. The 4.2° scale matches the firmware model and still
needs a physical distance check. The optional fixed-scale mode interprets its
speed unit at one count per 10 ms. No sample clock is assumed.

The new firmware continues publishing counts while the range is below 15 cm.
Its Kalman filter starts using them at 15 cm and stops below 10 cm or when
valid range data is over 150 ms old. This preserves raw sensor diagnostics.
The desktop independently enforces the same clearance thresholds. The
comparison position is unavailable until two suitable flow packets arrive.
If laptop hold loses continuity, onboard position hold takes over for the rest
of the flight. Both use the same sensor. Neither measures absolute room position.

The console (port 0) is collected line by line. This firmware prints its log on the USB serial port, not here, so it
is usually empty.

## Settings: the parameter service, port 2

Read only, once telemetry is streaming, so it never delays it. The table is read as for the log service (channel 0,
`03` for its size, `02 id:u16` per item, the item's type in the low four bits: size `1 << (type & 3)`, `0x04` float,
`0x08` unsigned). A value is read on channel 1 with `id:u16`, answered `id:u16 status value`; older firmware leaves
the status out, which the reader also accepts. Read: `posCtlPid.thrustBase`, `posCtlPid.thrustMin`, `posCtlPid.zKp`,
`velCtlPid.vzKp`, `stabilizer.estimator`, `stabilizer.controller`. CircuitDigest's scripts tune the first, third and
fourth (thrust base 24000 by default).

Since then settings are also written (channel 2, `id:u16 value`, echoed once applied). `SETTINGS` in `param.rs` lists
them all with their ranges. Those only our firmware has:

| Name | Meaning |
| --- | --- |
| `led.count` | Read only: the RGB lights the firmware drives |
| `range.disable` | 1 keeps the distance sensor out of the height estimate |
| `motion.autoRestart` | 1, the default, restarts the flow sensor after 1 s at quality 0, at most every 2 s |
| `motion.restart` | Write 1 to restart it now. Goes back to 0 |
| `motion.factoryCal` | 1, the default, applies the calibration stored in the flow sensor itself, as PX4 does. Changing it restarts the sensor. `motion.calibrated` logs whether one was found |
| `motion.measured` | 1, the default, counts the flow as at least as unsure as its counts jump about (`flow_noise.h`) |
| `kalman.resetEstimation` | Write 1 to start the position estimate again from 0, 0 and level. Goes back to 0. Refused in the air |

It also logs `motion.restarts`, `motion.answering`, `motion.noise` and the added-up counts `motion.sumX` and `motion.sumY`. On 19 December the flow sensor read quality 0 until the drone was
restarted, which is what the restarts are for. Whether one cures that fault is not known yet.

## Safety

`Flight` (`litewing/flight.rs`) decides what is sent, as `Pilot` does for the WIFI UAV drone:

- Nothing but link echoes and telemetry requests go out until armed, and arming needs the drone answering.
- Takeoff asks for its height at once, 0.3 m unless changed. Landing ramps the height down at 0.25 m/s, then stops the
  motors.
- If the distance sensor has not read 8 cm or more 1.5 s after takeoff, the motors are cut. With no telemetry at all,
  the same timeout cuts them. Landing before leaving the ground just stops the motors.
- While taking off or in the air, roll or pitch beyond 25° cuts the motors. Once off the ground, a distance reading
  of 4 m or more (the sensor reports 65.535 m when it fails) or a height estimate below −0.1 m cuts them too.
- Telemetry older than 500 ms while flying lands the drone.
- Unless changed, speeds are limited to 0.3 m/s, climb to 0.25 m/s and turning to 45 °/s; at most 0.5, 0.5 and 120.
  Height is always 0.2–1.0 m. A value that is not a
  number becomes zero.
- A command older than 200 ms hovers in place. With no command or check-in for 1 s, a flying drone lands and a
  grounded one disarms.
- Hearing nothing from the drone for 500 ms while flying lands it.
- Stop cuts the motors from anywhere. Disarming in the air is refused. Closing the link lands first, giving up and
  stopping the motors after 10 s.

### Flight recording controls

CSV fields `steer_forward`, `steer_left`, `steer_up` (m/s) and `steer_turn` (degrees/s)
are the bounded steering input after expiry and room limits. The legacy `ask_forward`
and `ask_left` fields are laptop controller corrections. `setpoint` identifies the
outgoing packet selected for this tick, including Stop during dry runs. The
`cmd_*` fields give its applicable position, heading, speeds or lean angles.
These are requests, not confirmations of receipt. `nav_age_ms`, `attitude_age_ms`
and `flow_age_ms` are elapsed host time since receipt of blocks 1, 2 and 6.
Blocks arrive asynchronously. Blank fields indicate unavailable or unused data.
`flow_ms` is the block 6 clock on the drone. To replay the comparison track
without opening a link, run
`cargo run -p drone-link --example litewing_replay -- <recording.csv>`.
The replay uses default options. Older recordings have no flow timestamp
and carried the counters in a slower block. Row-time replay of these files
can test clearance logic but cannot recover sensor timing or prove accuracy.

### Estimator and PID diagnostics

A drone exposing `tofHealth.ageMs` sends the age of its most recent valid ToF
measurement in block 1. It holds the last good distance through a bad sample.
The host adds time since block receipt and applies the normal freshness limit.
Older firmware retains the eight-block layout. The new firmware adds four
optional 5 Hz blocks, each with its own receipt age in the CSV.

| Block | Measurements |
| --- | --- |
| 9 | Predicted and scaled measured flow counts and XY position variances |
| 10 | Cumulative XY position corrections from flow and ToF in metres, rejected flow axes and invalid range readings |
| 11 | Position and velocity integral outputs for all three axes |
| 12 | Integral limiting events, Z position variance, body velocity variances, vertical speed target |

Counters and cumulative corrections run from boot. Difference them over the
interval of interest. They include all measurement updates between log frames,
while predicted and measured counts are snapshots. The per-axis flow gate is
five standard deviations of the innovation, using measurement and state
uncertainty. It does not detect a small persistent bias. The tuning fields
`flowCal.scaleX`, `flowCal.scaleY` and `flowCal.gyroFactor` are ground-only in
the app and reset on reboot. Defaults are 1, 1, and 1.25.

### Local ground reference

Log block 7 includes optional uint8 `kalman.ground`, converted to a float on the wire.
The CSV column `ground_phase` is blank on legacy firmware, 0 when free, 1 while
settling and 2 when the local horizontal origin is anchored. At 2, zero X/Y is a
constraint imposed by the firmware. It cannot demonstrate hover accuracy.

The LiteWing firmware requires a second of continuous rest, zero thrust and motor
outputs, no recent flight flag, quiet gyros, and a valid downward range of at
most 6 cm updated within 150 ms. The acceleration vector must stay close to
gravity and within 0.35 m/s² per axis of its resting value. A steady slope up
to 8° is allowed without changing the attitude reference used in flight.

The ground detector checks the last 24 flow bursts. It clips each axis to ±3
counts for a direction test. A net of at least 12 counts accounting for at
least 80% of the absolute counts on either axis cancels settling. A single
burst over 32 counts, a nonfinite value, or 12 bursts of at least 12 counts
also cancel it. The detector clears its history after a 100 ms gap. These
limits apply to ground detection only. The firmware clears horizontal
position, body X/Y velocity and their covariance cross terms at rest. It leaves
height, vertical velocity and attitude intact. Moving and settling the drone on the
floor establishes a new local origin. This is not an absolute room coordinate.

### Ground heading

Heading is relative to estimator initialization. A reboot or a manual estimator
reset starts a new reference. While the drone is grounded, leveling reduces tilt
and preserves the horizontal direction of the body X axis. The correction skips
near-vertical poses, where that projection becomes too short. With the ground
reference anchored, the prediction ignores gyro Z rates below 0.5 degrees/s in
magnitude. This can miss very slow turns. Raw gyro telemetry is unchanged.
The gyroscope alone cannot give absolute compass heading.

For a disarmed heading check, enable Dry run, turn a flat support a quarter turn
counterclockwise viewed from above, pause 15 seconds, then return clockwise.
Compare wrapped yaw changes with the turns and check that the reference releases
and settles again. Rotating the support with the aircraft does not test optical
flow scale or physical translation.

With motor outputs and thrust at zero and the flight flag cleared, the estimator
sets the yaw-error Kalman gain to zero for downward range and optical flow.
The covariance update uses the same gain. Explicit yaw observations and powered
flight retain their existing gains. Check range freshness independently before
interpreting position. A turn can be visible on the gyro even if range is stale.
