//! Watch (`Dashboard.tsx` with `view="watch"`): connection help, the sensors that are off, the watch's telemetry, and
//! the diagnostics folded away: link health, power measurements, and the pulse and health sensors.

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use serde_json::{Value, json};

use crate::chrome;
use crate::data::{bool_at, f64_at, list_at, polled, str_at};
use crate::input::TextInput;
use crate::nav::Page;
use crate::shell::{Shell, ToastKind, not_ported};
use crate::theme::{NERV, font};
use crate::ui::{self, Badge, Modules, Variant, on};

pub struct State {
    pub advanced_open: bool,
    pub show_all_events: bool,
    pub label: Entity<TextInput>,
    pub measurements: Option<Vec<Value>>,
    pub error: Option<String>,
}

impl State {
    pub fn new(_window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            advanced_open: false,
            show_all_events: false,
            label: Shell::new_input("e.g. desk, batching off", "", cx),
            measurements: None,
            error: None,
        }
    }
}

pub const CONTROLLABLE_SENSORS: &[(&str, &str)] = &[
    ("orientation", "Orientation (rotation vector)"),
    ("acceleration", "Accelerometer"),
    ("gyroscope", "Gyroscope"),
    ("ppg_continuous", "Pulse (PPG)"),
    ("heart_rate_continuous", "Heart rate"),
    ("skin_temperature_continuous", "Skin temperature"),
    ("eda_continuous", "EDA"),
];
const IMU_SENSORS: &[&str] = &["orientation", "acceleration", "gyroscope"];
const MODEL_SENSORS: &[&str] = &["acceleration", "gyroscope", "ppg_continuous"];

/// `sensorsOff`: the sensors the connected watch reports as off.
pub fn sensors_off(watch: &Value) -> Vec<(&'static str, &'static str)> {
    if bool_at(watch, "connected") != Some(true) {
        return Vec::new();
    }
    CONTROLLABLE_SENSORS
        .iter()
        .copied()
        .filter(|(id, _)| {
            if IMU_SENSORS.contains(id) {
                watch["sensorStatus"][*id].as_bool() == Some(false)
            } else if *id == "ppg_continuous" {
                str_at(watch, "ppgState") == Some("idle")
            } else {
                watch["medicalStatus"][*id].as_str() == Some("idle")
            }
        })
        .collect()
}

pub fn ppg_state_label(state: Option<&str>) -> &'static str {
    match state {
        Some("idle") => "PPG idle (25Hz continuous)",
        Some("permission_required") => "PPG permission required",
        Some("connecting") => "PPG connecting (25Hz continuous)",
        Some("streaming") => "PPG streaming (25Hz continuous)",
        Some("unavailable") => "PPG unavailable",
        Some("error") => "PPG error",
        _ => "No PPG data",
    }
}

fn phase_label(phase: &str) -> String {
    match phase {
        "idle" => "Idle",
        "scanning" => "Searching for the watch",
        "connecting" => "Connecting",
        "awaiting_trust" => "Waiting for approval",
        "streaming" => "Streaming",
        "failed" => "Retrying",
        "listening" => "Waiting for the watch",
        other => other,
    }
    .to_string()
}

fn phase_hint(d: &Value) -> Option<String> {
    match str_at(d, "phase")? {
        "scanning" => Some("Open the Gesture Watch app and keep its screen on; it must say Waiting.".into()),
        "awaiting_trust" => Some("Tap Trust this computer on the watch.".into()),
        "failed" => Some(str_at(d, "phaseDetail").unwrap_or("The last attempt failed; retrying.").into()),
        "listening" if str_at(d, "transport") == Some("wifi") => Some(
            if str_at(d, "phaseDetail") == Some("no watch seen on the network yet") {
                "No watch seen on this network yet. Open the Gesture Watch app on the same Wi-Fi network and choose Wi-Fi; this computer then asks it to connect."
            } else {
                "This computer sees the watch and keeps asking it to connect. If it never does, open the Gesture Watch app and check it is on Wi-Fi."
            }
            .into(),
        ),
        _ => None,
    }
}

