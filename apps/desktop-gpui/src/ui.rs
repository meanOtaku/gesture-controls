//! The NERV look's building blocks: the CSS's cards (equipment modules), titles, labels, buttons, badges, switches,
//! segmented controls, readouts and messages, as GPUI elements.

// Some building blocks are for pages still to be ported (the recorder's charts, the recipe editor, Model Lab).
#![allow(dead_code)]

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use crate::paint;
use crate::theme::{NERV, Tone, alpha, font};

pub type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Turns a listener into the boxed handler the widgets take.
pub fn on(handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Handler {
    Box::new(handler)
}

/// A page: the title card, then its modules stacked with the section gap.
pub fn page() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(32.))
        .w_full()
        .max_w(px(1120.))
        .mx_auto()
        .pt(px(36.))
        .pb(px(72.))
}

/// A stack of modules with the section gap (`.card-stack`).
pub fn stack() -> Div {
    div().flex().flex_col().gap(px(16.))
}

/// The CSS's `4px double` rule: two orange lines with a gap between.
pub fn double_rule(colour: impl Into<Hsla>) -> Div {
    let colour = colour.into();
    div()
        .w_full()
        .h(px(4.))
        .border_t_1()
        .border_b_1()
        .border_color(colour)
}

/// A title card: white heavy Mincho capitals, squeezed, against a thick orange bar.
pub fn title(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .border_l(px(12.))
        .border_color(NERV.orange)
        .pl(px(20.))
        .font_family(font::TITLE)
        .text_size(px(76.))
        .line_height(px(70.))
        .text_color(gpui::white())
        .child(text.to_uppercase())
}

/// The head of a page: its title and summary, with something on the right (a connection pill), over a double rule.
pub fn hero(
    heading: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    right: Option<AnyElement>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(32.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .min_w_0()
                        .child(title(heading))
                        .child(paragraph(subtitle).max_w(px(680.))),
                )
                .when_some(right, |this, right| this.child(right)),
        )
        .child(double_rule(NERV.orange))
}

/// A paragraph in the normal sans-serif.
pub fn paragraph(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(font::SANS)
        .text_size(px(14.5))
        .line_height(px(23.))
        .text_color(NERV.text)
        .child(text.into())
}

/// `.hint`: a quieter paragraph.
pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(font::SANS)
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(NERV.muted)
        .child(text.into())
}

/// `.label`: orange condensed capitals.
pub fn label(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .font_family(font::LABEL_LIGHT)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(13.))
        .text_color(NERV.orange)
        .child(text.to_uppercase())
}

/// `.eyebrow`: an orange plate, `// WORDS` in black monospace.
pub fn eyebrow(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div().flex().child(
        div()
            .px(px(8.))
            .py(px(1.))
            .bg(NERV.orange)
            .text_color(NERV.bg)
            .font_family(font::MONO_WIDE)
            .text_size(px(11.5))
            .child(format!("// {}", text.to_uppercase())),
    )
}

/// Heading inside a module (`h2`): tall, thin orange capitals.
pub fn heading(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .font_family(font::TALL)
        .text_size(px(32.))
        .line_height(px(32.))
        .text_color(NERV.orange)
        .child(text.to_uppercase())
}

/// The orange L-shaped brackets on a panel's four corners.
pub fn brackets() -> impl IntoElement {
    let bar = |w: f32, h: f32| div().absolute().w(px(w)).h(px(h)).bg(NERV.orange);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(bar(14., 2.).top_0().left_0())
        .child(bar(2., 14.).top_0().left_0())
        .child(bar(14., 2.).top_0().right_0())
        .child(bar(2., 14.).top_0().right_0())
        .child(bar(14., 2.).bottom_0().left_0())
        .child(bar(2., 14.).bottom_0().left_0())
        .child(bar(14., 2.).bottom_0().right_0())
        .child(bar(2., 14.).bottom_0().right_0())
}

