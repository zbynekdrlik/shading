//! The exposure rides the face (shading#130), pure: a speaker who walks from the lamps into the
//! shadow keeps the brightness of the face, also in program.
//!
//! Only the luma of the gamma wheel moves, in many steps too small to be seen one by one, and the
//! speed itself changes slowly. The iris is never touched: near its open end each of its steps is a
//! visible jump.
//!
//! **A dark place stays darker** (owner, 27.12.2026): above its rest the wheel makes good only
//! [`PART`] of what is missing, and never more than [`UP`].
//!
//! **Why it does not pump.** A picture shows a write only [`DELAY_MS`] later. So each reading is
//! turned into what the face would be with the wheel at 0, by the wheel's value of that moment; the
//! own steps then do not look like a change of the light.
//!
//! **Why a turned head does nothing.** The median of [`SPAN_MS`] counts. The first values on air (3
//! readings in 3.6 s, 0.045 a second) went up and down within 3 s when the head moved.
//!
//! **A hand** on the wheel stops the ride until a person turns it on again (a fresh [`Ride`]). A hand
//! on the saturation keeps that value and the ride goes on without it. ISO, iris and shutter are a
//! person's anyway: after a change of them the face is read afresh.

use std::collections::VecDeque;

use bkshading_proto::skin::SkinStatus;

use super::control::answer;
use super::look::Target;
use super::values::{
    corrector_acts, same, Values, APERTURE, FOCAL, GAMMA_LUMA, ISO, SATURATION, SHUTTER,
};
use crate::skin::propose::coloured_light;
use crate::skin::watch::Outcome;

/// One look at the camera per this time, and at most one step.
pub const TICK_MS: u64 = 125;
/// The most the wheel moves in a second, and how much that speed changes in a second.
pub const SPEED: f64 = 0.028;
const EASE: f64 = 0.025;
/// Near the goal the speed is this many times the way left, each second.
const NEAR: f64 = 1.2;

/// How far from its rest the wheel goes.
pub const UP: f64 = 0.12;
pub const DOWN: f64 = 0.16;
/// This part of what is missing is made good above the rest.
const PART: f64 = 0.6;

/// The readings that count, and how many it needs.
pub const SPAN_MS: u64 = 4_800;
const NEEDED: usize = 4;
/// In brightness of the face: from so far off it starts to move, and so near it stops.
const START: f64 = 0.09;
const STOP: f64 = 0.03;

/// A write is seen in a picture 0.4 to 0.8 s later.
const DELAY_MS: u64 = 600;
/// How long a value of its own may still come back from the camera.
const TRAIL_MS: u64 = 5_000;

/// Darker than this is the background beside a face that has moved out of its box.
const NO_FACE: f64 = 0.18;
/// What a face too bright to be read stands for.
const UNREADABLE_BRIGHT: f64 = 0.90;

/// What one measurement says of the brightness of the face.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    Face(f64),
    /// Says nothing: as if it had not been made.
    Beside,
    /// Nobody to go by: the wheel holds.
    Nobody,
}

impl From<&Outcome> for Seen {
    fn from(outcome: &Outcome) -> Self {
        match outcome {
            Ok(r) if coloured_light(&r.color) => Seen::Nobody,
            Ok(r) if r.brightness < NO_FACE => Seen::Beside,
            Ok(r) => Seen::Face(r.brightness),
            Err(SkinStatus::TooDark) => Seen::Beside,
            // It must not hold the wheel where the wheel made it too bright.
            Err(SkinStatus::Overexposed) => Seen::Face(UNREADABLE_BRIGHT),
            Err(_) => Seen::Nobody,
        }
    }
}

/// What the ride does now, or why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The face is right.
    Steady,
    Moving,
    /// No face, too few readings since a cut or another person, or a coloured light.
    Holding,
    /// A hand was on the wheel.
    Stopped,
    /// The wheel should go far beyond its end: a person's turn.
    IsoUp,
    IsoDown,
}

/// What the camera should get.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub gamma: f64,
    /// A darker picture is a stronger one: less saturation with it. Never more than the camera had
    /// at the look's own gamma.
    pub saturation: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decision {
    pub state: State,
    pub step: Option<Step>,
}

