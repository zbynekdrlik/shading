//! The exposure rides the face (shading#130), pure: a speaker who walks from the lamps into the
//! shadow keeps the brightness of the face, also in program.
//!
//! Only the luma of the gamma wheel moves, in many steps too small to be seen one by one, and the
//! speed itself changes slowly. The iris is never touched: near its open end each of its steps is a
//! visible jump.
//!
//! **A dark place stays darker** (owner, 27.12.2026): above its rest the wheel makes good only
//! [`PART_UP`] of what is missing, and never more than [`REACH`].
//!
//! **Why it does not pump.** A picture shows a write only [`DELAY_MS`] later. So each reading is
//! turned into what the face would be with the wheel at 0, by the wheel's value of that moment; the
//! own steps then do not look like a change of the light.
//!
//! **It answers in about a second** (owner, 27.12.2026: 3 to 4 s are far too long). So a head turned
//! for longer than half of [`SPAN_MS`] moves it a little, and it comes back. That short a median
//! needs a steady reading of every picture: [`crate::skin::measure::face_light`].
//!
//! **A hand** on the wheel stops the ride until a person turns it on again (a fresh [`Ride`]). A hand
//! on the saturation keeps that value and the ride goes on without it. ISO, iris and shutter are a
//! person's anyway: after a change of them the face is read afresh.

use std::collections::VecDeque;

pub use bkshading_proto::grade::RideState as State;

use super::control::{answer, rounded};
use super::look::Target;
use super::values::{
    corrector_acts, same, Values, APERTURE, FOCAL, GAMMA_LUMA, ISO, SATURATION, SHUTTER,
};

/// One look at the camera per this time, and at most one step.
pub const TICK_MS: u64 = 50;
/// The most the wheel moves in a second, and how much that speed changes in a second. With 0.055 and
/// 0.09 a walk took 3 s on cam5, too long for the owner (29.12.2026). Twice as fast again wins nothing:
/// the rest is the median of the readings and the picture's own delay.
pub const SPEED: f64 = 0.18;
const EASE: f64 = 0.9;
/// Near the goal the speed is this many times the way left, each second.
const NEAR: f64 = 2.0;

/// How far from its rest the wheel goes. A face in the dark stays darker (the owner, 27.12.2026).
pub const REACH_UP: f64 = 0.15;
pub const REACH_DOWN: f64 = 0.12;
/// The part of what is missing, or too much, that is made good.
const PART_UP: f64 = 0.6;
const PART_DOWN: f64 = 0.8;

/// The readings that count, and how many it needs.
pub const SPAN_MS: u64 = 1_100;
const NEEDED: usize = 3;
/// In brightness of the face, of the way the wheel still has to go: from so far off it starts to move,
/// and so near it stops. Up it starts sooner: in the dark, with only a part to make good, a ride that
/// had ended half way did not start again at 0.07 (on air, 27.12.2026).
const START_UP: f64 = 0.045;
const START_DOWN: f64 = 0.07;
const STOP: f64 = 0.03;
/// `face_light` reads a face lower than the look's own reading does: with the look `live` (0.626) the
/// face was right on air at 0.54.
const READS_LOWER: f64 = 0.086;

/// So many steps without an answer are remembered; one goes out each five seconds then.
const UNANSWERED: usize = 3;
/// The most the saturation changes with one step of the wheel; the wheel alone asks for less.
const SATURATION_STEP: f64 = 0.012;

/// A write is seen in a picture 0.4 to 0.8 s later.
const DELAY_MS: u64 = 600;
/// How long a value of its own may still come back from the camera.
const TRAIL_MS: u64 = 5_000;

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
    /// The saturation somebody set by hand: the ride leaves it alone then.
    pub hand: Option<f64>,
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
    /// The look's own gamma.
    own: f64,
    /// The saturation when the ride began, or that the grader gave: more than that, or than the look's
    /// own, it never sets (shading#129).
    most: f64,
    /// The saturation at the look's own gamma or above; `None` = the camera reports none, or it is a
    /// hand's.
    saturation: Option<f64>,
    /// The wheel's exact place after the step that was given out last.
    given: Option<f64>,
    /// The last steps without a clean answer: they may be in the camera all the same.
    sent: VecDeque<(f64, Had)>,
    moving: bool,
    looked_ms: Option<u64>,
    stopped: bool,
    exposure: Option<[Option<f64>; 4]>,
}

impl Ride {
    /// What [`crate::skin::measure::face_light`] read in the picture of `at_ms`, `same` = the person
    /// followed so far. `None` = nothing to go by.
    pub fn saw(&mut self, at_ms: u64, light: Option<f64>, same: bool) {
        if !same {
            self.readings.clear();
        }
        if let Some(light) = light {
            let was = self.gamma_at(at_ms.saturating_sub(DELAY_MS));
            let bare = light - answer::FACE_PER_GAMMA * was;
            self.readings.push_back((at_ms, bare));
        }
    }

    /// The step goes out now. From here on its values are the ride's own, whatever comes of it.
    pub fn sends(&mut self, now_ms: u64, step: &Step) {
        let before = self.trail.back().and_then(|h| h.saturation);
        let had = Had {
            at_ms: now_ms,
            gamma: step.gamma,
            saturation: step.saturation.or(before),
        };
        if self.sent.len() == UNANSWERED {
            self.sent.pop_front();
        }
        self.sent.extend(self.given.take().map(|to| (to, had)));
    }

