//! The NERV frame around the pages: the top bar (`NervBars.tsx` HeaderBar), the bottom bar (FooterBar), the sidebar
//! (`AppNav.tsx` with the NERV styling) and the right-hand telemetry panel (`NervTelemetryPanel.tsx`).

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder, px,
};

use crate::data::{self, Snapshot, f64_at, fixed, str_at};
use crate::nav::{self, GROUPS, Page};
use crate::paint;
use crate::shell::Shell;
use crate::theme::{NERV, Tone, alpha, font};
use crate::ui::{self, on};

pub const HEADER_H: f32 = 84.;
pub const FOOTER_H: f32 = 34.;
pub const STRIPE_H: f32 = 6.;
pub const SIDEBAR_W: f32 = 256.;
pub const TELEMETRY_W: f32 = 288.;

pub fn clock_text() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// "05 // GESTURE LIBRARY": the page's place in the navigation order and its name.
pub fn section_identifier(page: Page) -> String {
    let place = nav::order().iter().position(|p| *p == page).unwrap_or(0) + 1;
    format!("{place:02} // {}", page.label().to_uppercase())
}

/// One device in the top bar's row of caution triangles: outlined when off, filled when live.
fn unit(name: &str, tone: Tone, text: &str, index: usize) -> Div {
    let (w, h, gap) = (150., 100., 4.);
    let up = index.is_multiple_of(2);
    let left = match index {
        0 => 0.,
        1 => w / 2. + gap,
        2 => w + gap * 2.,
        _ => w * 1.5 + gap * 3.,
    };
    let lit = matches!(tone, Tone::Active | Tone::Caution);
    let colour = match tone {
        Tone::Active => NERV.green,
        Tone::Caution => NERV.amber,
        _ => gpui::rgb(0x5a5a55),
    };
    let ink = if lit { NERV.bg } else { NERV.muted };
    div()
        .absolute()
        .top(px(-8.))
        .left(px(left))
        .w(px(w))
        .h(px(h))
        .child(paint::triangle(
            up,
            colour,
            if lit { colour } else { NERV.bg },
            4.,
        ))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .when(up, |this| this.bottom(px(20.)))
                .when(!up, |this| this.top(px(18.)))
                .flex()
                .flex_col()
                .items_center()
                .text_color(ink)
                .child(
                    div()
                        .font_family(font::TALL_WIDE)
                        .text_size(px(20.))
                        .line_height(px(20.))
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .font_family(font::MONO_BOLD)
                        .text_size(px(9.))
                        .child(format!("{} {text}", tone.symbol())),
                ),
        )
}

pub fn header(page: Page, snapshot: &Snapshot, width: f32) -> Div {
    let (head_tone, head_text) = snapshot.head_device();
    let (watch_tone, watch_text) = snapshot.watch_device();
    let (drone_tone, drone_text) = snapshot.drone_device();
    let clock = clock_text();
    let clock_w = paint::seven_segment_width(&clock, 40.);
    div()
        .relative()
        .flex_none()
        .h(px(HEADER_H + STRIPE_H + 1.))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(HEADER_H))
                .flex()
                .items_center()
                .gap(px(16.))
                .px(px(20.))
                .bg(NERV.bg)
                .border_b_1()
                .border_color(NERV.orange)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(12.))
                        .child(div().w(px(40.)).h(px(35.)).child(paint::caution_mark()))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_family(font::TALL_WIDE)
                                        .text_size(px(28.))
                                        .line_height(px(28.))
                                        .text_color(NERV.orange)
                                        .child("SPATIAL GESTURE CONTROL"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .child(
                                            div()
                                                .font_family(font::MONO_WIDE)
                                                .text_size(px(10.))
                                                .text_color(NERV.green)
                                                .child("OPERATOR TERMINAL"),
                                        )
                                        .child(
                                            div()
                                                .font_family(font::MINCHO)
                                                .text_size(px(11.))
                                                .text_color(NERV.text)
                                                .child("空間ジェスチャー制御"),
                                        ),
                                ),
                        ),
                )
                .when(width > 1060., |this| {
                    this.child(
                        div()
                            .relative()
                            .flex_none()
                            .h(px(HEADER_H))
                            .w(px(150. * 2.5 + 12.))
                            .ml(px(8.))
                            .overflow_hidden()
                            .child(unit("HEAD", head_tone, head_text, 0))
                            .child(unit("WATCH", watch_tone, watch_text, 1))
                            .child(unit("CAM", Tone::Offline, "OFF", 2))
                            .child(unit("DRONE", drone_tone, drone_text, 3)),
                    )
                })
                .child(div().flex_1())
                .when(width > 1240., |this| {
                    this.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .mr(px(20.))
                            .child(
                                div()
                                    .font_family(font::MONO_WIDE)
                                    .text_size(px(9.))
                                    .text_color(NERV.orange)
                                    .child("ACTIVE TIME DISPLAY:"),
                            )
                            .child(
                                div()
                                    .w(px(clock_w))
                                    .h(px(40.))
                                    .child(paint::seven_segment(clock, 40.)),
                            ),
                    )
                })
                .child(ui::section_plate(section_identifier(page))),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(HEADER_H + 1.))
                .h(px(STRIPE_H))
                .child(paint::hazard()),
        )
}

