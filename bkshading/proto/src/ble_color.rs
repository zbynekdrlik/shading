//! The colour corrector over Bluetooth LE (shading#83): group 8 of the camera control protocol, pure.
//!
//! The camera unlocks it: a part is there only when this camera reported it on this link. The
//! numbers, the order of the values and the ranges are of Blackmagic's "Blackmagic Camera Control"
//! manual (protocol table, page 102); the ranges are the ones REST has ([`crate::color`]).

use crate::ble_read::BleModel;
use crate::ccp::{from_fixed16, params, to_fixed16, Command, Param, Value};
use crate::color::{ColorResource, ColorSet, ColorState, Contrast, Wheel};

/// Where the camera reports and takes `r`.
fn param(r: ColorResource) -> Param {
    match r {
        ColorResource::Lift => params::COLOR_LIFT,
        ColorResource::Gamma => params::COLOR_GAMMA,
        ColorResource::Gain => params::COLOR_GAIN,
        ColorResource::Offset => params::COLOR_OFFSET,
        ColorResource::Contrast => params::COLOR_CONTRAST,
        ColorResource::Color => params::COLOR_ADJUST,
        ColorResource::LumaContribution => params::COLOR_LUMA_MIX,
    }
}

/// The corrector the camera reported, `None` when it reported nothing of it.
///
/// `active` = its codec, when it reported that one too (10.0).
pub fn ble_color(model: &BleModel) -> Option<ColorState> {
    let wheel = |r| {
        let [red, green, blue, luma] = model.fixeds(param(r))?;
        Some(Wheel {
            red,
            green,
            blue,
            luma,
        })
    };
    let adjust = model.fixeds::<2>(params::COLOR_ADJUST);
    let state = ColorState {
        lift: wheel(ColorResource::Lift),
        gamma: wheel(ColorResource::Gamma),
        gain: wheel(ColorResource::Gain),
        offset: wheel(ColorResource::Offset),
        contrast: model
            .fixeds(params::COLOR_CONTRAST)
            .map(|[pivot, adjust]| Contrast { adjust, pivot }),
        hue: adjust.map(|[hue, _]| hue),
        saturation: adjust.map(|[_, saturation]| saturation),
        luma_mix: model.fixed(params::COLOR_LUMA_MIX),
        active: match model.int(params::CODEC) {
            Some(3) => Some(true),
            Some(0..=2) => Some(false),
            _ => None,
        },
    };
    (!state.is_empty()).then_some(state)
}

/// The packet's values of `r`, `None` when `state` does not have it.
fn values(r: ColorResource, state: &ColorState) -> Option<Vec<f64>> {
    let wheel = |w: Option<Wheel>| w.map(|w| vec![w.red, w.green, w.blue, w.luma]);
    match r {
        ColorResource::Lift => wheel(state.lift),
        ColorResource::Gamma => wheel(state.gamma),
        ColorResource::Gain => wheel(state.gain),
        ColorResource::Offset => wheel(state.offset),
        ColorResource::Contrast => state.contrast.map(|c| vec![c.pivot, c.adjust]),
        ColorResource::Color => state.hue.zip(state.saturation).map(|(h, s)| vec![h, s]),
        ColorResource::LumaContribution => state.luma_mix.map(|v| vec![v]),
    }
}

/// The packets of a colour write.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BleColorPlan {
    pub writes: Vec<Command>,
    /// The write names a part this camera does not report: it is not written. A `reset` names none.
    pub left_out: bool,
}

/// Plans `set` on a camera that has `known`. A packet carries every value of its part, so what `set`
/// does not give is repeated from `known`.
pub fn plan_ble_color(set: &ColorSet, known: &ColorState) -> BleColorPlan {
    let after = known.with(set);
    let named = ColorSet {
        reset: false,
        ..*set
    };
    let mut plan = BleColorPlan::default();
    for r in ColorResource::ALL {
        if !set.touches(r) {
            continue;
        }
        match values(r, &after) {
            Some(v) => {
                // As the camera gets them, so the relay shows what it sent.
                let v = v.into_iter().map(|x| from_fixed16(to_fixed16(x)));
                let write = Command::assign(param(r), Value::Fixed16(v.collect()));
                plan.writes.push(write);
            }
            None => plan.left_out |= named.touches(r),
        }
    }
    plan
}