    /// The camera has the step. A ride that began anew meanwhile takes over what the camera shows.
    pub fn wrote(&mut self, now_ms: u64) {
        self.has_newest(now_ms);
        // The relay writes one after the other, so those before it are settled too.
        self.sent.clear();
    }

    fn has_newest(&mut self, now_ms: u64) {
        if let Some((to, had)) = self.sent.pop_back() {
            self.gamma = to;
            self.trail.push_back(Had {
                at_ms: now_ms,
                ..had
            });
        }
    }

    /// The grader itself set the saturation: with the wheel where it is that is the right one.
    pub fn regraded(&mut self, now_ms: u64, saturation: f64) {
        let Some(last) = self.trail.back() else {
            return;
        };
        let gamma = last.gamma;
        self.saturation = Some(saturation * stronger(gamma, self.own));
        self.most = saturation;
        self.trail.push_back(Had {
            at_ms: now_ms,
            saturation: Some(saturation),
            ..*last
        });
    }

    /// Whether `v` is a value the ride gave the camera, or found there: a reading can be late.
    pub fn had(&self, key: &str, v: f64) -> bool {
        let sent = self.sent.iter().map(|s| &s.1);
        self.trail.iter().chain(sent).any(|h| match key {
            GAMMA_LUMA => near(h.gamma, v),
            SATURATION => h.saturation.is_some_and(|s| near(s, v)),
            _ => false,
        })
    }

    /// The operator cut to or away from this camera.
    pub fn cut(&mut self) {
        self.readings.clear();
    }

    pub fn decide(&mut self, i: &Input) -> Decision {
        let state = |state| Decision { state, step: None };
        // A step that was given out and not sent is none.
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
        self.own = own;
        self.take_over(i, now);
        if self.stopped {
            self.halt();
            return state(State::Stopped);
        }
        let way = self.way(i);
        self.steer(way, seconds);
        let step = self.step(i.target.corrector.get(SATURATION), seconds);
        let state = match way {
            _ if self.speed != 0.0 => State::Moving,
            None => State::Holding,
            Some(w) if w.beyond > START_UP => State::IsoUp,
            Some(w) if w.beyond < -START_DOWN => State::IsoDown,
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
    fn take_over(&mut self, i: &Input, gamma: f64) {
        let saturation = i.values.get(SATURATION);
        if self.trail.is_empty() {
            self.gamma = gamma;
            self.saturation = saturation.map(|s| s * stronger(gamma, self.own));
            self.most = saturation.unwrap_or_default();
            self.trail.push_back(Had {
                at_ms: i.now_ms,
                gamma,
                saturation,
            });
        }
        // The step without an answer is in the camera after all.
        let landed = |s: &(f64, Had)| near(s.1.gamma, gamma);
        let last = self.trail.back().is_some_and(|h| near(h.gamma, gamma));
        if let Some(n) = self.sent.iter().position(landed).filter(|_| !last) {
            // Those after it did not land, or not yet.
            let step = self.sent.remove(n);
            self.sent.extend(step);
            self.has_newest(i.now_ms);
        }
        // An older value of its own may still be under way.
        if !self.had(GAMMA_LUMA, gamma) {
            self.stopped = true;
        }
        if i.hand.is_some() || !saturation.is_some_and(|s| self.had(SATURATION, s)) {
            self.saturation = None;
        }
        for h in &mut self.trail {
            // A clock that stepped back.
            h.at_ms = h.at_ms.min(i.now_ms);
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
        let goal = i.target.skin.brightness - READS_LOWER;
        let missing = (goal - bare) / answer::FACE_PER_GAMMA - i.rest;
        let part = if missing > 0.0 { PART_UP } else { PART_DOWN };
        let from_rest = (part * missing).clamp(-REACH_DOWN, REACH_UP);
        let inside = i.rest + from_rest - self.gamma;
        Some(Way {
            inside,
            beyond: (part * missing - from_rest) * answer::FACE_PER_GAMMA,
        })
    }

    /// Changes the speed towards what `way` asks for.
    fn steer(&mut self, way: Option<Way>, seconds: f64) {
        let way = way.filter(|w| {
            let start = match w.inside > 0.0 {
                _ if self.moving => STOP,
                true => START_UP,
                false => START_DOWN,
            };
            w.inside.abs() * answer::FACE_PER_GAMMA > start
        });
        self.moving = way.is_some();
        let want = way.map_or(0.0, |w| (w.inside * NEAR).clamp(-SPEED, SPEED));
        let most = EASE * seconds;
        self.speed += (want - self.speed).clamp(-most, most);
    }

    /// Where the speed takes the wheel; `None` while that is less than the camera's precision.
    fn step(&mut self, own_saturation: Option<f64>, seconds: f64) -> Option<Step> {
        let to = self.gamma + self.speed * seconds;
        if rounded(to) == rounded(self.gamma) {
            self.gamma = to;
            return None;
        }
        self.given = Some(to);
        let had = self.trail.back().and_then(|h| h.saturation);
        let saturation = self.saturation.zip(had).map(|(base, had)| {
            // Also after another look, whose own is another one.
            let most = own_saturation.map_or(self.most, |own| own.max(self.most));
            let want = (base / stronger(to, self.own)).min(most);
            rounded(had + (want - had).clamp(-SATURATION_STEP, SATURATION_STEP))
        });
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