/// A bare panel: square, a thin dim-orange frame with bright corner brackets, on the surface colour.
pub fn panel() -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(24.))
        .bg(NERV.surface)
        .border_1()
        .border_color(NERV.frame)
        .child(brackets())
}

/// Numbers a page's modules 01, 02, ... in the order they are drawn, as the CSS counter does.
#[derive(Default)]
pub struct Modules(u32);

impl Modules {
    /// A module with a header: the number plate, the title, an optional summary and something on the right.
    pub fn module(
        &mut self,
        heading_text: impl Into<SharedString>,
        description: Option<SharedString>,
        status: Option<AnyElement>,
    ) -> Div {
        self.0 += 1;
        let number = self.0;
        div()
            .relative()
            .flex()
            .flex_col()
            .bg(NERV.surface)
            .border_1()
            .border_color(NERV.frame)
            .child(brackets())
            .child(
                div().flex().pl(px(24.)).child(
                    div()
                        .relative()
                        .pl(px(6.))
                        .pr(px(16.))
                        .py(px(1.))
                        .child(plate_shape(NERV.orange))
                        .child(
                            div()
                                .relative()
                                .font_family(font::MONO_WIDE)
                                .text_size(px(10.5))
                                .text_color(NERV.bg)
                                .child(format!("{number:02} / MODULE")),
                        ),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(24.))
                    .pt(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(heading(heading_text))
                                    .when_some(description, |this, d| this.child(hint(d))),
                            )
                            .when_some(status, |this, s| this.child(div().flex_none().child(s))),
                    )
                    .child(div().pt(px(4.)).child(double_rule(NERV.orange))),
            )
    }
}

/// The body of a module, under its header.
pub fn body() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .px(px(24.))
        .pt(px(16.))
        .pb(px(24.))
}

/// An orange plate with its right edge cut on a slant (`clip-path: polygon(0 0, 100% 0, calc(100% - 9px) 100%, 0 100%)`).
fn plate_shape(colour: Rgba) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let mut b = gpui::PathBuilder::fill();
            b.move_to(gpui::point(px(x), px(y)));
            b.line_to(gpui::point(px(x + w), px(y)));
            b.line_to(gpui::point(px(x + w - 9.), px(y + h)));
            b.line_to(gpui::point(px(x), px(y + h)));
            b.close();
            if let Ok(path) = b.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The page plate of the top bar, its left edge cut on a slant.