fn end_reason(reason: &str) -> String {
    match reason {
        "heartbeat_timeout" => "The watch went silent",
        "stream_closed" => "The link closed",
        "write_failed" => "A command write failed",
        "cancelled" => "Stopped by this app",
        other => other,
    }
    .to_string()
}

/// `1h 02m`, `4m 07s` or `12s`.
pub fn format_duration(total_seconds: f64) -> String {
    let seconds = total_seconds.max(0.).floor() as u64;
    let (hours, minutes, rest) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {rest:02}s")
    } else {
        format!("{rest}s")
    }
}

fn format_ago(then: Option<f64>, now: f64) -> String {
    match then {
        None => "—".into(),
        Some(then) if now - then < 1000. => "just now".into(),
        Some(then) => format!("{} ago", format_duration((now - then) / 1000.)),
    }
}

fn format_ms(value: Option<f64>) -> String {
    match value {
        None => "—".into(),
        Some(v) if v >= 1000. => format!("{:.1} s", v / 1000.),
        Some(v) => format!("{v} ms"),
    }
}

fn format_clock(unix_ms: f64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn now_ms() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64
}

fn fixed(value: Option<f64>, digits: usize) -> String {
    value
        .filter(|v| v.is_finite())
        .map_or_else(|| "–".into(), |v| format!("{v:.digits$}"))
}

fn minutes(seconds: f64) -> String {
    format!(
        "{} min {} s",
        (seconds / 60.).floor(),
        (seconds % 60.).round()
    )
}

/// `describeRates` of `WatchPowerCard.tsx`: the figures that matter for battery, in one line each.
fn describe_rates(rates: &Value) -> Vec<(String, String, Option<String>)> {
    let mut rows = vec![
        (
            "Average draw".into(),
            format!("{} mA", fixed(f64_at(rates, "averageDrawMa"), 1)),
            Some("From the battery's charge counter.".into()),
        ),
        (
            "Battery".into(),
            format!(
                "{} % an hour",
                fixed(f64_at(rates, "batteryPercentPerHour"), 1)
            ),
            Some("From the percentage: only meaningful over tens of minutes.".into()),
        ),
        (
            "CPU".into(),
            format!("{} %", fixed(f64_at(rates, "cpuPercent"), 1)),
            Some("The watch app's share of one core.".into()),
        ),
        (
            "Sensor wakes".into(),
            format!(
                "{} a second",
                fixed(f64_at(rates, "sensorDeliveriesPerSecond"), 0)
            ),
            Some("How often motion events reached the app: what hardware batching cuts.".into()),
        ),
    ];
    for sensor in list_at(rates, "sensors")
        .iter()
        .filter(|s| bool_at(s, "registered") == Some(true))
    {
        let id = str_at(sensor, "id").unwrap_or("");
        let mut title = id.to_string();
        if let Some(first) = title.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        let asked = f64_at(sensor, "requestedHz")
            .filter(|h| *h > 0.)
            .map(|h| format!(" of {h:.0} asked"))
            .unwrap_or_default();
        let fifo = f64_at(sensor, "fifoMaxEvents").unwrap_or(0.);
        rows.push((
            title,
            format!("{} Hz{asked}", fixed(f64_at(sensor, "achievedHz"), 0)),
            Some(format!(
                "{}. Batching buffer: {}.",
                str_at(sensor, "name").unwrap_or(""),
                if fifo == 0. {
                    "none (this sensor cannot batch)".to_string()
                } else {
                    format!("{fifo} events")
                }
            )),
        ));
    }
    rows.push((
        "Pulse".into(),
        format!(
            "{} Hz, {} deliveries a second",
            fixed(f64_at(rates, "ppgHz"), 0),
            fixed(f64_at(rates, "ppgDeliveriesPerSecond"), 1)
        ),
        None,
    ));
    rows.push((
        "Link".into(),
        format!(
            "{} messages, {} KB a second",
            fixed(f64_at(rates, "messagesPerSecond"), 0),
            fixed(f64_at(rates, "bytesPerSecond").map(|b| b / 1024.), 1)
        ),
        Some(format!(
            "{} dropped, {} refused over this stretch.",
            f64_at(rates, "droppedMessages").unwrap_or(0.),
            f64_at(rates, "refusedSends").unwrap_or(0.)
        )),
    ));
    if let Some(t) = f64_at(rates, "temperatureC") {
        rows.push(("Battery temperature".into(), format!("{t:.1} °C"), None));
    }
    rows
}

