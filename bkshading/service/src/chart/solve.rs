//! From two readings of one chart to the settings that make one camera show it like the other
//! (shading#86), pure.
//!
//! The camera's answer is described as far as it is known. Kelvin and tint move red and blue as
//! measured on cam5 (`skin/propose.rs`). Lift, gamma, gain, contrast and saturation follow their
//! usual formulas on the camera's log signal, and the film LUT comes after them. What the LUT does
//! is read off the reference camera's own greys ([`Developed`]). How strongly the camera's wheels
//! really act is ASSUMED, so one write goes [`PART`] of the way, a new reading shows what is left,
//! and the same calculation does the rest.

use bkshading_proto::chart::{ChartAdvice, ChartError, PATCHES};
use bkshading_proto::color::WheelKind;
use bkshading_proto::grade::GradeChange;
use bkshading_proto::mapping::TINT_RANGE;
use bkshading_proto::skin::{cb_cr_of, SkinColor};

use super::fit::{Equations, Rgb};
use super::read::{luma, Reading, BLACK, WHITE};
use crate::grade::values::{
    corrector_acts, neutral, Values, CODEC, CONTRAST, HUE, KELVIN, LUMA_MIX, PIVOT, SATURATION,
    TINT,
};
use crate::skin::propose::{whole_way, KELVIN_STEP, PER_MIRED, PER_TINT};

/// The part of the way one write goes. The loop still comes nearer with a camera that answers
/// twice as strongly as assumed.
pub const PART: f64 = 0.85;
/// How far a camera may be moved from the reference camera's settings. Two cameras of one maker in
/// one light differ by less; beyond it something else is wrong (exposure, another LUT).
pub const MIRED_LIMIT: f64 = 80.0;
pub const TINT_LIMIT: f64 = 25.0;
pub const LIFT_LIMIT: f64 = 0.10;
pub const GAMMA_LIMIT: f64 = 0.35;
pub const GAIN_LIMIT: f64 = 0.30;
/// As a factor, either way.
pub const SATURATION_LIMIT: f64 = 1.30;
/// Nearer than this on average there is nothing to do: an eye needs about 2, side by side.
pub const GOOD: f64 = 1.5;
/// A write must take at least this part of the error away.
const WORTH: f64 = 0.15;
/// A camera this much brighter or darker than the reference (as a part of the signal) has another
/// exposure, which its aperture should correct, not its gain.
const EXPOSURE: f64 = 1.20;

/// What the fit of the wheels weighs: an error of a patch of this size (Lab) against a wheel this far
/// from rest. So a value that would not help stays where it is.
const ERROR_UNIT: f64 = 1.5;
/// Further off than this a patch counts less.
const OUTLIER: f64 = 4.0;
const LIFT_UNIT: f64 = 0.05;
const GAMMA_UNIT: f64 = 0.15;
const GAIN_UNIT: f64 = 0.15;
const SATURATION_UNIT: f64 = 0.15;
/// The greys say more about the wheels than the colours.
const GREY_WEIGHT: f64 = 2.0;

/// A reading with what the camera was set to.
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a> {
    pub reading: &'a Reading,
    pub values: &'a Values,
}

/// What brings a camera to the reference.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    /// From the camera's values; empty = it is as near as it gets.
    pub changes: Vec<GradeChange>,
    pub error: ChartError,
    pub expected: ChartError,
    /// It would need more than the limits allow.
    pub limited: bool,
    pub advice: Option<ChartAdvice>,
}

/// The corrector as it acts: at rest while the codec keeps it from acting.
fn acting(values: &Values) -> Values {
    let mut out = neutral();
    if corrector_acts(values) == Some(true) {
        for (key, _) in neutral().iter() {
            if let Some(v) = values.get(key) {
                out.set(key, v);
            }
        }
    }
    out
}

/// One channel's wheels: what adds, bends and multiplies.
#[derive(Clone, Copy)]
struct Curve {
    lift: f64,
    gamma: f64,
    gain: f64,
    offset: f64,
}

struct Corrector {
    curves: [Curve; 3],
    contrast: f64,
    pivot: f64,
    saturation: f64,
}

const CHANNELS: [&str; 3] = ["red", "green", "blue"];
/// The wheels the fit moves.
const FITTED: [WheelKind; 3] = [WheelKind::Lift, WheelKind::Gamma, WheelKind::Gain];

fn part_key(wheel: WheelKind, part: &str) -> String {
    format!("{}.{part}", wheel.key())
}