pub fn section_plate(text: impl Into<SharedString>) -> Div {
    div()
        .relative()
        .flex_none()
        .pl(px(24.))
        .pr(px(14.))
        .py(px(4.))
        .child(
            gpui::canvas(
                |_, _, _| (),
                |bounds, (), window, _| {
                    let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let mut b = gpui::PathBuilder::fill();
                    b.move_to(gpui::point(px(x + 14.), px(y)));
                    b.line_to(gpui::point(px(x + w), px(y)));
                    b.line_to(gpui::point(px(x + w), px(y + h)));
                    b.line_to(gpui::point(px(x), px(y + h)));
                    b.close();
                    if let Ok(path) = b.build() {
                        window.paint_path(path, NERV.orange);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(
            div()
                .relative()
                .font_family(font::TALL_WIDE)
                .text_size(px(24.))
                .line_height(px(26.))
                .text_color(NERV.bg)
                .child(text.into()),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// The main action: orange.
    Primary,
    /// Black with a green frame.
    Outline,
    /// Black with an orange frame.
    Secondary,
    /// Red.
    Destructive,
    /// Words only.
    Ghost,
}

/// A command control. Disabled ones get the dim hazard stripes and a dashed frame and never light up.
pub fn button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    variant: Variant,
    enabled: bool,
    handler: Handler,
) -> Stateful<Div> {
    let text: SharedString = text.into();
    let base = div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(36.))
        .px(px(16.))
        .font_family(font::LABEL)
        .text_size(px(13.))
        .overflow_hidden();
    if !enabled {
        return base
            .bg(gpui::rgb(0x0b0b0b))
            .border_1()
            .border_dashed()
            .border_color(alpha(NERV.orange, 0.45))
            .text_color(NERV.muted)
            .child(paint::stripes(alpha(NERV.orange, 0.2), None, 2.5))
            .child(div().relative().child(text.to_uppercase()));
    }
    let (bg, fg, frame, hover_bg, hover_fg): (Hsla, Hsla, Hsla, Hsla, Hsla) = match variant {
        Variant::Primary => (
            NERV.orange.into(),
            NERV.bg.into(),
            NERV.orange.into(),
            NERV.bg.into(),
            NERV.orange.into(),
        ),
        Variant::Outline => (
            NERV.bg.into(),
            NERV.text.into(),
            NERV.green.into(),
            NERV.green.into(),
            NERV.bg.into(),
        ),
        Variant::Secondary => (
            NERV.bg.into(),
            NERV.text.into(),
            NERV.orange.into(),
            NERV.orange.into(),
            NERV.bg.into(),
        ),
        Variant::Destructive => (
            NERV.red.into(),
            NERV.bg.into(),
            NERV.red.into(),
            NERV.bg.into(),
            NERV.red.into(),
        ),
        Variant::Ghost => (
            gpui::transparent_black(),
            NERV.text.into(),
            gpui::transparent_black(),
            NERV.wash.into(),
            NERV.green.into(),
        ),
    };
    base.bg(bg)
        .border_1()
        .border_color(frame)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .on_click(handler)
        .child(text.to_uppercase())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// `● WORDS` in green.
    Default,
    /// `○ WORDS` in grey.
    Secondary,
    /// `■ WORDS` in red.
    Destructive,
    /// Orange words.
    Outline,
}

/// A status badge: a symbol and the words as well as the colour.
pub fn badge(text: impl Into<SharedString>, kind: Badge) -> Div {
    let text: SharedString = text.into();
    let (colour, frame, symbol): (Rgba, Rgba, &str) = match kind {
        Badge::Default => (NERV.green, NERV.green, "● "),
        Badge::Secondary => (NERV.muted, gpui::rgb(0x3a3a3a), "○ "),
        Badge::Destructive => (NERV.red, NERV.red, "■ "),
        Badge::Outline => (NERV.orange, NERV.orange, ""),
    };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .bg(NERV.bg)
        .border_1()
        .border_color(frame)
        .text_color(colour)
        .font_family(font::MONO_BOLD)
        .text_size(px(11.))
        .child(format!("{symbol}{}", text.to_uppercase()))
}

/// The telemetry panel's state tag: `● ACTIVE` and the like, or the given words.
pub fn tag(tone: Tone, text: Option<String>) -> Div {
    div()
        .font_family(font::MONO_BOLD)
        .text_size(px(10.5))
        .text_color(tone.colour())
        .child(text.unwrap_or_else(|| tone.tag().to_string()))
}

/// The connection pill of a page head: a square light and the words.
pub fn connection(online: bool, text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .px(px(15.))
        .py(px(10.))
        .bg(NERV.bg)
        .border_1()
        .border_color(NERV.border)
        .font_family(font::MONO_WIDE)
        .text_size(px(12.))
        .child(
            div()
                .size(px(8.))
                .bg(if online { NERV.green } else { NERV.muted }),
        )
        .child(text.to_uppercase())
        .into_any_element()
}

/// An on/off switch: square, green when on.
pub fn switch(
    id: impl Into<ElementId>,
    on: bool,
    enabled: bool,
    handler: Handler,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .relative()
        .flex_none()
        .w(px(36.))
        .h(px(20.))
        .p(px(2.))
        .border_1()
        .flex()
        .when(on, |this| this.justify_end());
    if !enabled {
        return base
            .bg(gpui::rgb(0x0b0b0b))
            .border_dashed()
            .border_color(alpha(NERV.orange, 0.45))
            .child(paint::stripes(alpha(NERV.orange, 0.2), None, 2.5))
            .child(div().relative().size(px(14.)).bg(alpha(NERV.bg, 0.5)));
    }
    base.bg(if on { NERV.green } else { gpui::rgb(0x1a1a1a) })
        .border_color(NERV.border)
        .cursor_pointer()
        .on_click(handler)
        .child(div().size(px(14.)).bg(NERV.bg))
}

/// A checkbox: a green-framed square, filled green with a black tick when checked.
pub fn checkbox(
    id: impl Into<ElementId>,
    checked: bool,
    enabled: bool,
    handler: Handler,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .flex_none()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .font_family(font::MONO_BOLD)
        .text_size(px(11.))
        .text_color(NERV.bg);
    if !enabled {
        return base
            .border_dashed()
            .border_color(alpha(NERV.orange, 0.45))
            .bg(gpui::rgb(0x0b0b0b));
    }
    base.border_color(NERV.green)
        .bg(if checked { NERV.green } else { NERV.bg })
        .cursor_pointer()
        .on_click(handler)
        .when(checked, |this| this.child("✓"))
}

/// A radio button: a green-framed circle, filled when chosen.
pub fn radio(
    id: impl Into<ElementId>,
    chosen: bool,
    enabled: bool,
    handler: Handler,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .flex_none()
        .size(px(16.))
        .rounded_full()
        .border_1()
        .flex()
        .items_center()
        .justify_center();
    if !enabled {
        return base.border_dashed().border_color(alpha(NERV.orange, 0.45));
    }
    base.border_color(NERV.green)
        .cursor_pointer()
        .on_click(handler)
        .when(chosen, |this| {
            this.child(div().size(px(8.)).rounded_full().bg(NERV.green))
        })
}

/// A row of segments, one chosen: the chosen one orange.
pub fn segmented(
    id: impl Into<SharedString>,
    options: Vec<(SharedString, bool, bool, Handler)>,
) -> Div {
    let id: SharedString = id.into();
    let mut row = div()
        .flex()
        .flex_wrap()
        .border_1()
        .border_color(NERV.border);
    for (index, (text, chosen, enabled, handler)) in options.into_iter().enumerate() {
        let segment = div()
            .id(ElementId::Name(format!("{id}-{index}").into()))
            .relative()
            .px(px(14.))
            .py(px(7.))
            .font_family(font::LABEL)
            .text_size(px(12.5))
            .overflow_hidden()
            .when(index > 0, |this| {
                this.border_l_1().border_color(NERV.border)
            });
        let segment = if !enabled {
            segment
                .bg(gpui::rgb(0x0b0b0b))
                .text_color(NERV.muted)
                .child(paint::stripes(alpha(NERV.orange, 0.2), None, 2.5))
                .child(div().relative().child(text.to_uppercase()))
        } else if chosen {
            segment
                .bg(NERV.orange)
                .text_color(NERV.bg)
                .child(text.to_uppercase())
        } else {
            segment
                .text_color(NERV.muted)
                .cursor_pointer()
                .hover(|s| s.text_color(NERV.orange))
                .on_click(handler)
                .child(text.to_uppercase())
        };
        row = row.child(segment);
    }
    // Only as wide as its segments, as the React control is.
    div().flex().child(row)
}

/// A metric: its label and a big green squeezed readout, in a module frame.
pub fn metric(label_text: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(12.))
        .min_h(px(128.))
        .p(px(20.))
        .flex_1()
        .min_w_0()
        .bg(NERV.surface)
        .border_1()
        .border_color(NERV.frame)
        .child(brackets())
        .child(label(label_text))
        .child(readout(value, 42.))
}

/// A big green squeezed monospace readout.
pub fn readout(value: impl Into<SharedString>, size: f32) -> Div {
    let value: SharedString = value.into();
    div()
        .font_family(font::READOUT)
        .text_size(px(size))
        .line_height(px(size * 1.05))
        .text_color(NERV.green)
        .child(value.to_uppercase())
}

/// A labelled raw value in cyan monospace (`.vector-row`).
pub fn vector_row(label_text: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(20.))
        .flex_1()
        .min_w_0()
        .bg(NERV.surface)
        .border_1()
        .border_color(NERV.frame)
        .child(brackets())
        .child(label(label_text))
        .child(
            div()
                .font_family(font::MONO)
                .text_size(px(15.))
                .text_color(NERV.cyan)
                .child(value.into()),
        )
}

/// A telemetry row: a grey label and a green value with a cyan unit, over a dotted line.
pub fn row(
    label_text: impl Into<SharedString>,
    value: impl Into<SharedString>,
    unit: Option<&str>,
) -> Div {
    let label_text: SharedString = label_text.into();
    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap(px(8.))
        .py(px(3.))
        .border_b_1()
        .border_dashed()
        .border_color(alpha(NERV.green, 0.15))
        .child(
            div()
                .font_family(font::LABEL_LIGHT)
                .text_size(px(11.))
                .text_color(NERV.muted)
                .child(label_text.to_uppercase()),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .font_family(font::MONO_BOLD)
                .text_size(px(13.))
                .text_color(NERV.green)
                .child(value.into())
                .when_some(unit, |this, unit| {
                    this.child(
                        div()
                            .font_family(font::MONO)
                            .text_size(px(9.5))
                            .text_color(NERV.cyan)
                            .child(unit.to_string()),
                    )
                }),
        )
}

/// A segmented bar for a real percentage: ten cells, amber when low.
pub fn segment_bar(percent: f64) -> Div {
    let clamped = percent.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * 10.0).round() as usize;
    let low = clamped < 20.0;
    let mut bar = div().flex().gap(px(2.)).pt(px(4.)).pb(px(2.));
    for i in 0..10 {
        let colour = if i < filled {
            if low { NERV.amber } else { NERV.green }
        } else {
            NERV.cell_off
        };
        bar = bar.child(div().flex_1().h(px(10.)).bg(colour));
    }
    bar
}