fn load_measurements(shell: &mut Shell, cx: &mut Context<Shell>) {
    shell.states.watch.measurements = Some(Vec::new());
    shell.invoke(
        "list_watch_measurements",
        json!({}),
        cx,
        |shell, result, _| match result {
            Ok(list) => {
                shell.states.watch.measurements = Some(list.as_array().cloned().unwrap_or_default())
            }
            Err(error) => shell.states.watch.error = Some(error),
        },
    );
}

pub fn render(shell: &mut Shell, _window: &mut Window, cx: &mut Context<Shell>) -> AnyElement {
    let watch = shell.snapshot.watch.clone();
    let connected = shell.snapshot.watch_connected();
    let mut modules = Modules::default();
    let mut page = ui::page().child(ui::hero(
        "Galaxy Watch",
        "Connection, battery and sensors.",
        Some(ui::connection(
            connected,
            if connected {
                "Watch connected"
            } else {
                "Waiting for watch"
            },
        )),
    ));
    if !connected {
        page = page.child(
            ui::panel().child(ui::heading("Connect your Watch")).child(ui::paragraph(
                "Open the Watch app and enable streaming. Over Bluetooth (the default) keep the watch near this computer; over Wi-Fi keep both on the same network, and note that guest networks may block discovery. Choose which under Settings → Watch.",
            )),
        );
    }

    let off = sensors_off(&watch);
    if !off.is_empty() {
        let blocks = off.iter().any(|(id, _)| MODEL_SENSORS.contains(id));
        page = page.child(
            ui::panel().child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .child(ui::strong("Off:"))
                            .child(ui::text(
                                format!(
                                    "{}.{}",
                                    off.iter().map(|(_, l)| *l).collect::<Vec<_>>().join(", "),
                                    if blocks { " Gesture models read the pulse sensor and the motion sensors, so they cannot score." } else { "" }
                                ),
                                14.,
                                NERV.text,
                            )),
                    )
                    .child(ui::button(
                        "sensors-settings",
                        "Change in Settings",
                        Variant::Outline,
                        true,
                        on(cx.listener(|shell, _, _, cx| shell.select(Page::Settings, cx))),
                    )),
            ),
        );
    }

    let ms = |key: &str| {
        f64_at(&watch, key).map_or("—".into(), |ns| format!("{:.2} ms", ns / 1_000_000.))
    };
    page = page.child(
        modules
            .module(
                if connected {
                    "Watch connected"
                } else {
                    "Waiting for watch"
                },
                Some("Galaxy Watch".into()),
                Some(
                    ui::badge(
                        if connected {
                            "Streaming"
                        } else {
                            "Disconnected"
                        },
                        if connected {
                            Badge::Default
                        } else {
                            Badge::Secondary
                        },
                    )
                    .into_any_element(),
                ),
            )
            .child(
                ui::body().child(ui::columns(
                    3,
                    vec![
                        ui::metric(
                            "Battery",
                            f64_at(&watch, "lastHeartbeat.batteryPercent")
                                .map_or("—".into(), |b| format!("{b:.0}%")),
                        )
                        .into_any_element(),
                        ui::metric("Clock offset", ms("clockOffsetNs")).into_any_element(),
                        ui::metric("Round trip", ms("roundTripNs")).into_any_element(),
                        ui::metric(
                            "On wrist",
                            match bool_at(&watch, "worn") {
                                Some(true) => "Worn",
                                Some(false) => "Not worn · sensors paused",
                                None => "—",
                            },
                        )
                        .into_any_element(),
                        ui::metric(
                            "STEM button",
                            match str_at(&watch, "lastButtonState") {
                                Some("down") => "Held",
                                Some("up") => "Released",
                                _ => "—",
                            },
                        )
                        .into_any_element(),
                    ],
                )),
            ),
    );

    // Diagnostics, folded away (`AdvancedSection`).
    let open = shell.states.watch.advanced_open;
    page = page.child(
        div()
            .id("watch-advanced")
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(10.))
            .border_t_1()
            .border_b_1()
            .border_color(NERV.frame)
            .cursor_pointer()
            .hover(|s| s.bg(NERV.orange_wash))
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.states.watch.advanced_open = !shell.states.watch.advanced_open;
                cx.notify();
            }))
            .child(div().text_color(NERV.orange).child(if open { "▾" } else { "▸" }))
            .child(div().font_family(font::TALL).text_size(px(24.)).text_color(NERV.orange).child("DIAGNOSTICS"))
            .child(ui::hint("Link health, power measurement, the pulse and health sensors, and on-demand captures")),
    );
    if open {
        if shell.states.watch.measurements.is_none() {
            load_measurements(shell, cx);
        }
        page = page
            .child(link_health(shell, &mut modules, cx))
            .child(power(shell, &mut modules, cx))
            .child(wellness(&watch, &mut modules))
            .child(not_ported("On-demand captures (SpO₂, ECG, BIA)"));
    }
    page.into_any_element()
}

