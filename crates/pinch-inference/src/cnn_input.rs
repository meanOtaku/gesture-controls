//! The CNN pinch-start model's inputs: the last second of motion and pulse, each channel scaled by its own recent level.
//!
//! An exact mirror of the trainer's `cnn_input.py`; the shared cases in `tools/label-trainer/tests/fixtures/
//! cnn_input_cases.json` keep the two equal. For a decision at time T (on the watch clock both streams share):
//!
//! 1. A grid of ticks ends at T: 50 Hz ([`CnnGrid::HZ_50`], [`GRID_TICKS`] ticks: the first CNNs) or 100 Hz
//!    ([`CnnGrid::HZ_100`]: twice the ticks over the same 1 s window, 10 s history and moving-wrist spans), as a model's
//!    manifest says (`preprocessing.motionHz`). Each tick holds each stream's last sample at or before it.
//! 2. The channels are the accelerometer's and gyroscope's axes and the pulse sensor's green, red and infrared
//!    ([`CHANNELS`]).
//! 3. Each of the last [`WINDOW_TICKS`] ticks (1 s) is centred and scaled as [`Scaling`] says, the spread floored by
//!    [`MOTION_FLOOR`] or, for the pulse, 0.001 x (|centre| + 1). A sigmoid then puts it in (0, 1).
//!
//! 9 channels x 50 ticks = [`FEATURE_COUNT`] inputs, channel by channel, oldest tick first. A decision with a tick before
//! either stream's first sample, or a gap of more than [`MAX_GAP_MS`] between consecutive samples of either stream in its
//! span, has none.

use std::sync::LazyLock;

use crate::imu_onset::MotionSample;
use crate::ppg_onset::PpgSample;

pub const TICK_NS: u64 = 20_000_000;
/// The second the CNN sees.
pub const WINDOW_TICKS: usize = 50;
/// The 10 s each tick is scaled against.
pub const HISTORY_TICKS: usize = 500;
pub const GRID_TICKS: usize = WINDOW_TICKS + HISTORY_TICKS - 1;
/// How far back from the decision its grid reaches, in nanoseconds (10.96 s).
pub const SPAN_NS: u64 = (GRID_TICKS as u64 - 1) * TICK_NS;
pub const MAX_GAP_MS: u64 = 250;
pub const CHANNELS: [&str; 9] = [
    "accel_x",
    "accel_y",
    "accel_z",
    "gyro_x",
    "gyro_y",
    "gyro_z",
    "ppg_green",
    "ppg_red",
    "ppg_ir",
];
/// How a channel's last ticks are centred and scaled. A model is trained on one and runs on the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scaling {
    /// Against the median of the channel's [`GRID_TICKS`] ticks and [`MAD_TO_STD`] x their median absolute deviation,
    /// leaving out the ticks where the wrist was turning fast ([`moving_ticks`]). Arm motion before a pinch, however long,
    /// so does not set its scale, and the pinch stands out as soon as the hand is steady again; on a still hand nothing is
    /// left out (`docs/research/cnn-motion-hangover-2026-11.md`).
    Median,
    /// Each tick against the population mean and standard deviation of the [`HISTORY_TICKS`] ticks (10 s) ending at it.
    /// One burst of motion inflates that deviation until it leaves the history, about 10 s later. What `ppg_imu_cnn` models
    /// were trained on.
    Rolling,
}

/// A median absolute deviation times this is a standard deviation, on normal data.
pub const MAD_TO_STD: f64 = 1.4826;
/// Far enough that the sigmoid is flat; keeps its exponential finite.
const MAX_Z: f64 = 500.0;
/// A tick whose recent gyroscope RMS is above this, in rad/s, is the wrist turning fast...
pub const MOVING_GYRO: f64 = 1.0;
/// ...that RMS taken over the 0.3 s ending at the tick (fewer at the grid's start)...
pub const MOVING_RMS_TICKS: usize = 15;
/// ...and the 0.5 s either side of such a tick is left out of the median scaling too.
pub const MOVING_MARGIN_TICKS: usize = 25;
/// The smallest spread each motion channel is scaled by: 0.02 m/s² for the accelerometer, 0.01 rad/s for the gyroscope.
pub const MOTION_FLOOR: [f64; 6] = [0.02, 0.02, 0.02, 0.01, 0.01, 0.01];
const PULSE_FLOOR_SCALE: f64 = 1e-3;
pub const FEATURE_COUNT: usize = CHANNELS.len() * WINDOW_TICKS;
const _: () = assert!(FEATURE_COUNT == 450 && GRID_TICKS == 549);

