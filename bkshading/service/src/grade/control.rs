//! From readings and a look to one bounded step, or a reason to hold (shading#90), pure.
//!
//! The order is a colourist's: white balance, brightness of the face, black level, saturation,
//! contrast, the tint of shadows and highlights; the skin is read again after every step, so it is
//! also the last check. Off air all of it goes into one step, on air one thing at a time.
//!
//! The camera's answer to the corrector is not known well ([`assumed`]), so every step goes only a
//! part of the way, is small, and is followed by a new measurement. A loop that goes half of the
//! way stays without overshoot up to twice the assumed answer.

use bkshading_proto::grade::{GradeAdvice, GradeChange, GradeStatus, Picture};
use bkshading_proto::mapping::TINT_RANGE;
use bkshading_proto::skin::{SkinColor, SkinReading, SkinStatus};

use super::look::Target;
use super::values::{
    change, same, Values, CONTRAST, GAMMA_LUMA, HUE, KELVIN, LIFT_LUMA, LUMA_MIX, PIVOT,
    SATURATION, TINT,
};
use crate::skin::propose::{coloured_light, whole_way, KELVIN_STEP};
use crate::skin::watch::View;

/// How the picture answers the corrector. ASSUMED, not measured on a camera: the usual formulas
/// (gamma as a power of the signal, lift as an offset at black). To be replaced by a measurement on
/// cam5 with Blackmagic RAW (shading#90, open line). Kelvin and tint are measured, in
/// `skin/propose.rs`.
pub mod assumed {
    /// Brightness of the face (0..1) per 1.0 of the gamma wheel's luma.
    pub const FACE_PER_GAMMA: f64 = 0.3;
    /// Black level (0..1) per 1.0 of the lift wheel's luma.
    pub const BLACK_PER_LIFT: f64 = 1.0;
}

/// The part of the way one step goes.
const WB_PART: f64 = 0.6;
const LEVEL_PART: f64 = 0.5;

/// A stage starts when it is further off than `start` and works until it is nearer than `stop`.
struct Band {
    start: f64,
    stop: f64,
}
/// In units of saturation. The median of several readings of one person wanders by less than half of
/// a single reading's 0.0124 (cam5), so `start` is never reached by noise; it is about 280 K.
const COLOR_BAND: Band = Band {
    start: 0.020,
    stop: 0.008,
};
/// Wide: a face is brighter or darker by itself, and dark skin must not be made light.
const FACE_BAND: Band = Band {
    start: 0.06,
    stop: 0.02,
};
const BLACK_BAND: Band = Band {
    start: 0.03,
    stop: 0.01,
};

/// How far from the look's own values the grader may go. The kelvin limit is about 4100 to 5800 K
/// around 4800 K: enough for the light of one hall to change, too little to turn the picture blue
/// or orange for somebody whose skin has another colour than the look's.
pub const MIRED_LIMIT: f64 = 35.0;
pub const TINT_LIMIT: f64 = 10.0;
pub const GAMMA_LIMIT: f64 = 0.25;
pub const LIFT_LIMIT: f64 = 0.03;

/// The largest single step.
pub struct Reach {
    pub mired: f64,
    pub tint: f64,
    pub gamma: f64,
    pub lift: f64,
    pub saturation: f64,
    pub contrast: f64,
    pub pivot: f64,
    /// Any other value of the corrector.
    pub other: f64,
}

/// Off air nobody sees the step.
pub const OFF_AIR: Reach = Reach {
    mired: 50.0,
    tint: 15.0,
    gamma: 0.15,
    lift: 0.02,
    saturation: f64::INFINITY,
    contrast: f64::INFINITY,
    pivot: f64::INFINITY,
    other: f64::INFINITY,
};

/// On air every step stays below what an eye notices: a change of colour temperature is seen from
/// about 5.5 mireds, a change of colour from about 2.3 units of CIE Lab, both side by side; one
/// after another more is needed. A test holds every step below 2 on skin, white, black and strong
/// colours. 3.4 mireds are one of the camera's 50 K steps from 3900 K up; below that even one
/// would show, so there it holds.
pub const ON_AIR: Reach = Reach {
    mired: 3.4,
    tint: 2.0,
    gamma: 0.02,
    lift: 0.004,
    saturation: 0.015,
    contrast: 0.01,
    pivot: 0.05,
    other: 0.0025,
};

