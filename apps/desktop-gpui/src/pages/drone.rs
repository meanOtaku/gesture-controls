//! Drone (`DronePage.tsx`): flies a Wi-Fi drone from the watch. The backend enforces every rule; the page shows the
//! state, the live view with the drift marker, and asks. While it is open and connected it sends a heartbeat every
//! 100 ms with what the buttons and arrow keys ask for, so a stuck button cannot keep the drone moving and a closed
//! page makes the pilot land.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Image, ImageFormat, InteractiveElement, IntoElement, MouseButton,
    ParentElement, PathBuilder, SharedString, StatefulInteractiveElement, Styled, Window, canvas,
    div, img, point, prelude::FluentBuilder, px,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::data::{bool_at, f64_at, polled, str_at};
use crate::nav::Page;
use crate::shell::Shell;
use crate::theme::{NERV, alpha, font};
use crate::ui::{self, Modules, Variant, on};

const TICK: Duration = Duration::from_millis(100);
const FRAME_RETRY: Duration = Duration::from_millis(50);
/// How hard the height buttons push the throttle, and the steering buttons and arrow keys.
const HEIGHT_RATE: i8 = 30;
const NUDGE: i8 = 25;
const MAX_TRIM: i8 = 20;
/// The measure works on a 160 by 90 picture, shown at 640 by 360.
const VIEW_SCALE: f64 = 4.;
const MIN_CONFIDENCE: f64 = 0.25;

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Trim {
    pub aileron: i8,
    pub elevator: i8,
    pub rudder: i8,
}

/// What the page remembers between visits (the React page's local storage).
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub reverse_aileron: bool,
    pub reverse_elevator: bool,
    pub trim: Trim,
    pub auto_hold: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            reverse_aileron: false,
            reverse_elevator: false,
            trim: Trim::default(),
            auto_hold: true,
        }
    }
}

#[derive(Default)]
pub struct State {
    pub prefs: Option<Prefs>,
    /// Height, aileron and elevator the buttons and keys ask for now.
    pub manual: (i8, i8, i8),
    pub confirming_return: bool,
    pub options_open: bool,
    pub details_open: bool,
    pub error: Option<String>,
    pub video: Option<Arc<Image>>,
    pub shown_frame: u32,
    pub running: bool,
    pub video_running: bool,
}

fn prefs_path(shell: &Shell) -> Option<std::path::PathBuf> {
    Some(
        shell
            .host
            .path()
            .app_config_dir()
            .ok()?
            .join("gpui-drone.json"),
    )
}

fn prefs(shell: &mut Shell) -> Prefs {
    if let Some(p) = shell.states.drone.prefs {
        return p;
    }
    let loaded: Prefs = prefs_path(shell)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    shell.states.drone.prefs = Some(loaded);
    loaded
}

fn save_prefs(shell: &mut Shell, next: Prefs, cx: &mut Context<Shell>) {
    shell.states.drone.prefs = Some(next);
    if let Some(path) = prefs_path(shell) {
        // Still applies for now if it cannot be remembered.
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
        let _ = std::fs::write(path, serde_json::to_string(&next).unwrap_or_default());
    }
    cx.notify();
}

fn drone(shell: &Shell) -> Value {
    shell.snapshot.drone.clone()
}

/// Starts the page's loop: the state every 100 ms and, while connected, the heartbeat. It ends when the page is left.
fn start(shell: &mut Shell, cx: &mut Context<Shell>) {
    if shell.states.drone.running {
        return;
    }
    shell.states.drone.running = true;
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            let go = this.update(cx, |shell, cx| {
                if shell.page != Page::Drone {
                    shell.states.drone.running = false;
                    shell.states.drone.manual = (0, 0, 0);
                    return false;
                }
                shell.invoke(
                    "get_drone_state",
                    json!({}),
                    cx,
                    |shell, result, _| match result {
                        Ok(v) => shell.shared.put(&polled("get_drone_state"), v),
                        Err(e) => shell.states.drone.error = Some(e),
                    },
                );
                if str_at(&shell.snapshot.drone, "phase") == Some("open") {
                    let p = prefs(shell);
                    let (height, aileron, elevator) = shell.states.drone.manual;
                    let input = json!({
                        "height": height,
                        "aileron": if p.reverse_aileron { -aileron } else { aileron },
                        "elevator": if p.reverse_elevator { -elevator } else { elevator },
                        "trimAileron": p.trim.aileron,
                        "trimElevator": p.trim.elevator,
                        "trimRudder": p.trim.rudder,
                        "autoHold": p.auto_hold,
                    });
                    shell.invoke(
                        "drone_heartbeat",
                        json!({ "input": input }),
                        cx,
                        |_, _, _| {},
                    );
                    start_video(shell, cx);
                }
                true
            });
            if !matches!(go, Ok(true)) {
                break;
            }
        }
    })
    .detach();
}

