//! From readings and a look to one bounded step, or a reason to hold (shading#90), pure.
//!
//! The order is a colourist's: white balance, brightness of the face, black level, saturation,
//! contrast, the tint of shadows and highlights; the skin is read again after every step, so it is
//! also the last check. How much of it a step may move says [`Scope`]; else it goes there in small steps.
//!
//! The camera's answer to the corrector was measured on one camera ([`answer`]). Another one, or
//! another LUT, may differ, so every step goes only a part of the way, is small, and is followed by
//! a new measurement. A loop that goes half of the way stays without overshoot up to twice the
//! measured answer.

mod aim;
pub mod answer;
mod colours;

use std::collections::VecDeque;

use bkshading_proto::color::SATURATION_RANGE;
use bkshading_proto::grade::{GradeAdvice, GradeChange, GradeStatus, Picture};
use bkshading_proto::mapping::TINT_RANGE;
use bkshading_proto::skin::{SkinColor, SkinReading, SkinStatus};

pub use aim::aim;
use aim::{aim_for, limited, wish};
use colours::Colours;

use super::look::Target;
use super::values::{
    change, same, Values, CONTRAST, GAMMA_LUMA, HUE, KELVIN, LIFT_LUMA, LUMA_MIX, PIVOT,
    SATURATION, TINT,
};
use super::white::Shift;
use crate::skin::propose::{coloured_light, moved, whole_way, KELVIN_STEP, PER_MIRED, PER_TINT};
use crate::skin::watch::View;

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
struct Reach {
    kelvin: f64,
    mired: f64,
    tint: f64,
    gamma: f64,
    lift: f64,
    saturation: f64,
    contrast: f64,
    pivot: f64,
    /// Any other value of the corrector.
    other: f64,
}

impl Reach {
    /// The largest step from `kelvin` in mireds.
    fn mired_from(&self, kelvin: f64) -> f64 {
        let colder = (kelvin - self.kelvin).max(1.0);
        self.mired.min(1e6 / colder - 1e6 / kelvin)
    }
}

/// A proposal, which a person writes in one press.
const WHOLE: Reach = Reach {
    kelvin: f64::INFINITY,
    mired: 50.0,
    tint: 15.0,
    gamma: 0.15,
    lift: 0.02,
    saturation: f64::INFINITY,
    contrast: f64::INFINITY,
    pivot: f64::INFINITY,
    other: f64::INFINITY,
};

/// A step of the automatic: the camera can be cut to a second later, so the steps are small.
const STEP: Reach = Reach {
    kelvin: 100.0,
    mired: f64::INFINITY,
    tint: 2.0,
    gamma: 0.02,
    lift: 0.004,
    saturation: 0.015,
    contrast: 0.01,
    pivot: 0.05,
    other: 0.0025,
};

/// Between two steps: one a second, a little less so that no look of the task is missed.
const PACE_MS: u64 = 900;
/// How long the light and the person must have stayed the same before a step.
pub const CALM_MS: u64 = 6_000;
pub const CALM_AGAIN_MS: u64 = 20_000;
/// People taking turns must not be graded one after the other: after two changes the calm must
/// last this many times the longest time between the changes remembered. Until then only what the
/// earlier ones need as well is corrected, see [`shared`].
const TURNS: u64 = 3;
/// At most so long: a light that stays changed is followed in the end.
pub const CALM_MOST_MS: u64 = 300_000;
/// How long a change is remembered.
const JUMPS_MS: u64 = 3 * CALM_MOST_MS;
/// So many earlier people or lights are remembered.
const OTHERS: usize = 6;
/// A light that fades for a minute outruns the small steps and looks like a camera that answers
/// wrongly. So a stage that stopped tries once more after this time.
const THAW_MS: u64 = 180_000;
/// The part of the way the compared reading follows the present one each second: a light that
/// changes over minutes is no jump.
const FOLLOW: f64 = 0.03;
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

