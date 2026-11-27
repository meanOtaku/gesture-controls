//! A three-axis line chart painted straight onto the GPU: what the React app's `TimeChart` does in SVG.

use gpui::{
    App, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Styled, Window, canvas, point, px, quad,
};

pub struct Series {
    /// Seconds, increasing.
    pub t: Vec<f64>,
    pub values: Vec<[f64; 3]>,
}

pub const AXIS_COLORS: [u32; 3] = [0xff6b6b, 0x51cf66, 0x4dabf7];

/// `span`: how many seconds of history the chart shows, ending at the newest sample.
pub fn line_chart(series: Series, span: f64) -> impl IntoElement {
    canvas(
        move |_, _, _| series,
        move |bounds: Bounds<Pixels>, series: Series, window: &mut Window, _: &mut App| {
            paint(bounds, &series, span, window);
        },
    )
    .size_full()
}

fn paint(bounds: Bounds<Pixels>, series: &Series, span: f64, window: &mut Window) {
    let background: Hsla = gpui::rgb(0x12161c).into();
    let grid: Hsla = gpui::rgb(0x232a33).into();
    window.paint_quad(quad(
        bounds,
        px(6.),
        background,
        px(1.),
        grid,
        Default::default(),
    ));

    let (left, top) = (f64::from(bounds.origin.x), f64::from(bounds.origin.y));
    let (width, height) = (f64::from(bounds.size.width), f64::from(bounds.size.height));
    let mid = top + height / 2.0;

    // The zero line.
    let mut zero = PathBuilder::stroke(px(1.));
    zero.move_to(point(px(left as f32), px(mid as f32)));
    zero.line_to(point(px((left + width) as f32), px(mid as f32)));
    if let Ok(path) = zero.build() {
        window.paint_path(path, grid);
    }

    let Some(&end) = series.t.last() else { return };
    let start = end - span;
    let first = series.t.partition_point(|&t| t < start);
    // A symmetric scale around zero, from the visible samples, with a floor so noise does not fill the chart.
    let peak = series.values[first..]
        .iter()
        .flat_map(|v| v.iter().map(|x| x.abs()))
        .fold(0.5_f64, f64::max);
    let scale = (height / 2.0 - 6.0) / peak;

    for axis in 0..3 {
        let mut builder = PathBuilder::stroke(px(1.5));
        for (i, (&t, v)) in series.t[first..]
            .iter()
            .zip(&series.values[first..])
            .enumerate()
        {
            let x = left + (t - start) / span * width;
            let y = mid - v[axis] * scale;
            let p = point(px(x as f32), px(y as f32));
            if i == 0 {
                builder.move_to(p)
            } else {
                builder.line_to(p)
            }
        }
        if let Ok(path) = builder.build() {
            window.paint_path(path, gpui::rgb(AXIS_COLORS[axis]));
        }
    }
}