/// The v2 model's tenth channel, after [`CHANNELS`]: the accelerometer's jerk envelope ([`inputs_v2`]).
pub const ENVELOPE_CHANNEL: &str = "accel_jerk_env";
/// The envelope's span: the largest jerk size over the last this many milliseconds of ticks.
pub const ENVELOPE_MS: u64 = 50;
/// The envelope's smallest spread, per tick per second (2.0 m/s³ on the 100 Hz grid).
pub const ENVELOPE_FLOOR_PER_HZ: f64 = 0.02;
/// The v2 model's peak gate looks this far back for a jerk spike ([`spike`]).
pub const GATE_WINDOW_MS: u64 = 600;
/// The v2 model's channels: [`CHANNELS`] and [`ENVELOPE_CHANNEL`].
pub const V2_CHANNELS: usize = CHANNELS.len() + 1;

/// The v2 model's inputs' names on the 100 Hz grid: `cnn_{channel}_t{tick:02}` for [`CHANNELS`] then [`ENVELOPE_CHANNEL`].
pub static V2_FEATURE_NAMES: LazyLock<Vec<String>> =
    LazyLock::new(|| v2_names(CnnGrid::HZ_100.window));
static V2_FEATURE_NAMES_50: LazyLock<Vec<String>> =
    LazyLock::new(|| v2_names(CnnGrid::HZ_50.window));
static V2_FEATURE_NAMES_25: LazyLock<Vec<String>> =
    LazyLock::new(|| v2_names(CnnGrid::HZ_25.window));

fn v2_names(window: usize) -> Vec<String> {
    let digits = (window - 1).to_string().len();
    CHANNELS
        .iter()
        .chain(std::iter::once(&ENVELOPE_CHANNEL))
        .flat_map(|channel| (0..window).map(move |tick| format!("cnn_{channel}_t{tick:0digits$}")))
        .collect()
}

/// `cnn_{channel}_t{tick}`, channel by channel, ticks 00 (oldest) to 49 (the decision).
pub static FEATURE_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    CHANNELS
        .iter()
        .flat_map(|channel| (0..WINDOW_TICKS).map(move |tick| format!("cnn_{channel}_t{tick:02}")))
        .collect()
});

/// The ticks a decision's inputs come from: their spacing, the window the CNN sees, the history each tick is scaled
/// against, and (in ticks) the moving-wrist RMS and margin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CnnGrid {
    pub tick_ns: u64,
    pub window: usize,
    pub history: usize,
    pub moving_rms: usize,
    pub moving_margin: usize,
}

static FEATURE_NAMES_100: LazyLock<Vec<String>> = LazyLock::new(|| names(CnnGrid::HZ_100.window));
static FEATURE_NAMES_25: LazyLock<Vec<String>> = LazyLock::new(|| names(CnnGrid::HZ_25.window));

fn names(window: usize) -> Vec<String> {
    let digits = (window - 1).to_string().len();
    CHANNELS
        .iter()
        .flat_map(|channel| (0..window).map(move |tick| format!("cnn_{channel}_t{tick:0digits$}")))
        .collect()
}

impl CnnGrid {
    /// The grid every CNN before the 100 Hz one reads (and a manifest that names no rate).
    pub const HZ_50: Self = Self {
        tick_ns: TICK_NS,
        window: WINDOW_TICKS,
        history: HISTORY_TICKS,
        moving_rms: MOVING_RMS_TICKS,
        moving_margin: MOVING_MARGIN_TICKS,
    };
    /// The watch's full rate: the same spans, twice the ticks.
    pub const HZ_100: Self = Self {
        tick_ns: 10_000_000,
        window: 100,
        history: 1000,
        moving_rms: 30,
        moving_margin: 50,
    };
    /// The pulse's own rate, for the v2 CNN only: the same 1 s window and 10 s history, a quarter of the 100 Hz ticks, the
    /// moving-wrist spans rounded to whole ticks (8 = 0.32 s RMS, 13 = 0.52 s either side). The trainer's `GRIDS[25]`.
    pub const HZ_25: Self = Self {
        tick_ns: 40_000_000,
        window: 25,
        history: 250,
        moving_rms: 8,
        moving_margin: 13,
    };

    /// The grid for a rate a manifest names, if this app has it.
    pub fn at_hz(hz: u32) -> Option<Self> {
        match hz {
            25 => Some(Self::HZ_25),
            50 => Some(Self::HZ_50),
            100 => Some(Self::HZ_100),
            _ => None,
        }
    }

    pub fn ticks(&self) -> usize {
        self.window + self.history - 1
    }

    pub fn span_ns(&self) -> u64 {
        (self.ticks() as u64 - 1) * self.tick_ns
    }