/// What a step may move now (shading#90, #129).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    /// White, tint and saturation: somebody asked for a new look at the colours.
    Colours,
    /// The colours are locked: only measure.
    Nothing,
}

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
    pub scope: Scope,
    /// The brightness of the face is the exposure ride's (shading#130).
    pub rides: bool,
    pub target: &'a Target,
    /// The white all cameras on automatic have together, as a shift from the look's own; `None` =
    /// this camera's white follows its own picture.
    pub white: Option<Shift>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub status: GradeStatus,
    /// The step; empty = hold.
    pub changes: Vec<GradeChange>,
    pub advice: Option<GradeAdvice>,
}

pub(super) fn hold(status: GradeStatus, advice: Option<GradeAdvice>) -> Decision {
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
    /// Its steps did not help, since when.
    frozen: Option<u64>,
    /// It has tried once more.
    thawed: bool,
    /// The error the present account began with, and how much of it the steps should have taken.
    began: Option<f64>,
    expected: f64,
    error: f64,
}

impl Stage {
    /// Takes the present error; whether the stage has work.
    fn wants(&mut self, error: f64, band: &Band, now: u64) -> bool {
        self.error = error;
        self.active = error > if self.active { band.stop } else { band.start };
        if !self.active {
            *self = Stage::default();
            return false;
        }
        if let Some(began) = self.began.filter(|_| self.expected >= band.start) {
            if began - error < HELPS * self.expected {
                self.frozen = self.frozen.or(Some(now));
            }
            self.began = None;
        }
        let long_ago = |at: u64| now.saturating_sub(at) >= THAW_MS;
        if !self.thawed && self.frozen.is_some_and(long_ago) {
            self.frozen = None;
            self.thawed = true;
        }
        // Near enough: that it stopped is no news any more.
        if self.frozen.is_some() && error <= band.start {
            *self = Stage::default();
            return false;
        }
        self.frozen.is_none()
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
    before: Option<Expected>,
    calm_since: Option<u64>,
    jumps: VecDeque<u64>,
    last_step: Option<u64>,
    stages: [Stage; 3],
    /// The credits of the last decision's step and the reading it should lead to, taken once it is
    /// written.
    credits: Vec<(usize, f64)>,
    leads_to: Option<LeadsTo>,
    /// The earlier people or lights, as they would show with the camera's present values.
    others: VecDeque<Scene>,
    /// The picture's black at the last reading.
    black: Option<f64>,
    /// The white this camera's skin asks for, at the last look.
    wish: Option<Shift>,
    /// What it asked for lately, however much the person moves.
    colours: Colours,
    /// See [`Memory::follow`].
    proposes: bool,
    hand: Option<f64>,
}

/// What was measured of one person in one light.
#[derive(Debug, Clone, Copy)]
struct Scene {
    reading: SkinReading,
    black: Option<f64>,
}

/// Where a step leads the present person and the earlier ones.
#[derive(Debug, Clone)]
struct LeadsTo {
    now: Expected,
    others: VecDeque<Scene>,
}

/// What the next reading should be when nothing but the grader changed anything.
#[derive(Debug, Clone, Copy)]
struct Expected {
    reading: SkinReading,
    /// How far off it may be besides, in colour and brightness: the camera's answer to a large
    /// step is only roughly known.
    slack: (f64, f64),
}

/// How many times larger `changes` make the value of `key`.
fn grown(changes: &[GradeChange], key: &str) -> f64 {
    let c = changes.iter().find(|c| c.key == key);
    c.map_or(1.0, |c| c.to / c.from.max(0.1))
}

/// By how much `changes` raise the value of `key`.
fn raised(changes: &[GradeChange], key: &str) -> f64 {
    let c = changes.iter().find(|c| c.key == key);
    c.map_or(0.0, |c| c.to - c.from)
}

/// The level `v` after `changes`, moved by `per_gamma` and `per_lift` and then by the contrast.
fn level_after(v: f64, changes: &[GradeChange], per_gamma: f64, per_lift: f64) -> f64 {
    let moved = v + raised(changes, GAMMA_LUMA) * per_gamma + raised(changes, LIFT_LUMA) * per_lift;
    answer::contrast(moved, raised(changes, CONTRAST))
}

/// How much paler or stronger than in the look the colours are, only because the picture was made
/// brighter or darker.
fn paled(i: &Input) -> f64 {
    let off = |key: &str| {
        let both = i.values.get(key).zip(i.target.corrector.get(key));
        both.map_or(0.0, |(now, own)| now - own)
    };
    if i.corrector {
        answer::paler(off(GAMMA_LUMA), off(LIFT_LUMA))
    } else {
        1.0
    }
}

/// The part of the error `own` that all of `others` have too: a correction of it helps everybody
/// and carries nobody past the goal, so people taking turns never pull the picture to and fro.
pub(super) fn shared(own: f64, others: impl Iterator<Item = f64>) -> f64 {
    others.fold(own, |all, e| {
        if all * e <= 0.0 {
            0.0
        } else {
            all.signum() * all.abs().min(e.abs())
        }
    })
}

impl Expected {
    /// `reading` again.
    fn same(reading: SkinReading) -> Self {
        Expected {
            reading,
            slack: (0.0, 0.0),
        }
    }