impl Corrector {
    /// `v` holds every value of the corrector ([`acting`]).
    fn of(v: &Values) -> Self {
        let get = |key: &str| v.get(key).unwrap_or_default();
        let both = |wheel: WheelKind, part: &str| {
            let rest = wheel.neutral();
            get(&part_key(wheel, part)) + get(&part_key(wheel, "luma")) - rest
        };
        Corrector {
            curves: CHANNELS.map(|c| Curve {
                lift: both(WheelKind::Lift, c),
                gamma: both(WheelKind::Gamma, c),
                gain: both(WheelKind::Gain, c),
                offset: both(WheelKind::Offset, c),
            }),
            contrast: get(CONTRAST).max(0.1),
            pivot: get(PIVOT),
            saturation: get(SATURATION).max(0.1),
        }
    }

    fn shows(&self, rgb: Rgb) -> Rgb {
        let mut out = rgb;
        for (v, c) in out.iter_mut().zip(&self.curves) {
            let bent = (*v * c.gain + c.lift * (1.0 - *v) + c.offset)
                .max(0.0)
                .powf(1.0 / (1.0 + c.gamma).max(0.1));
            *v = (bent - self.pivot) * self.contrast + self.pivot;
        }
        let grey = luma(out);
        out.map(|v| grey + (v - grey) * self.saturation)
    }

    /// What it was before the corrector.
    fn before(&self, rgb: Rgb) -> Rgb {
        let grey = luma(rgb);
        let mut out = rgb.map(|v| grey + (v - grey) / self.saturation);
        for (v, c) in out.iter_mut().zip(&self.curves) {
            let flat = (*v - self.pivot) / self.contrast + self.pivot;
            let bent = flat.max(0.0).powf((1.0 + c.gamma).max(0.1));
            *v = (bent - c.lift - c.offset) / (c.gain - c.lift).max(0.05);
        }
        out
    }
}

/// The light the grey patches send back, white to black (published).
const GREY_LIGHT: [f64; 6] = [0.900, 0.591, 0.362, 0.198, 0.090, 0.031];
/// So much of the end parts of the curve is trusted for what lies beyond the greys.
const MIN_SLOPE: f64 = 0.05;

/// Blackmagic Film (generation 5, from Blackmagic's paper), light to signal.
fn film(light: f64) -> f64 {
    0.086_928_76 * (light + 0.005_494_07).ln() + 0.530_013_34
}

/// What happens to the signal between the corrector and the picture: mostly the LUT. The cameras
/// of a venue have the same one. In between the greys it is a straight line.
struct Developed(Vec<(f64, f64)>);

impl Developed {
    /// From the greys a camera with `corrector` shows; `None` when they do not rise with the light.
    fn of(patches: &[Rgb; PATCHES], corrector: &Corrector, used: &[usize]) -> Option<Self> {
        let mut knots: Vec<(f64, f64)> = Vec::new();
        for i in used.iter().rev().filter(|i| **i >= WHITE) {
            let signal = luma(corrector.shows([film(GREY_LIGHT[i - WHITE]); 3]));
            let shown = luma(patches[*i]);
            if knots
                .last()
                .is_none_or(|k| signal > k.0 + 0.005 && shown > k.1 + (signal - k.0) * MIN_SLOPE)
            {
                knots.push((signal, shown));
            }
        }
        (knots.len() >= 3).then_some(Developed(knots))
    }

    /// The straight part that holds `v`, by the signal or by the picture.
    fn part(&self, v: f64, of: fn(&(f64, f64)) -> f64) -> ((f64, f64), f64) {
        let at = self.0[1..self.0.len() - 1]
            .iter()
            .take_while(|k| of(k) < v)
            .count();
        let (a, b) = (self.0[at], self.0[at + 1]);
        (a, (b.1 - a.1) / (b.0 - a.0))
    }

    fn picture(&self, signal: f64) -> f64 {
        let (a, slope) = self.part(signal, |k| k.0);
        a.1 + (signal - a.0) * slope
    }

    fn signal(&self, picture: f64) -> f64 {
        let (a, slope) = self.part(picture, |k| k.1);
        a.0 + (picture - a.1) / slope
    }
}

/// What a move of the white balance adds to the signal: light times a factor is a step in a log
/// signal, everywhere the same. `grey` is the picture the answer was measured in.
fn balance_step(developed: &Developed, grey: f64, (mired, tint): (f64, f64)) -> Rgb {
    let by = |red: f64, green: f64| {
        developed.signal(grey * (red * mired + green * tint).exp()) - developed.signal(grey)
    };
    [
        by(PER_MIRED.0, PER_TINT.0),
        0.0,
        by(PER_MIRED.1, PER_TINT.1),
    ]
}