    pub fn feature_count(&self) -> usize {
        CHANNELS.len() * self.window
    }

    /// The inputs' names on this grid, in order.
    pub fn feature_names(&self) -> &'static [String] {
        if *self == Self::HZ_100 {
            &FEATURE_NAMES_100
        } else if *self == Self::HZ_25 {
            &FEATURE_NAMES_25
        } else {
            &FEATURE_NAMES
        }
    }

    /// The v2 model's inputs' names on this grid ([`V2_FEATURE_NAMES`] at 100 Hz), in order.
    pub fn v2_feature_names(&self) -> &'static [String] {
        if *self == Self::HZ_25 {
            &V2_FEATURE_NAMES_25
        } else if *self == Self::HZ_50 {
            &V2_FEATURE_NAMES_50
        } else {
            &V2_FEATURE_NAMES
        }
    }
}

/// Whether no two consecutive timestamps are further apart than [`MAX_GAP_MS`] where the later one is in `(T - span, T]`.
fn gap_free(ts: impl Iterator<Item = u64>, decision_ns: u64, g: CnnGrid) -> bool {
    let from = decision_ns.saturating_sub(g.span_ns());
    let limit = MAX_GAP_MS * 1_000_000;
    let mut previous: Option<u64> = None;
    for at in ts {
        if let Some(before) = previous
            && at > from
            && at <= decision_ns
            && at.saturating_sub(before) > limit
        {
            return false;
        }
        previous = Some(at);
    }
    true
}

/// The zero-order-held stream at each tick, or `None` if a tick comes before its first sample.
fn held<S, const N: usize>(
    samples: &[S],
    ts: impl Fn(&S) -> u64,
    values: impl Fn(&S) -> [f64; N],
    decision_ns: u64,
    g: CnnGrid,
) -> Option<Vec<[f64; N]>> {
    let ticks = g.ticks();
    (0..ticks)
        .map(|k| {
            let tick = decision_ns.checked_sub((ticks - 1 - k) as u64 * g.tick_ns)?;
            let after = samples.partition_point(|s| ts(s) <= tick);
            after.checked_sub(1).map(|i| values(&samples[i]))
        })
        .collect()
}

/// Puts one channel's scaled last ticks on the output, given the floor for a centre and the ticks left out.
type Scaler = fn(&[f64], &dyn Fn(f64) -> f64, &[bool], CnnGrid, &mut Vec<f64>);

/// The ticks [`Scaling::Median`] leaves out of a decision's grid (one row of accelerometer then gyroscope per tick). A tick
/// is moving when the gyroscope's RMS magnitude over the [`MOVING_RMS_TICKS`] ending at it (as many as the grid has, at
/// its start) is above [`MOVING_GYRO`]; a tick within [`MOVING_MARGIN_TICKS`] of a moving one is left out too. The last
/// [`WINDOW_TICKS`] never are.
pub fn moving_ticks(grid: &[[f64; 6]]) -> Vec<bool> {
    moving_ticks_on(grid, CnnGrid::HZ_50)
}

/// [`moving_ticks`] with the RMS, margin and window of grid `g`.
pub fn moving_ticks_on(grid: &[[f64; 6]], g: CnnGrid) -> Vec<bool> {
    let ticks = grid.len();
    let mut total = vec![0.0; ticks + 1];
    for (k, row) in grid.iter().enumerate() {
        total[k + 1] = total[k] + row[3] * row[3] + row[4] * row[4] + row[5] * row[5];
    }
    let mut count = vec![0usize; ticks + 1];
    for k in 0..ticks {
        let begin = (k + 1).saturating_sub(g.moving_rms);
        let moving =
            (total[k + 1] - total[begin]) / (k + 1 - begin) as f64 > MOVING_GYRO * MOVING_GYRO;
        count[k + 1] = count[k] + usize::from(moving);
    }
    (0..ticks)
        .map(|k| {
            k < ticks.saturating_sub(g.window)
                && count[(k + g.moving_margin + 1).min(ticks)]
                    > count[k.saturating_sub(g.moving_margin)]
        })
        .collect()
}