    /// `reading` after `changes`, of which the white balance moves the colour by `shift` (cb, cr).
    fn after(reading: &SkinReading, changes: &[GradeChange], shift: (f64, f64)) -> Self {
        let (cb, cr) = reading.color.cb_cr();
        let more = grown(changes, SATURATION)
            * answer::stronger(raised(changes, CONTRAST))
            * answer::paler(raised(changes, GAMMA_LUMA), raised(changes, LIFT_LUMA));
        let color = SkinColor::from_cb_cr((cb + shift.0) * more, (cr + shift.1) * more);
        let brightness = level_after(
            reading.brightness,
            changes,
            answer::FACE_PER_GAMMA,
            answer::FACE_PER_LIFT,
        );
        Expected {
            slack: (
                reading.color.distance(&color) / 2.0,
                (brightness - reading.brightness).abs() / 2.0,
            ),
            reading: SkinReading { color, brightness },
        }
    }

    /// Whether `now` is another light or another person.
    fn jumped(&self, now: &SkinReading) -> bool {
        self.reading.color.distance(&now.color) > JUMP_COLOR + self.slack.0
            || (self.reading.brightness - now.brightness).abs() > JUMP_BRIGHTNESS + self.slack.1
    }
}

impl Memory {
    /// How the next decisions are used: written by the `automatic`, or shown to a person who writes
    /// them in one press. `hand` = the saturation somebody set by hand, which is the most there is.
    pub fn follow(&mut self, automatic: bool, hand: Option<f64>) {
        self.proposes = !automatic;
        self.hand = hand;
    }

    /// The light or the person may be another one, or the camera was not looked at for a while.
    pub fn unsettle(&mut self) {
        self.before = self.anchor.take().map(Expected::same).or(self.before);
        self.calm_since = None;
        self.stages = Default::default();
    }

    /// The light is another one: what was seen before counts no more.
    pub fn another_light(&mut self) {
        self.colours.forget();
        self.others.clear();
        self.jumps.clear();
    }

    /// The look, its strength or a hand moved the goal: the light is the same.
    pub fn retarget(&mut self) {
        self.colours.forget();
        self.stages = Default::default();
    }

    /// The step of the last decision went to the camera.
    pub fn wrote(&mut self, now_ms: u64) {
        self.last_step = Some(now_ms);
        if let Some(to) = self.leads_to.take() {
            self.before = Some(to.now);
            self.others = to.others;
        }
        self.anchor = None;
        for (stage, expected) in std::mem::take(&mut self.credits) {
            self.stages[stage].stepped(expected);
        }
    }

