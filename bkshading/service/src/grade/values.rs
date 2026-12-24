//! A camera's settings by name (shading#90): the values the grader moves, and beside them the
//! exposure and the codec, which it only watches for a hand's change.

use std::collections::BTreeMap;

use bkshading_proto::color::{
    ColorSet, ColorState, WheelKind, NEUTRAL_CONTRAST, NEUTRAL_HUE, NEUTRAL_LUMA_MIX,
    NEUTRAL_SATURATION, READ_BACK_EPS,
};
use bkshading_proto::grade::GradeChange;
use bkshading_proto::wire::{RelayState, SetRequest};
use serde::{Deserialize, Serialize};

pub const KELVIN: &str = "kelvin";
pub const TINT: &str = "tint";
pub const SATURATION: &str = "saturation";
pub const CONTRAST: &str = "contrast.adjust";
pub const PIVOT: &str = "contrast.pivot";
pub const HUE: &str = "hue";
pub const LUMA_MIX: &str = "lumaMix";
pub const GAMMA_LUMA: &str = "gamma.luma";
pub const LIFT_LUMA: &str = "lift.luma";
/// Watched, never written.
pub const APERTURE: &str = "aperture";
/// The focal length: a zoom moves the f-number by itself.
pub const FOCAL: &str = "focal";
pub const ISO: &str = "iso";
pub const SHUTTER: &str = "shutter";
pub const CODEC: &str = "codec";
/// The parts of a wheel.
const PARTS: [&str; 4] = ["red", "green", "blue", "luma"];

/// Two readings of a corrector value this close are the same: the camera keeps steps of about
/// 0.0005, and the values of a look are as small as 0.0025.
const SAME: f64 = 0.0015;

/// Values by name; a value that was not read is not there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Values(BTreeMap<String, f64>);

impl Values {
    /// Everything `state` reports.
    pub fn of(state: &RelayState) -> Self {
        let p = &state.params;
        let mut v = state.color.as_ref().map(Self::of_color).unwrap_or_default();
        let whole = |v: Option<i64>| v.map(|v| v as f64);
        v.put(KELVIN, whole(p.kelvin.filter(|k| *k > 0)));
        v.put(TINT, whole(p.tint));
        // As an f-number, the unit the relay compares it in.
        v.put(APERTURE, p.aperture_av.map(|av| 2f64.powf(av / 2.0)));
        v.put(FOCAL, whole(p.focal_mm));
        v.put(ISO, whole(p.iso));
        v.put(SHUTTER, whole(p.shutter));
        v
    }

    fn of_color(c: &ColorState) -> Self {
        let mut v = Values::default();
        for kind in WheelKind::ALL {
            if let Some(w) = c.wheel(kind) {
                for (part, x) in PARTS.iter().zip([w.red, w.green, w.blue, w.luma]) {
                    v.set(&format!("{}.{part}", kind.key()), x);
                }
            }
        }
        v.put(CONTRAST, c.contrast.map(|c| c.adjust));
        v.put(PIVOT, c.contrast.map(|c| c.pivot));
        v.put(HUE, c.hue);
        v.put(SATURATION, c.saturation);
        v.put(LUMA_MIX, c.luma_mix);
        v.put(CODEC, c.active.map(|a| f64::from(u8::from(a))));
        v
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        self.0.get(key).copied()
    }

    pub fn set(&mut self, key: &str, v: f64) {
        self.0.insert(key.to_string(), v);
    }

