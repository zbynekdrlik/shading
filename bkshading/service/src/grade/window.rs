//! When a camera in program or preview may be corrected, and by how much (shading#129), pure.
//!
//! Every write to a camera is seen as a flicker, so one that is shown gets none (owner, 27.12.2026).
//! In a long shot a little of it may go out once in a while: after [`WAIT_MS`] without a cut one
//! correction of one thing, at most [`STEPS`] steps too small to be seen one by one, one a second,
//! and then the same wait again.

use bkshading_proto::grade::GradeChange;

use super::control::{whole_kelvin, Reach};
use super::values::{change, same, Values, CONTRAST, GAMMA_LUMA, HUE, KELVIN, LIFT_LUMA};
use super::values::{LUMA_MIX, PIVOT, SATURATION, TINT};

/// Where the tally says a camera is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Another camera is in program, another one in preview: steps go out at any time.
    Off,
    Program,
    Preview,
    /// No tally, or a scene that is not one camera: a cut would not be seen, so nothing goes out.
    Unknown,
}

pub(super) const WAIT_MS: u64 = 30_000;
const STEPS: u8 = 10;

/// One step: a change of colour temperature is seen from about 5.5 mireds, a change of colour from
/// about 2.3 units of CIE Lab. 3.4 mireds are one of the camera's 50 K steps from 3850 K up; below
/// that even one would show, so there it holds.
const STEP: Reach = Reach {
    kelvin: f64::INFINITY,
    mired: 3.4,
    tint: 2.0,
    gamma: 0.008,
    lift: 0.004,
    saturation: 0.015,
    contrast: 0.01,
    pivot: 0.05,
    other: 0.0025,
};

/// What one correction may do in all.
pub(super) const WHOLE: Reach = {
    let n = STEPS as f64;
    Reach {
        kelvin: f64::INFINITY,
        mired: STEP.mired * n,
        tint: STEP.tint * n,
        gamma: STEP.gamma * n,
        lift: STEP.lift * n,
        saturation: STEP.saturation * n,
        contrast: STEP.contrast * n,
        pivot: STEP.pivot * n,
        other: STEP.other * n,
    }
};

/// A correction under way.
#[derive(Debug, Clone)]
struct Correction {
    goals: Vec<GradeChange>,
    /// Which measured stage it works for, and how much of its error it should take in all.
    credit: Option<(usize, f64)>,
    left: u8,
}

/// Its next step.
pub(super) struct Next {
    pub changes: Vec<GradeChange>,
    pub credit: Option<(usize, f64)>,
}

/// What is remembered of one camera's place.
#[derive(Debug, Clone, Default)]
pub(super) struct Window {
    place: Option<Place>,
    since: u64,
    under_way: Option<Correction>,
}

impl Window {
    /// The camera is at `place` now. A cut ends the correction, and the wait begins again.
    pub fn at(&mut self, place: Place, now: u64) {
        if self.place != Some(place) || self.since > now {
            *self = Window {
                place: Some(place),
                since: now,
                under_way: None,
            };
        }
    }

    /// Whether a correction may begin, when the last step went out at `last_step`.
    pub fn open(&self, last_step: Option<u64>, now: u64) -> bool {
        let quiet = self.since.max(last_step.unwrap_or(0));
        self.place != Some(Place::Unknown) && now.saturating_sub(quiet) >= WAIT_MS
    }

    pub fn begin(&mut self, goals: Vec<GradeChange>, credit: Option<(usize, f64)>) {
        self.under_way = Some(Correction {
            goals,
            credit,
            left: STEPS,
        });
    }

    /// The next step from `values`; `None` = nothing is under way.
    pub fn next(&mut self, values: &Values) -> Option<Next> {
        let c = self.under_way.as_ref()?;
        let changes: Vec<GradeChange> = c
            .goals
            .iter()
            .filter_map(|goal| {
                let now = values.get(&goal.key)?;
                let to = towards(&goal.key, now, goal.to);
                (!same(&goal.key, now, to)).then(|| change(&goal.key, now, to))
            })
            .collect();
        if changes.is_empty() {
            self.under_way = None;
            return None;
        }
        // The value with the longest way says how far the whole is.
        let part = |step: &GradeChange| {
            let goal = c.goals.iter().find(|g| g.key == step.key)?;
            Some(((step.to - step.from) / (goal.to - goal.from)).clamp(0.0, 1.0))
        };
        let least = changes.iter().filter_map(part).fold(1.0, f64::min);
        let credit = c.credit.map(|(stage, all)| (stage, all * least));
        Some(Next { changes, credit })
    }

    /// A step went to the camera.
    pub fn wrote(&mut self) {
        if let Some(c) = &mut self.under_way {
            c.left -= 1;
            if c.left == 0 {
                self.under_way = None;
            }
        }
    }
}

/// Whether the kelvin of a shown camera can go from `now` towards `goal`: a step that would be seen
/// is none.
pub(super) fn kelvin_moves(now: f64, goal: f64) -> bool {
    towards(KELVIN, now, goal) != now
}

/// One step of `key` from `now` to `goal`.
fn towards(key: &str, now: f64, goal: f64) -> f64 {
    let most = match key {
        KELVIN => return whole_kelvin(now, goal, STEP.mired),
        TINT => STEP.tint,
        GAMMA_LUMA => STEP.gamma,
        LIFT_LUMA => STEP.lift,
        SATURATION => STEP.saturation,
        CONTRAST | HUE | LUMA_MIX => STEP.contrast,
        PIVOT => STEP.pivot,
        _ => STEP.other,
    };
    now + (goal - now).clamp(-most, most)
}