/// A cyan level meter (`.gesture-meter`), lit up to `fraction`.
pub fn meter(fraction: f32, lit_green: bool) -> Div {
    let fraction = fraction.clamp(0.0, 1.0);
    let cells = 40;
    let lit = (fraction * cells as f32).round() as usize;
    let mut bar = div().flex().gap(px(3.)).h(px(14.)).w_full();
    for i in 0..cells {
        let colour: Hsla = if i < lit {
            if lit_green {
                NERV.green.into()
            } else {
                NERV.cyan.into()
            }
        } else {
            alpha(NERV.cyan, 0.13)
        };
        bar = bar.child(div().flex_1().h_full().bg(colour));
    }
    bar
}

/// A message: an orange bar down the side, the words in the normal font.
pub fn alert(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(16.))
        .py(px(12.))
        .bg(NERV.surface)
        .border_1()
        .border_l(px(4.))
        .border_color(NERV.border)
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(4.))
                .bg(NERV.orange),
        )
        .child(paragraph(text))
}

/// A caution: amber.
pub fn caution(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(14.))
        .py(px(12.))
        .bg(alpha(NERV.amber, 0.08))
        .border_1()
        .border_color(NERV.amber)
        .border_l(px(4.))
        .child(paragraph(text))
}

/// An error, after the show's EMERGENCY boards: stripes top and bottom with a red rule inside each, and the title in
/// tall orange capitals behind a "警告 WARNING" plate.
pub fn warning(title_text: impl Into<SharedString>, text: Option<SharedString>) -> Div {
    let title_text: SharedString = title_text.into();
    let band = || {
        div()
            .relative()
            .h(px(14.))
            .w_full()
            .overflow_hidden()
            .child(paint::stripes(NERV.orange, Some(NERV.bg.into()), 7.))
    };
    div()
        .flex()
        .flex_col()
        .bg(NERV.bg)
        .child(band())
        .child(div().mt(px(5.)).h(px(3.)).bg(NERV.red))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(20.))
                .py(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .px(px(10.))
                                .border_1()
                                .border_color(NERV.orange)
                                .border_l(px(5.))
                                .border_r(px(5.))
                                .text_color(NERV.orange)
                                .font_family(font::MINCHO)
                                .text_size(px(18.))
                                .child(div().border_color(NERV.red).child("警告 WARNING")),
                        )
                        .child(
                            div()
                                .font_family(font::TALL)
                                .text_size(px(24.))
                                .text_color(NERV.orange)
                                .child(title_text.to_uppercase()),
                        ),
                )
                .when_some(text, |this, text| this.child(paragraph(text))),
        )
        .child(div().mb(px(5.)).h(px(3.)).bg(NERV.red))
        .child(band())
}