/// What it sees at one look.
pub struct Input<'a> {
    pub now_ms: u64,
    /// The camera's values as last reported.
    pub values: &'a Values,
    pub target: &'a Target,
    /// Where the wheel stands in the usual light.
    pub rest: f64,
}

/// The wheel's value since a time, as it was written.
#[derive(Debug, Clone, Copy)]
struct Had {
    at_ms: u64,
    gamma: f64,
    saturation: Option<f64>,
}

/// One camera's ride.
#[derive(Debug, Clone, Default)]
pub struct Ride {
    /// When, and how bright the face would be with the wheel at 0.
    readings: VecDeque<(u64, f64)>,
    trail: VecDeque<Had>,
    /// Where the wheel is, finer than the camera's steps, and how fast it moves in a second.
    gamma: f64,
    speed: f64,
    /// The saturation at the look's own gamma or above; `None` = the camera reports none, or it is a
    /// hand's.
    saturation: Option<f64>,
    /// A step that was given out and not yet confirmed: the wheel's exact place after it.
    given: Option<f64>,
    moving: bool,
    looked_ms: Option<u64>,
    stopped: bool,
    exposure: Option<[Option<f64>; 4]>,
}

impl Ride {
    /// A measurement of the face in the picture of `at_ms`, `same` = the person followed so far. Only
    /// one for each NEW box of the face: with an old one the background is read when the person moves.
    pub fn saw(&mut self, at_ms: u64, outcome: &Outcome, same: bool) {
        if !same {
            self.readings.clear();
        }
        match Seen::from(outcome) {
            Seen::Face(b) => {
                let was = self.gamma_at(at_ms.saturating_sub(DELAY_MS));
                let bare = b - answer::FACE_PER_GAMMA * was;
                self.readings.push_back((at_ms, bare));
            }
            Seen::Beside => {}
            Seen::Nobody => self.readings.clear(),
        }
    }

    /// The step went to the camera.
    pub fn wrote(&mut self, now_ms: u64, step: &Step) {
        self.gamma = self.given.take().unwrap_or(step.gamma);
        self.trail.push_back(Had {
            at_ms: now_ms,
            gamma: step.gamma,
            saturation: step
                .saturation
                .or(self.trail.back().and_then(|h| h.saturation)),
        });
    }

    /// The operator cut to or away from this camera.
    pub fn cut(&mut self) {
        self.readings.clear();
    }

    pub fn decide(&mut self, i: &Input) -> Decision {
        let state = |state| Decision { state, step: None };
        // A step nobody confirmed did not go out.
        self.given = None;
        let past = self.looked_ms.replace(i.now_ms).unwrap_or(i.now_ms);
        let seconds = i.now_ms.saturating_sub(past).min(TICK_MS) as f64 / 1000.0;
        let own = i.target.corrector.get(GAMMA_LUMA);
        let now = i.values.get(GAMMA_LUMA);
        let (Some(own), Some(now), Some(true)) = (own, now, corrector_acts(i.values)) else {
            self.halt();
            return state(State::Holding);
        };
        if self.exposed_anew(i) {
            self.readings.clear();
        }
        self.take_over(i, now, own);
        if self.stopped {
            self.halt();
            return state(State::Stopped);
        }
        let way = self.way(i);
        self.steer(way.map_or(0.0, |w| w.inside), seconds);
        self.speed = 0.0;
        let step = self.step(own, seconds);
        let state = match way {
            _ if self.speed != 0.0 => State::Moving,
            None => State::Holding,
            Some(w) if w.beyond > START => State::IsoUp,
            Some(w) if w.beyond < -START => State::IsoDown,
            Some(_) => State::Steady,
        };
        Decision { state, step }
    }

    /// Stops at once, and forgets the face.
    fn halt(&mut self) {
        self.readings.clear();
        self.speed = 0.0;
        self.moving = false;
    }

    fn gamma_at(&self, at_ms: u64) -> f64 {
        let before = self.trail.iter().rev().find(|h| h.at_ms <= at_ms);
        before
            .or(self.trail.front())
            .map_or(self.gamma, |h| h.gamma)
    }

