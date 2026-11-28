//! The two floating windows of `tauri.conf.json`: the volume overlay and the app's own pointer. The backend decides
//! when they show and where (through [`crate::backend::WindowRequest`]); these only draw.

use std::f64::consts::PI;
use std::sync::Arc;

use desktop_core::overlay::OVERLAY_STATE_EVENT;
use gpui::{
    App, Bounds, Context, Hsla, IntoElement, ParentElement, PathBuilder, Pixels, Render, Styled,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div,
    point, px, size,
};

use crate::backend::{OVERLAY_SIZE, POINTER_SIZE, Shared};
use crate::platform;
use crate::theme::{font, rgb_const, rgba_const};

/// The floating windows are never themed (`shared/theme/theme.ts`): they keep the app's original deep-blue look.
struct Knob {
    surface_2: gpui::Rgba,
    track: gpui::Rgba,
    progress: gpui::Rgba,
    ink: gpui::Rgba,
    ink_3: gpui::Rgba,
    pointer: gpui::Rgba,
    pointer_edge: gpui::Rgba,
}

const KNOB: Knob = Knob {
    surface_2: rgb_const(0x00003a),
    track: rgba_const(0xf2f2f22b),
    progress: rgb_const(0x00f2f2),
    ink: rgb_const(0xf2f2f2),
    ink_3: rgba_const(0xf2f2f2b3),
    pointer: rgb_const(0xf2f200),
    pointer_edge: rgb_const(0x000066),
};

fn floating_options(left: f64, top: f64, side: f64) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(left as f32), px(top as f32)),
            size: size(px(side as f32), px(side as f32)),
        })),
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

/// The volume (or brightness) knob, drawn from the backend's latest `overlay-state`.
pub struct OverlayView {
    shared: Arc<Shared>,
    floated: bool,
}

impl OverlayView {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            floated: false,
        }
    }

    pub fn options(left: f64, top: f64) -> WindowOptions {
        floating_options(left, top, OVERLAY_SIZE)
    }
}

fn arc(builder: &mut PathBuilder, cx: f32, cy: f32, r: f32, from: f64, to: f64) {
    let steps = 96;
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
        if !self.floated {
            platform::float(window, false);
            self.floated = true;
        }
        let state = self.shared.latest(OVERLAY_STATE_EVENT);
        let brightness = state
            .as_ref()
            .and_then(|s| s.get("control"))
            .and_then(|c| c.as_str())
            == Some("brightness");
        let percent = state
            .as_ref()
            .and_then(|s| {
                if brightness {
                    s.get("brightness")
                } else {
                    s.get("volume")
                }
            })
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let level = (percent / 100.0).clamp(0.0, 1.0);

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
                        arc(&mut disc, cx, cy, 140.0, 0.0, 2.0 * PI);
                        disc.close();
                        if let Ok(path) = disc.build() {
                            let mut fill: Hsla = KNOB.surface_2.into();
                            fill.a = 0.92;
                            window.paint_path(path, fill);
                        }
                        // A 270° track from the bottom left round to the bottom right.
                        let (from, sweep) = (0.75 * PI, 1.5 * PI);
                        let mut track = PathBuilder::stroke(px(14.));
                        arc(&mut track, cx, cy, 110.0, from, from + sweep);
                        if let Ok(path) = track.build() {
                            window.paint_path(path, KNOB.track);
                        }
                        if level > 0.005 {
                            let mut fill = PathBuilder::stroke(px(14.));
                            arc(&mut fill, cx, cy, 110.0, from, from + sweep * level);
                            if let Ok(path) = fill.build() {
                                window.paint_path(path, KNOB.progress);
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
                    .text_color(KNOB.ink)
                    .font_family(font::MONO_BOLD)
                    .child(div().text_3xl().child(format!("{percent:.0}")))
                    .child(div().text_xs().text_color(KNOB.ink_3).child(if brightness {
                        "BRIGHTNESS"
                    } else {
                        "VOLUME"
                    })),
            )
    }
}

/// The dot at the spot the head faces.
pub struct PointerView {
    floated: bool,
}

impl PointerView {
    pub fn new() -> Self {
        Self { floated: false }
    }

    pub fn options(left: f64, top: f64) -> WindowOptions {
        floating_options(left, top, POINTER_SIZE)
    }
}

impl Render for PointerView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if !self.floated {
            platform::float(window, true);
            self.floated = true;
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
                    .bg(KNOB.pointer)
                    .border_2()
                    .border_color(KNOB.pointer_edge),
            )
    }
}
