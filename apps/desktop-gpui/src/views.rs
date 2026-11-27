//! The three windows of the Tauri app (`main`, `overlay`, `pointer` in `tauri.conf.json`), as GPUI views.

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, Div, Hsla, IntoElement, ParentElement, PathBuilder, Pixels,
    Render, SharedString, Stateful, Styled, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, canvas, div, point, prelude::*, px, rgb, size,
};

use crate::chart::{AXIS_COLORS, Series, line_chart};
use crate::platform;
use crate::telemetry::{MotionSample, SharedTelemetry};

const CHART_SPAN_SECONDS: f64 = 5.0;
const FRAME: Duration = Duration::from_millis(16);
const POINTER_SIZE: f32 = 40.0;
/// Screen pixels per radian of wrist yaw/pitch for the pointer.
const POINTER_GAIN: f64 = 900.0;

/// What every window reads.
pub struct Shared {
    pub telemetry: SharedTelemetry,
    /// The yaw/pitch the pointer treats as the screen's centre; set by "Recenter".
    pub pointer_center: Mutex<Option<[f64; 2]>>,
}

/// Redraws `cx`'s view once a frame, but only when the telemetry changed since the last frame.
fn redraw_on_telemetry<V: 'static>(shared: &Arc<Shared>, cx: &mut Context<V>) -> Task<()> {
    let telemetry = Arc::clone(&shared.telemetry);
    cx.spawn(async move |this, cx| {
        let mut drawn = u64::MAX;
        loop {
            cx.background_executor().timer(FRAME).await;
            let version = telemetry.lock().unwrap().version;
            if version == drawn {
                continue;
            }
            drawn = version;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }
    })
}

// ---------------------------------------------------------------- main window

pub struct MainView {
    shared: Arc<Shared>,
    overlay: Option<WindowHandle<OverlayView>>,
    pointer: Option<WindowHandle<PointerView>>,
    frames: VecDeque<Instant>,
    _redraw: Task<()>,
}

impl MainView {
    pub fn new(shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_telemetry(&shared, cx);
        Self {
            shared,
            overlay: None,
            pointer: None,
            frames: VecDeque::new(),
            _redraw: redraw,
        }
    }

    pub fn options(cx: &App) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1180.), px(820.)),
                cx,
            ))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Spatial Gesture Control (GPUI spike)".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(720.), px(620.))),
            app_id: Some("dev.meanotaku.spatial-gesture-control.gpui".into()),
            ..Default::default()
        }
    }

    pub fn toggle_overlay(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.overlay.take() {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
            return;
        }
        let shared = Arc::clone(&self.shared);
        let options = OverlayView::options(cx);
        self.overlay = cx
            .open_window(options, |_, cx| cx.new(|cx| OverlayView::new(shared, cx)))
            .ok();
        cx.notify();
    }

    pub fn toggle_pointer(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.pointer.take() {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
            return;
        }
        self.recenter();
        let shared = Arc::clone(&self.shared);
        let options = PointerView::options(cx);
        self.pointer = cx
            .open_window(options, |_, cx| cx.new(|cx| PointerView::new(shared, cx)))
            .ok();
        cx.notify();
    }

    fn recenter(&self) {
        let latest = self.shared.telemetry.lock().unwrap().latest();
        *self.shared.pointer_center.lock().unwrap() = latest.map(|s| {
            let [yaw, pitch, _] = s.euler();
            [yaw, pitch]
        });
    }

    fn fps(&mut self) -> usize {
        let now = Instant::now();
        self.frames.push_back(now);
        while self
            .frames
            .front()
            .is_some_and(|t| now - *t > Duration::from_secs(1))
        {
            self.frames.pop_front();
        }
        self.frames.len()
    }
}

fn button(id: &'static str, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(rgb(if active { 0x4dabf7 } else { 0x2c3440 }))
        .bg(rgb(if active { 0x1b3a55 } else { 0x171c23 }))
        .hover(|s| s.bg(rgb(0x222a35)))
        .cursor_pointer()
        .child(label.into())
}