    /// Whether somebody changed ISO, shutter or iris since the last look.
    fn exposed_anew(&mut self, i: &Input) -> bool {
        let keys = [ISO, SHUTTER, APERTURE, FOCAL];
        let has = keys.map(|key| i.values.get(key));
        let before = self.exposure.replace(has);
        let moved = |n: usize| {
            let both = before.and_then(|b| b[n]).zip(has[n]);
            both.is_some_and(|(a, b)| !same(keys[n], a, b))
        };
        // A zoom moves the f-number by itself.
        moved(0) || moved(1) || (moved(2) && !moved(3))
    }

    /// Begins with what the camera has; later on, sees whether somebody else changed it.
    fn take_over(&mut self, i: &Input, gamma: f64, own: f64) {
        let saturation = i.values.get(SATURATION);
        if self.trail.is_empty() {
            self.gamma = gamma;
            self.saturation = saturation.map(|s| s * stronger(gamma, own));
            self.trail.push_back(Had {
                at_ms: i.now_ms,
                gamma,
                saturation,
            });
        }
        // An older value of its own may still be under way.
        if !self.trail.iter().any(|h| near(h.gamma, gamma)) {
            self.stopped = true;
        }
        let ours = |s: f64| {
            let mut had = self.trail.iter().filter_map(|h| h.saturation);
            had.any(|h| near(h, s))
        };
        if !saturation.is_some_and(ours) {
            self.saturation = None;
        }
        while self.trail.len() > 1 && self.trail[1].at_ms + TRAIL_MS < i.now_ms {
            self.trail.pop_front();
        }
    }

    /// The way the wheel has to go; `None` = too few readings.
    fn way(&mut self, i: &Input) -> Option<Way> {
        let counts = |at: u64| at <= i.now_ms && i.now_ms - at <= SPAN_MS;
        self.readings.retain(|(at, _)| counts(*at));
        if self.readings.len() < NEEDED {
            return None;
        }
        let bare = middle(self.readings.iter().map(|r| r.1).collect());
        let right = (i.target.skin.brightness - bare) / answer::FACE_PER_GAMMA;
        let missing = right - i.rest;
        let wanted = if missing > 0.0 { PART } else { 1.0 } * missing;
        let from_rest = wanted.clamp(-DOWN, UP);
        let to = i.rest + from_rest;
        Some(Way {
            inside: to - self.gamma,
            beyond: (wanted - from_rest) * answer::FACE_PER_GAMMA,
        })
    }

    /// Changes the speed towards what `way` asks for.
    fn steer(&mut self, way: f64, seconds: f64) {
        let off = way.abs() * answer::FACE_PER_GAMMA;
        self.moving = off > if self.moving { STOP } else { START };
        let want = if self.moving {
            (way * NEAR).clamp(-SPEED, SPEED)
        } else {
            0.0
        };
        let most = EASE * seconds;
        self.speed += (want - self.speed).clamp(-most, most);
    }

    /// Where the speed takes the wheel; `None` while that is less than the camera's precision.
    fn step(&mut self, own: f64, seconds: f64) -> Option<Step> {
        let to = self.gamma + self.speed * seconds;
        if rounded(to) == rounded(self.gamma) {
            self.gamma = to;
            return None;
        }
        self.given = Some(to);
        let saturation = self.saturation.map(|s| rounded(s / stronger(to, own)));
        Some(Step {
            gamma: rounded(to),
            saturation,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Way {
    /// From where the wheel is to where it should be, inside its range.
    inside: f64,
    /// What the end of the range cuts off, in brightness of the face.
    beyond: f64,
}

/// The middle value, between the two middle ones of an even number.
fn middle(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) / 2.0
}

/// How many times stronger the colours are because `gamma` is below the look's `own`.
fn stronger(gamma: f64, own: f64) -> f64 {
    answer::paler(gamma - own, 0.0).max(1.0)
}

fn near(a: f64, b: f64) -> bool {
    same(GAMMA_LUMA, a, b)
}

/// The precision the panel and the camera show.
fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}
