//! The NERV theme's drawn parts, which CSS makes from gradients and clip paths: hazard stripes, caution triangles, the
//! seven-segment clock, the page's technical grid and honeycomb, and the CRT scanlines.

// Some drawing helpers are for pages still to be ported (the recorder's charts, the recipe editor, Model Lab).
#![allow(dead_code)]

use gpui::{
    App, Bounds, Canvas, Hsla, PathBuilder, Pixels, Point, Window, canvas, point, px, size,
};

use crate::theme::{NERV, alpha};

type Paint = Canvas<()>;

fn fill_polygon(window: &mut Window, points: &[Point<Pixels>], colour: impl Into<Hsla>) {
    let mut builder = PathBuilder::fill();
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    builder.move_to(*first);
    for p in rest {
        builder.line_to(*p);
    }
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, colour.into());
    }
}

fn fill_rect(window: &mut Window, bounds: Bounds<Pixels>, colour: impl Into<Hsla>) {
    window.paint_quad(gpui::fill(bounds, colour.into()));
}

/// Diagonal stripes rising to the right (CSS `repeating-linear-gradient(-45deg, a 0 w, b w 2w)`), filling the parent.
pub fn stripes(on: impl Into<Hsla>, off: Option<Hsla>, width: f32) -> Paint {
    let on = on.into();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                if let Some(off) = off {
                    fill_rect(window, bounds, off);
                }
                let h = f32::from(bounds.size.height);
                let w = f32::from(bounds.size.width);
                let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let step = width * 2.0 * std::f32::consts::SQRT_2;
                let band = width * std::f32::consts::SQRT_2;
                let mut k = -h;
                while k < w {
                    fill_polygon(
                        window,
                        &[
                            point(px(x0 + k), px(y0 + h)),
                            point(px(x0 + k + band), px(y0 + h)),
                            point(px(x0 + k + band + h), px(y0)),
                            point(px(x0 + k + h), px(y0)),
                        ],
                        on,
                    );
                    k += step;
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

use gpui::Styled;

/// The orange-and-black hazard band under the top bar and above the bottom bar.
pub fn hazard() -> Paint {
    stripes(NERV.orange, Some(NERV.bg.into()), 5.66)
}

/// A caution triangle: `fill` inside a `frame` outline (or one solid colour), pointing up or down, filling the parent.
pub fn triangle(up: bool, frame: impl Into<Hsla>, fill: impl Into<Hsla>, edge: f32) -> Paint {
    let (frame, fill) = (frame.into(), fill.into());
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let at = |px_: f32, py_: f32| point(px(x + px_), px(y + py_));
            if up {
                fill_polygon(window, &[at(w / 2.0, 0.0), at(w, h), at(0.0, h)], frame);
                fill_polygon(
                    window,
                    &[
                        at(w / 2.0, edge * 1.25),
                        at(w - edge, h - edge / 2.0),
                        at(edge, h - edge / 2.0),
                    ],
                    fill,
                );
            } else {
                fill_polygon(window, &[at(0.0, 0.0), at(w, 0.0), at(w / 2.0, h)], frame);
                fill_polygon(
                    window,
                    &[
                        at(edge, edge / 2.0),
                        at(w - edge, edge / 2.0),
                        at(w / 2.0, h - edge * 1.25),
                    ],
                    fill,
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The top bar's mark: an orange caution triangle with a black inside and an orange "!".
pub fn caution_mark() -> Paint {
    canvas(
        |_, _, _| (),
        |bounds, (), window, _| {
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let at = |a: f32, b: f32| point(px(x + a), px(y + b));
            fill_polygon(
                window,
                &[at(w / 2.0, 0.0), at(w, h), at(0.0, h)],
                NERV.orange,
            );
            fill_polygon(
                window,
                &[at(w / 2.0, h * 0.2), at(w - 7.0, h - 4.0), at(7.0, h - 4.0)],
                NERV.bg,
            );
            let bar = Bounds::new(at(w / 2.0 - 2.0, h * 0.36), size(px(4.0), px(h * 0.34)));
            fill_rect(window, bar, NERV.orange);
            let dot = Bounds::new(at(w / 2.0 - 2.0, h * 0.78), size(px(4.0), px(4.0)));
            fill_rect(window, dot, NERV.orange);
        },
    )
    .size_full()
}

/// The segments a digit lights, of a top, b upper right, c lower right, d bottom, e lower left, f upper left, g middle.
fn digit_segments(digit: char) -> &'static [char] {
    match digit {
        '0' => &['a', 'b', 'c', 'd', 'e', 'f'],
        '1' => &['b', 'c'],
        '2' => &['a', 'b', 'g', 'e', 'd'],
        '3' => &['a', 'b', 'g', 'c', 'd'],
        '4' => &['f', 'g', 'b', 'c'],
        '5' => &['a', 'f', 'g', 'c', 'd'],
        '6' => &['a', 'f', 'g', 'e', 'c', 'd'],
        '7' => &['a', 'b', 'c'],
        '8' => &['a', 'b', 'c', 'd', 'e', 'f', 'g'],
        '9' => &['a', 'b', 'c', 'd', 'f', 'g'],
        _ => &[],
    }
}

/// The polygon of one segment on the CSS's 10 x 18 grid.
fn segment(name: char) -> Vec<(f32, f32)> {
    let h = |yc: f32| {
        vec![
            (1.6, yc),
            (2.6, yc - 1.0),
            (7.4, yc - 1.0),
            (8.4, yc),
            (7.4, yc + 1.0),
            (2.6, yc + 1.0),
        ]
    };
    let v = |xc: f32, y0: f32, y1: f32| {
        vec![
            (xc, y0 + 0.6),
            (xc + 1.0, y0 + 1.6),
            (xc + 1.0, y1 - 1.6),
            (xc, y1 - 0.6),
            (xc - 1.0, y1 - 1.6),
            (xc - 1.0, y0 + 1.6),
        ]
    };
    match name {
        'a' => h(1.0),
        'b' => v(9.0, 1.0, 9.0),
        'c' => v(9.0, 9.0, 17.0),
        'd' => h(17.0),
        'e' => v(1.0, 9.0, 17.0),
        'f' => v(1.0, 1.0, 9.0),
        _ => h(9.0),
    }
}

/// Width of `text` on a seven-segment display `height` tall.
pub fn seven_segment_width(text: &str, height: f32) -> f32 {
    let unit = height / 18.0;
    let gap = 3.0;
    text.chars()
        .map(|c| {
            if c.is_ascii_digit() {
                10.0 * unit
            } else {
                4.0 * unit
            }
        })
        .sum::<f32>()
        + gap * text.chars().count().saturating_sub(1) as f32
        + height * 0.15
}

/// A seven-segment display, slanted like the show's "active time" clocks, with the unlit segments faintly showing.
pub fn seven_segment(text: String, height: f32) -> Paint {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let unit = height / 18.0;
            let skew = (8.0f32).to_radians().tan();
            let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let lit = NERV.orange;
            let unlit = alpha(NERV.orange, 0.1);
            let mut x = x0 + height * 0.15;
            for c in text.chars() {
                let slant = |gx: f32, gy: f32| {
                    let py = gy * unit;
                    point(
                        px(x + gx * unit + (height - py) * skew - height * 0.15),
                        px(y0 + py),
                    )
                };
                if c.is_ascii_digit() {
                    let on = digit_segments(c);
                    for name in ['a', 'b', 'c', 'd', 'e', 'f', 'g'] {
                        let pts: Vec<_> = segment(name)
                            .into_iter()
                            .map(|(a, b)| slant(a, b))
                            .collect();
                        if on.contains(&name) {
                            fill_polygon(window, &pts, lit);
                        } else {
                            fill_polygon(window, &pts, unlit);
                        }
                    }
                    x += 10.0 * unit + 3.0;
                } else {
                    for top in [5.0, 11.0] {
                        let pts = [
                            slant(1.0, top),
                            slant(3.0, top),
                            slant(3.0, top + 2.0),
                            slant(1.0, top + 2.0),
                        ];
                        fill_polygon(window, &pts, lit);
                    }
                    x += 4.0 * unit + 3.0;
                }
            }
        },
    )
    .size_full()
}

/// The page area's background: the orange technical grid (fine inside coarse), the tick ruler along the top, and a
/// honeycomb fading in towards the top right, the warm glow there and the purple one at the bottom left.
pub fn page_background() -> Paint {
    canvas(
        |_, _, _| (),
        |bounds, (), window, _| paint_page_background(bounds, window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint_page_background(bounds: Bounds<Pixels>, window: &mut Window) {
    let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let line = |window: &mut Window, x: f32, y: f32, lw: f32, lh: f32, colour: Hsla| {
        fill_rect(
            window,
            Bounds::new(point(px(x), px(y)), size(px(lw), px(lh))),
            colour,
        );
    };
    // Glows, as a few stacked translucent bands (GPUI has no radial gradient).
    for i in 0..10 {
        let t = i as f32 / 10.0;
        let a = 0.016 * (1.0 - t);
        let gw = w * 0.7 * (1.0 - t);
        let gh = h * 0.6 * (1.0 - t);
        fill_rect(
            window,
            Bounds::new(point(px(x0 + w - gw), px(y0)), size(px(gw), px(gh))),
            alpha(gpui::rgb(0xff6e00), a),
        );
        let pw = w * 0.6 * (1.0 - t);
        let ph = h * 0.55 * (1.0 - t);
        fill_rect(
            window,
            Bounds::new(point(px(x0), px(y0 + h - ph)), size(px(pw), px(ph))),
            alpha(NERV.purple, a * 1.6),
        );
    }
    let fine = alpha(NERV.orange, 0.035);
    let coarse = alpha(NERV.orange, 0.09);
    let mut x = 0.0;
    while x < w {
        let coarse_line = (x as i32) % 160 == 0;
        line(
            window,
            x0 + x,
            y0,
            1.0,
            h,
            if coarse_line { coarse } else { fine },
        );
        x += 20.0;
    }
    let mut y = 0.0;
    while y < h {
        let coarse_line = (y as i32) % 160 == 0;
        line(
            window,
            x0,
            y0 + y,
            w,
            1.0,
            if coarse_line { coarse } else { fine },
        );
        y += 20.0;
    }
    // The ruler: a tick every 20 px (5 px tall), a taller one every 100 px.
    let mut x = 0.0;
    while x < w {
        let tall = (x as i32) % 100 == 0;
        line(
            window,
            x0 + x,
            y0,
            1.0,
            if tall { 10.0 } else { 5.0 },
            alpha(NERV.orange, if tall { 0.55 } else { 0.3 }),
        );
        x += 20.0;
    }
    // The honeycomb, strongest at the top-right corner.
    let (hw, hh) = (84.0f32, 48.5f32);
    let reach_x = w * 0.55;
    let reach_y = h * 0.5;
    let mut cy = 0.0;
    while cy < reach_y + hh {
        let mut cx = 0.0;
        while cx < reach_x + hw {
            let dx = cx / reach_x;
            let dy = cy / reach_y;
            let fade = (1.0 - (dx * dx + dy * dy).sqrt()).max(0.0);
            if fade > 0.0 {
                let ox = x0 + w - cx - hw;
                let oy = y0 + cy;
                let colour = alpha(NERV.orange, 0.16 * fade);
                let pts = [
                    (28.0, 0.0),
                    (56.0, 0.0),
                    (70.0, 24.25),
                    (56.0, 48.5),
                    (28.0, 48.5),
                    (14.0, 24.25),
                ];
                let mut builder = PathBuilder::stroke(px(1.0));
                builder.move_to(point(px(ox + pts[0].0), px(oy + pts[0].1)));
                for (a, b) in &pts[1..] {
                    builder.line_to(point(px(ox + a), px(oy + b)));
                }
                builder.close();
                builder.move_to(point(px(ox), px(oy + 24.25)));
                builder.line_to(point(px(ox + 14.0), px(oy + 24.25)));
                builder.move_to(point(px(ox + 70.0), px(oy + 24.25)));
                builder.line_to(point(px(ox + 84.0), px(oy + 24.25)));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, colour);
                }
            }
            cx += hw;
        }
        cy += hh;
    }
}

/// The CRT effect over the whole window: faint scanlines and shaded edges. It never takes a click.
pub fn crt() -> Paint {
    canvas(
        |_, _, _| (),
        |bounds, (), window, _: &mut App| {
            let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let scan = alpha(NERV.bg, 0.07);
            let mut y = 3.0;
            while y < h {
                fill_rect(
                    window,
                    Bounds::new(point(px(x0), px(y0 + y)), size(px(w), px(1.0))),
                    scan,
                );
                y += 4.0;
            }
            // Edge shading: bands that darken towards each edge.
            let depth = (w.min(h) * 0.19).max(1.0);
            let steps = 12;
            for i in 0..steps {
                let t = i as f32 / steps as f32;
                let a = 0.38 / steps as f32 * (1.0 - t) * 1.6;
                let d = depth * (1.0 - t);
                let shade = alpha(NERV.bg, a);
                fill_rect(
                    window,
                    Bounds::new(point(px(x0), px(y0)), size(px(w), px(d * 0.6))),
                    shade,
                );
                fill_rect(
                    window,
                    Bounds::new(
                        point(px(x0), px(y0 + h - d * 0.6)),
                        size(px(w), px(d * 0.6)),
                    ),
                    shade,
                );
                fill_rect(
                    window,
                    Bounds::new(point(px(x0), px(y0)), size(px(d), px(h))),
                    shade,
                );
                fill_rect(
                    window,
                    Bounds::new(point(px(x0 + w - d), px(y0)), size(px(d), px(h))),
                    shade,
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A line chart of `series` (each `(colour, values)`), with values from `min` to `max`, on the psychographic grid:
/// black, green column lines and "+" marks, an orange ruler along the bottom.
pub fn chart(series: Vec<(Hsla, Vec<f32>)>, min: f32, max: f32) -> Paint {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            fill_rect(window, bounds, NERV.bg);
            let grid = alpha(NERV.green, 0.35);
            let mut x = 45.0;
            while x < w {
                fill_rect(
                    window,
                    Bounds::new(point(px(x0 + x), px(y0)), size(px(1.0), px(h))),
                    grid,
                );
                x += 90.0;
            }
            let mut gx = 22.5;
            while gx < w {
                let mut gy = 21.0;
                while gy < h {
                    let plus = alpha(NERV.green, 0.6);
                    fill_rect(
                        window,
                        Bounds::new(
                            point(px(x0 + gx - 4.0), px(y0 + gy)),
                            size(px(8.0), px(1.0)),
                        ),
                        plus,
                    );
                    fill_rect(
                        window,
                        Bounds::new(
                            point(px(x0 + gx), px(y0 + gy - 4.0)),
                            size(px(1.0), px(8.0)),
                        ),
                        plus,
                    );
                    gy += 42.0;
                }
                gx += 45.0;
            }
            fill_rect(
                window,
                Bounds::new(point(px(x0), px(y0 + h - 2.0)), size(px(w), px(2.0))),
                NERV.orange,
            );
            let mut tx = 0.0;
            while tx < w {
                let tall = (tx as i32) % 45 == 0;
                let th = if tall { 12.0 } else { 7.0 };
                fill_rect(
                    window,
                    Bounds::new(point(px(x0 + tx), px(y0 + h - th)), size(px(1.0), px(th))),
                    NERV.orange,
                );
                tx += 9.0;
            }
            let span = (max - min).max(f32::EPSILON);
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                for (colour, values) in &series {
                    if values.len() < 2 {
                        continue;
                    }
                    let step = w / (values.len() - 1) as f32;
                    let mut builder = PathBuilder::stroke(px(2.0));
                    for (i, v) in values.iter().enumerate() {
                        let y = y0 + h - ((v - min) / span).clamp(0.0, 1.0) * (h - 4.0) - 2.0;
                        let p = point(px(x0 + i as f32 * step), px(y));
                        if i == 0 {
                            builder.move_to(p);
                        } else {
                            builder.line_to(p);
                        }
                    }
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, *colour);
                    }
                }
            });
        },
    )
    .size_full()
}