fn stat(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(div().text_xs().text_color(rgb(0x7b8794)).child(label))
        .child(div().text_lg().child(value.into()))
}

fn chart_card(title: &'static str, unit: &'static str, series: Series) -> Div {
    let legend = ["x", "y", "z"].into_iter().zip(AXIS_COLORS).fold(
        div().flex().gap_3(),
        |row, (axis, color)| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().size_2().rounded_full().bg(rgb(color)))
                    .child(axis),
            )
        },
    );
    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap_2()
        .child(
            div()
                .flex()
                .justify_between()
                .child(div().child(format!("{title} ({unit})")))
                .child(legend.text_xs().text_color(rgb(0x9aa5b1))),
        )
        .child(div().flex_1().child(line_chart(series, CHART_SPAN_SECONDS)))
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fps = self.fps();
        let (link, connected, battery, rate, invalid, accel, gyro, euler) = {
            let telemetry = self.shared.telemetry.lock().unwrap();
            let t: Vec<f64> = telemetry.samples.iter().map(|s| s.t).collect();
            let accel = Series {
                t: t.clone(),
                values: telemetry.samples.iter().map(|s| s.accelerometer).collect(),
            };
            let gyro = Series {
                t,
                values: telemetry.samples.iter().map(|s| s.gyroscope).collect(),
            };
            (
                telemetry.link.clone(),
                telemetry.connected,
                telemetry.battery_percent,
                telemetry.rate_hz(),
                telemetry.invalid_messages,
                accel,
                gyro,
                telemetry.latest().map(|s| s.euler()),
            )
        };
        let degrees = |r: f64| format!("{:+.0}°", r.to_degrees());

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_5()
            .bg(rgb(0x0b0e12))
            .text_color(rgb(0xe6edf3))
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size_2p5().rounded_full().bg(rgb(if connected {
                                0x51cf66
                            } else {
                                0xfa5252
                            })))
                            .child(div().text_xl().child("Watch telemetry"))
                            .child(div().text_color(rgb(0x7b8794)).child(link)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                button("overlay", "Volume overlay", self.overlay.is_some())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_overlay(cx)),
                                    ),
                            )
                            .child(
                                button("pointer", "Wrist pointer", self.pointer.is_some())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_pointer(cx)),
                                    ),
                            )
                            .child(
                                button("recenter", "Recenter", false)
                                    .on_click(cx.listener(|this, _, _, _| this.recenter())),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_8()
                    .p_4()
                    .rounded_lg()
                    .bg(rgb(0x12161c))
                    .child(stat("Motion rate", format!("{rate} Hz")))
                    .child(stat("UI frames", format!("{fps} fps")))
                    .child(stat(
                        "Battery",
                        battery.map_or("–".into(), |b| format!("{b}%")),
                    ))
                    .child(stat("Yaw", euler.map_or("–".into(), |e| degrees(e[0]))))
                    .child(stat("Pitch", euler.map_or("–".into(), |e| degrees(e[1]))))
                    .child(stat("Roll", euler.map_or("–".into(), |e| degrees(e[2]))))
                    .child(stat("Refused messages", invalid.to_string())),
            )
            .child(chart_card("Accelerometer", "m/s²", accel))
            .child(chart_card("Gyroscope", "rad/s", gyro))
    }
}

// ---------------------------------------------------------------- volume overlay

/// The Tauri app's `VolumeKnob`, driven here by wrist roll (−90°…+90° → 0…100) to show it live.
pub struct OverlayView {
    shared: Arc<Shared>,
    _redraw: Task<()>,
}

impl OverlayView {
    fn new(shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_telemetry(&shared, cx);
        Self {
            shared,
            _redraw: redraw,
        }
    }

    fn options(cx: &App) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(320.), px(320.)),
                cx,
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        }
    }
}