    fn put(&mut self, key: &str, v: Option<f64>) {
        if let Some(v) = v {
            self.set(key, v);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        self.0.iter().map(|(k, v)| (k.as_str(), *v))
    }

    /// `self` with `changes` made.
    pub fn with(&self, changes: &[GradeChange]) -> Values {
        let mut out = self.clone();
        for c in changes {
            out.set(&c.key, c.to);
        }
        out
    }

    /// Whether the camera still has these values; a zoom is no change of them.
    pub fn stands(&self, now: &Values) -> bool {
        let all = |v: &Values| v.iter().filter(|(k, _)| *k != FOCAL).count();
        all(self) == all(now)
            && self
                .iter()
                .all(|(k, v)| k == FOCAL || now.get(k).is_some_and(|n| same(k, v, n)))
    }

    /// Every value of `to` that the camera has, changed or not.
    pub fn whole_to(&self, to: &Values) -> Vec<GradeChange> {
        to.iter()
            .filter_map(|(key, to)| Some(change(key, self.get(key)?, to)))
            .collect()
    }

    /// Those of the written `changes` that the camera shows otherwise, from what it shows.
    pub fn missing(&self, changes: &[GradeChange]) -> Vec<GradeChange> {
        let other = |c: &GradeChange| {
            let now = self.get(&c.key)?;
            (!landed(&c.key, c.to, now)).then(|| change(&c.key, now, c.to))
        };
        changes.iter().filter_map(other).collect()
    }

    /// The changes from `self` to `to`, for the keys both have.
    pub fn changes_to(&self, to: &Values) -> Vec<GradeChange> {
        to.iter()
            .filter_map(|(key, to)| {
                let from = self.get(key)?;
                (!same(key, from, to)).then(|| change(key, from, to))
            })
            .collect()
    }
}

pub fn change(key: &str, from: f64, to: f64) -> GradeChange {
    GradeChange {
        key: key.to_string(),
        from,
        to,
    }
}

/// Whether two values of `key` are one setting of the camera.
pub fn same(key: &str, a: f64, b: f64) -> bool {
    (a - b).abs()
        <= match key {
            KELVIN | TINT | ISO | SHUTTER | CODEC | FOCAL => 0.5,
            // The relay's own bound for a moved iris is 0.05.
            APERTURE => 0.06,
            _ => SAME,
        }
}

/// Whether the camera's value `now` is what a write of `sent` leaves: the camera rounds.
fn landed(key: &str, sent: f64, now: f64) -> bool {
    (sent - now).abs()
        <= match key {
            KELVIN => 25.0,
            TINT => 0.5,
            _ => READ_BACK_EPS,
        }
}

/// The values of the corrector at rest.
pub fn neutral() -> Values {
    let mut v = Values::default();
    for kind in WheelKind::ALL {
        for part in PARTS {
            v.set(&format!("{}.{part}", kind.key()), kind.neutral());
        }
    }
    v.set(CONTRAST, NEUTRAL_CONTRAST.adjust);
    v.set(PIVOT, NEUTRAL_CONTRAST.pivot);
    v.set(HUE, NEUTRAL_HUE);
    v.set(SATURATION, NEUTRAL_SATURATION);
    v.set(LUMA_MIX, NEUTRAL_LUMA_MIX);
    v
}

/// The write of `changes`. White balance and the corrector are all it can say: a change of any
/// other key is left out, so no caller can move the exposure or the codec through it.
pub fn request(changes: &[GradeChange]) -> SetRequest {
    let mut req = SetRequest::default();
    let mut color = ColorSet::default();
    for c in changes {
        let v = Some(c.to);
        match c.key.as_str() {
            KELVIN => req.kelvin = Some(c.to.round() as i64),
            TINT => req.tint = Some(c.to.round() as i64),
            CONTRAST => color.contrast.get_or_insert_default().adjust = v,
            PIVOT => color.contrast.get_or_insert_default().pivot = v,
            HUE => color.hue = v,
            SATURATION => color.saturation = v,
            LUMA_MIX => color.luma_mix = v,
            key => {
                let Some((wheel, part)) = key.split_once('.') else {
                    continue;
                };
                let Some(kind) = WheelKind::ALL.into_iter().find(|k| k.key() == wheel) else {
                    continue;
                };
                let w = color.wheel_mut(kind).get_or_insert_default();
                match part {
                    "red" => w.red = v,
                    "green" => w.green = v,
                    "blue" => w.blue = v,
                    "luma" => w.luma = v,
                    _ => {}
                }
            }
        }
    }
    if !color.is_empty() {
        req.color = Some(Box::new(color));
    }
    req
}

/// The values the camera has according to the grader: what it reported last, and what the
/// grader's last write sent, which may show later.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    pub now: Values,
    pub sent: Values,
    /// So many more looks may find an f-number that a zoom has moved.
    #[serde(skip)]
    pub zoom: u8,
    /// So many more looks take everything over, see [`Known::start`].
    #[serde(skip)]
    pub learn: u8,
}

/// The relay may read the camera only every 10 s and the service asks it every 2, so the service's
/// view may be almost this many looks old.
const LEARN_LOOKS: u8 = 15;