fn footer_item(label: &str, tone: Tone, text: &str) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(8.))
        .child(div().text_color(NERV.muted).child(label.to_string()))
        .child(
            div()
                .text_color(tone.colour())
                .child(format!("{} {text}", tone.symbol())),
        )
}

pub fn footer(snapshot: &Snapshot, width: f32) -> Div {
    let (head_tone, head_text) = snapshot.head_device();
    let (watch_tone, watch_text) = snapshot.watch_device();
    let (drone_tone, drone_text) = snapshot.drone_device();
    div()
        .relative()
        .flex_none()
        .h(px(FOOTER_H + STRIPE_H + 1.))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .h(px(STRIPE_H))
                .child(paint::hazard()),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(FOOTER_H))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .px(px(20.))
                .bg(NERV.bg)
                .border_t_1()
                .border_color(NERV.orange)
                .font_family(font::MONO_WIDE)
                .text_size(px(11.5))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(22.))
                        .overflow_hidden()
                        .child(footer_item("HEADPHONES", head_tone, head_text))
                        .child(footer_item("WATCH", watch_tone, watch_text))
                        .child(footer_item("CAMERA", Tone::Offline, "OFF"))
                        .child(footer_item("DRONE", drone_tone, drone_text))
                        .child(footer_item("RECORDER", Tone::Offline, "IDLE"))
                        .when_some(snapshot.readiness(), |this, (state, _)| {
                            let (tone, words) = data::readiness_words(state);
                            this.child(footer_item("PINCH", tone, words))
                        }),
                )
                .when(width <= 1240., |this| {
                    this.child(div().text_color(NERV.cyan).child(clock_text()))
                }),
        )
}

impl Shell {
    fn nav_entry(&self, page: Page, number: usize, cx: &mut Context<Self>) -> AnyElement {
        let active = self.page == page;
        let status = self.nav_status(page);
        div()
            .id(page.id())
            .flex()
            .items_center()
            .gap(px(10.))
            .mx(px(8.))
            .px(px(8.))
            .h(px(32.))
            .cursor_pointer()
            .when(active, |this| this.bg(NERV.orange).text_color(NERV.bg))
            .when(!active, |this| {
                this.text_color(NERV.text)
                    .hover(|s| s.bg(NERV.orange_wash).text_color(NERV.orange))
            })
            .on_click(cx.listener(move |shell, _, _, cx| shell.select(page, cx)))
            .child(
                div()
                    .w(px(18.))
                    .flex_none()
                    .font_family(font::MONO_BOLD)
                    .text_size(px(10.5))
                    .text_color(if active { NERV.bg } else { NERV.muted })
                    .child(format!("{number:02}")),
            )
            .child(
                div()
                    .flex_1()
                    .font_family(font::TALL)
                    .text_size(px(21.))
                    .line_height(px(21.))
                    .child(page.label().to_uppercase()),
            )
            .when_some(status, |this, (tone, _)| {
                this.child(div().size(px(8.)).bg(tone.colour()))
            })
            .into_any_element()
    }

    fn group_label(title: &str) -> Div {
        div()
            .flex()
            .px(px(16.))
            .pt(px(14.))
            .pb(px(4.))
            .font_family(font::MONO_WIDE)
            .text_size(px(11.))
            .child(div().text_color(NERV.green).child("// "))
            .child(div().text_color(NERV.orange).child(title.to_uppercase()))
    }