/// Between two steps on air.
pub const PACE_MS: u64 = 8_000;
/// How long the light and the person must have stayed the same before a step.
pub const CALM_MS: u64 = 6_000;
pub const CALM_ON_AIR_MS: u64 = 20_000;
/// A change within this time asks for the long calm off air as well: people taking turns must not
/// be graded one after the other.
const RESTLESS_MS: u64 = 60_000;
/// A reading this far from the earlier ones is another light or another person.
const JUMP_COLOR: f64 = 0.03;
const JUMP_BRIGHTNESS: f64 = 0.10;
/// After an own write the readings start again; missing ones mean nothing for this long.
const REREAD_MS: u64 = 9_000;

/// A darker face is mostly noise and shadow.
const DARK_FACE: f64 = 0.20;
/// Above it nothing in the picture is black, so its darkest part says nothing about the black level.
const NOTHING_BLACK: f64 = 0.15;
/// So much of the picture at its end is a fault of the exposure, not a lamp.
const TOO_CLIPPED: f64 = 0.02;
/// Further than this from the look the exposure is what is wrong.
const EXPOSURE_OFF: f64 = 0.12;
/// Less than this part of the expected improvement, and the corrections do not help.
const HELPS: f64 = 0.25;

/// What the controller sees.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub now_ms: u64,
    pub view: View,
    pub picture: Option<Picture>,
    pub values: &'a Values,
    /// The corrector acts on the picture.
    pub corrector: bool,
    pub kelvin_range: (i64, i64),
    pub on_air: bool,
    pub target: &'a Target,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub status: GradeStatus,
    /// The step; empty = hold.
    pub changes: Vec<GradeChange>,
    pub advice: Option<GradeAdvice>,
}

fn hold(status: GradeStatus, advice: Option<GradeAdvice>) -> Decision {
    Decision {
        status,
        changes: Vec::new(),
        advice,
    }
}

/// One measured stage: whether it works now, and whether its steps help.
#[derive(Debug, Clone, Copy, Default)]
struct Stage {
    active: bool,
    frozen: bool,
    /// The error the present account began with, and how much of it the steps should have taken.
    began: Option<f64>,
    expected: f64,
    error: f64,
}

impl Stage {
    /// Takes the present error; whether the stage has work.
    fn wants(&mut self, error: f64, band: &Band) -> bool {
        self.error = error;
        self.active = error > if self.active { band.stop } else { band.start };
        if !self.active {
            *self = Stage::default();
            return false;
        }
        if let Some(began) = self.began.filter(|_| self.expected >= band.start) {
            self.frozen |= began - error < HELPS * self.expected;
            self.began = None;
        }
        !self.frozen
    }

    /// A step went out that should lower the error by `expected`.
    fn stepped(&mut self, expected: f64) {
        if self.began.is_none() {
            self.began = Some(self.error);
            self.expected = 0.0;
        }
        self.expected += expected;
    }
}

const WB: usize = 0;
const FACE: usize = 1;
const DEEP: usize = 2;

/// What one stage has to say.
#[derive(Default)]
struct Move {
    changes: Vec<GradeChange>,
    /// It wants more than its limit allows.
    limited: bool,
    /// Which measured stage, and how much its error should fall.
    credit: Option<(usize, f64)>,
}

/// What the controller remembers of one camera. A fresh one waits for calm first, so a restart of
/// the service never makes a step out of one reading.
#[derive(Debug, Clone, Default)]
pub struct Memory {
    /// The reading the next ones are compared with.
    anchor: Option<SkinReading>,
    /// The anchor before the last unsettling, to know a change that came with a moment of no
    /// reading.
    before: Option<SkinReading>,
    calm_since: Option<u64>,
    last_jump: Option<u64>,
    last_step: Option<u64>,
    stages: [Stage; 3],
    /// The credits of the last decision's step, taken once it is written.
    credits: Vec<(usize, f64)>,
    last: Option<SkinReading>,
}