/// Shows each new frame as soon as the backend has it, then asks for the next.
fn start_video(shell: &mut Shell, cx: &mut Context<Shell>) {
    if shell.states.drone.video_running {
        return;
    }
    shell.states.drone.video_running = true;
    let host = shell.host.clone();
    cx.spawn(async move |this, cx| {
        loop {
            let after = this.update(cx, |shell, _| {
                let open = shell.page == Page::Drone
                    && str_at(&shell.snapshot.drone, "phase") == Some("open");
                open.then_some(shell.states.drone.shown_frame)
            });
            let Ok(Some(after)) = after else { break };
            let host = host.clone();
            let bytes = cx
                .background_executor()
                .spawn(async move {
                    host.state::<desktop_core::drone::DroneRuntime>()
                        .frame_after(after)
                })
                .await;
            if bytes.len() <= 4 {
                cx.background_executor().timer(FRAME_RETRY).await;
                continue;
            }
            let number = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let image = Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes[4..].to_vec()));
            let kept = this.update(cx, |shell, cx| {
                shell.states.drone.shown_frame = number;
                shell.states.drone.video = Some(image);
                cx.notify();
            });
            if kept.is_err() {
                break;
            }
        }
        this.update(cx, |shell, _| {
            shell.states.drone.video_running = false;
            shell.states.drone.video = None;
        })
        .ok();
    })
    .detach();
}

/// The arrow keys steer while armed. Returns whether the key was taken.
pub fn key_down(shell: &mut Shell, key: &str, cx: &mut Context<Shell>) -> bool {
    if bool_at(&drone(shell), "armed") != Some(true) {
        return false;
    }
    let m = &mut shell.states.drone.manual;
    match key {
        "up" => m.2 = NUDGE,
        "down" => m.2 = -NUDGE,
        "left" => m.1 = -NUDGE,
        "right" => m.1 = NUDGE,
        _ => return false,
    }
    cx.notify();
    true
}

pub fn key_up(shell: &mut Shell, key: &str, _: &mut Context<Shell>) {
    let m = &mut shell.states.drone.manual;
    match key {
        "up" | "down" => m.2 = 0,
        "left" | "right" => m.1 = 0,
        _ => {}
    }
}

fn run(shell: &mut Shell, command: &'static str, args: Value, cx: &mut Context<Shell>) {
    shell.states.drone.error = None;
    shell.invoke(command, args, cx, |shell, result, _| match result {
        Ok(v) if !v.is_null() => shell.shared.put(&polled("get_drone_state"), v),
        Ok(_) => {}
        Err(e) => shell.states.drone.error = Some(e),
    });
}

fn act(
    id: &'static str,
    text: &str,
    variant: Variant,
    enabled: bool,
    command: &'static str,
    args: Value,
    cx: &mut Context<Shell>,
) -> AnyElement {
    ui::button(
        id,
        text.to_string(),
        variant,
        enabled,
        on(cx.listener(move |shell, _, _, cx| run(shell, command, args.clone(), cx))),
    )
    .into_any_element()
}

/// A button that pushes while held down: `axis` 0 height, 1 aileron, 2 elevator.
fn hold_button(
    id: &'static str,
    text: &str,
    enabled: bool,
    axis: usize,
    value: i8,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let set = move |shell: &mut Shell, v: i8| {
        let m = &mut shell.states.drone.manual;
        match axis {
            0 => m.0 = v,
            1 => m.1 = v,
            _ => m.2 = v,
        }
    };
    let button = ui::button(
        id,
        text.to_string(),
        Variant::Outline,
        enabled,
        on(|_, _, _| {}),
    );
    if !enabled {
        return button.into_any_element();
    }
    button
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |shell, _, _, _| set(shell, value)),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |shell, _, _, _| set(shell, 0)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |shell, _, _, _| set(shell, 0)),
        )
        .into_any_element()
}