fn link_health(shell: &Shell, modules: &mut Modules, cx: &mut Context<Shell>) -> gpui::Div {
    let d = shell.snapshot.link.clone();
    if d.is_null() {
        return modules
            .module(
                "Link health",
                Some("Watch connection diagnostics".into()),
                None,
            )
            .child(ui::body().child(ui::hint("Waiting for the watch link's first report.")));
    }
    let now = now_ms();
    let transport = match str_at(&d, "transport") {
        Some("bluetooth") => "Bluetooth",
        Some("wifi") => "Wi-Fi",
        _ => "—",
    };
    let phase = str_at(&d, "phase").unwrap_or("idle").to_string();
    let n = |k: &str| f64_at(&d, k).unwrap_or(0.);
    let uptime = f64_at(&d, "connectedSinceUnixMs")
        .map_or("—".into(), |since| format_duration((now - since) / 1000.));
    let mut body = ui::body();
    if let Some(hint) = phase_hint(&d) {
        body = body.child(ui::hint(hint));
    }
    if phase == "failed"
        && let Some(retry) = f64_at(&d, "retryInMs")
    {
        body = body.child(ui::hint(format!(
            "Trying again in {}.",
            format_ms(Some(retry))
        )));
    }
    body = body.child(ui::columns(
        3,
        vec![
            ui::metric("Watch", str_at(&d, "peer").unwrap_or("—").to_string()).into_any_element(),
            ui::metric("Connected for", uptime).into_any_element(),
            ui::metric(
                "Last message",
                format_ago(f64_at(&d, "lastMessageUnixMs"), now),
            )
            .into_any_element(),
            ui::metric(
                "Drops / sessions",
                format!("{} / {}", n("drops"), n("sessions")),
            )
            .into_any_element(),
            ui::metric(
                "Write latency (last / worst)",
                format!(
                    "{} / {}",
                    format_ms(f64_at(&d, "writeLastMs")),
                    format_ms(f64_at(&d, "writeMaxMs"))
                ),
            )
            .into_any_element(),
            ui::metric(
                "Sample delay (typical / worst 5%)",
                match f64_at(&d, "delayP50Ms") {
                    None => "—".into(),
                    Some(p50) => format!(
                        "{} / {}",
                        format_ms(Some(p50)),
                        format_ms(f64_at(&d, "delayP95Ms"))
                    ),
                },
            )
            .into_any_element(),
            ui::metric("Longest silence", format_ms(f64_at(&d, "maxGapMs"))).into_any_element(),
            ui::metric(
                "MTU",
                f64_at(&d, "mtu")
                    .filter(|m| *m > 0.)
                    .map_or("—".into(), |m| format!("{m} bytes")),
            )
            .into_any_element(),
            ui::metric("Messages", format!("{}", n("messagesReceived"))).into_any_element(),
            ui::metric(
                "Rejected (invalid / out of order)",
                format!("{} / {}", n("invalidMessages"), n("outOfOrderMessages")),
            )
            .into_any_element(),
            ui::metric(
                "Write failures",
                format!("{} of {}", n("writeFailures"), n("writes")),
            )
            .into_any_element(),
        ],
    ));
    if let Some(end) = d.get("lastEnd").filter(|e| !e.is_null()) {
        body = body.child(ui::hint(format!(
            "Last disconnect {}, after {}: {} — {}.",
            format_ago(f64_at(end, "atUnixMs"), now),
            format_duration(f64_at(end, "sessionSeconds").unwrap_or(0.)),
            end_reason(str_at(end, "reason").unwrap_or("")),
            str_at(end, "detail").unwrap_or("")
        )));
    }
    let copy = serde_json::to_string_pretty(&d).unwrap_or_default();
    body = body.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(ui::label("Recent events"))
            .child(ui::button(
                "copy-diagnostics",
                "Copy diagnostics",
                Variant::Ghost,
                true,
                on(cx.listener(move |shell, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    shell.toast(ToastKind::Success, "Diagnostics copied", None, cx);
                })),
            )),
    );
    let events: Vec<Value> = list_at(&d, "events").iter().rev().cloned().collect();
    let show_all = shell.states.watch.show_all_events;
    if events.is_empty() {
        body = body.child(ui::hint("Nothing has happened on the link yet."));
    } else {
        let mut log = div()
            .flex()
            .flex_col()
            .max_h(px(220.))
            .p(px(12.))
            .bg(NERV.surface_2)
            .border_1()
            .border_color(NERV.frame)
            .font_family(font::MONO)
            .text_size(px(12.5))
            .text_color(NERV.text_2);
        for event in events.iter().take(if show_all { usize::MAX } else { 8 }) {
            let colour = match str_at(event, "level") {
                Some("error") => NERV.red,
                Some("warn") => NERV.amber,
                _ => NERV.text_2,
            };
            log = log.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .text_color(colour)
                    .child(
                        div()
                            .text_color(NERV.cyan)
                            .child(format_clock(f64_at(event, "atUnixMs").unwrap_or(0.))),
                    )
                    .child(str_at(event, "message").unwrap_or("").to_string()),
            );
        }
        body = body.child(div().id("link-events").overflow_y_scroll().child(log));
        if events.len() > 8 {
            body = body.child(ui::button(
                "link-show-all",
                if show_all {
                    "Show fewer".to_string()
                } else {
                    format!("Show all {}", events.len())
                },
                Variant::Ghost,
                true,
                on(cx.listener(|shell, _, _, cx| {
                    shell.states.watch.show_all_events = !shell.states.watch.show_all_events;
                    cx.notify();
                })),
            ));
        }
    }
    modules
        .module(
            "Link health",
            Some(format!("{transport} link to the watch").into()),
            Some(
                ui::badge(
                    phase_label(&phase),
                    if phase == "streaming" {
                        Badge::Default
                    } else {
                        Badge::Secondary
                    },
                )
                .into_any_element(),
            ),
        )
        .child(body)
}

