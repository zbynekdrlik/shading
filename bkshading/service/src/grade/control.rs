//! From readings and a look to one bounded step, or a reason to hold (shading#90), pure.
//!
//! The order is a colourist's: white balance, brightness of the face, black level, saturation,
//! contrast, the tint of shadows and highlights; the skin is read again after every step, so it is
//! also the last check. A camera in program or preview is only measured; any other one goes there in small steps.
//!
//! The camera's answer to the corrector was measured on one camera ([`answer`]). Another one, or
//! another LUT, may differ, so every step goes only a part of the way, is small, and is followed by
//! a new measurement. A loop that goes half of the way stays without overshoot up to twice the
//! measured answer.

use std::collections::VecDeque;

use bkshading_proto::color::SATURATION_RANGE;
use bkshading_proto::grade::{GradeAdvice, GradeChange, GradeStatus, Picture};
use bkshading_proto::mapping::TINT_RANGE;
use bkshading_proto::skin::{hue_past, SkinColor, SkinReading, SkinStatus, SKIN_LINE_HUE};

use super::look::Target;
use super::values::{
    change, same, Values, CONTRAST, GAMMA_LUMA, HUE, KELVIN, LIFT_LUMA, LUMA_MIX, PIVOT,
    SATURATION, TINT,
};
use super::white::Shift;
use super::window::{self, Place, Window};
use crate::skin::propose::{coloured_light, moved, whole_way, KELVIN_STEP, PER_MIRED, PER_TINT};
use crate::skin::watch::View;

/// How the picture answers the corrector: measured on cam5 (23.12.2026, Pocket 4K, Blackmagic RAW
/// 12:1, HDMI LUT on, around "Film warm"; the table is on shading#90). All levels are 0..1 of the
/// shown picture, behind the LUT. Kelvin and tint are in `skin/propose.rs`.
pub mod answer {
    /// Brightness of a face per 1.0 of the gamma wheel's luma: 0.89 to 0.93 between 0.35 and 0.6.
    pub const FACE_PER_GAMMA: f64 = 0.9;
    /// Black level per 1.0 of the lift wheel's luma, where the black is high enough to correct
    /// (0.05 to 0.1). In a deep black it is 0.3.
    pub const BLACK_PER_LIFT: f64 = 0.55;
    /// Lift moves a face more than the black.
    pub const FACE_PER_LIFT: f64 = 1.45;
    pub const BLACK_PER_GAMMA: f64 = 0.1;
    /// A brighter picture is a paler one: the logarithm of the colour's strength per 1.0.
    const PALER_PER_GAMMA: f64 = 1.6;
    const PALER_PER_LIFT: f64 = 3.0;
    /// More contrast is more colour, in the same unit.
    const STRONGER_PER_CONTRAST: f64 = 1.5;

    /// A level after the contrast went up by `more`: it turns around 0.69 and spares the ends.
    pub fn contrast(level: f64, more: f64) -> f64 {
        let v = level.clamp(0.0, 1.0);
        level + 6.0 * more * v * (1.0 - v) * (v - 0.69)
    }

    /// What the colours are multiplied by when the contrast goes up by `more`.
    pub fn stronger(more: f64) -> f64 {
        (STRONGER_PER_CONTRAST * more).exp()
    }