/// A field: its name over the control, with an optional hint under.
pub fn field(
    name: impl Into<SharedString>,
    control: impl IntoElement,
    hint_text: Option<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(label(name))
        .child(control)
        .when_some(hint_text, |this, h| this.child(hint(h)))
}

/// A label and its control on one line, the hint under them.
pub fn setting_row(
    name: impl Into<SharedString>,
    hint_text: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap(px(20.))
        .py(px(10.))
        .border_b_1()
        .border_color(alpha(NERV.frame, 0.6))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .flex_1()
                .min_w_0()
                .child(label(name))
                .when_some(hint_text, |this, h| this.child(hint(h))),
        )
        .child(div().flex_none().child(control))
}

/// A fold-away section (`<details>`): its summary line, and the content when open.
pub fn disclosure(
    id: impl Into<ElementId>,
    summary: impl Into<SharedString>,
    open: bool,
    handler: Handler,
    content: impl FnOnce() -> AnyElement,
) -> Div {
    let summary: SharedString = summary.into();
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .id(id)
                .flex()
                .gap(px(8.))
                .cursor_pointer()
                .text_color(NERV.text)
                .hover(|s| s.text_color(NERV.orange))
                .font_family(font::SANS)
                .text_size(px(14.))
                .on_click(handler)
                .child(if open { "▾" } else { "▸" })
                .child(summary),
        )
        .when(open, |this| this.child(content()))
}