impl Memory {
    /// The light or the person may be another one.
    pub fn unsettle(&mut self) {
        self.before = self.anchor.take().or(self.before);
        self.calm_since = None;
        self.stages = Default::default();
    }

    /// The look, its strength or a hand moved the goal: the light is the same.
    pub fn retarget(&mut self) {
        self.stages = Default::default();
    }

    /// The step of the last decision went to the camera.
    pub fn wrote(&mut self, now_ms: u64, on_air: bool) {
        self.last_step = Some(now_ms);
        // A step on air is too small to look like another person; one off air is not.
        self.anchor = self.last.filter(|_| on_air);
        self.before = None;
        for (stage, expected) in std::mem::take(&mut self.credits) {
            self.stages[stage].stepped(expected);
        }
    }

    /// Whether the light and the person stayed the same for long enough; else why not.
    fn calm(&mut self, reading: &SkinReading, now: u64, on_air: bool) -> Result<(), GradeStatus> {
        // A clock that stepped back starts the times again.
        self.last_jump = self
            .last_jump
            .map(|at| at.min(now))
            .filter(|at| now - at < RESTLESS_MS);
        self.calm_since = self.calm_since.map(|at| at.min(now));
        self.last_step = self.last_step.map(|at| at.min(now));
        if self.anchor.is_some_and(|a| jumped(&a, reading)) {
            self.unsettle();
        }
        if self.anchor.is_none() {
            if self.before.take().is_some_and(|b| jumped(&b, reading)) {
                self.last_jump = Some(now);
            }
            self.anchor = Some(*reading);
        }
        let since = *self.calm_since.get_or_insert(now);
        let needed = if on_air || self.last_jump.is_some() {
            CALM_ON_AIR_MS
        } else {
            CALM_MS
        };
        if now - since >= needed {
            Ok(())
        } else if self.last_jump.is_none() {
            Err(GradeStatus::Measuring)
        } else {
            Err(GradeStatus::Changing)
        }
    }

    /// The next step, or why there is none.
    pub fn decide(&mut self, i: &Input) -> Decision {
        self.credits.clear();
        let reading = match i.view {
            View::Steady(r) => r,
            View::Not(why) => {
                let own = self
                    .last_step
                    .is_some_and(|at| i.now_ms.saturating_sub(at) < REREAD_MS);
                if why == SkinStatus::Measuring && own {
                    return hold(GradeStatus::Correcting, None);
                }
                self.unsettle();
                let advice = match why {
                    SkinStatus::TooDark => Some(GradeAdvice::MoreLight),
                    SkinStatus::Overexposed => Some(GradeAdvice::LessLight),
                    _ => None,
                };
                return hold(why.into(), advice);
            }
        };
        self.last = Some(reading);
        if coloured_light(&reading.color) {
            self.unsettle();
            return hold(GradeStatus::ColouredLight, None);
        }
        if reading.brightness < DARK_FACE {
            self.unsettle();
            return hold(GradeStatus::TooDark, Some(GradeAdvice::MoreLight));
        }
        let advice = advice(&reading, i);
        if let Err(why) = self.calm(&reading, i.now_ms, i.on_air) {
            return hold(why, advice);
        }
        if i.values.get(KELVIN).is_none() || i.values.get(TINT).is_none() {
            return hold(GradeStatus::NoWhiteBalance, advice);
        }
        let mut moves = vec![self.white_balance(&reading, i)];
        if i.corrector {
            moves.push(self.face(&reading, i));
            moves.push(self.black(i));
            moves.extend(look_values(i));
        }
        let limited = moves.iter().any(|m| m.limited);
        let mut changes = Vec::new();
        for m in moves.into_iter().filter(|m| !m.changes.is_empty()) {
            self.credits.extend(m.credit);
            changes.extend(m.changes);
            if i.on_air {
                break;
            }
        }
        if changes.is_empty() {
            let status = if self.stages.iter().any(|s| s.frozen) {
                GradeStatus::NotHelping
            } else if limited {
                GradeStatus::AtLimit
            } else {
                GradeStatus::InLook
            };
            return hold(status, advice);
        }
        let paced = self
            .last_step
            .is_some_and(|at| i.on_air && i.now_ms - at < PACE_MS);
        if paced {
            self.credits.clear();
            return hold(GradeStatus::Correcting, advice);
        }
        Decision {
            status: GradeStatus::Correcting,
            changes,
            advice,
        }
    }