    /// What the colours are multiplied by when the two luma wheels go up by so much.
    pub fn paler(gamma: f64, lift: f64) -> f64 {
        (-PALER_PER_GAMMA * gamma - PALER_PER_LIFT * lift).exp()
    }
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
/// So many degrees of hue a person's own skin may lie from the look's. A child on cam5 stood 10 from
/// the adult the look was read with (shading#90).
const PERSON_HUE: f64 = 14.0;
pub const GAMMA_LIMIT: f64 = 0.25;
pub const LIFT_LIMIT: f64 = 0.03;

/// The largest single step.
pub(super) struct Reach {
    pub kelvin: f64,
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

/// A step of the automatic. A camera that is shown gets none but those of [`window`]. Any other one
/// can be cut to a second later, so the steps are small.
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

/// A skin this many times stronger than the look's is much too strong (shading#129): the pastor in the
/// shadow before the stage read 0.44 to 0.67 where the look has 0.22, and was red on air.
const TOO_STRONG: f64 = 1.4;
/// Down to so many times the look's, far enough below that the noise of a reading does not ask again.
const STRONG_ENOUGH: f64 = 1.3;
/// So many degrees around the skin line a strong colour is the skin's own; further off it is a lamp's.
const WARM_HUE: f64 = 20.0;
/// A much too strong skin, and a face too dark to read, must last so long.
const STRONG_MS: u64 = 4_000;
const UNREADABLE_MS: u64 = 10_000;
/// The saturation for a face too dark to read, at most, and the lowest the limit goes.
const UNREADABLE_SATURATION: f64 = 1.0;
const LOWEST_SATURATION: f64 = 0.85;
/// The limit goes up again only after so long a time of good readings.
const GOOD_MS: u64 = 60_000;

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
    /// Where the camera is: one that is shown is measured, and corrected only as [`window`] says.
    pub place: Place,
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
    /// The saturation goes no higher: the skin was much too strong (shading#129).
    limit: Option<f64>,
    /// Since when the skin is much too strong, too dark to read, or good.
    strong_since: Option<u64>,
    unreadable_since: Option<u64>,
    good_since: Option<u64>,
    /// Under a limit: the skin has not been good since the last time it was.
    in_shadow: bool,
    /// See [`Memory::follow`].
    proposes: bool,
    window: Window,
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
    /// The camera was not looked at for a while.
    pub fn unsettle(&mut self) {
        self.another();
        self.strong_since = None;
        self.unreadable_since = None;
        self.good_since = None;
        self.window = Window::default();
    }

    /// Somebody made `changes` at the camera: everything is measured afresh. Only a hand on the
    /// saturation takes its limit away.
    pub fn by_hand(&mut self, changes: &[GradeChange]) {
        let turned = changes.iter().any(|c| c.key == SATURATION);
        *self = Memory {
            limit: self.limit.filter(|_| !turned),
            ..Memory::default()
        };
    }

    /// The highest saturation the skin allows now; `None` = the look's own.
    pub fn limit(&self) -> Option<f64> {
        self.limit
    }

    /// How the next decisions are used: written by the `automatic`, or shown to a person who writes
    /// them in one press. `hand` = the saturation somebody set by hand, which is the most there is.
    pub fn follow(&mut self, automatic: bool, hand: Option<f64>) {
        self.proposes = !automatic;
        self.hand = hand;
    }

    /// The light or the person may be another one.
    fn another(&mut self) {
        self.before = self.anchor.take().map(Expected::same).or(self.before);
        self.calm_since = None;
        self.stages = Default::default();
    }

    /// The look, its strength or a hand moved the goal: the light is the same.
    pub fn retarget(&mut self) {
        self.window = Window::default();
        self.stages = Default::default();
    }