fn power(shell: &Shell, modules: &mut Modules, cx: &mut Context<Shell>) -> gpui::Div {
    let view = shell
        .shared
        .latest("watch-power")
        .or_else(|| shell.shared.latest(&polled("get_watch_power")))
        .unwrap_or(Value::Null);
    let mut body = ui::body();
    if bool_at(&view, "reporting") != Some(true) {
        body = body.child(ui::hint(
            "The watch has not reported its power use: connect it with a build of the watch app that reports it.",
        ));
    } else if let Some(live) = view.get("live").filter(|l| !l.is_null()) {
        body = body.child(ui::hint(format!(
            "Over the last {}:",
            minutes(f64_at(live, "seconds").unwrap_or(0.))
        )));
        if bool_at(live, "charging") == Some(true) {
            body = body.child(ui::alert(
                "The watch is charging: its battery figures do not count.",
            ));
        }
        let rows = describe_rates(live)
            .into_iter()
            .map(|(title, value, hint)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(10.))
                    .border_1()
                    .border_color(NERV.frame)
                    .child(ui::label(title))
                    .child(
                        div()
                            .font_family(font::MONO_BOLD)
                            .text_size(px(14.))
                            .text_color(NERV.green)
                            .child(value),
                    )
                    .when_some(hint, |this, h| this.child(ui::text(h, 11.5, NERV.muted)))
                    .into_any_element()
            })
            .collect();
        body = body.child(ui::columns(3, rows));
    } else {
        body = body.child(ui::hint("Waiting for a second report to work out rates."));
    }
    body = body.child(ui::label("Measure")).child(ui::hint(
        "Take the watch off its charger, start a measurement, and leave it streaming for 30 minutes or more. Then change one thing (a setting, a build) and measure again. Battery figures need at least 10 minutes; longer is better.",
    ));
    if let Some(run) = view.get("run").filter(|r| !r.is_null()) {
        let rates = run.get("rates").filter(|r| !r.is_null());
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .child(ui::strong(str_at(run, "label").unwrap_or("").to_string()))
                .child(ui::text(
                    match rates {
                        Some(r) => format!(
                            "{} so far, {} mA",
                            minutes(f64_at(r, "seconds").unwrap_or(0.)),
                            fixed(f64_at(r, "averageDrawMa"), 1)
                        ),
                        None => "waiting for the watch's next report".into(),
                    },
                    14.,
                    NERV.text,
                ))
                .child(ui::button(
                    "power-stop",
                    "Stop and keep",
                    Variant::Primary,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.invoke(
                            "stop_watch_measurement",
                            json!({}),
                            cx,
                            |shell, result, cx| match result {
                                Ok(_) => {
                                    shell
                                        .states
                                        .watch
                                        .label
                                        .update(cx, |input, cx| input.clear(cx));
                                    load_measurements(shell, cx);
                                }
                                Err(error) => shell.states.watch.error = Some(error),
                            },
                        );
                    })),
                )),
        );
    } else {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(320.)).child(shell.states.watch.label.clone()))
                .child(ui::button(
                    "power-start",
                    "Start measuring",
                    Variant::Primary,
                    true,
                    on(cx.listener(|shell, _, _, cx| {
                        shell.states.watch.error = None;
                        let label = shell.states.watch.label.read(cx).text().to_string();
                        shell.invoke(
                            "start_watch_measurement",
                            json!({ "label": label }),
                            cx,
                            |shell, result, _| match result {
                                Ok(view) => shell.shared.put(&polled("get_watch_power"), view),
                                Err(error) => shell.states.watch.error = Some(error),
                            },
                        );
                    })),
                )),
        );
    }
    if let Some(error) = shell.states.watch.error.clone() {
        body = body.child(ui::warning("Watch power", Some(error.into())));
    }
    let measurements = shell.states.watch.measurements.clone().unwrap_or_default();
    if !measurements.is_empty() {
        let header = [
            "Measurement",
            "Length",
            "Draw",
            "Battery",
            "CPU",
            "Wakes",
            "Motion delay",
            "",
        ];
        let widths = [240., 110., 80., 90., 70., 70., 120., 80.];
        let cell = |text: String, w: f32, colour: gpui::Rgba| {
            div()
                .w(px(w))
                .flex_none()
                .font_family(font::MONO)
                .text_size(px(12.5))
                .text_color(colour)
                .child(text)
        };
        let mut table = div().flex().flex_col().child(
            div()
                .flex()
                .py(px(6.))
                .border_b_1()
                .border_color(NERV.orange)
                .children(header.iter().zip(widths).map(|(h, w)| {
                    div()
                        .w(px(w))
                        .flex_none()
                        .font_family(font::LABEL)
                        .text_size(px(11.5))
                        .text_color(NERV.orange)
                        .child(h.to_uppercase())
                })),
        );
        for m in measurements.iter().rev() {
            let id = str_at(m, "id").unwrap_or("").to_string();
            let r = m.get("rates").filter(|r| !r.is_null());
            let rate = |k: &str, digits: usize| fixed(r.and_then(|r| f64_at(r, k)), digits);
            let started = str_at(m, "startedAt")
                .unwrap_or("")
                .chars()
                .take(16)
                .collect::<String>()
                .replace('T', " ");
            let notes: Vec<&str> = list_at(m, "notes")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .py(px(6.))
                    .border_b_1()
                    .border_color(NERV.frame)
                    .child(
                        div()
                            .w(px(widths[0]))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(ui::text(
                                format!("{} ", str_at(m, "label").unwrap_or("")),
                                13.,
                                NERV.text,
                            ))
                            .child(ui::text(started, 11., NERV.muted))
                            .when(!notes.is_empty(), |this| {
                                this.child(ui::text(notes.join(" "), 11., NERV.red))
                            }),
                    )
                    .child(cell(
                        r.map_or("–".into(), |r| {
                            minutes(f64_at(r, "seconds").unwrap_or(0.))
                        }),
                        widths[1],
                        NERV.green,
                    ))
                    .child(cell(
                        format!("{} mA", rate("averageDrawMa", 1)),
                        widths[2],
                        NERV.green,
                    ))
                    .child(cell(
                        format!("{} %/h", rate("batteryPercentPerHour", 1)),
                        widths[3],
                        NERV.green,
                    ))
                    .child(cell(
                        format!("{} %", rate("cpuPercent", 1)),
                        widths[4],
                        NERV.green,
                    ))
                    .child(cell(
                        format!("{}/s", rate("sensorDeliveriesPerSecond", 0)),
                        widths[5],
                        NERV.green,
                    ))
                    .child(cell(
                        format!(
                            "{} / {} ms",
                            fixed(f64_at(m, "delayP50Ms"), 0),
                            fixed(f64_at(m, "delayP95Ms"), 0)
                        ),
                        widths[6],
                        NERV.green,
                    ))
                    .child(ui::button(
                        SharedString::from(format!("delete-measurement-{id}")),
                        "Delete",
                        Variant::Ghost,
                        true,
                        on(cx.listener(move |shell, _, _, cx| {
                            shell.invoke(
                                "delete_watch_measurement",
                                json!({ "id": id.clone() }),
                                cx,
                                |shell, result, _| match result {
                                    Ok(list) => {
                                        shell.states.watch.measurements =
                                            Some(list.as_array().cloned().unwrap_or_default())
                                    }
                                    Err(error) => shell.states.watch.error = Some(error),
                                },
                            );
                        })),
                    )),
            );
        }
        body = body.child(div().id("measurements").overflow_x_scroll().child(table));
    }
    modules
        .module(
            "Watch power",
            Some("What streaming costs the watch, from the counters it reports every few seconds. Nothing here changes what the watch does.".into()),
            None,
        )
        .child(body)
}