    fn white_balance(&mut self, reading: &SkinReading, i: &Input) -> Move {
        let (Some(kelvin), Some(tint)) = (i.values.get(KELVIN), i.values.get(TINT)) else {
            return Move::default();
        };
        let aim = aim(i);
        let error = reading.color.distance(&aim);
        if !self.stages[WB].wants(error, &COLOR_BAND) {
            return Move::default();
        }
        let reach = reach(i.on_air);
        let whole = whole_way(&reading.color, &aim);
        let part = (whole.0 * WB_PART, whole.1 * WB_PART);
        // Both are cut by the same factor, so a small step keeps its direction.
        let cut = (reach.mired / part.0.abs())
            .min(reach.tint / part.1.abs())
            .min(1.0);
        let middle = 1e6 / i.target.balance.kelvin as f64;
        let camera = (1e6 / i.kelvin_range.1 as f64, 1e6 / i.kelvin_range.0 as f64);
        let mired = within(
            1e6 / kelvin,
            part.0 * cut,
            (
                (middle - MIRED_LIMIT).max(camera.0),
                (middle + MIRED_LIMIT).min(camera.1),
            ),
            reach.mired,
        );
        let own_tint = i.target.balance.tint as f64;
        let to_tint = within(
            tint,
            part.1 * cut,
            (
                (own_tint - TINT_LIMIT).max(TINT_RANGE.0 as f64),
                (own_tint + TINT_LIMIT).min(TINT_RANGE.1 as f64),
            ),
            reach.tint,
        );
        let to_kelvin = whole_kelvin(kelvin, 1e6 / mired.to, reach.mired);
        let to_tint = Within {
            to: to_tint.to.round(),
            ..to_tint
        };
        let mut out = Move {
            limited: mired.limited || to_tint.limited,
            ..Move::default()
        };
        for (key, from, to) in [(KELVIN, kelvin, to_kelvin), (TINT, tint, to_tint.to)] {
            if !same(key, from, to) {
                out.changes.push(change(key, from, to));
            }
        }
        // Too warm for the smallest step that does not show.
        out.limited |= out.changes.is_empty() && error > COLOR_BAND.start;
        // The part of the whole way this step makes, both in the size of their effect.
        let size = |m: f64, t: f64| (m * 0.00286).hypot(t * 0.0036);
        let made = size(1e6 / to_kelvin - 1e6 / kelvin, to_tint.to - tint);
        out.credit = Some((
            WB,
            error * (made / size(whole.0, whole.1).max(1e-9)).min(1.0),
        ));
        out
    }

    fn face(&mut self, reading: &SkinReading, i: &Input) -> Move {
        let error = i.target.skin.brightness - reading.brightness;
        self.level(i, FACE, GAMMA_LUMA, error)
    }

    fn black(&mut self, i: &Input) -> Move {
        match i.picture.filter(|p| p.black < NOTHING_BLACK) {
            Some(p) => self.level(i, DEEP, LIFT_LUMA, i.target.black - p.black),
            None => Move::default(),
        }
    }

    /// A stage that moves one luma wheel against one measured level.
    fn level(&mut self, i: &Input, stage: usize, key: &str, error: f64) -> Move {
        let r = reach(i.on_air);
        let (band, gain, limit, reach) = if stage == FACE {
            (&FACE_BAND, assumed::FACE_PER_GAMMA, GAMMA_LIMIT, r.gamma)
        } else {
            (&BLACK_BAND, assumed::BLACK_PER_LIFT, LIFT_LIMIT, r.lift)
        };
        let (Some(now), Some(own)) = (i.values.get(key), i.target.corrector.get(key)) else {
            return Move::default();
        };
        if !self.stages[stage].wants(error.abs(), band) {
            return Move::default();
        }
        let go = within(
            now,
            error * LEVEL_PART / gain,
            (own - limit, own + limit),
            reach,
        );
        let to = rounded(go.to);
        let mut out = Move {
            limited: go.limited,
            credit: Some((stage, (to - now).abs() * gain)),
            ..Move::default()
        };
        if !same(key, now, to) {
            out.changes.push(change(key, now, to));
        }
        out
    }
}