fn circle(builder: &mut PathBuilder, cx: f32, cy: f32, r: f32, steps: usize, from: f64, to: f64) {
    for i in 0..=steps {
        let a = from + (to - from) * i as f64 / steps as f64;
        let p = point(px(cx + r * a.cos() as f32), px(cy + r * a.sin() as f32));
        if i == 0 {
            builder.move_to(p)
        } else {
            builder.line_to(p)
        }
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        platform::set_click_through(window, true);
        let roll = self
            .shared
            .telemetry
            .lock()
            .unwrap()
            .latest()
            .map_or(0.0, |s| s.euler()[2]);
        let volume = ((roll.to_degrees() + 90.0) / 180.0).clamp(0.0, 1.0);

        div()
            .size_full()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
                        let cx = f32::from(bounds.origin.x + bounds.size.width / 2.);
                        let cy = f32::from(bounds.origin.y + bounds.size.height / 2.);
                        let mut disc = PathBuilder::fill();
                        circle(&mut disc, cx, cy, 140.0, 96, 0.0, 2.0 * PI);
                        disc.close();
                        if let Ok(path) = disc.build() {
                            let mut fill: Hsla = rgb(0x0b0e12).into();
                            fill.a = 0.85;
                            window.paint_path(path, fill);
                        }
                        // A 270° track from the bottom-left, round to the bottom-right.
                        let (from, sweep) = (0.75 * PI, 1.5 * PI);
                        let mut track = PathBuilder::stroke(px(14.));
                        circle(&mut track, cx, cy, 110.0, 96, from, from + sweep);
                        if let Ok(path) = track.build() {
                            window.paint_path(path, rgb(0x232a33));
                        }
                        if volume > 0.005 {
                            let mut level = PathBuilder::stroke(px(14.));
                            circle(&mut level, cx, cy, 110.0, 96, from, from + sweep * volume);
                            if let Ok(path) = level.build() {
                                window.paint_path(path, rgb(0x4dabf7));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xe6edf3))
                    .child(div().text_3xl().child(format!("{:.0}", volume * 100.0)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x7b8794))
                            .child("VOLUME (wrist roll)"),
                    ),
            )
    }
}

// ---------------------------------------------------------------- wrist pointer

/// The Tauri app's 40×40 `pointer` window: a dot that follows the wrist and never takes a click.
pub struct PointerView {
    shared: Arc<Shared>,
    screen: Bounds<Pixels>,
    _redraw: Task<()>,
}

impl PointerView {
    fn new(shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_telemetry(&shared, cx);
        let screen = cx
            .primary_display()
            .map_or(Bounds::default(), |d| d.bounds());
        Self {
            shared,
            screen,
            _redraw: redraw,
        }
    }

    fn options(cx: &App) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(POINTER_SIZE), px(POINTER_SIZE)),
                cx,
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        }
    }

    fn target(&self, sample: MotionSample) -> gpui::Point<Pixels> {
        let [yaw, pitch, _] = sample.euler();
        let [cyaw, cpitch] = self
            .shared
            .pointer_center
            .lock()
            .unwrap()
            .unwrap_or([yaw, pitch]);
        // Wrap the yaw difference into −π…π so crossing ±180° does not throw the dot across the screen.
        let dyaw = (yaw - cyaw + PI).rem_euclid(2.0 * PI) - PI;
        let dpitch = pitch - cpitch;
        let center = self.screen.center();
        let half = POINTER_SIZE as f64 / 2.0;
        let (w, h) = (
            f64::from(self.screen.size.width),
            f64::from(self.screen.size.height),
        );
        let x = (f64::from(center.x) - dyaw * POINTER_GAIN).clamp(0.0, w - 1.0) - half;
        let y = (f64::from(center.y) - dpitch * POINTER_GAIN).clamp(0.0, h - 1.0) - half;
        point(px(x as f32), px(y as f32))
    }
}

impl Render for PointerView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        platform::set_click_through(window, true);
        if let Some(sample) = self.shared.telemetry.lock().unwrap().latest() {
            platform::move_top_left(window, self.target(sample));
        }
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(18.))
                    .rounded_full()
                    .bg(rgb(0x4dabf7))
                    .border_2()
                    .border_color(rgb(0xffffff)),
            )
    }
}