/// The relay reads the f-number before the focal length, so the one of the old zoom can come with
/// the new focal length. The relay may read again only 10 s later, and a
/// look is once a second and at every own write.
const ZOOM_LOOKS: u8 = 30;

impl Known {
    /// For a grader that somebody has just switched on: whatever the camera has is the beginning.
    /// The first readings may still show the values from before a change made right before that.
    pub fn start() -> Self {
        Known {
            learn: LEARN_LOOKS,
            ..Known::default()
        }
    }

    /// Whatever the camera reports is taken over: until the first own write, which waits for a calm
    /// time anyway.
    pub fn learning(&self) -> bool {
        self.learn > 0 && self.sent.iter().next().is_none()
    }

    /// Compares what the camera reports with what it should have. The keys somebody else changed;
    /// everything explained by the last write, by a zoom, or read for the first time, is taken over.
    pub fn foreign(&mut self, reported: &Values) -> Vec<String> {
        let mut foreign = Vec::new();
        let focal = self.now.get(FOCAL).zip(reported.get(FOCAL));
        self.zoom = if focal.is_some_and(|(a, b)| !same(FOCAL, a, b)) {
            ZOOM_LOOKS
        } else {
            self.zoom.saturating_sub(1)
        };
        let learning = self.learning();
        self.learn = self.learn.saturating_sub(1);
        // The focal length was not read this time: the f-number is judged with the next one.
        let unsure = self.now.get(FOCAL).is_some() && reported.get(FOCAL).is_none();
        for (key, v) in reported.iter() {
            let known = self.now.get(key);
            if known.is_some_and(|k| same(key, k, v)) {
                continue;
            }
            if key == APERTURE && unsure {
                continue;
            }
            let ours = self.sent.get(key).is_some_and(|s| landed(key, s, v));
            // A lens's f-number may move with its zoom.
            let zoomed = key == FOCAL || (key == APERTURE && self.zoom > 0);
            if known.is_none() || learning || ours || zoomed {
                self.now.set(key, v);
            } else {
                foreign.push(key.to_string());
            }
        }
        foreign
    }
}

/// The keys a write from outside the grader touches, for the pause it causes.
pub fn keys_of(req: &SetRequest) -> Vec<String> {
    let mut keys: Vec<&str> = Vec::new();
    let mut add = |on: bool, key: &'static str| {
        if on && !keys.contains(&key) {
            keys.push(key);
        }
    };
    let wb = req.auto_wb == Some(true);
    add(req.kelvin.is_some() || wb, KELVIN);
    add(req.tint.is_some() || wb, TINT);
    add(
        req.aperture_norm.is_some() || req.aperture_step.is_some(),
        APERTURE,
    );
    add(req.iso.is_some(), ISO);
    add(req.shutter.is_some() || req.fps.is_some(), SHUTTER);
    add(req.color.as_ref().is_some_and(|c| !c.is_empty()), "color");
    keys.into_iter().map(str::to_string).collect()
}

/// The keys of `req` that change nothing: they ask for the value the camera reports, or for one the
/// grader has `replaced` a moment ago, which the writer read before that. Only plain numbers are
/// compared; an iris, a wheel, a frame rate or an auto white balance is never one of them.
pub fn repeats(req: &SetRequest, reported: &Values, replaced: &[GradeChange]) -> Vec<&'static str> {
    let balance = req.auto_wb != Some(true);
    [
        (KELVIN, req.kelvin.filter(|_| balance)),
        (TINT, req.tint.filter(|_| balance)),
        (ISO, req.iso),
        (SHUTTER, req.shutter.filter(|_| req.fps.is_none())),
    ]
    .into_iter()
    .filter(|(key, asked)| {
        asked.is_some_and(|v| {
            let v = v as f64;
            let old = replaced.iter().find(|c| c.key == *key).map(|c| c.from);
            [reported.get(key), old]
                .into_iter()
                .flatten()
                .any(|has| same(key, has, v))
        })
    })
    .map(|(key, _)| key)
    .collect()
}

/// Whether the corrector acts on the picture; `None` = the camera does not say.
pub fn corrector_acts(values: &Values) -> Option<bool> {
    values.get(CODEC).map(|v| v > 0.5)
}