fn signed(v: f64) -> String {
    if v > 0. {
        format!("+{v}")
    } else {
        format!("{v}")
    }
}

fn live_view(video: Option<Arc<Image>>, d: &Value) -> AnyElement {
    let trusted = f64_at(d, "flow.confidence").is_some_and(|c| c >= MIN_CONFIDENCE);
    let (dx, dy) = (
        f64_at(d, "driftX").unwrap_or(0.) * VIEW_SCALE,
        f64_at(d, "driftY").unwrap_or(0.) * VIEW_SCALE,
    );
    let has_video = video.is_some();
    div()
        .relative()
        .w(px(640.))
        .h(px(360.))
        .bg(NERV.bg)
        .border_1()
        .border_color(NERV.frame)
        .when_some(video, |this, image| this.child(img(image).size_full()))
        .when(!has_video, |this| {
            this.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::text("No video", 15., gpui::white())),
            )
        })
        .when(has_video, |this| {
            this.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let sx = f32::from(bounds.size.width) / 640.;
                        let sy = f32::from(bounds.size.height) / 360.;
                        let at = |x: f64, y: f64| {
                            point(
                                bounds.origin.x + px(x as f32 * sx),
                                bounds.origin.y + px(y as f32 * sy),
                            )
                        };
                        let mut centre = PathBuilder::stroke(px(1.5));
                        centre.move_to(at(310., 180.));
                        centre.line_to(at(330., 180.));
                        centre.move_to(at(320., 170.));
                        centre.line_to(at(320., 190.));
                        if let Ok(path) = centre.build() {
                            window.paint_path(path, alpha(gpui::rgb(0xffffff), 0.7));
                        }
                        let colour = if trusted {
                            gpui::rgb(0x4ade80)
                        } else {
                            gpui::rgb(0xf87171)
                        };
                        let (x, y) = (320. + dx, 180. + dy);
                        let mut marker = PathBuilder::stroke(px(2.));
                        marker.move_to(at(320., 180.));
                        marker.line_to(at(x, y));
                        for i in 0..=24 {
                            let a = i as f64 / 24. * std::f64::consts::TAU;
                            let p = at(x + 6. * a.cos(), y + 6. * a.sin());
                            if i == 0 {
                                marker.move_to(p)
                            } else {
                                marker.line_to(p)
                            }
                        }
                        if let Ok(path) = marker.build() {
                            window.paint_path(path, colour);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        })
        .into_any_element()
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    start(shell, cx);
    let p = prefs(shell);
    let d = drone(shell);
    let known = !d.is_null();
    let phase = str_at(&d, "phase").unwrap_or("disconnected").to_string();
    let connected = phase == "open";
    let linked = connected || phase == "opening";
    let armed = bool_at(&d, "armed") == Some(true);
    let took_off = bool_at(&d, "tookOff") == Some(true);
    if !armed || !took_off {
        shell.states.drone.confirming_return = false;
    }
    let state = &shell.states.drone;
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Drone",
        "Hold the watch button and tilt your wrist to steer a Wi-Fi drone.",
        None,
    ));
    if let Some(e) = state.error.clone() {
        page = page.child(ui::warning("The drone did not do that", Some(e.into())));
    }
    if bool_at(&d, "failsafeTripped") == Some(true) {
        page = page.child(ui::warning(
            "Failsafe",
            Some("Nothing was keeping the link alive, so the drone was told to land. Arm again to carry on.".into()),
        ));
    }
    if let Some(fault) = str_at(&d, "holdFault") {
        page = page.child(ui::warning("Hold", Some(fault.to_string().into())));
    }

    // Connection.
    let description = if !known {
        "Asking the drone link…".to_string()
    } else if phase == "disconnected" {
        if bool_at(&d, "onNetwork") == Some(true) {
            "Not connected"
        } else {
            "Waiting for the drone's Wi-Fi"
        }
        .into()
    } else {
        match phase.as_str() {
            "opening" => "Connecting",
            "open" => "Connected",
            "failed" => "No answer from the drone",
            "closed" => "Closed",
            _ => "Not connected",
        }
        .into()
    };
    let unknown = f64_at(&d, "unknownPackets").unwrap_or(0.);
    let details_open = state.details_open;
    let mut details = Vec::new();
    if known {
        details.push(format!(
            "{}Video {} frames a second, total {}, skipped {}.",
            str_at(&d, "firmware")
                .map(|f| format!("Firmware {f}. "))
                .unwrap_or_default(),
            f64_at(&d, "videoRate").map_or("–".into(), |r| r.to_string()),
            f64_at(&d, "videoFrames").unwrap_or(0.),
            f64_at(&d, "videoSkipped").unwrap_or(0.),
        ));
        if let Some(r) = d.get("report").filter(|r| !r.is_null()) {
            details.push(format!(
                "The drone reports fly state {}, battery {} (raw, scale not yet known), speed {}.",
                f64_at(r, "flyState").unwrap_or(0.),
                f64_at(r, "battery").unwrap_or(0.),
                f64_at(r, "speed").unwrap_or(0.)
            ));
        }
        if unknown > 0. {
            details.push(format!(
                "The drone sent {unknown} {} the app does not understand, possibly status or sensor data.{}",
                if unknown == 1. { "packet" } else { "packets" },
                str_at(&d, "unknownPacketsFile").map(|f| format!(" The first 200 are saved in {f}.")).unwrap_or_default()
            ));
        }
    }
    let connection = ui::body()
        .child(div().flex().gap(px(8.)).child(if linked {
            act(
                "drone-disconnect",
                "Disconnect",
                Variant::Outline,
                true,
                "drone_disconnect",
                json!({}),
                cx,
            )
        } else {
            act(
                "drone-connect",
                "Connect",
                Variant::Primary,
                known,
                "drone_connect",
                json!({}),
                cx,
            )
        }))
        .when(known, |this| {
            this.child(ui::disclosure(
                "drone-details",
                format!(
                    "Link details{}",
                    if unknown > 0. {
                        " (unknown packets)"
                    } else {
                        ""
                    }
                ),
                details_open,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.drone.details_open = !shell.states.drone.details_open;
                    cx.notify();
                })),
                move || {
                    details
                        .into_iter()
                        .fold(div().flex().flex_col().gap(px(6.)), |d, line| {
                            d.child(ui::hint(line))
                        })
                        .into_any_element()
                },
            ))
        });
    page = page.child(
        modules
            .module("Connection", Some(description.into()), None)
            .child(connection),
    );

    // Camera tracking.
    let flow = d.get("flow").filter(|f| !f.is_null()).cloned();
    let holding = bool_at(&d, "holding") == Some(true);
    let calibrating = str_at(&d, "holdPhase") == Some("calibrating");
    let correction = match (
        f64_at(&d, "correction.aileron"),
        f64_at(&d, "correction.elevator"),
    ) {
        (Some(a), Some(e)) => format!("aileron {}, elevator {}", signed(a), signed(e)),
        _ => "nothing: the picture cannot be trusted".into(),
    };
    let tracking = ui::body()
        .child(live_view(state.video.clone(), &d))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(act("drone-centre", "Set centre", Variant::Outline, connected, "drone_reset_drift", json!({}), cx))
                .when(known, |this| {
                    this.child(ui::hint(format!(
                        "Drift {:.1}, {:.1} px{}",
                        f64_at(&d, "driftX").unwrap_or(0.),
                        f64_at(&d, "driftY").unwrap_or(0.),
                        flow.as_ref().and_then(|f| f64_at(f, "zoom")).map(|z| format!(", zoom {:.1}%", z * 100.)).unwrap_or_default()
                    )))
                }),
        )
        .child(ui::hint("Hold position moves the drone sideways and forward and back while it measures. Keep a metre clear all round."))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(if holding {
                    act("drone-unhold", "Stop holding", Variant::Outline, true, "drone_set_hold", json!({ "enabled": false }), cx)
                } else {
                    act("drone-hold", "Hold position", Variant::Primary, armed && took_off, "drone_set_hold", json!({ "enabled": true }), cx)
                })
                .when(known, |this| {
                    this.child(ui::hint(format!(
                        "{} {correction}",
                        if calibrating { "Measuring the drone, sending" } else if holding { "Sending" } else { "Would send" }
                    )))
                }),
        );
    page = page.child(
        modules
            .module(
                "Camera tracking",
                Some(
                    flow.as_ref()
                        .and_then(|f| f64_at(f, "confidence"))
                        .map_or("Waiting for two good frames".into(), |c| {
                            format!("Agreement {:.0}%", c * 100.)
                        })
                        .into(),
                ),
                None,
            )
            .child(tracking),
    );

    // Flight.
    let flight_state = if !armed {
        "Not armed"
    } else if calibrating {
        "Armed, measuring the drone"
    } else if str_at(&d, "holdPhase") == Some("holding") {
        "Armed, holding position"
    } else if bool_at(&d, "steering") == Some(true) {
        "Armed, steering"
    } else {
        "Armed"
    };
    let can_arm = connected
        && !armed
        && (bool_at(&d, "watchStreaming") == Some(true) || bool_at(&d, "pageAlive") == Some(true));
    let mut flight = ui::body()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(act("drone-gyro", "Calibrate gyro", Variant::Outline, connected && !armed, "drone_calibrate_gyro", json!({}), cx))
                .child(act("drone-arm", "Arm", Variant::Primary, can_arm, "drone_arm", json!({}), cx))
                .child(act("drone-takeoff", "Take off", Variant::Primary, armed && !took_off, "drone_take_off", json!({}), cx))
                .child(hold_button("drone-climb", "Climb", armed, 0, HEIGHT_RATE, cx))
                .child(hold_button("drone-descend", "Descend", armed, 0, -HEIGHT_RATE, cx))
                .child(act("drone-land", "Land", Variant::Outline, linked, "drone_land", json!({}), cx))
                .child(act("drone-stop", "Stop", Variant::Destructive, linked, "drone_stop", json!({}), cx)),
        )
        .when_some(str_at(&d, "flightLog").map(str::to_string), |this, log| this.child(ui::hint(format!("Recording this flight to {log}"))))
        .child(ui::hint(
            "Steer with these buttons or the arrow keys; steering ends hold. Nudge gently first: the directions are unchecked on this drone (reverse them under Flight options).",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(hold_button("drone-left", "Left", armed, 1, -NUDGE, cx))
                .child(hold_button("drone-forward", "Forward", armed, 2, NUDGE, cx))
                .child(hold_button("drone-back", "Back", armed, 2, -NUDGE, cx))
                .child(hold_button("drone-right", "Right", armed, 1, NUDGE, cx)),
        );

    // Flight options, folded.
    let options_open = shell.states.drone.options_open;
    let confirming = shell.states.drone.confirming_return;
    let returning = bool_at(&d, "returning") == Some(true);
    let headless = bool_at(&d, "headless") == Some(true);
    let has_calibration = bool_at(&d, "hasHoldCalibration") == Some(true);
    let check =
        |id: &'static str, text: &str, checked: bool, enabled: bool, handler: ui::Handler| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(ui::checkbox(id, checked, enabled, handler))
                .child(ui::text(text.to_string(), 14., NERV.text))
        };
    let trim_row = |label: &str, axis: usize, value: i8, cx: &mut Context<Shell>| {
        let nudge = move |by: i8| {
            on(cx.listener(move |shell, _, _, cx| {
                let mut next = prefs(shell);
                let slot = match axis {
                    0 => &mut next.trim.aileron,
                    1 => &mut next.trim.elevator,
                    _ => &mut next.trim.rudder,
                };
                *slot = (*slot + by).clamp(-MAX_TRIM, MAX_TRIM);
                save_prefs(shell, next, cx);
            }))
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .w(px(88.))
                    .child(ui::text(label.to_string(), 14., NERV.text)),
            )
            .child(ui::button(
                SharedString::from(format!("trim-{axis}-down")),
                "−",
                Variant::Outline,
                true,
                nudge(-1),
            ))
            .child(
                div()
                    .w(px(40.))
                    .flex()
                    .justify_center()
                    .font_family(font::MONO_BOLD)
                    .text_color(NERV.green)
                    .child(if value > 0 {
                        format!("+{value}")
                    } else {
                        value.to_string()
                    }),
            )
            .child(ui::button(
                SharedString::from(format!("trim-{axis}-up")),
                "+",
                Variant::Outline,
                true,
                nudge(1),
            ))
    };
    let options = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(check(
            "drone-headless",
            "Headless mode",
            headless,
            connected,
            on(cx.listener(move |shell, _, _, cx| run(shell, "drone_set_headless", json!({ "enabled": !headless }), cx))),
        ))
        .child(ui::hint("Steers by the direction it faced when the mode began, not by its nose: point it away from you first. Sent only while armed; Stop turns it off."))
        .child(if returning {
            div().child(act("drone-cancel-return", "Cancel return", Variant::Outline, true, "drone_set_return", json!({ "enabled": false }), cx))
        } else if confirming {
            div()
                .flex()
                .gap(px(8.))
                .child(ui::button(
                    "drone-confirm-return",
                    "Confirm return",
                    Variant::Destructive,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.states.drone.confirming_return = false;
                        run(shell, "drone_set_return", json!({ "enabled": true }), cx);
                    })),
                ))
                .child(ui::button(
                    "drone-keep-flying",
                    "Keep flying",
                    Variant::Outline,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.states.drone.confirming_return = false;
                        cx.notify();
                    })),
                ))
        } else {
            div().child(ui::button(
                "drone-return",
                "Return home",
                Variant::Outline,
                armed && took_off,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.drone.confirming_return = true;
                    cx.notify();
                })),
            ))
        })
        .child(ui::hint(if returning {
            "Returning. It ends by itself after 10 seconds, or with Cancel return, Land or Stop. Hold is off while it returns."
        } else {
            "The drone's advertised one-key return has never been tried from this app. With no GPS it can only fly back the way it faced at takeoff, and may not stop by itself, so use it only in open space with Land or Stop ready."
        }))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(16.))
                .child(check(
                    "drone-rev-aileron",
                    "Reverse left and right",
                    p.reverse_aileron,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        let mut next = prefs(shell);
                        next.reverse_aileron = !next.reverse_aileron;
                        save_prefs(shell, next, cx);
                    })),
                ))
                .child(check(
                    "drone-rev-elevator",
                    "Reverse forward and back",
                    p.reverse_elevator,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        let mut next = prefs(shell);
                        next.reverse_elevator = !next.reverse_elevator;
                        save_prefs(shell, next, cx);
                    })),
                )),
        )
        .child(ui::hint("Trim cancels a steady drift: if it always slides one way after takeoff, nudge that axis the other way a step at a time. Remembered."))
        .child(trim_row("Sideways", 0, p.trim.aileron, cx))
        .child(trim_row("Forward", 1, p.trim.elevator, cx))
        .child(trim_row("Turning", 2, p.trim.rudder, cx))
        .child(div().child(ui::button(
            "drone-reset-trim",
            "Reset trim",
            Variant::Outline,
            true,
            on(cx.listener(|shell, _, _, cx| {
                let mut next = prefs(shell);
                next.trim = Trim::default();
                save_prefs(shell, next, cx);
            })),
        )))
        .child(check(
            "drone-auto-hold",
            "Hold position after takeoff",
            p.auto_hold,
            true,
            on(cx.listener(|shell, _, _, cx| {
                let mut next = prefs(shell);
                next.auto_hold = !next.auto_hold;
                save_prefs(shell, next, cx);
            })),
        ))
        .child(ui::hint(if has_calibration {
            "Three seconds after Take off, once the drone has finished its own climb, the app holds that spot using the saved measurement, with no test pushes."
        } else {
            "Needs one measurement first: take off in an open space and choose Hold position once. Its result is saved for later flights."
        }));
    flight = flight.child(ui::disclosure(
        "drone-options",
        "Flight options: headless mode, return home, reversing the steering, trim, and holding after takeoff",
        options_open,
        on(cx.listener(|shell, _, _, cx| {
            shell.states.drone.options_open = !shell.states.drone.options_open;
            cx.notify();
        })),
        move || options.into_any_element(),
    ));
    page = page.child(
        modules
            .module("Flight", Some(flight_state.into()), None)
            .child(flight),
    );
    page.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_default_to_holding_after_takeoff_and_read_old_files() {
        assert!(Prefs::default().auto_hold);
        let p: Prefs = serde_json::from_str(r#"{ "reverseAileron": true }"#).unwrap();
        assert!(p.reverse_aileron && p.auto_hold && p.trim == Trim::default());
    }
}