/// One channel's last ticks, z-scored against the ticks ending at each and through the sigmoid (as the trainer computes
/// it: sums of the values less the first tick).
fn rolling(
    series: &[f64],
    floor: &dyn Fn(f64) -> f64,
    _left_out: &[bool],
    g: CnnGrid,
    out: &mut Vec<f64>,
) {
    let first = series[0];
    let mut total = vec![0.0; g.ticks() + 1];
    let mut squares = vec![0.0; g.ticks() + 1];
    for (k, v) in series.iter().enumerate() {
        let shifted = v - first;
        total[k + 1] = total[k] + shifted;
        squares[k + 1] = squares[k] + shifted * shifted;
    }
    let n = g.history as f64;
    for last in g.history - 1..g.ticks() {
        let mean = (total[last + 1] - total[last + 1 - g.history]) / n;
        let variance = (squares[last + 1] - squares[last + 1 - g.history]) / n - mean * mean;
        let std = variance.max(0.0).sqrt();
        let z = (series[last] - first - mean) / (std + floor(mean + first));
        out.push(1.0 / (1.0 + (-z).exp()));
    }
}

/// The median of `values` (not empty): the middle one, or the mean of the middle two when there is an even number.
fn middle(values: &mut [f64]) -> f64 {
    let odd = values.len() % 2 == 1;
    let at = values.len() / 2;
    let (below, upper, _) = values.select_nth_unstable_by(at, f64::total_cmp);
    let upper = *upper;
    if odd {
        return upper;
    }
    let lower = below
        .iter()
        .copied()
        .max_by(f64::total_cmp)
        .expect("an even, non-empty set has a lower half");
    (lower + upper) / 2.0
}

/// One channel's last ticks against its median and median absolute deviation over the ticks of `series` not `left_out`,
/// through the sigmoid.
fn median(
    series: &[f64],
    floor: &dyn Fn(f64) -> f64,
    left_out: &[bool],
    g: CnnGrid,
    out: &mut Vec<f64>,
) {
    let mut scratch: Vec<f64> = series
        .iter()
        .zip(left_out)
        .filter(|(_, out)| !**out)
        .map(|(v, _)| *v)
        .collect();
    let centre = middle(&mut scratch);
    let kept = series
        .iter()
        .zip(left_out)
        .filter(|(_, out)| !**out)
        .map(|(v, _)| *v);
    for (slot, v) in scratch.iter_mut().zip(kept) {
        *slot = (v - centre).abs();
    }
    let spread = MAD_TO_STD * middle(&mut scratch);
    let bottom = spread + floor(centre);
    for v in &series[series.len() - g.window..] {
        let z = ((v - centre) / bottom).clamp(-MAX_Z, MAX_Z);
        out.push(1.0 / (1.0 + (-z).exp()));
    }
}

/// The inputs for a decision at `decision_ns` from `motion` and `pulse` (each sorted by time, on the decision's clock), on
/// the 50 Hz grid, or `None` when it has none.
pub fn inputs(
    motion: &[MotionSample],
    pulse: &[PpgSample],
    decision_ns: u64,
    scaling: Scaling,
) -> Option<Vec<f64>> {
    inputs_on(CnnGrid::HZ_50, motion, pulse, decision_ns, scaling)
}

/// [`inputs`] on the grid a model reads.
pub fn inputs_on(
    g: CnnGrid,
    motion: &[MotionSample],
    pulse: &[PpgSample],
    decision_ns: u64,
    scaling: Scaling,
) -> Option<Vec<f64>> {
    scaled_inputs(g, motion, pulse, decision_ns, scaling, false)
}

/// The v2 model's inputs for a decision at `decision_ns`, on the 100 Hz grid with [`Scaling::Median`]: [`inputs_on`]'s
/// nine channels, then the accelerometer's jerk envelope. Jerk is the change of the held accelerometer from one tick to the
/// next, per second (0 at the first tick); the envelope is its size's largest value over the last [`ENVELOPE_MS`] of
/// ticks, scaled against its median and spread as the motion channels are (the same ticks left out), its spread floored by
/// [`ENVELOPE_FLOOR_PER_HZ`] x 100. An exact mirror of the trainer's `cnn_input.inputs(..., envelope=True)`.
pub fn inputs_v2(
    motion: &[MotionSample],
    pulse: &[PpgSample],
    decision_ns: u64,
) -> Option<Vec<f64>> {
    inputs_v2_on(CnnGrid::HZ_100, motion, pulse, decision_ns)
}

/// [`inputs_v2`] on grid `g`: a v2 model trained at 25, 50 or 100 Hz reads its own rate's ticks.
pub fn inputs_v2_on(
    g: CnnGrid,
    motion: &[MotionSample],
    pulse: &[PpgSample],
    decision_ns: u64,
) -> Option<Vec<f64>> {
    scaled_inputs(g, motion, pulse, decision_ns, Scaling::Median, true)
}

