//! What a look asks for (shading#90), pure: the skin's colour and brightness, the black level, and
//! the corrector's values, taken from a picture a person approved.
//!
//! Strength mixes a look with the natural one. White balance is not mixed: the look's own kelvin
//! and tint are only the middle of what the grader may set, and what a press of "stop" writes.
//!
//! A camera matched with the colour chart (shading#86) has an [`Offset`]: what it needs beside the
//! look to show the same as the reference camera. The look itself stays one for all cameras.

use bkshading_proto::color::{READ_BACK_EPS, SATURATION_RANGE};
use bkshading_proto::grade::{LookView, FILM_WARM, MAX_LOOK_NAME, NATURAL};
use bkshading_proto::mapping::{KELVIN_MAX_FALLBACK, KELVIN_MIN_FALLBACK, TINT_RANGE};
use bkshading_proto::skin::{SkinColor, SkinReading, WhiteBalance};
use serde::{Deserialize, Serialize};

use super::values::{
    corrector_acts, neutral, same, Values, CONTRAST, HUE, KELVIN, LUMA_MIX, PIVOT, SATURATION, TINT,
};
use crate::skin::propose::KELVIN_STEP;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    pub name: String,
    #[serde(default)]
    pub camera: Option<String>,
    #[serde(default)]
    pub saved_at_ms: Option<u64>,
    pub balance: WhiteBalance,
    /// Every value of the corrector.
    pub corrector: Values,
    pub skin: SkinReading,
    /// The picture's black level.
    pub black: f64,
}

/// What the grader steers to: a look at a strength.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub balance: WhiteBalance,
    pub corrector: Values,
    pub skin: SkinReading,
    pub black: f64,
}

/// How a camera's own settings differ from the reference camera's when both show the same.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Offset {
    pub mired: f64,
    pub tint: f64,
    /// What is added to the wheels, by key.
    pub wheels: Values,
    /// What the saturation is multiplied by.
    pub saturation: f64,
}

/// What an offset leaves to the look alone.
const LOOK_ONLY: [&str; 4] = [CONTRAST, PIVOT, HUE, LUMA_MIX];

impl Offset {
    /// From the values of the reference camera to those of a camera that shows the same; `None`
    /// when one of them does not report its white balance.
    pub fn between(reference: &Values, camera: &Values) -> Option<Offset> {
        let kelvin = |v: &Values| v.get(KELVIN).filter(|k| *k > 0.0);
        let mut wheels = Values::default();
        let mut saturation = 1.0;
        // Wheels that do not act on this camera say nothing about what it needs.
        let rests = if corrector_acts(camera) == Some(true) {
            neutral()
        } else {
            Values::default()
        };
        for (key, rest) in rests.iter() {
            // A corrector that does not act is one at rest.
            let of = |v: &Values| {
                let acts = corrector_acts(v) == Some(true);
                v.get(key).filter(|_| acts).unwrap_or(rest)
            };
            let (a, b) = (of(reference), of(camera));
            if key == SATURATION {
                saturation = b / a.max(0.1);
            } else if !LOOK_ONLY.contains(&key) && !same(key, a, b) {
                wheels.set(key, b - a);
            }
        }
        Some(Offset {
            mired: 1e6 / kelvin(camera)? - 1e6 / kelvin(reference)?,
            tint: camera.get(TINT)? - reference.get(TINT)?,
            wheels,
            saturation,
        })
    }

    /// The part that acts on a camera whose corrector does not.
    pub fn balance_only(self) -> Offset {
        Offset {
            wheels: Values::default(),
            saturation: 1.0,
            ..self
        }
    }

    /// Whether both say the same, apart from what a camera rounds.
    pub fn same(&self, other: &Offset) -> bool {
        let keys = self.wheels.iter().chain(other.wheels.iter());
        let wheel = |o: &Offset, key: &str| o.wheels.get(key).unwrap_or(0.0);
        (self.mired - other.mired).abs() < 1.5
            && (self.tint - other.tint).abs() < 0.75
            && (self.saturation - other.saturation).abs() < 2.0 * READ_BACK_EPS
            && keys
                .map(|(key, _)| key)
                .all(|key| (wheel(self, key) - wheel(other, key)).abs() < 2.0 * READ_BACK_EPS)
    }

    /// `balance` and `corrector` with this offset on (`way` 1) or taken off again (-1).
    fn moved(&self, balance: WhiteBalance, corrector: &Values, way: f64) -> (WhiteBalance, Values) {
        let mired = 1e6 / balance.kelvin.max(1) as f64 + way * self.mired;
        let (coldest, warmest) = (
            1e6 / KELVIN_MIN_FALLBACK as f64,
            1e6 / KELVIN_MAX_FALLBACK as f64,
        );
        let kelvin = 1e6 / mired.clamp(warmest, coldest);
        let mut out = corrector.clone();
        for (key, d) in self.wheels.iter() {
            if let Some(v) = corrector.get(key) {
                out.set(key, v + way * d);
            }
        }
        if let Some(v) = corrector.get(SATURATION) {
            let (lo, hi) = SATURATION_RANGE;
            let v = v * self.saturation.powf(way);
            out.set(SATURATION, v.clamp(lo, hi));
        }
        let balance = WhiteBalance {
            kelvin: (kelvin / KELVIN_STEP as f64).round() as i64 * KELVIN_STEP,
            tint: (balance.tint + (way * self.tint).round() as i64)
                .clamp(TINT_RANGE.0, TINT_RANGE.1),
        };
        (balance, out)
    }
}

