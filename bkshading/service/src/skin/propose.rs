//! From the measured skin to a verdict and a white balance step (shading#85), pure.
//!
//! The camera's response was measured on cam5 (22.12.2026, Film with the HDMI LUT, ProRes, the
//! mean of lit white LED strips): red/green and blue/green of the picture against kelvin and tint.
//! In logarithms both are close to straight lines over mireds (1e6 / kelvin) and tint steps, so a
//! wanted change of the two ratios is two equations for the two settings. The skin answers a
//! little differently than the strips and the lines are not quite straight, hence a part of the
//! way per step ([`DAMPING`]), a largest step, and a new measurement after each.

use bkshading_proto::mapping::{KELVIN_MAX_FALLBACK, KELVIN_MIN_FALLBACK, TINT_RANGE};
use bkshading_proto::skin::{
    cb_cr_of, hue_past, SkinColor, SkinProposal, SkinReading, SkinReference, SkinReport,
    SkinStatus, WhiteBalance, SKIN_LINE_HUE,
};
use bkshading_proto::wire::RelayState;

/// Change of ln(red/green) and ln(blue/green) per mired, measured 3600 K to 7000 K.
pub const PER_MIRED: (f64, f64) = (-0.00141, 0.00249);
/// The same per tint step, measured -25 to +25.
pub const PER_TINT: (f64, f64) = (0.0020, 0.0030);

/// The part of the way one step goes.
const DAMPING: f64 = 0.75;
/// The largest step.
const MAX_MIRED: f64 = 50.0;
const MAX_TINT: f64 = 15.0;
/// The steps the camera sets.
pub const KELVIN_STEP: i64 = 50;

/// The saturation of ordinary skin: inside it only the hue is judged, since people differ.
pub const SATURATION: (f64, f64) = (0.10, 0.32);
/// Its middle. Without a reference a step also goes half of the way there: a wrong kelvin moves
/// the saturation most, and from the hue alone the whole error would be put on the tint.
const MIDDLE: f64 = 0.20;
/// Good is this close to the target, in units of saturation. The general line needs a wide band: six
/// people in well graded NASA portraits lie up to 0.0375 from it (hue 112 to 131 degrees). The
/// venue's own reference is a narrow one, about 10 mireds (200 K at 4500 K) or 10 tint steps. That
/// is a choice: a little above the 0.0124 by which single readings of one person in one light
/// differed on cam5, so that a turned head does not bring a proposal.
pub const NEAR_LINE: f64 = 0.038;
pub const NEAR_REFERENCE: f64 = 0.014;
/// Further than this no white balance error explains it: a coloured light.
const COLOURED: f64 = 0.20;
/// A face darker than this, stronger in colour and redder is one the white light left: only the coloured
/// light of the stage is on it (shading#136). In the recordings of 27.12.2026 those have hue 108 to 121
/// and a saturation of at least 0.42; dim faces in white light came up to 0.40 at hue 131 to 138, and to
/// 0.36 below that.
const UNLIT: f64 = 0.35;
const UNLIT_SATURATION: f64 = 0.39;
const UNLIT_HUE: f64 = 127.0;

/// What the camera has now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Balance {
    /// `None` when it does not report its white balance.
    pub now: Option<WhiteBalance>,
    pub kelvin_range: (i64, i64),
}

impl Balance {
    pub fn of(state: Option<&RelayState>) -> Self {
        let state = state.filter(|s| s.online);
        Balance {
            now: state.and_then(|s| {
                Some(WhiteBalance {
                    kelvin: s.params.kelvin.filter(|k| *k > 0)?,
                    tint: s.params.tint?,
                })
            }),
            kelvin_range: state
                .and_then(|s| s.caps.as_ref())
                .map(|c| (c.kelvin_min, c.kelvin_max))
                .filter(|(lo, hi)| 0 < *lo && lo < hi)
                .unwrap_or((KELVIN_MIN_FALLBACK, KELVIN_MAX_FALLBACK)),
        }
    }
}

/// The ordinary skin nearest to this one: the skin line at its own saturation, as far as that is
/// ordinary.
fn ordinary(skin: &SkinColor) -> SkinColor {
    SkinColor {
        hue: SKIN_LINE_HUE,
        saturation: skin.saturation.clamp(SATURATION.0, SATURATION.1),
    }
}