/// The v2 gate's measure at a decision: the largest accelerometer jerk (m/s³) between consecutive motion samples whose
/// later one is in `(decision - window_ms, decision]`, the size of the three axes' change over the time between them (at
/// least 1 ms); 0 when there is none. An exact mirror of the trainer's `cnn_input.spike`.
pub fn spike(motion: &[MotionSample], decision_ns: u64, window_ms: u64) -> f64 {
    let from = decision_ns.saturating_sub(window_ms * 1_000_000);
    let first = motion.partition_point(|s| s.ts_ns <= from).max(1);
    let last = motion.partition_point(|s| s.ts_ns <= decision_ns);
    let mut best = 0.0f64;
    for i in first..last {
        let (a, b) = (&motion[i - 1], &motion[i]);
        let dt = ((b.ts_ns.saturating_sub(a.ts_ns)) as f64 / 1e9).max(1e-3);
        let d = [
            b.accel[0] - a.accel[0],
            b.accel[1] - a.accel[1],
            b.accel[2] - a.accel[2],
        ];
        best = best.max((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / dt);
    }
    best
}

/// The v3 model's grid: 1.5 s at 100 Hz with no history, each window scaled against its own ticks (the trainer's
/// `cnn_input.V3_GRID`). With no history, no moving-wrist tick is ever left out.
pub const V3_GRID: CnnGrid = CnnGrid {
    tick_ns: 10_000_000,
    window: 150,
    history: 1,
    moving_rms: 30,
    moving_margin: 50,
};
/// The v3 model's eleventh channel: 1 when the pulse was measured over the whole window, 0 when it was not.
pub const PULSE_PRESENT_CHANNEL: &str = "pulse_present";
/// The v3 model's channels: [`CHANNELS`], [`ENVELOPE_CHANNEL`], then [`PULSE_PRESENT_CHANNEL`].
pub const V3_CHANNELS: usize = V2_CHANNELS + 1;

/// The v3 model's inputs' names: `cnn_{channel}_t{tick:03}`, channel by channel, oldest tick first.
pub static V3_FEATURE_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let window = V3_GRID.window;
    let digits = (window - 1).to_string().len();
    CHANNELS
        .iter()
        .chain([&ENVELOPE_CHANNEL, &PULSE_PRESENT_CHANNEL])
        .flat_map(|channel| (0..window).map(move |tick| format!("cnn_{channel}_t{tick:0digits$}")))
        .collect()
});