/// CIE Lab of a picture's colour, as a screen (BT.1886) shows it.
pub fn lab(rgb: Rgb) -> Rgb {
    let [r, g, b] = rgb.map(|v| v.clamp(0.0, 1.0).powf(2.4));
    let f = |v: f64| {
        if v > 0.008856 {
            v.cbrt()
        } else {
            7.787 * v + 16.0 / 116.0
        }
    };
    let x = f((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.9505);
    let y = f(0.2126 * r + 0.7152 * g + 0.0722 * b);
    let z = f((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.089);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

/// How far the patches `used` of two readings are apart.
fn apart(a: &[Rgb; PATCHES], b: &[Rgb; PATCHES], used: &[usize]) -> ChartError {
    let off = |i: &usize| {
        let pairs = lab(a[*i]).into_iter().zip(lab(b[*i]));
        pairs.map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt()
    };
    let all: Vec<f64> = used.iter().map(off).collect();
    ChartError {
        mean: all.iter().sum::<f64>() / all.len().max(1) as f64,
        worst: all.iter().copied().fold(0.0, f64::max),
    }
}

/// The greys between white and black.
fn greys(used: &[usize]) -> impl Iterator<Item = usize> + Clone + '_ {
    used.iter()
        .copied()
        .filter(|i| (WHITE + 1..BLACK).contains(i))
}

/// The mean colour of the greys of `patches`.
fn grey_of(patches: &[Rgb; PATCHES], used: &[usize]) -> Option<SkinColor> {
    let sum = greys(used).fold([0.0; 3], |sum: Rgb, i| {
        std::array::from_fn(|c| sum[c] + patches[i][c])
    });
    cb_cr_of(sum).map(|(cb, cr)| SkinColor::from_cb_cr(cb, cr))
}

/// Kelvin and tint after `by` (mireds, tint steps), in the camera's steps; whether its range or
/// `limits` around `middle` cut it.
fn rebalanced(
    values: &Values,
    by: (f64, f64),
    middle: Option<(f64, f64)>,
    range: (i64, i64),
) -> Option<((f64, f64), bool)> {
    let (kelvin, tint) = (values.get(KELVIN)?, values.get(TINT)?);
    let (mut mired, mut to) = (1e6 / kelvin + by.0, tint + by.1);
    let wanted = (mired, to);
    if let Some((k, t)) = middle {
        mired = mired.clamp(1e6 / k - MIRED_LIMIT, 1e6 / k + MIRED_LIMIT);
        to = to.clamp(t - TINT_LIMIT, t + TINT_LIMIT);
    }
    mired = mired.clamp(1e6 / range.1 as f64, 1e6 / range.0 as f64);
    to = to.clamp(TINT_RANGE.0 as f64, TINT_RANGE.1 as f64);
    let limited = (mired - wanted.0).abs() > 1e-6 || (to - wanted.1).abs() > 1e-6;
    let step = KELVIN_STEP as f64;
    let mut whole = (1e6 / mired / step).round() * step;
    // Less than half a step of the camera is no change, also from a value between its steps.
    if (whole - kelvin).abs() < step / 2.0 {
        whole = kelvin;
    }
    let whole = whole.clamp(range.0 as f64, range.1 as f64);
    Some(((whole, to.round()), limited))
}

/// The white balance that makes the greys of a reading grey, for the camera that becomes the
/// reference. Empty = they are, or it does not report its white balance.
pub fn neutralised(shown: &Shown, range: (i64, i64)) -> Vec<GradeChange> {
    let used: Vec<usize> = usable(&[&shown.reading.ignored]);
    let Some(grey) = grey_of(&shown.reading.patches, &used) else {
        return Vec::new();
    };
    let none = SkinColor {
        hue: 0.0,
        saturation: 0.0,
    };
    // Greys this pale look grey.
    if grey.saturation < 0.008 {
        return Vec::new();
    }
    let by = whole_way(&grey, &none);
    let by = (by.0 * PART, by.1 * PART);
    let Some(((kelvin, tint), _)) = rebalanced(shown.values, by, None, range) else {
        return Vec::new();
    };
    let mut to = Values::default();
    to.set(KELVIN, kelvin);
    to.set(TINT, tint);
    shown.values.changes_to(&to)
}

/// The patches that count in every reading.
fn usable(ignored: &[&Vec<usize>]) -> Vec<usize> {
    let counts = |i: &usize| !ignored.iter().any(|l| l.contains(i));
    (0..PATCHES).filter(counts).collect()
}

/// The settings that make `camera` show the chart as `reference` does.
pub fn matched(camera: &Shown, reference: &Shown, range: (i64, i64)) -> Solution {
    let used = usable(&[&camera.reading.ignored, &reference.reading.ignored]);
    let goal = &reference.reading.patches;
    let error = apart(&camera.reading.patches, goal, &used);
    let (own, theirs) = (acting(camera.values), acting(reference.values));
    let (own_corrector, their_corrector) = (Corrector::of(&own), Corrector::of(&theirs));
    let Some(developed) = Developed::of(goal, &their_corrector, &used) else {
        return Solution {
            changes: Vec::new(),
            error,
            expected: error,
            limited: false,
            advice: None,
        };
    };
    // Both before their correctors: there only the cameras and their white balance differ.
    let before = |c: &Corrector, p: Rgb| c.before(p.map(|v| developed.signal(v)));
    let raw = camera.reading.patches.map(|p| before(&own_corrector, p));
    let their_raw = goal.map(|p| before(&their_corrector, p));
    // The white balance was measured in the picture without a corrector.
    let picture = |patches: &[Rgb; PATCHES]| patches.map(|p| p.map(|v| developed.picture(v)));
    let (bare, their_bare) = (picture(&raw), picture(&their_raw));

    let mut to = Values::default();
    let mut limited = false;
    let mut moved = (0.0, 0.0);
    let theirs_wb = reference.values.get(KELVIN).zip(reference.values.get(TINT));
    if let (Some(now), Some(aim)) = (grey_of(&bare, &used), grey_of(&their_bare, &used)) {
        let by = whole_way(&now, &aim);
        let by = (by.0 * PART, by.1 * PART);
        if let Some(((kelvin, tint), cut)) = rebalanced(camera.values, by, theirs_wb, range) {
            limited |= cut;
            let from = (camera.values.get(KELVIN), camera.values.get(TINT));
            if let (Some(k), Some(t)) = from {
                moved = (1e6 / kelvin - 1e6 / k, tint - t);
            }
            to.set(KELVIN, kelvin);
            to.set(TINT, tint);
        }
    }
    let count = greys(&used).count().max(1) as f64;
    let grey = greys(&used).map(|i| luma(bare[i])).sum::<f64>() / count;
    let step = balance_step(&developed, grey, moved);
    let raw = raw.map(|p| std::array::from_fn(|c| p[c] + step[c]));
    let mut corrector = own;
    if corrector_acts(camera.values) == Some(true) {
        let (wheels, cut) = wheels(&raw, goal, &used, &theirs, &developed);
        limited |= cut;
        for (key, now) in corrector.clone().iter() {
            let Some(aim) = wheels.get(key) else { continue };
            // What belongs to the look is simply the same on both.
            let whole = [CONTRAST, PIVOT, HUE, LUMA_MIX].contains(&key)
                || key.starts_with(WheelKind::Offset.key());
            let part = if whole { 1.0 } else { PART };
            let v = now + (aim - now) * part;
            corrector.set(key, (v * 1000.0).round() / 1000.0);
        }
        for (key, v) in corrector.iter() {
            to.set(key, v);
        }
    }
    let to_show = Corrector::of(&corrector);
    let after = raw.map(|p| to_show.shows(p).map(|v| developed.picture(v)));
    let expected = apart(&after, goal, &used);
    let worth = error.mean > GOOD && expected.mean < error.mean * (1.0 - WORTH);
    Solution {
        changes: if worth {
            camera.values.changes_to(&to)
        } else {
            Vec::new()
        },
        expected: if worth { expected } else { error },
        error,
        limited,
        advice: exposure(&camera.reading.patches, goal, &used),
    }
}

/// The reference's corrector, moved so that the colours `raw` come out as `goal`; whether a limit
/// cut it.
fn wheels(
    raw: &[Rgb; PATCHES],
    goal: &[Rgb; PATCHES],
    used: &[usize],
    theirs: &Values,
    developed: &Developed,
) -> (Values, bool) {
    const N: usize = 10;
    let units: [f64; N] = std::array::from_fn(|i| match i {
        0..=2 => LIFT_UNIT,
        3..=5 => GAMMA_UNIT,
        6..=8 => GAIN_UNIT,
        _ => SATURATION_UNIT,
    });
    let set = |x: &[f64; N]| {
        let mut v = theirs.clone();
        for (w, wheel) in FITTED.iter().enumerate() {
            let own = &x[w * 3..w * 3 + 3];
            // What the three channels share goes to the wheel's brightness.
            let all = own.iter().sum::<f64>() / 3.0;
            for (part, d) in CHANNELS.iter().zip(own) {
                let key = part_key(*wheel, part);
                v.set(&key, theirs.get(&key).unwrap_or_default() + d - all);
            }
            let key = part_key(*wheel, "luma");
            v.set(&key, theirs.get(&key).unwrap_or_default() + all);
        }
        let own = theirs.get(SATURATION).unwrap_or(1.0);
        v.set(SATURATION, own * x[9].exp());
        v
    };
    let shows = |x: &[f64; N]| {
        let c = Corrector::of(&set(x));
        raw.map(|p| lab(c.shows(p).map(|v| developed.picture(v))))
    };
    let goal = goal.map(lab);
    // The equations around `x`, and how far off it is.
    let equations = |x: &[f64; N]| {
        let now = shows(x);
        let steps: [[Rgb; PATCHES]; N] = std::array::from_fn(|i| {
            let mut next = *x;
            next[i] += 1e-4;
            shows(&next)
        });
        let (mut e, mut cost) = (Equations::<N>::default(), 0.0);
        for p in used {
            let off: Rgb = std::array::from_fn(|c| goal[*p][c] - now[*p][c]);
            let far = off.iter().map(|v| v * v).sum::<f64>().sqrt();
            // One patch the wheels cannot reach must not bend all the others.
            let part = (OUTLIER / far.max(OUTLIER)).sqrt();
            let grey = if *p >= WHITE { GREY_WEIGHT } else { 1.0 };
            let weight = part * grey / ERROR_UNIT;
            for c in 0..3 {
                let row = std::array::from_fn(|i| (steps[i][*p][c] - now[*p][c]) / 1e-4 * weight);
                e.add(row, off[c] * weight);
            }
            cost += (grey / ERROR_UNIT).powi(2) * far * far.min(OUTLIER);
        }
        for (i, unit) in units.iter().enumerate() {
            e.add(
                std::array::from_fn(|k| if k == i { 1.0 / unit } else { 0.0 }),
                -x[i] / unit,
            );
            cost += (x[i] / unit).powi(2);
        }
        (e, cost)
    };
    let mut x = [0.0; N];
    let (mut e, mut cost) = equations(&x);
    // Short steps while they do not help, long ones while they do.
    let mut short = 1e-2;
    for _ in 0..40 {
        let Some(by) = e.solve_short(short) else {
            break;
        };
        let next: [f64; N] = std::array::from_fn(|i| x[i] + by[i]);
        let (next_e, next_cost) = equations(&next);
        if next_cost < cost {
            let gained = cost - next_cost;
            (x, e, cost) = (next, next_e, next_cost);
            short /= 3.0;
            if gained < 1e-3 {
                break;
            }
        } else {
            short *= 5.0;
        }
    }
    let limits: [f64; N] = std::array::from_fn(|i| match i {
        0..=2 => LIFT_LIMIT,
        3..=5 => GAMMA_LIMIT,
        6..=8 => GAIN_LIMIT,
        _ => SATURATION_LIMIT.ln(),
    });
    let cut: [f64; N] = std::array::from_fn(|i| x[i].clamp(-limits[i], limits[i]));
    (set(&cut), cut != x)
}

/// Whether the camera's exposure is what differs.
fn exposure(own: &[Rgb; PATCHES], goal: &[Rgb; PATCHES], used: &[usize]) -> Option<ChartAdvice> {
    let sum = |p: &[Rgb; PATCHES]| greys(used).map(|i| luma(p[i])).sum::<f64>();
    let darker = sum(goal) / sum(own).max(1e-6);
    if darker > EXPOSURE {
        Some(ChartAdvice::MoreLight)
    } else if darker < 1.0 / EXPOSURE {
        Some(ChartAdvice::LessLight)
    } else {
        None
    }
}

/// Whether the settings that make the picture are the same in both: white balance, corrector and
/// whether it acts. The exposure is no part of it: a lens that breathes is no new light.
pub fn same_colours(a: &Values, b: &Values) -> bool {
    let of = |v: &Values| {
        let mut out = acting(v);
        for key in [KELVIN, TINT, CODEC] {
            if let Some(x) = v.get(key) {
                out.set(key, x);
            }
        }
        out
    };
    of(a).stands(&of(b))
}