    /// Whether the light and the person stayed the same for long enough; else why not. From then
    /// on, but not yet long enough to forget the earlier ones, those are in `others`.
    fn calm(&mut self, reading: &SkinReading, now: u64) -> Result<(), GradeStatus> {
        self.jumps.retain(|at| *at <= now && now - at < JUMPS_MS);
        self.calm_since = self.calm_since.map(|at| at.min(now));
        if self
            .anchor
            .is_some_and(|a| Expected::same(a).jumped(reading))
        {
            self.unsettle();
        }
        let part = if self.anchor.is_some() { FOLLOW } else { 1.0 };
        let before = self.before.take().filter(|_| self.anchor.is_none());
        if let Some(b) = before.filter(|b| b.jumped(reading)) {
            self.calm_since = None;
            self.jumps.push_back(now);
            self.others.push_back(Scene {
                reading: b.reading,
                black: self.black,
            });
            if self.others.len() > OTHERS {
                self.others.pop_front();
            }
        }
        self.anchor = Some(between(
            self.anchor.as_ref().unwrap_or(reading),
            reading,
            part,
        ));
        let since = *self.calm_since.get_or_insert(now);
        let calm = now - since;
        if calm >= self.long_calm() {
            self.others.clear();
        }
        let first = self.jumps.is_empty();
        if calm >= if first { CALM_MS } else { CALM_AGAIN_MS } {
            Ok(())
        } else if self.jumps.is_empty() {
            Err(GradeStatus::Measuring)
        } else {
            Err(GradeStatus::Changing)
        }
    }

    /// After so long a calm nobody takes turns any more.
    fn long_calm(&self) -> u64 {
        let gaps = self.jumps.iter().zip(self.jumps.iter().skip(1));
        let turn = gaps.map(|(a, b)| b.saturating_sub(*a)).max().unwrap_or(0);
        (TURNS * turn).clamp(CALM_AGAIN_MS, CALM_MOST_MS)
    }

    /// Remembers where `changes` lead when no new reading came since the last step: on from where that
    /// one led.
    fn lead_on(&mut self, changes: &[GradeChange]) {
        let Some(was) = self.anchor.map(Expected::same).or(self.before) else {
            return;
        };
        let color = was.reading.color;
        let mireds = |c: &GradeChange| 1e6 / c.to - 1e6 / c.from;
        let kelvin = changes.iter().find(|c| c.key == KELVIN);
        let white = moved(&color, kelvin.map_or(0.0, mireds), raised(changes, TINT));
        let ((cb, cr), (ab, ar)) = (color.cb_cr(), white.cb_cr());
        self.lead(&was.reading, changes, (ab - cb, ar - cr));
        if let Some(to) = self.leads_to.as_mut() {
            to.now.slack.0 += was.slack.0;
            to.now.slack.1 += was.slack.1;
        }
    }

    /// The saturation the look asks for, or less when somebody set less by hand. A darker picture is a
    /// stronger one, so there it is less; for a brighter one it is not raised, a face in the shadow
    /// turned red by that (shading#129).
    fn wanted_saturation(&self, i: &Input) -> Option<f64> {
        let (lo, hi) = SATURATION_RANGE;
        let own = i.target.corrector.get(SATURATION)?;
        let dark = rounded(own / paled(i).max(1.0));
        Some(dark.min(self.hand.unwrap_or(hi)).clamp(lo, hi))
    }

    /// What it says when nothing has to change.
    fn nothing(&self, reading: &SkinReading, i: &Input, limited: bool) -> GradeStatus {
        if self.stages.iter().any(|s| s.frozen.is_some()) {
            GradeStatus::NotHelping
        } else if limited {
            GradeStatus::AtLimit
        } else if self.waits_for_longer(reading, i) {
            GradeStatus::Changing
        } else {
            GradeStatus::InLook
        }
    }