/// Whether this is a face in a coloured light: no white balance error takes skin so far, or it is dark,
/// strong and red at once.
pub fn coloured_light(face: &SkinReading) -> bool {
    let skin = &face.color;
    let redder = hue_past(skin.hue, UNLIT_HUE) < 0.0;
    let unlit = face.brightness < UNLIT && skin.saturation > UNLIT_SATURATION && redder;
    unlit || skin.distance(&ordinary(skin)) > COLOURED
}

/// The verdict on a steady reading, with the step when there is one.
pub fn judge(
    reading: SkinReading,
    reference: Option<&SkinReference>,
    balance: &Balance,
) -> SkinReport {
    let skin = &reading.color;
    // What a step aims at, and how far the skin is from good.
    let (target, off, near) = match reference {
        Some(r) => (r.color, skin.distance(&r.color), NEAR_REFERENCE),
        None => {
            let line = ordinary(skin);
            let aim = SkinColor {
                saturation: (line.saturation + MIDDLE) / 2.0,
                ..line
            };
            (aim, skin.distance(&line), NEAR_LINE)
        }
    };
    let status = |status| SkinReport {
        reading: Some(reading),
        target: Some(target),
        ..SkinReport::only(status)
    };
    if off > COLOURED || coloured_light(&reading) {
        return status(SkinStatus::ColouredLight);
    }
    if off <= near {
        return status(SkinStatus::Good);
    }
    let Some(from) = balance.now else {
        return status(SkinStatus::NoWhiteBalance);
    };
    let to = step(skin, &target, from, balance.kelvin_range);
    if to == from {
        return status(SkinStatus::AtLimit);
    }
    SkinReport {
        proposal: Some(SkinProposal { from, to }),
        ..status(SkinStatus::Proposal)
    }
}

/// ln(red/green) and ln(blue/green).
fn ratios(color: &SkinColor) -> (f64, f64) {
    let [r, g, b] = color.rgb().map(|v| v.max(0.05));
    ((r / g).ln(), (b / g).ln())
}

/// The whole way from `skin` to `target` in mireds and tint steps, by the measured response.
pub fn whole_way(skin: &SkinColor, target: &SkinColor) -> (f64, f64) {
    let ((r0, b0), (r1, b1)) = (ratios(skin), ratios(target));
    let (red, blue) = (r1 - r0, b1 - b0);
    let det = PER_MIRED.0 * PER_TINT.1 - PER_TINT.0 * PER_MIRED.1;
    (
        (red * PER_TINT.1 - PER_TINT.0 * blue) / det,
        (PER_MIRED.0 * blue - PER_MIRED.1 * red) / det,
    )
}

/// How `skin` shows once the white balance moved by `mired` and `tint`, by the measured response.
pub fn moved(skin: &SkinColor, mired: f64, tint: f64) -> SkinColor {
    let [r, g, b] = skin.rgb().map(|v| v.max(0.05));
    let red = (PER_MIRED.0 * mired + PER_TINT.0 * tint).exp();
    let blue = (PER_MIRED.1 * mired + PER_TINT.1 * tint).exp();
    cb_cr_of([r * red, g, b * blue]).map_or(*skin, |(cb, cr)| SkinColor::from_cb_cr(cb, cr))
}

/// One step of the white balance from `from` that moves `skin` towards `target`.
fn step(
    skin: &SkinColor,
    target: &SkinColor,
    from: WhiteBalance,
    (kelvin_min, kelvin_max): (i64, i64),
) -> WhiteBalance {
    let (mired, tint) = whole_way(skin, target);
    let (mired, tint) = (mired * DAMPING, tint * DAMPING);
    // Both parts are cut by the same factor, so a limited step keeps its direction.
    let cut = (MAX_MIRED / mired.abs())
        .min(MAX_TINT / tint.abs())
        .min(1.0);
    // Positive: the shortest a step makes 1e6 / kelvin is 1e6 / 10000 - 50.
    let mireds = 1e6 / from.kelvin as f64 + mired * cut;
    let kelvin = if mireds > 0.0 {
        1e6 / mireds
    } else {
        kelvin_max as f64
    };
    let kelvin = (kelvin / KELVIN_STEP as f64).round() as i64 * KELVIN_STEP;
    // Less than half a step of the camera is no change, also from a value between its steps.
    let kelvin = if (kelvin - from.kelvin).abs() < KELVIN_STEP / 2 {
        from.kelvin
    } else {
        kelvin
    };
    WhiteBalance {
        kelvin: kelvin.clamp(kelvin_min, kelvin_max),
        tint: (from.tint + (tint * cut).round() as i64).clamp(TINT_RANGE.0, TINT_RANGE.1),
    }
}