    /// The sidebar's marker for a page: the watch's and headphones' state.
    fn nav_status(&self, page: Page) -> Option<(Tone, &'static str)> {
        let snapshot = &self.snapshot;
        match page {
            Page::Watch => Some(match snapshot.watch_device() {
                (Tone::Offline, _) => (Tone::Offline, "not connected"),
                (Tone::Caution, _) => (Tone::Caution, "connected, off wrist"),
                _ => (Tone::Active, "connected"),
            })
            .filter(|(tone, _)| *tone != Tone::Offline),
            Page::Headphone => snapshot
                .head_connected
                .then_some((Tone::Active, "connected")),
            _ => None,
        }
    }

    pub fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let order = nav::order();
        let number = |page: Page| order.iter().position(|p| *p == page).unwrap_or(0) + 1;
        let lab_shown = self.lab_open || self.page.is_lab();
        let mut list = div()
            .id("nav-list")
            .flex()
            .flex_col()
            .gap(px(1.))
            .flex_1()
            .overflow_y_scroll()
            .pt(px(10.))
            .child(self.nav_entry(Page::Main, number(Page::Main), cx));
        for group in GROUPS.iter().filter(|group| !group.lab) {
            list = list.child(Self::group_label(group.title));
            for page in group.pages {
                list = list.child(self.nav_entry(*page, number(*page), cx));
            }
        }
        let locked = self.page.is_lab();
        list = list.child(
            div()
                .id("nav-lab-toggle")
                .flex()
                .gap(px(6.))
                .mx(px(8.))
                .mt(px(12.))
                .px(px(8.))
                .py(px(4.))
                .font_family(font::LABEL)
                .text_size(px(12.))
                .text_color(NERV.muted)
                .when(!locked, |this| {
                    this.cursor_pointer()
                        .hover(|s| s.text_color(NERV.orange))
                        .on_click(cx.listener(|shell, _, _, cx| shell.toggle_lab(cx)))
                })
                .child(if lab_shown { "▾" } else { "▸" })
                .child("MAKE A MODEL"),
        );
        if lab_shown {
            for group in GROUPS.iter().filter(|group| group.lab) {
                list = list.child(Self::group_label(group.title));
                for page in group.pages {
                    list = list.child(self.nav_entry(*page, number(*page), cx));
                }
            }
        }
        div()
            .relative()
            .w(px(SIDEBAR_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(NERV.surface)
            .border_r_1()
            .border_color(NERV.frame)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(linear_gradient(
                        0.,
                        linear_color_stop(alpha(NERV.purple, 0.18), 0.),
                        linear_color_stop(alpha(NERV.purple, 0.), 0.45),
                    )),
            )
            .child(list)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(NERV.frame)
                    .child(self.runtime_switch("sidebar-runtime", true, cx))
                    .when_some(self.readiness_light(), |this, light| {
                        this.child(div().px(px(16.)).child(light))
                    })
                    .child(self.miss_marker(cx))
                    .child(self.nav_entry(Page::Settings, number(Page::Settings), cx)),
            )
    }

    /// Off, Monitor or Live for the trained models. Going Live asks first.
    pub fn runtime_switch(&self, id: &'static str, compact: bool, cx: &mut Context<Self>) -> Div {
        let mode = self.snapshot.runtime_mode().map(str::to_string);
        let known = mode.is_some();
        let current = mode.clone().unwrap_or_else(|| "off".into());
        let pending = self.pending.contains("runtime-mode");
        let options = [("off", "Off"), ("monitor", "Monitor"), ("live", "Live")]
            .into_iter()
            .map(|(value, text)| {
                let chosen = current == value;
                let handler =
                    on(cx.listener(move |shell, _, _, cx| shell.choose_runtime_mode(value, cx)));
                (SharedString::from(text), chosen, known && !pending, handler)
            })
            .collect();
        let tint = match current.as_str() {
            "live" => Some(NERV.red),
            "monitor" => Some(NERV.green),
            _ => None,
        };
        let control = ui::segmented(id, options);
        // The chosen segment is red in Live and green in Monitor (`.runtime-switch[data-mode]`).
        let control = recolour_chosen(control, tint);
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(compact, |this| this.px(px(16.)))
            .child(
                div()
                    .font_family(font::LABEL)
                    .text_size(px(11.5))
                    .text_color(NERV.orange)
                    .child(if compact { "MODELS" } else { "RUNTIME" }),
            )
            .child(control)
            .when(!compact, |this| {
                let summary = match mode.as_deref() {
                    Some("off") => "No model runs",
                    Some("monitor") => "Watching only; nothing acts",
                    Some("live") => "Detections can start recipes",
                    _ => "Asking the runtime…",
                };
                this.child(ui::hint(format!(
                    "{summary}. A restart comes back in Monitor."
                )))
            })
    }

    /// Whether a pinch made now would be caught, while a model runs.
    pub fn readiness_light(&self) -> Option<Div> {
        let (state, wait) = self.snapshot.readiness()?;
        let (title, tone, countdown) = data::describe_readiness(state);
        let tone_colour = tone.colour();
        let left = countdown.zip(wait).map(|(prefix, ms)| {
            let seconds = (ms / 1000.).max(0.);
            if seconds < 2. {
                format!(" · {prefix}{:.1} s", (seconds * 10.).ceil() / 10.)
            } else {
                format!(" · {prefix}{} s", seconds.ceil())
            }
        });
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .border_1()
                .border_color(if tone == Tone::Caution {
                    NERV.amber
                } else {
                    NERV.frame
                })
                .font_family(font::MONO_BOLD)
                .text_size(px(11.))
                .text_color(if tone == Tone::Offline {
                    NERV.muted
                } else {
                    tone_colour
                })
                .child(div().size(px(8.)).bg(tone_colour))
                .child(format!(
                    "{}{}",
                    title.to_uppercase(),
                    left.unwrap_or_default()
                )),
        )
    }

    fn miss_marker(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(16.))
            .pt(px(4.))
            .pb(px(5.))
            .border_t_1()
            .border_color(NERV.frame)
            .child(
                div()
                    .font_family(font::LABEL)
                    .text_size(px(11.5))
                    .text_color(NERV.orange)
                    .child("THAT WAS WRONG"),
            )
            .child(self.miss_buttons(cx))
    }

    /// "It didn't fire" and "It fired by itself".
    pub fn miss_buttons(&self, cx: &mut Context<Self>) -> Div {
        let saving = self.saving_miss;
        let button =
            |id: &'static str, kind: &'static str, text: &'static str, cx: &mut Context<Self>| {
                ui::button(
                    id,
                    if saving == Some(kind) {
                        "Saving…"
                    } else {
                        text
                    },
                    ui::Variant::Outline,
                    saving.is_none(),
                    on(cx.listener(move |shell, _, _, cx| shell.mark_miss(kind, cx))),
                )
                .h(px(28.))
                .px(px(8.))
                .text_size(px(11.))
            };
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(button("miss-missed", "missed", "It didn't fire", cx))
            .child(button(
                "miss-false",
                "falseActivation",
                "It fired by itself",
                cx,
            ))
    }

    pub fn telemetry(&self, cx: &mut Context<Self>) -> Div {
        if self.telemetry_collapsed {
            let mut letters = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(1.))
                .child("◂");
            for c in "TELEMETRY".chars() {
                letters = letters.child(c.to_string());
            }
            return div()
                .w(px(36.))
                .flex_none()
                .h_full()
                .py(px(10.))
                .bg(NERV.surface)
                .border_l_1()
                .border_color(NERV.frame)
                .child(
                    div()
                        .id("telemetry-open")
                        .mx(px(5.))
                        .py(px(12.))
                        .border_1()
                        .border_color(NERV.border)
                        .font_family(font::MONO_BOLD)
                        .text_size(px(11.))
                        .text_color(NERV.orange)
                        .cursor_pointer()
                        .hover(|s| s.bg(NERV.orange).text_color(NERV.bg))
                        .on_click(cx.listener(|shell, _, _, cx| shell.toggle_telemetry(cx)))
                        .child(letters),
                );
        }
        let s = &self.snapshot;
        let module = |title: &str, tag: Option<Div>| {
            div()
                .relative()
                .flex()
                .flex_col()
                .mb(px(12.))
                .px(px(10.))
                .pb(px(10.))
                .bg(NERV.bg)
                .border_1()
                .border_color(NERV.frame)
                .child(ui::brackets())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .mx(px(-10.))
                        .mb(px(8.))
                        .px(px(10.))
                        .py(px(4.))
                        .bg(NERV.orange)
                        .font_family(font::LABEL)
                        .text_size(px(12.5))
                        .text_color(NERV.bg)
                        .child(title.to_string())
                        .when_some(tag, |this, tag| {
                            this.child(div().px(px(5.)).bg(NERV.bg).child(tag))
                        }),
                )
        };
        let empty = || {
            div()
                .mt(px(8.))
                .mb(px(2.))
                .font_family(font::MONO_WIDE)
                .text_size(px(12.5))
                .text_color(NERV.muted)
                .child("NO SIGNAL")
        };

        let head_tone = if s.head_connected {
            Tone::Active
        } else {
            Tone::Offline
        };
        let mut head = module("01 / HEADPHONES", Some(ui::tag(head_tone, None)));
        if s.head_connected {
            let p = &s.head_pose;
            head = head
                .child(ui::row(
                    "DEVICE",
                    str_at(p, "device").unwrap_or("UNKNOWN").to_string(),
                    None,
                ))
                .child(ui::row("YAW", fixed(f64_at(p, "yawDeg"), 1), Some("°")))
                .child(ui::row("PITCH", fixed(f64_at(p, "pitchDeg"), 1), Some("°")))
                .child(ui::row("ROLL", fixed(f64_at(p, "rollDeg"), 1), Some("°")))
                .child(ui::row(
                    "PACKETS",
                    fixed(f64_at(p, "packetsPerSecond"), 1),
                    Some(" /s"),
                ))
                .child(ui::row(
                    "LATENCY",
                    fixed(f64_at(p, "receiveLatencyMs"), 1),
                    Some(" ms"),
                ));
        } else {
            head = head.child(empty());
        }

        let watch_connected = s.watch_connected();
        let watch_tone = if watch_connected {
            Tone::Active
        } else {
            Tone::Offline
        };
        let mut watch = module("02 / WATCH", Some(ui::tag(watch_tone, None)));
        if watch_connected {
            let w = &s.watch;
            let battery = f64_at(w, "lastHeartbeat.batteryPercent");
            let worn = match s.watch_worn() {
                Some(true) => "● WORN",
                Some(false) => "○ NOT WORN",
                None => "? UNKNOWN",
            };
            watch = watch
                .child(ui::row("ON WRIST", worn, None))
                .child(ui::row(
                    "BATTERY",
                    battery.map_or("—".into(), |b| format!("{}", b.round())),
                    battery.map(|_| "%"),
                ))
                .when_some(battery, |this, b| this.child(ui::segment_bar(b)))
                .child(ui::row(
                    "PPG",
                    str_at(w, "ppgState").map_or("—".into(), ppg_words),
                    None,
                ))
                .when_some(f64_at(w, "ppgRateHz"), |this, hz| {
                    this.child(ui::row("PPG RATE", format!("{hz:.1}"), Some(" Hz")))
                })
                .when_some(
                    f64_at(w, "heartRateLast.heartRate").filter(|h| *h > 0.),
                    |this, h| {
                        this.child(ui::row(
                            "HEART RATE",
                            format!("{}", h.round()),
                            Some(" bpm"),
                        ))
                    },
                )
                .when_some(
                    f64_at(w, "skinTemperatureLast.objectTemperatureCelsius"),
                    |this, t| this.child(ui::row("SKIN TEMP", format!("{t:.1}"), Some(" °C"))),
                )
                .when_some(f64_at(w, "roundTripNs"), |this, ns| {
                    this.child(ui::row(
                        "ROUND TRIP",
                        format!("{:.1}", ns / 1_000_000.),
                        Some(" ms"),
                    ))
                });
        } else {
            watch = watch.child(empty());
        }

        let (drone_tone, drone_text) = s.drone_device();
        let drone_tag =
            (drone_tone != Tone::Offline).then(|| format!("{} {drone_text}", drone_tone.symbol()));
        let mut drone = module("03 / DRONE", Some(ui::tag(drone_tone, drone_tag)));
        let d = &s.drone;
        if str_at(d, "phase") == Some("open") {
            let trust = f64_at(d, "flow.confidence").map(|c| c * 100.);
            let yes_no = |b: bool, yes: &str, no: &str| {
                if b {
                    format!("▲ {yes}")
                } else {
                    format!("○ {no}")
                }
            };
            drone = drone
                .when_some(str_at(d, "firmware"), |this, fw| {
                    this.child(ui::row("FIRMWARE", firmware_version(fw), None))
                })
                .child(ui::row(
                    "ARMED",
                    yes_no(data::bool_at(d, "armed") == Some(true), "YES", "NO"),
                    None,
                ))
                .child(ui::row(
                    "HOLD",
                    yes_no(data::bool_at(d, "holding") == Some(true), "ON", "OFF"),
                    None,
                ))
                .child(ui::row(
                    "VIDEO",
                    f64_at(d, "videoRate").map_or("—".into(), |r| r.to_string()),
                    f64_at(d, "videoRate").map(|_| " /s"),
                ))
                .child(ui::row(
                    "TRACKING",
                    trust.map_or("—".into(), |t| format!("{}", t.round())),
                    trust.map(|_| "%"),
                ))
                .when_some(trust, |this, t| this.child(ui::segment_bar(t)))
                .child(ui::row(
                    "DRIFT X",
                    fixed(f64_at(d, "driftX"), 1),
                    Some(" px"),
                ))
                .child(ui::row(
                    "DRIFT Y",
                    fixed(f64_at(d, "driftY"), 1),
                    Some(" px"),
                ))
                .child(ui::row(
                    "CORRECTION",
                    match (
                        f64_at(d, "correction.aileron"),
                        f64_at(d, "correction.elevator"),
                    ) {
                        (Some(a), Some(e)) => format!("{} / {}", signed(a), signed(e)),
                        _ => "—".into(),
                    },
                    None,
                ))
                .child(ui::row(
                    "SKIPPED",
                    fixed(f64_at(d, "videoSkipped"), 0),
                    None,
                ))
                .child(ui::row(
                    "SEND ERRORS",
                    fixed(f64_at(d, "sendErrors"), 0),
                    None,
                ));
        } else {
            drone = drone.child(empty());
        }

        let mut log = div()
            .flex()
            .flex_col()
            .font_family(font::MONO)
            .text_size(px(11.))
            .text_color(NERV.text);
        for (at, text) in self.event_log.iter() {
            log = log.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .py(px(2.))
                    .child(div().text_color(NERV.cyan).child(at.clone()))
                    .child(text.clone()),
            );
        }

        div().w(px(TELEMETRY_W)).flex_none().h_full().child(
            div()
                .id("telemetry")
                .w(px(TELEMETRY_W))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .pt(px(16.))
                .px(px(14.))
                .pb(px(24.))
                .bg(NERV.surface)
                .border_l_1()
                .border_color(NERV.frame)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pb(px(8.))
                        .mb(px(12.))
                        .border_b_1()
                        .border_color(NERV.orange)
                        .child(
                            div()
                                .font_family(font::TALL)
                                .text_size(px(18.))
                                .text_color(NERV.orange)
                                .child("TELEMETRY"),
                        )
                        .child(
                            div()
                                .id("telemetry-close")
                                .px(px(8.))
                                .py(px(2.))
                                .border_1()
                                .border_color(NERV.border)
                                .font_family(font::MONO_BOLD)
                                .text_size(px(11.))
                                .text_color(NERV.orange)
                                .cursor_pointer()
                                .hover(|s| s.bg(NERV.orange).text_color(NERV.bg))
                                .on_click(cx.listener(|shell, _, _, cx| shell.toggle_telemetry(cx)))
                                .child("▸"),
                        ),
                )
                .child(head)
                .child(watch)
                .child(drone)
                .child(module("04 / EVENT LOG", None).child(log)),
        )
    }
}