    /// The next step, or why there is none.
    pub fn decide(&mut self, i: &Input) -> Decision {
        self.credits.clear();
        self.leads_to = None;
        self.wish = None;
        // Also while the face is turned away or out of the picture for a moment: the light is the same.
        // Off air a calm person is waited for: there is time, and then all of the picture is set.
        if let Some(white) = i.white.filter(|_| i.scope != Scope::All) {
            self.wish = self.colours.middle(i.now_ms, white.tint).map(limited);
        }
        // A clock that stepped back starts the times again.
        self.last_step = self.last_step.map(|at| at.min(i.now_ms));
        // The common white needs no face: a camera that sees nobody has it too.
        if let Some(white) = i.white.filter(|_| i.scope != Scope::Nothing) {
            if let Some(step) = self.common_white(white, i) {
                return step;
            }
        }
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
        if coloured_light(&reading) {
            self.unsettle();
            self.colours.forget();
            self.wish = None;
            return hold(GradeStatus::ColouredLight, None);
        }
        if reading.brightness < DARK_FACE {
            self.unsettle();
            self.wish = None;
            return hold(GradeStatus::TooDark, Some(GradeAdvice::MoreLight));
        }
        let advice = advice(&reading, i);
        // Who asked for a suggestion has chosen the moment.
        if !self.proposes {
            let calm = self.calm(&reading, i.now_ms);
            self.black = i.picture.map(|p| p.black);
            if let Some(wish) = wish(&reading, i) {
                self.colours.push(i.now_ms, wish);
            }
            if let Err(why) = calm {
                return match self.wish {
                    Some(_) => self.while_moving(i, advice),
                    None => hold(why, advice),
                };
            }
        }
        if i.values.get(KELVIN).is_none() || i.values.get(TINT).is_none() {
            return hold(GradeStatus::NoWhiteBalance, advice);
        }
        let seen = self.seen(&reading, i);
        let mut moves = Vec::new();
        if let Some(white) = i.white {
            self.wish = self.wish.or_else(|| wish(&seen.reading, i).map(limited));
            moves.push(Move {
                changes: self.to_white(white, i),
                ..Move::default()
            });
        } else {
            moves.push(self.white_balance(&seen.reading, i));
        }
        if i.corrector {
            let most = self.wanted_saturation(i);
            let [saturation, rest @ ..] = look_values(i, most, self.reach());
            if i.scope != Scope::Colours {
                moves.push(self.face(&seen.reading, i));
                moves.push(self.deep(seen.black, i));
            }
            moves.push(saturation);
            if i.scope != Scope::Colours {
                moves.extend(rest);
            }
        }
        let limited = moves.iter().any(|m| m.limited);
        let mut changes = Vec::new();
        for m in moves.into_iter().filter(|m| !m.changes.is_empty()) {
            self.credits.extend(m.credit);
            changes.extend(m.changes);
        }
        if changes.is_empty() {
            return hold(self.nothing(&reading, i, limited), advice);
        }
        if i.scope == Scope::Nothing {
            self.credits.clear();
            return hold(GradeStatus::Locked, advice);
        }
        if self.paced(i) {
            self.credits.clear();
            return hold(GradeStatus::Correcting, advice);
        }
        let error = self.stages[WB].error.max(1e-9);
        let credit = self.credits.iter().find(|c| c.0 == WB);
        let part = credit.map_or(0.0, |c| c.1 / error);
        let ((cb, cr), (ab, ar)) = (seen.reading.color.cb_cr(), aim(i).cb_cr());
        let shift = ((ab - cb) * part, (ar - cr) * part);
        self.lead(&reading, &changes, shift);
        Decision {
            status: GradeStatus::Correcting,
            changes,
            advice,
        }
    }

    /// The step for a person who is not calm, but whose colour is known: only the colours, and towards the
    /// common white.
    fn while_moving(&mut self, i: &Input, advice: Option<GradeAdvice>) -> Decision {
        // The white went before, when it may move.
        let mut changes = i.white.map_or_else(Vec::new, |w| self.to_white(w, i));
        if i.corrector {
            let most = self.wanted_saturation(i);
            let [saturation, ..] = look_values(i, most, self.reach());
            changes.extend(saturation.changes);
        }
        if changes.is_empty() {
            return hold(GradeStatus::InLook, advice);
        }
        if i.scope == Scope::Nothing {
            return hold(GradeStatus::Locked, advice);
        }
        if self.paced(i) {
            return hold(GradeStatus::Correcting, advice);
        }
        self.lead_on(&changes);
        Decision {
            status: GradeStatus::Correcting,
            changes,
            advice,
        }
    }

    /// The white this camera's skin asks for, when the last look measured it.
    pub fn wish(&self) -> Option<Shift> {
        self.wish
    }

    fn paced(&self, i: &Input) -> bool {
        self.last_step
            .is_some_and(|at| i.now_ms.saturating_sub(at) < PACE_MS)
    }

    fn reach(&self) -> &'static Reach {
        if self.proposes {
            &WHOLE
        } else {
            &STEP
        }
    }