/// The natural picture: neutral wheels, and the skin, brightness and black level read on cam5 at
/// 4500 K and tint 0 (22.12.2026, six frames of one person).
pub fn natural() -> Look {
    Look {
        name: NATURAL.into(),
        camera: None,
        saved_at_ms: None,
        balance: WhiteBalance {
            kelvin: 4500,
            tint: 0,
        },
        corrector: neutral(),
        skin: SkinReading {
            color: SkinColor {
                hue: 121.5,
                saturation: 0.14,
            },
            brightness: 0.58,
        },
        black: 0.035,
    }
}

/// The look the pastor approved on cam5, the preset "Filmový teplý" of strih-snv (22.12.2026).
/// The skin is the natural one moved by the measured response to 4800 K and by saturation 1.10:
/// 124 / 0.175; the hand reading of two people in this look was 128 / 0.17. The black level under
/// contrast 1.10 was not measured: assumed a little below the natural one.
pub fn film_warm() -> Look {
    let mut corrector = neutral();
    for (key, v) in [
        ("lift.red", -0.0025),
        ("lift.blue", 0.005),
        ("gamma.red", 0.008),
        ("gamma.blue", -0.008),
        ("gain.red", 1.004),
        ("gain.blue", 0.996),
        (CONTRAST, 1.10),
        (SATURATION, 1.10),
    ] {
        corrector.set(key, v);
    }
    Look {
        name: FILM_WARM.into(),
        balance: WhiteBalance {
            kelvin: 4800,
            tint: 0,
        },
        corrector,
        skin: SkinReading {
            color: SkinColor {
                hue: 124.5,
                saturation: 0.175,
            },
            brightness: 0.58,
        },
        black: 0.02,
        ..natural()
    }
}

/// The looks no venue can change or remove.
pub fn builtin() -> [Look; 2] {
    [film_warm(), natural()]
}

impl Look {
    /// This look at `strength` percent, the rest natural.
    pub fn at(&self, strength: u8) -> Target {
        let part = f64::from(strength.min(100)) / 100.0;
        let from = natural();
        let mix = |a: f64, b: f64| a + (b - a) * part;
        let ((cb0, cr0), (cb1, cr1)) = (from.skin.color.cb_cr(), self.skin.color.cb_cr());
        let mut corrector = from.corrector.clone();
        for (key, v) in self.corrector.iter() {
            if let Some(rest) = from.corrector.get(key) {
                corrector.set(key, mix(rest, v));
            }
        }
        Target {
            balance: self.balance,
            corrector,
            skin: SkinReading {
                color: SkinColor::from_cb_cr(mix(cb0, cb1), mix(cr0, cr1)),
                brightness: mix(from.skin.brightness, self.skin.brightness),
            },
            black: mix(from.black, self.black),
        }
    }

    /// [`Self::at`] for a camera with its own `offset`: the one place where it enters the grader.
    pub fn on_camera(&self, strength: u8, offset: Option<&Offset>) -> Target {
        let target = self.at(strength);
        let Some(offset) = offset else {
            return target;
        };
        let (balance, corrector) = offset.moved(target.balance, &target.corrector, 1.0);
        Target {
            balance,
            corrector,
            ..target
        }
    }

    /// The look for all cameras out of one that was taken from a camera with an `offset`.
    pub fn without(self, offset: Option<&Offset>) -> Look {
        let Some(offset) = offset else {
            return self;
        };
        let (balance, corrector) = offset.moved(self.balance, &self.corrector, -1.0);
        Look {
            balance,
            corrector,
            ..self
        }
    }

    pub fn view(&self) -> LookView {
        LookView {
            name: self.name.clone(),
            builtin: is_builtin(&self.name),
            camera: self.camera.clone(),
            saved_at_ms: self.saved_at_ms,
        }
    }
}

pub fn is_builtin(name: &str) -> bool {
    [NATURAL, FILM_WARM].contains(&name)
}

/// `name` as it is stored; `None` when it cannot be a look's name.
pub fn valid_name(name: &str) -> Option<String> {
    let name = name.trim();
    let fits = (1..=MAX_LOOK_NAME).contains(&name.chars().count());
    let plain = !name.chars().any(|c| c.is_control() || c == '/');
    (fits && plain && !is_builtin(name)).then(|| name.to_string())
}
