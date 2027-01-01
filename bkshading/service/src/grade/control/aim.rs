//! The colour of the skin the grader aims at, and the white that leads there.

use bkshading_proto::skin::{hue_past, SkinColor, SkinReading};

use super::{answer, paled, Input, MIRED_LIMIT, TINT_LIMIT};
use crate::grade::values::{CONTRAST, KELVIN, SATURATION, TINT};
use crate::grade::white::Shift;
use crate::skin::propose::{moved, whole_way};

/// So many degrees of hue a person's own skin may lie from the look's. A child on cam5 stood 10 from
/// the adult the look was read with (shading#90).
const PERSON_HUE: f64 = 14.0;
/// The skin the white balance aims at. The saturation knob and the contrast come later in the order
/// (or do not act), so until then the skin is left as much paler as they will still add. What the
/// luma wheels took of it, and what the limit of the knob takes, is no fault of the white either.
pub fn aim(i: &Input) -> SkinColor {
    let own = i.target.corrector.get(SATURATION).unwrap_or(1.0);
    let now = if i.corrector {
        i.values.get(SATURATION).unwrap_or(own)
    } else {
        1.0
    };
    let to_come = |own: f64| {
        own - i
            .values
            .get(CONTRAST)
            .filter(|_| i.corrector)
            .unwrap_or(1.0)
    };
    let contrast = i.target.corrector.get(CONTRAST).map_or(0.0, to_come);
    let rest = paled(i) * answer::stronger(-contrast);
    SkinColor {
        saturation: i.target.skin.color.saturation * now / own.max(0.1) * rest,
        ..i.target.skin.color
    }
}

/// The shift from the look's own white that would make `reading` right.
pub(super) fn wish(reading: &SkinReading, i: &Input) -> Option<Shift> {
    let (kelvin, tint) = (i.values.get(KELVIN)?, i.values.get(TINT)?);
    let whole = whole_way(&reading.color, &aim(i));
    let own = i.target.balance;
    Some(Shift {
        mired: 1e6 / kelvin - 1e6 / own.kelvin as f64 + whole.0,
        tint: tint - own.tint as f64 + whole.1,
    })
}

/// `wish` inside the limits.
pub(super) fn limited(wish: Shift) -> Shift {
    Shift {
        mired: wish.mired.clamp(-MIRED_LIMIT, MIRED_LIMIT),
        tint: wish.tint.clamp(-TINT_LIMIT, TINT_LIMIT),
    }
}

/// The colour the look gives this person. Kelvin moves mostly the strength of a skin's colour, tint
/// mostly its hue, and in the hue people differ: so with the look's own tint and the look's strength
/// of colour the hue stays the person's. Only what is beyond [`PERSON_HUE`] is a wrong picture.
pub(super) fn aim_for(skin: &SkinColor, i: &Input) -> SkinColor {
    let aim = aim(i);
    let own = i.target.balance.tint as f64;
    let tint = own - i.values.get(TINT).unwrap_or(own);
    // More mireds make the skin paler: halve towards the look's strength of colour.
    let (mut low, mut high) = (-SEARCH_MIRED, SEARCH_MIRED);
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        if moved(skin, middle, tint).saturation > aim.saturation {
            low = middle;
        } else {
            high = middle;
        }
    }
    let person = moved(skin, (low + high) / 2.0, tint);
    let off = hue_past(person.hue, aim.hue);
    SkinColor {
        hue: aim.hue + off.clamp(-PERSON_HUE, PERSON_HUE),
        ..aim
    }
}

/// Wider than the white balance ever has to go.
const SEARCH_MIRED: f64 = 120.0;