    /// Remembers where `changes` lead from `reading`; the white balance moves the colour by `shift`.
    fn lead(&mut self, reading: &SkinReading, changes: &[GradeChange], shift: (f64, f64)) {
        let after = |r: &SkinReading| Expected::after(r, changes, shift);
        let (gamma, lift) = (answer::BLACK_PER_GAMMA, answer::BLACK_PER_LIFT);
        self.leads_to = Some(LeadsTo {
            now: after(reading),
            others: self
                .others
                .iter()
                .map(|o| Scene {
                    reading: after(&o.reading).reading,
                    black: o.black.map(|b| level_after(b, changes, gamma, lift)),
                })
                .collect(),
        });
    }

    /// The next step to the look's own white plus `white`; `None` = the camera has it.
    fn common_white(&mut self, white: Shift, i: &Input) -> Option<Decision> {
        let changes = self.to_white(white, i);
        if changes.is_empty() {
            return None;
        }
        if self.paced(i) {
            return Some(hold(GradeStatus::Correcting, None));
        }
        self.lead_on(&changes);
        Some(Decision {
            status: GradeStatus::Correcting,
            changes,
            advice: None,
        })
    }

    /// From the camera's white to the look's own plus `white`, as far as one step goes.
    fn to_white(&self, white: Shift, i: &Input) -> Vec<GradeChange> {
        let (Some(kelvin), Some(tint)) = (i.values.get(KELVIN), i.values.get(TINT)) else {
            return Vec::new();
        };
        let reach = self.reach();
        let most = reach.mired_from(kelvin);
        let (mired, own_tint) = (1e6 / kelvin, i.target.balance.tint as f64);
        let goal = 1e6 / i.target.balance.kelvin as f64 + white.mired;
        let goal = goal.clamp(1e6 / i.kelvin_range.1 as f64, 1e6 / i.kelvin_range.0 as f64);
        // Rounded first, so that every camera of one look ends at the same number.
        let goal = 1e6 / whole_kelvin(kelvin, 1e6 / goal, f64::INFINITY);
        let to = mired + (goal - mired).clamp(-most, most);
        let to_kelvin = whole_kelvin(kelvin, 1e6 / to, most);
        let to_tint = (own_tint + white.tint)
            .round()
            .clamp(TINT_RANGE.0 as f64, TINT_RANGE.1 as f64);
        let to_tint = tint + (to_tint - tint).clamp(-reach.tint, reach.tint);
        [(KELVIN, kelvin, to_kelvin), (TINT, tint, to_tint)]
            .into_iter()
            .filter(|(key, from, to)| !same(key, *from, *to))
            .map(|(key, from, to)| change(key, from, to))
            .collect()
    }

    /// What to correct from: the reading, or while people take turns the nearest to the look that
    /// all of them share.
    fn seen(&self, reading: &SkinReading, i: &Input) -> Scene {
        let black = i.picture.map(|p| p.black).filter(|b| *b < NOTHING_BLACK);
        let (ab, ar) = aim(i).cb_cr();
        // How far each of them is from what the look makes of that person.
        let missing = |color: &SkinColor| {
            let ((cb, cr), (pb, pr)) = (color.cb_cr(), aim_for(color, i).cb_cr());
            (pb - cb, pr - cr)
        };
        let (mb, mr) = missing(&reading.color);
        let all = || self.others.iter().map(|o| o.reading);
        let level = i.target.skin.brightness;
        let blacks = self.others.iter().filter_map(|o| o.black);
        let deep = blacks.filter(|b| *b < NOTHING_BLACK);
        let goal = i.target.black;
        Scene {
            reading: SkinReading {
                color: SkinColor::from_cb_cr(
                    ab - shared(mb, all().map(|r| missing(&r.color).0)),
                    ar - shared(mr, all().map(|r| missing(&r.color).1)),
                ),
                brightness: level
                    - shared(
                        level - reading.brightness,
                        all().map(|r| level - r.brightness),
                    ),
            },
            black: black.map(|b| goal - shared(goal - b, deep.map(|o| goal - o))),
        }
    }