/// The v3 model's inputs for a decision at `decision_ns`: the six motion channels, the three pulse channels, the
/// accelerometer's jerk envelope and pulse-present, over [`V3_GRID`]'s 1.5 s, each against the window's own median and
/// spread. `None` when the motion has a gap or starts after the window's first tick. Where the pulse does (or there is
/// none), the window has no pulse instead: its channels are 0.5 and pulse-present is 0. An exact mirror of the trainer's
/// `cnn_input.inputs_v3`.
pub fn inputs_v3(motion: &[MotionSample], pulse: &[PpgSample], decision_ns: u64) -> Option<Vec<f64>> {
    let g = V3_GRID;
    if motion.is_empty() || !gap_free(motion.iter().map(|s| s.ts_ns), decision_ns, g) {
        return None;
    }
    let m = held(
        motion,
        |s| s.ts_ns,
        |s| {
            [
                s.accel[0], s.accel[1], s.accel[2], s.gyro[0], s.gyro[1], s.gyro[2],
            ]
        },
        decision_ns,
        g,
    )?;
    let none = vec![false; g.ticks()];
    let mut out = Vec::with_capacity(V3_CHANNELS * g.window);
    for (c, floor) in MOTION_FLOOR.iter().enumerate() {
        let series: Vec<f64> = m.iter().map(|row| row[c]).collect();
        median(&series, &|_| *floor, &none, g, &mut out);
    }
    let measured = (!pulse.is_empty() && gap_free(pulse.iter().map(|s| s.ts_ns), decision_ns, g))
        .then(|| held(pulse, |s| s.ts_ns, |s| [s.green, s.red, s.ir], decision_ns, g))
        .flatten()
        .and_then(|p| {
            let mut scaled = Vec::with_capacity(3 * g.window);
            for c in 0..3 {
                let series: Vec<f64> = p.iter().map(|row| row[c]).collect();
                median(
                    &series,
                    &|centre| PULSE_FLOOR_SCALE * (centre.abs() + 1.0),
                    &none,
                    g,
                    &mut scaled,
                );
            }
            scaled.iter().all(|v| v.is_finite()).then_some(scaled)
        });
    let present = measured.is_some();
    out.extend(measured.unwrap_or_else(|| vec![0.5; 3 * g.window]));
    let hz = 1e9 / g.tick_ns as f64;
    let jerk: Vec<f64> = (0..m.len())
        .map(|k| {
            if k == 0 {
                return 0.0;
            }
            let d: Vec<f64> = (0..3).map(|c| (m[k][c] - m[k - 1][c]) * hz).collect();
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
        .collect();
    let span = ((ENVELOPE_MS as f64 * hz / 1000.0).round() as usize).max(1);
    let envelope: Vec<f64> = (0..jerk.len())
        .map(|k| {
            jerk[(k + 1).saturating_sub(span)..=k]
                .iter()
                .copied()
                .fold(0.0, f64::max)
        })
        .collect();
    let floor = ENVELOPE_FLOOR_PER_HZ * hz;
    median(&envelope, &|_| floor, &none, g, &mut out);
    out.extend(std::iter::repeat_n(f64::from(u8::from(present)), g.window));
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn scaled_inputs(
    g: CnnGrid,
    motion: &[MotionSample],
    pulse: &[PpgSample],
    decision_ns: u64,
    scaling: Scaling,
    envelope: bool,
) -> Option<Vec<f64>> {
    let scaled: Scaler = match scaling {
        Scaling::Median => median,
        Scaling::Rolling => rolling,
    };
    if motion.is_empty()
        || pulse.is_empty()
        || !gap_free(motion.iter().map(|s| s.ts_ns), decision_ns, g)
        || !gap_free(pulse.iter().map(|s| s.ts_ns), decision_ns, g)
    {
        return None;
    }
    let m = held(
        motion,
        |s| s.ts_ns,
        |s| {
            [
                s.accel[0], s.accel[1], s.accel[2], s.gyro[0], s.gyro[1], s.gyro[2],
            ]
        },
        decision_ns,
        g,
    )?;
    let p = held(
        pulse,
        |s| s.ts_ns,
        |s| [s.green, s.red, s.ir],
        decision_ns,
        g,
    )?;
    let left_out = match scaling {
        Scaling::Median => moving_ticks_on(&m, g),
        Scaling::Rolling => vec![false; g.ticks()],
    };
    let mut out = Vec::with_capacity(g.feature_count() + if envelope { g.window } else { 0 });
    for (c, floor) in MOTION_FLOOR.iter().enumerate() {
        let series: Vec<f64> = m.iter().map(|row| row[c]).collect();
        scaled(&series, &|_| *floor, &left_out, g, &mut out);
    }
    for c in 0..3 {
        let series: Vec<f64> = p.iter().map(|row| row[c]).collect();
        scaled(
            &series,
            &|centre| PULSE_FLOOR_SCALE * (centre.abs() + 1.0),
            &left_out,
            g,
            &mut out,
        );
    }
    if envelope {
        let hz = 1e9 / g.tick_ns as f64;
        let jerk: Vec<f64> = (0..m.len())
            .map(|k| {
                if k == 0 {
                    return 0.0;
                }
                let d: Vec<f64> = (0..3).map(|c| (m[k][c] - m[k - 1][c]) * hz).collect();
                (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
            })
            .collect();
        let span = ((ENVELOPE_MS as f64 * hz / 1000.0).round() as usize).max(1);
        let series: Vec<f64> = (0..jerk.len())
            .map(|k| {
                jerk[(k + 1).saturating_sub(span)..=k]
                    .iter()
                    .copied()
                    .fold(0.0, f64::max)
            })
            .collect();
        let floor = ENVELOPE_FLOOR_PER_HZ * hz;
        median(&series, &|_| floor, &left_out, g, &mut out);
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_out_of_time_order_is_not_a_gap_and_does_not_panic() {
        let ms = 1_000_000;
        let decision = 20_000 * ms;
        // 40 ms apart, but the fourth lands before the third (a clock estimate that improved).
        let ts = [
            19_880 * ms,
            19_920 * ms,
            19_960 * ms,
            19_950 * ms,
            19_990 * ms,
        ];
        assert!(gap_free(ts.iter().copied(), decision, CnnGrid::HZ_100));
        let gap = [19_000 * ms, 19_960 * ms];
        assert!(!gap_free(gap.iter().copied(), decision, CnnGrid::HZ_100));
    }

    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        motion: Vec<(u64, f64, f64, f64, f64, f64, f64)>,
        pulse: Vec<(u64, f64, f64, f64)>,
        decisions: Vec<u64>,
        /// One row per decision, with [`Scaling::Rolling`]; `None` where the trainer gives no inputs.
        expected: Vec<Option<Vec<f64>>>,
        /// The same with [`Scaling::Median`].
        expected_median: Vec<Option<Vec<f64>>>,
        /// [`Scaling::Median`] on the 100 Hz grid.
        expected_median_100: Vec<Option<Vec<f64>>>,
        /// The v2 model's inputs ([`inputs_v2`]).
        expected_v2: Vec<Option<Vec<f64>>>,
        /// The same on the 25 and 50 Hz grids ([`inputs_v2_on`]).
        expected_v2_25: Vec<Option<Vec<f64>>>,
        expected_v2_50: Vec<Option<Vec<f64>>>,
        /// The v2 gate's measure ([`spike`] over [`GATE_WINDOW_MS`]).
        expected_spike: Vec<f64>,
        /// The v3 model's inputs ([`inputs_v3`]), with the case's pulse and with none.
        expected_v3: Vec<Option<Vec<f64>>>,
        expected_v3_no_pulse: Vec<Option<Vec<f64>>>,
    }

    #[derive(serde::Deserialize)]
    struct Cases {
        feature_names: Vec<String>,
        feature_names_100: Vec<String>,
        feature_names_v2: Vec<String>,
        feature_names_v2_25: Vec<String>,
        feature_names_v2_50: Vec<String>,
        feature_names_v3: Vec<String>,
        cases: Vec<Case>,
    }

    fn cases() -> Cases {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tools/label-trainer/tests/fixtures/cnn_input_cases.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("the shared cases")).unwrap()
    }

    /// The inputs are in (0, 1); a CNN in f32 cannot tell differences this small.
    const TOLERANCE: f64 = 1e-9;

    fn streams(case: &Case) -> (Vec<MotionSample>, Vec<PpgSample>) {
        let motion = case
            .motion
            .iter()
            .map(|&(ts_ns, ax, ay, az, gx, gy, gz)| MotionSample {
                ts_ns,
                accel: [ax, ay, az],
                gyro: [gx, gy, gz],
            })
            .collect();
        let pulse = case
            .pulse
            .iter()
            .map(|&(ts_ns, green, red, ir)| PpgSample {
                ts_ns,
                green,
                red,
                ir,
            })
            .collect();
        (motion, pulse)
    }

    #[test]
    fn the_names_are_the_trainers() {
        assert_eq!(*FEATURE_NAMES, cases().feature_names);
        assert_eq!(CnnGrid::HZ_100.feature_names(), cases().feature_names_100);
        assert_eq!(CnnGrid::HZ_50.feature_names(), &FEATURE_NAMES[..]);
    }

    #[test]
    fn inputs_match_the_trainer_on_the_shared_cases() {
        check(Scaling::Rolling, CnnGrid::HZ_50);
    }

    #[test]
    fn median_inputs_match_the_trainer_on_the_shared_cases() {
        check(Scaling::Median, CnnGrid::HZ_50);
    }

    #[test]
    fn median_inputs_on_the_100_hz_grid_match_the_trainer() {
        check(Scaling::Median, CnnGrid::HZ_100);
    }

    #[test]
    fn v2_inputs_and_the_gate_match_the_trainer() {
        let all = cases();
        assert_eq!(*V2_FEATURE_NAMES, all.feature_names_v2);
        let mut compared = 0;
        for case in all.cases {
            let (motion, pulse) = streams(&case);
            for ((decision, expected), want) in case
                .decisions
                .iter()
                .zip(&case.expected_v2)
                .zip(&case.expected_spike)
            {
                let got = spike(&motion, *decision, GATE_WINDOW_MS);
                assert!(
                    (got - want).abs() <= 1e-9 * want.max(1.0),
                    "{}: spike at {decision}: {got} vs {want}",
                    case.name
                );
                match (inputs_v2(&motion, &pulse, *decision), expected) {
                    (None, None) => {}
                    (Some(got), Some(expected)) => {
                        assert_eq!(got.len(), V2_CHANNELS * CnnGrid::HZ_100.window);
                        for (i, (a, b)) in got.iter().zip(expected).enumerate() {
                            assert!(
                                (a - b).abs() <= TOLERANCE,
                                "{}: {} at {decision}: {a} vs {b}",
                                case.name,
                                V2_FEATURE_NAMES[i]
                            );
                        }
                        compared += 1;
                    }
                    (got, expected) => panic!(
                        "{}: at {decision} v2 inputs: runtime {}, trainer {}",
                        case.name,
                        got.is_some(),
                        expected.is_some()
                    ),
                }
            }
        }
        assert!(compared >= 6);
    }

    #[test]
    fn v2_inputs_at_25_and_50_hz_match_the_trainer() {
        let all = cases();
        assert_eq!(CnnGrid::at_hz(25), Some(CnnGrid::HZ_25));
        assert_eq!(CnnGrid::HZ_25.v2_feature_names(), all.feature_names_v2_25);
        assert_eq!(CnnGrid::HZ_50.v2_feature_names(), all.feature_names_v2_50);
        assert_eq!(CnnGrid::HZ_100.v2_feature_names(), &V2_FEATURE_NAMES[..]);
        for (g, pick) in [
            (
                CnnGrid::HZ_25,
                (|c: &Case| &c.expected_v2_25) as fn(&Case) -> &Vec<Option<Vec<f64>>>,
            ),
            (CnnGrid::HZ_50, |c: &Case| &c.expected_v2_50),
        ] {
            let mut compared = 0;
            for case in &all.cases {
                let (motion, pulse) = streams(case);
                for (decision, expected) in case.decisions.iter().zip(pick(case)) {
                    match (inputs_v2_on(g, &motion, &pulse, *decision), expected) {
                        (None, None) => {}
                        (Some(got), Some(expected)) => {
                            assert_eq!(got.len(), V2_CHANNELS * g.window);
                            for (i, (a, b)) in got.iter().zip(expected).enumerate() {
                                assert!(
                                    (a - b).abs() <= TOLERANCE,
                                    "{} at {} Hz: {} at {decision}: {a} vs {b}",
                                    case.name,
                                    1_000_000_000 / g.tick_ns,
                                    g.v2_feature_names()[i]
                                );
                            }
                            compared += 1;
                        }
                        (got, expected) => panic!(
                            "{}: at {decision} v2 inputs: runtime {}, trainer {}",
                            case.name,
                            got.is_some(),
                            expected.is_some()
                        ),
                    }
                }
            }
            assert!(compared >= 6, "{compared}");
        }
    }

    #[test]
    fn v3_inputs_with_and_without_the_pulse_match_the_trainer() {
        let all = cases();
        assert_eq!(*V3_FEATURE_NAMES, all.feature_names_v3);
        let mut compared = 0;
        let mut without_pulse = 0;
        for case in &all.cases {
            let (motion, pulse) = streams(case);
            for (pulse, expected) in [(&pulse[..], &case.expected_v3), (&[][..], &case.expected_v3_no_pulse)] {
                for (decision, expected) in case.decisions.iter().zip(expected) {
                    match (inputs_v3(&motion, pulse, *decision), expected) {
                        (None, None) => {}
                        (Some(got), Some(expected)) => {
                            assert_eq!(got.len(), V3_CHANNELS * V3_GRID.window);
                            for (i, (a, b)) in got.iter().zip(expected).enumerate() {
                                assert!(
                                    (a - b).abs() <= TOLERANCE,
                                    "{}: {} at {decision}: {a} vs {b}",
                                    case.name,
                                    V3_FEATURE_NAMES[i]
                                );
                            }
                            compared += 1;
                            without_pulse += usize::from(got[10 * V3_GRID.window] == 0.0);
                        }
                        (got, expected) => panic!(
                            "{}: at {decision} v3 inputs: runtime {}, trainer {}",
                            case.name,
                            got.is_some(),
                            expected.is_some()
                        ),
                    }
                }
            }
        }
        assert!(compared >= 20, "{compared}");
        assert!(without_pulse >= 16, "with no pulse and with a gap in it: {without_pulse}");
    }

    fn check(scaling: Scaling, g: CnnGrid) {
        let mut worst = 0.0f64;
        let mut compared = 0;
        for case in cases().cases {
            let (motion, pulse) = streams(&case);
            let rows = match (scaling, g == CnnGrid::HZ_100) {
                (Scaling::Median, true) => &case.expected_median_100,
                (Scaling::Rolling, _) => &case.expected,
                (Scaling::Median, false) => &case.expected_median,
            };
            for (decision, expected) in case.decisions.iter().zip(rows) {
                match (inputs_on(g, &motion, &pulse, *decision, scaling), expected) {
                    (None, None) => {}
                    (Some(got), Some(expected)) => {
                        assert_eq!(got.len(), expected.len());
                        for (i, (a, b)) in got.iter().zip(expected).enumerate() {
                            worst = worst.max((a - b).abs());
                            assert!(
                                (a - b).abs() <= TOLERANCE,
                                "{}: {} at {decision}: {a} vs {b}",
                                case.name,
                                g.feature_names()[i]
                            );
                        }
                        compared += 1;
                    }
                    (got, expected) => panic!(
                        "{}: at {decision} the runtime has inputs: {}, the trainer: {}",
                        case.name,
                        got.is_some(),
                        expected.is_some()
                    ),
                }
            }
        }
        assert!(compared >= 6);
        println!("largest difference from the trainer: {worst:e}");
    }
}