fn wellness(watch: &Value, modules: &mut Modules) -> gpui::Div {
    let sample = watch.get("ppgLastSample").filter(|s| !s.is_null());
    let ch = |k: &str| {
        sample
            .and_then(|s| f64_at(s, k))
            .map_or("—".into(), |v| v.to_string())
    };
    let ppg = modules
        .module(
            ppg_state_label(str_at(watch, "ppgState")),
            Some("Raw PPG · 25Hz continuous · wellness only, not a medical measurement".into()),
            None,
        )
        .child(
            ui::body()
                .child(ui::columns(
                    4,
                    vec![
                        ui::metric(
                            "Rate",
                            f64_at(watch, "ppgRateHz")
                                .map_or("—".into(), |r| format!("{r:.1} Hz")),
                        )
                        .into_any_element(),
                        ui::metric("Green", ch("green")).into_any_element(),
                        ui::metric("Red", ch("red")).into_any_element(),
                        ui::metric("IR", ch("ir")).into_any_element(),
                    ],
                ))
                .child(ui::vector_row(
                    "Channel status (green/red/ir)",
                    match sample {
                        Some(s) => format!(
                            "[{}, {}, {}]",
                            s["greenStatus"], s["redStatus"], s["irStatus"]
                        ),
                        None => "Unavailable".into(),
                    },
                )),
        );
    let on_demand = |key: &str, f: &dyn Fn(&Value) -> String| {
        watch
            .get(key)
            .filter(|v| !v.is_null())
            .map_or("On-demand".into(), f)
    };
    let mut statuses = div().flex().flex_col().gap(px(8.));
    let medical = watch.get("medicalStatus").and_then(Value::as_object);
    match medical.filter(|m| !m.is_empty()) {
        Some(map) => {
            for (tracker, state) in map {
                statuses = statuses.child(ui::vector_row(
                    tracker.replace('_', " "),
                    state.as_str().unwrap_or("").to_string(),
                ));
            }
        }
        None => {
            statuses = statuses.child(ui::vector_row(
                "SDK capability",
                "Waiting for watch sensor status",
            ))
        }
    }
    let health = modules
        .module(
            "Health sensors",
            Some("Samsung Health Sensor SDK".into()),
            None,
        )
        .child(
            ui::body()
                .child(ui::columns(
                    3,
                    vec![
                        ui::metric(
                            "Heart rate",
                            f64_at(watch, "heartRateLast.heartRate")
                                .map_or("—".into(), |h| format!("{h:.0} bpm")),
                        )
                        .into_any_element(),
                        ui::metric(
                            "Skin temperature",
                            f64_at(watch, "skinTemperatureLast.objectTemperatureCelsius")
                                .map_or("—".into(), |t| format!("{t:.1} °C")),
                        )
                        .into_any_element(),
                        ui::metric(
                            "EDA",
                            f64_at(watch, "edaLast.skinConductanceMicrosiemens")
                                .map_or("—".into(), |e| format!("{e:.2} µS")),
                        )
                        .into_any_element(),
                        ui::metric(
                            "SpO₂",
                            on_demand("spo2Last", &|v| {
                                format!("{:.1}%", f64_at(v, "spo2").unwrap_or(0.))
                            }),
                        )
                        .into_any_element(),
                        ui::metric("ECG", on_demand("ecgLast", &|_| "Session received".into()))
                            .into_any_element(),
                        ui::metric(
                            "BIA",
                            f64_at(watch, "biaLast.bodyFatRatio")
                                .map_or("On-demand".into(), |f| format!("{:.1}% fat", f * 100.)),
                        )
                        .into_any_element(),
                    ],
                ))
                .child(statuses),
        );
    let _ = chrome::clock_text;
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(ppg)
        .child(health)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_sensors_read_as_in_the_react_app() {
        assert_eq!(format_duration(3725.), "1h 02m");
        assert_eq!(format_duration(247.), "4m 07s");
        assert_eq!(format_duration(12.), "12s");
        assert_eq!(format_ms(Some(1500.)), "1.5 s");
        let watch = json!({ "connected": true, "sensorStatus": { "gyroscope": false }, "ppgState": "idle", "medicalStatus": {} });
        let off: Vec<_> = sensors_off(&watch).into_iter().map(|(id, _)| id).collect();
        assert_eq!(off, ["gyroscope", "ppg_continuous"]);
    }
}