    /// Nothing is corrected only because the earlier people or lights do not need it.
    fn waits_for_longer(&self, reading: &SkinReading, i: &Input) -> bool {
        let face = (reading.brightness - i.target.skin.brightness).abs();
        !self.others.is_empty()
            && ((i.white.is_none()
                && reading.color.distance(&aim_for(&reading.color, i)) > COLOR_BAND.start)
                || (i.corrector && !i.rides && face > FACE_BAND.start))
    }

    fn white_balance(&mut self, reading: &SkinReading, i: &Input) -> Move {
        let (Some(kelvin), Some(tint)) = (i.values.get(KELVIN), i.values.get(TINT)) else {
            return Move::default();
        };
        let aim = aim(i);
        let error = reading.color.distance(&aim);
        if !self.stages[WB].wants(error, &COLOR_BAND, i.now_ms) {
            return Move::default();
        }
        let reach = self.reach();
        let most = reach.mired_from(kelvin);
        let whole = whole_way(&reading.color, &aim);
        let part = (whole.0 * WB_PART, whole.1 * WB_PART);
        // Both are cut by the same factor, so a small step keeps its direction.
        let cut = (most / part.0.abs())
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
            most,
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
        let to_kelvin = whole_kelvin(kelvin, 1e6 / mired.to, most);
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
        // One unit of tint alone is less than the noise of a reading: a camera at its kelvin limit
        // would go one to and fro for hours.
        if out.changes.len() == 1
            && same(KELVIN, kelvin, to_kelvin)
            && (to_tint.to - tint).abs() < 1.5
        {
            out.changes.clear();
        }
        // The part of the whole way this step makes, both in the size of their effect.
        let length = |per: (f64, f64)| per.0.hypot(per.1);
        let size = |m: f64, t: f64| (m * length(PER_MIRED)).hypot(t * length(PER_TINT));
        let made = size(1e6 / to_kelvin - 1e6 / kelvin, to_tint.to - tint);
        out.credit = Some((
            WB,
            error * (made / size(whole.0, whole.1).max(1e-9)).min(1.0),
        ));
        out
    }

    fn face(&mut self, reading: &SkinReading, i: &Input) -> Move {
        if i.rides {
            self.stages[FACE] = Stage::default();
            return Move::default();
        }
        let error = i.target.skin.brightness - reading.brightness;
        self.level(i, FACE, GAMMA_LUMA, error)
    }

    fn deep(&mut self, black: Option<f64>, i: &Input) -> Move {
        match black {
            Some(b) => self.level(i, DEEP, LIFT_LUMA, i.target.black - b),
            None => Move::default(),
        }
    }

    /// A stage that moves one luma wheel against one measured level.
    fn level(&mut self, i: &Input, stage: usize, key: &str, error: f64) -> Move {
        let r = self.reach();
        let (band, gain, limit, reach) = if stage == FACE {
            (&FACE_BAND, answer::FACE_PER_GAMMA, GAMMA_LIMIT, r.gamma)
        } else {
            (&BLACK_BAND, answer::BLACK_PER_LIFT, LIFT_LIMIT, r.lift)
        };
        let (Some(now), Some(own)) = (i.values.get(key), i.target.corrector.get(key)) else {
            return Move::default();
        };
        if !self.stages[stage].wants(error.abs(), band, i.now_ms) {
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

/// `part` of the way from `a` to `b`.
fn between(a: &SkinReading, b: &SkinReading, part: f64) -> SkinReading {
    let mix = |a: f64, b: f64| a + (b - a) * part;
    let ((acb, acr), (bcb, bcr)) = (a.color.cb_cr(), b.color.cb_cr());
    SkinReading {
        color: SkinColor::from_cb_cr(mix(acb, bcb), mix(acr, bcr)),
        brightness: mix(a.brightness, b.brightness),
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
pub(super) fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// The values the look gives outright: `saturation`, contrast, the rest.
fn look_values(i: &Input, saturation: Option<f64>, r: &Reach) -> [Move; 3] {
    let mut out: [Move; 3] = Default::default();
    for (key, own) in i.target.corrector.iter() {
        // These two follow a measured level.
        if [GAMMA_LUMA, LIFT_LUMA].contains(&key) {
            continue;
        }
        let own = saturation.filter(|_| key == SATURATION).unwrap_or(own);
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