/// Whether two readings are of another light or another person.
fn jumped(a: &SkinReading, b: &SkinReading) -> bool {
    a.color.distance(&b.color) > JUMP_COLOR || (a.brightness - b.brightness).abs() > JUMP_BRIGHTNESS
}

fn reach(on_air: bool) -> &'static Reach {
    if on_air {
        &ON_AIR
    } else {
        &OFF_AIR
    }
}

/// The skin the white balance aims at. The saturation knob comes later in the order (or does not
/// act), so until then the skin is left as much paler as the knob will still add.
pub fn aim(i: &Input) -> SkinColor {
    let own = i.target.corrector.get(SATURATION).unwrap_or(1.0);
    let now = if i.corrector {
        i.values.get(SATURATION).unwrap_or(own)
    } else {
        1.0
    };
    SkinColor {
        saturation: i.target.skin.color.saturation * now / own.max(0.1),
        ..i.target.skin.color
    }
}

struct Within {
    to: f64,
    /// It wanted further than the range lets it.
    limited: bool,
}

/// `now + wanted` inside `range` and at most `reach` away. A value outside the range (set by hand
/// before) comes back in the same small steps.
fn within(now: f64, wanted: f64, range: (f64, f64), reach: f64) -> Within {
    let goal = (now + wanted).max(range.0).min(range.1);
    Within {
        to: now + (goal - now).clamp(-reach, reach),
        limited: (goal - now - wanted).abs() > 1e-9,
    }
}

/// `to` in the camera's steps of kelvin, not further than `reach` mireds from `from`.
fn whole_kelvin(from: f64, to: f64, reach: f64) -> f64 {
    let step = KELVIN_STEP as f64;
    let mut kelvin = (to / step).round() * step;
    while (1e6 / kelvin - 1e6 / from).abs() > reach + 1e-9 {
        kelvin += if kelvin > from { -step } else { step };
        if (kelvin - from) * (to - from) <= 0.0 {
            return from;
        }
    }
    if (kelvin - from).abs() < step / 2.0 {
        from
    } else {
        kelvin
    }
}

/// The precision the panel and the camera show.
fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// The values the look gives outright, in the order they go out: saturation, contrast, the rest.
fn look_values(i: &Input) -> [Move; 3] {
    let r = reach(i.on_air);
    let mut out: [Move; 3] = Default::default();
    for (key, own) in i.target.corrector.iter() {
        // These two follow a measured level.
        if [GAMMA_LUMA, LIFT_LUMA].contains(&key) {
            continue;
        }
        let Some(now) = i.values.get(key).filter(|now| !same(key, *now, own)) else {
            continue;
        };
        let (group, reach) = match key {
            SATURATION => (0, r.saturation),
            CONTRAST => (1, r.contrast),
            PIVOT => (1, r.pivot),
            // A turn of all colours, and the share of luma: as visible as the saturation.
            HUE | LUMA_MIX => (2, r.contrast),
            _ => (2, r.other),
        };
        let to = now + (own - now).clamp(-reach, reach);
        out[group].changes.push(change(key, now, to));
    }
    out
}

/// What a person at the camera should do about the exposure.
fn advice(reading: &SkinReading, i: &Input) -> Option<GradeAdvice> {
    let off = i.target.skin.brightness - reading.brightness;
    if off > EXPOSURE_OFF {
        Some(GradeAdvice::MoreLight)
    } else if off < -EXPOSURE_OFF {
        Some(GradeAdvice::LessLight)
    } else if i.picture.is_some_and(|p| p.clipped_white > TOO_CLIPPED) {
        Some(GradeAdvice::Clipped)
    } else {
        None
    }
}
