//! The saturation and its limit (shading#129): a skin much too strong for the look lowers it soon, good
//! readings raise it late, a hand's value is the most there is.

use bkshading_proto::color::SATURATION_RANGE;
use bkshading_proto::grade::{GradeChange, GradeStatus};
use bkshading_proto::skin::{hue_past, SkinColor, SkinStatus, SKIN_LINE_HUE};

use super::{hold, paled, rounded, Decision, Input, Memory, COLOR_BAND, DARK_FACE, STEP};
use crate::grade::values::{change, same, SATURATION};
use crate::grade::window;
use crate::skin::propose::coloured_light;
use crate::skin::watch::View;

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

impl Memory {
    /// Lowers the limit of the saturation when the skin is much too strong for a while, whatever else
    /// is wrong with the reading: one direction only, so a wrong reading makes a picture a little
    /// paler and never redder.
    pub(super) fn watch_strength(&mut self, i: &Input) {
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
    pub(super) fn own_saturation(&self, i: &Input) -> Option<f64> {
        let own = i.target.corrector.get(SATURATION)?;
        Some(self.hand.map_or(own, |hand| own.min(hand)))
    }

    /// The saturation the picture asks for. A darker picture is a stronger one, so there it is less
    /// than the look's own; for a brighter one it is not raised, a face in the shadow turned red by
    /// that (shading#129).
    pub(super) fn wanted_saturation(&self, i: &Input) -> Option<f64> {
        let (lo, hi) = SATURATION_RANGE;
        let own = i.target.corrector.get(SATURATION)?;
        let dark = rounded(own / paled(i).max(1.0));
        Some(dark.min(self.own_saturation(i)?).clamp(lo, hi))
    }

    /// The same inside the limit.
    pub(super) fn most_saturation(&self, i: &Input) -> Option<f64> {
        let want = self.wanted_saturation(i)?;
        Some(self.limit.map_or(want, |limit| want.min(limit)))
    }

    /// The next step down to the limit. It waits for no calm and for no other stage.
    pub(super) fn down_to_limit(&mut self, i: &Input) -> Option<Decision> {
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

    /// Whether the saturation is above its limit, for a camera that is shown: how far to go.
    pub(super) fn above_limit(&self, i: &Input) -> Option<GradeChange> {
        let (limit, now) = (self.limit?, i.values.get(SATURATION)?);
        let to = limit.max(now - window::WHOLE.saturation);
        (now > limit && !same(SATURATION, now, limit)).then(|| change(SATURATION, now, to))
    }

    /// Lets the limit go up by one small step after a long time of good readings.
    pub(super) fn ease_limit(&mut self, i: &Input) {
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
}

/// Whether a skin is much too strong against the look's `own`, and by its own colour, not a lamp's.
fn too_strong(skin: &SkinColor, own: f64) -> bool {
    skin.saturation > TOO_STRONG * own && hue_past(skin.hue, SKIN_LINE_HUE).abs() <= WARM_HUE
}