    /// The step of the last decision went to the camera.
    pub fn wrote(&mut self, now_ms: u64) {
        self.last_step = Some(now_ms);
        self.window.wrote();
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
        // A clock that stepped back starts the times again.
        self.jumps.retain(|at| *at <= now && now - at < JUMPS_MS);
        self.calm_since = self.calm_since.map(|at| at.min(now));
        self.last_step = self.last_step.map(|at| at.min(now));
        if self
            .anchor
            .is_some_and(|a| Expected::same(a).jumped(reading))
        {
            self.another();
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

    /// Lowers the limit of the saturation when the skin is much too strong for a while, whatever else
    /// is wrong with the reading: one direction only, so a wrong reading makes a picture a little
    /// paler and never redder.
    fn watch_strength(&mut self, i: &Input) {
        let now = i.now_ms;
        // A proposal is the look's own.
        let acts = i.corrector && !self.proposes;
        let Some(knob) = i.values.get(SATURATION).filter(|_| acts) else {
            self.limit = None;
            return;
        };
        let own = i.target.skin.color.saturation;
        let lasts = |since: &mut Option<u64>, ms: u64| {
            let at = since.map_or(now, |at| at.min(now));
            *since = Some(at);
            now - at >= ms
        };
        let to = match i.view {
            View::Steady(r) if too_strong(&r.color, own) => {
                self.good_since = None;
                lasts(&mut self.strong_since, STRONG_MS)
                    .then_some(knob * STRONG_ENOUGH * own / r.color.saturation)
            }
            View::Steady(r) => {
                self.strong_since = None;
                self.unreadable_since = None;
                let good = r.brightness >= DARK_FACE
                    && !coloured_light(&r.color)
                    && r.color.saturation <= own + COLOR_BAND.start;
                let since = self.good_since.map_or(now, |at| at.min(now));
                self.good_since = good.then_some(since);
                None
            }
            View::Not(SkinStatus::TooDark) => {
                self.good_since = None;
                lasts(&mut self.unreadable_since, UNREADABLE_MS).then_some(UNREADABLE_SATURATION)
            }
            // Between two readings, also after every own step.
            View::Not(SkinStatus::Measuring) => None,
            View::Not(_) => {
                self.strong_since = None;
                self.unreadable_since = None;
                self.good_since = None;
                None
            }
        };
        if self.good_since.is_some() {
            self.in_shadow = false;
        }
        if let Some(to) = to.map(|to| to.max(LOWEST_SATURATION)) {
            self.strong_since = None;
            self.limit = Some(self.limit.map_or(to, |had| had.min(to)));
        }
        // A light like this one is a change as another person is: when it comes and goes, the way back
        // waits longer. At the lower saturation the skin need not be too strong in it any more.
        let read = matches!(i.view, View::Steady(_) | View::Not(SkinStatus::TooDark));
        if self.limit.is_some() && read && self.good_since.is_none() && !self.in_shadow {
            self.in_shadow = true;
            self.jumps.push_back(now);
        }
    }

    /// The look's own saturation, or less when somebody set less by hand.
    fn own_saturation(&self, i: &Input) -> Option<f64> {
        let own = i.target.corrector.get(SATURATION)?;
        Some(self.hand.map_or(own, |hand| own.min(hand)))
    }

    /// The saturation the picture asks for. A darker picture is a stronger one, so there it is less
    /// than the look's own; for a brighter one it is not raised, a face in the shadow turned red by
    /// that (shading#129).
    fn wanted_saturation(&self, i: &Input) -> Option<f64> {
        let (lo, hi) = SATURATION_RANGE;
        let own = i.target.corrector.get(SATURATION)?;
        let dark = rounded(own / paled(i).max(1.0));
        Some(dark.min(self.own_saturation(i)?).clamp(lo, hi))
    }

    /// The same inside the limit.
    fn most_saturation(&self, i: &Input) -> Option<f64> {
        let want = self.wanted_saturation(i)?;
        Some(self.limit.map_or(want, |limit| want.min(limit)))
    }

    /// The next step down to the limit. It waits for no calm and for no other stage.
    fn down_to_limit(&mut self, i: &Input) -> Option<Decision> {
        let limit = self.limit?;
        let now = i.values.get(SATURATION)?;
        if now <= limit || same(SATURATION, now, limit) {
            return None;
        }
        if self.paced(i) {
            return Some(hold(GradeStatus::Correcting, None));
        }
        let to = limit.max(now - STEP.saturation);
        let changes = vec![change(SATURATION, now, to)];
        self.lead_on(&changes);
        Some(Decision {
            status: GradeStatus::Correcting,
            changes,
            advice: None,
        })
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

    /// The next step of the correction under way on a camera that is shown.
    fn next_in_window(&mut self, i: &Input) -> Option<Decision> {
        let next = self.window.next(i.values)?;
        if self.paced(i) {
            return Some(hold(GradeStatus::Correcting, None));
        }
        self.credits.extend(next.credit);
        self.lead_on(&next.changes);
        Some(Decision {
            status: GradeStatus::Correcting,
            changes: next.changes,
            advice: None,
        })
    }

    /// Whether the saturation is above its limit, for a camera that is shown: how far to go.
    fn above_limit(&self, i: &Input) -> Option<GradeChange> {
        let (limit, now) = (self.limit?, i.values.get(SATURATION)?);
        let to = limit.max(now - window::WHOLE.saturation);
        (now > limit && !same(SATURATION, now, limit)).then(|| change(SATURATION, now, to))
    }

    /// Lets the limit go up by one small step after a long time of good readings.
    fn ease_limit(&mut self, i: &Input) {
        let (Some(limit), Some(now)) = (self.limit, i.values.get(SATURATION)) else {
            return;
        };
        let want = self.wanted_saturation(i).unwrap_or(limit);
        let there = now >= limit.min(want) || same(SATURATION, now, limit.min(want));
        let since = self.good_since.max(self.calm_since);
        let long = GOOD_MS.max(self.long_calm());
        let rested = self.good_since.is_some()
            && since.is_some_and(|at| i.now_ms.saturating_sub(at) >= long);
        if there && rested {
            let to = limit + STEP.saturation;
            self.limit = Some(to).filter(|to| *to < want);
        }
    }

    /// The next step, or why there is none.
    pub fn decide(&mut self, i: &Input) -> Decision {
        self.credits.clear();
        self.leads_to = None;
        self.wish = None;
        self.window.at(i.place, i.now_ms);
        self.watch_strength(i);
        let shown = i.place != Place::Off;
        let open = shown && self.window.open(self.last_step, i.now_ms);
        // The common white needs no face: a camera that sees nobody has it too.
        let step = if shown {
            if let Some(down) = self.above_limit(i).filter(|_| open) {
                self.window.begin(vec![down], None);
            }
            self.next_in_window(i)
        } else {
            let down = self.down_to_limit(i);
            down.or_else(|| self.common_white(i.white?, i))
        };
        if let Some(step) = step {
            return step;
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
                self.another();
                let advice = match why {
                    SkinStatus::TooDark => Some(GradeAdvice::MoreLight),
                    SkinStatus::Overexposed => Some(GradeAdvice::LessLight),
                    _ => None,
                };
                return hold(why.into(), advice);
            }
        };
        if coloured_light(&reading.color) {
            self.another();
            return hold(GradeStatus::ColouredLight, None);
        }
        if reading.brightness < DARK_FACE {
            self.another();
            return hold(GradeStatus::TooDark, Some(GradeAdvice::MoreLight));
        }
        let advice = advice(&reading, i);
        let calm = self.calm(&reading, i.now_ms);
        self.black = i.picture.map(|p| p.black);
        if let Err(why) = calm {
            return hold(why, advice);
        }
        if i.values.get(KELVIN).is_none() || i.values.get(TINT).is_none() {
            return hold(GradeStatus::NoWhiteBalance, advice);
        }
        // More than the look's own goes back in steps that need no reading in between.
        let knob = i.values.get(SATURATION).filter(|_| i.corrector);
        let most = self.own_saturation(i).filter(|_| !self.proposes);
        if let Some((_, most)) = knob.zip(most).filter(|(now, most)| now > most) {
            self.limit = Some(self.limit.map_or(most, |limit| limit.min(most)));
            if !shown {
                if let Some(step) = self.down_to_limit(i) {
                    return step;
                }
            }
        }
        let seen = self.seen(&reading, i);
        let mut moves = Vec::new();
        if let Some(white) = i.white {
            self.wish = wish(&seen.reading, i);
            moves.push(Move {
                changes: self.to_white(white, i),
                ..Move::default()
            });
        } else {
            moves.push(self.white_balance(&seen.reading, i));
        }
        if i.corrector {
            moves.push(self.face(&seen.reading, i));
            moves.push(self.deep(seen.black, i));
            self.ease_limit(i);
            let most = self.most_saturation(i);
            moves.extend(look_values(i, most, self.reach(i)));
        }
        let limited = moves.iter().any(|m| m.limited);
        let mut changes = Vec::new();
        for m in moves.into_iter().filter(|m| !m.changes.is_empty()) {
            self.credits.extend(m.credit);
            changes.extend(m.changes);
            // One thing at a time, the first in the order.
            if shown {
                break;
            }
        }
        if changes.is_empty() {
            let status = if self.stages.iter().any(|s| s.frozen.is_some()) {
                GradeStatus::NotHelping
            } else if limited {
                GradeStatus::AtLimit
            } else if self.waits_for_longer(&reading, i) {
                GradeStatus::Changing
            } else {
                GradeStatus::InLook
            };
            return hold(status, advice);
        }
        if shown {
            let credit = self.credits.pop();
            let step = if open {
                self.window.begin(changes, credit);
                self.next_in_window(i)
            } else {
                None
            };
            return step.unwrap_or(hold(GradeStatus::Measuring, advice));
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

    /// The white this camera's skin asks for, when the last look measured it.
    pub fn wish(&self) -> Option<Shift> {
        self.wish
    }

    fn paced(&self, i: &Input) -> bool {
        let last = self.last_step.map(|at| at.min(i.now_ms));
        last.is_some_and(|at| i.now_ms - at < PACE_MS)
    }

    fn reach(&self, i: &Input) -> &'static Reach {
        if self.proposes {
            &WHOLE
        } else if i.place != Place::Off {
            &window::WHOLE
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

    /// The next step to the look's own white plus `white`; `None` = the camera has it, or cannot go
    /// nearer without the step being seen.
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
        let reach = self.reach(i);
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
                || (i.corrector && face > FACE_BAND.start))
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
        let reach = self.reach(i);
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
        // Too warm for the smallest step that does not show.
        out.limited |= out.changes.is_empty() && error > COLOR_BAND.start;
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
        let r = self.reach(i);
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

/// The shift from the look's own white that would make `reading` right, inside the limits.
fn wish(reading: &SkinReading, i: &Input) -> Option<Shift> {
    let (kelvin, tint) = (i.values.get(KELVIN)?, i.values.get(TINT)?);
    let whole = whole_way(&reading.color, &aim(i));
    let own = i.target.balance;
    let mired = 1e6 / kelvin - 1e6 / own.kelvin as f64 + whole.0;
    Some(Shift {
        mired: mired.clamp(-MIRED_LIMIT, MIRED_LIMIT),
        tint: (tint - own.tint as f64 + whole.1).clamp(-TINT_LIMIT, TINT_LIMIT),
    })
}

/// The colour the look gives this person. Kelvin moves mostly the strength of a skin's colour, tint
/// mostly its hue, and in the hue people differ: so with the look's own tint and the look's strength
/// of colour the hue stays the person's. Only what is beyond [`PERSON_HUE`] is a wrong picture.
fn aim_for(skin: &SkinColor, i: &Input) -> SkinColor {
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
pub(super) fn whole_kelvin(from: f64, to: f64, reach: f64) -> f64 {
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

/// Whether a skin is much too strong against the look's `own`, and by its own colour, not a lamp's.
fn too_strong(skin: &SkinColor, own: f64) -> bool {
    skin.saturation > TOO_STRONG * own && hue_past(skin.hue, SKIN_LINE_HUE).abs() <= WARM_HUE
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