/// Recolours the chosen segment of a segmented control.
fn recolour_chosen(control: Div, tint: Option<gpui::Rgba>) -> Div {
    // The segmented control draws the chosen one orange; a tinted mode is shown by a coloured rule under the row,
    // since GPUI elements cannot be restyled after they are built.
    match tint {
        Some(colour) => div()
            .flex()
            .flex_col()
            .child(control)
            .child(div().h(px(3.)).bg(colour)),
        None => control,
    }
}

pub fn ppg_words(state: &str) -> String {
    match state {
        "idle" => "IDLE",
        "permission_required" => "PERMISSION NEEDED",
        "connecting" => "CONNECTING",
        "streaming" => "STREAMING",
        "unavailable" => "UNAVAILABLE",
        "error" => "ERROR",
        other => other,
    }
    .to_string()
}

fn signed(v: f64) -> String {
    if v > 0. {
        format!("+{v}")
    } else {
        format!("{v}")
    }
}

/// `firmwareVersion` of `droneStatus.ts`: the `V1.2.3` part, or the whole string.
pub fn firmware_version(firmware: &str) -> String {
    firmware
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .find(|part| {
            part.starts_with('V')
                && part.len() > 1
                && part[1..].contains('.')
                && part[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .unwrap_or(firmware)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_identifiers_and_firmware_match_the_react_app() {
        assert_eq!(
            section_identifier(Page::GestureLibrary),
            "12 // GESTURE LIBRARY"
        );
        assert_eq!(firmware_version("DM002 V1.2.7 build"), "V1.2.7");
        assert_eq!(firmware_version("unknown"), "unknown");
    }
}