/// A small, quiet text in monospace (timestamps, ids).
pub fn mono(text: impl Into<SharedString>, colour: impl Into<Hsla>) -> Div {
    div()
        .font_family(font::MONO)
        .text_size(px(12.))
        .text_color(colour.into())
        .child(text.into())
}

/// Text in the sans-serif at a size.
pub fn text(text: impl Into<SharedString>, size: f32, colour: impl Into<Hsla>) -> Div {
    div()
        .font_family(font::SANS)
        .text_size(px(size))
        .text_color(colour.into())
        .child(text.into())
}

/// Strong text.
pub fn strong(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(font::SANS)
        .font_weight(FontWeight::BOLD)
        .text_size(px(14.5))
        .text_color(NERV.text)
        .child(text.into())
}

/// A grid of equal columns that wraps to fewer when narrow.
pub fn columns(count: usize, children: Vec<AnyElement>) -> Div {
    let mut grid = div().flex().flex_col().gap(px(16.));
    let mut iter = children.into_iter().peekable();
    while iter.peek().is_some() {
        let mut line = div().flex().gap(px(16.));
        let mut filled = 0;
        for _ in 0..count {
            if let Some(child) = iter.next() {
                line = line.child(div().flex_1().min_w_0().flex().child(child));
                filled += 1;
            }
        }
        for _ in filled..count {
            line = line.child(div().flex_1());
        }
        grid = grid.child(line);
    }
    grid
}
