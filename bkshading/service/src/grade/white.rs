//! One white for all cameras on automatic (shading#90), pure: the only place that knows of more
//! than one camera.
//!
//! The skin of one person reads differently on each camera, so cameras that each steer to it end
//! at different whites. The light is one for all of them. So each camera has its look's own kelvin
//! and tint plus one common [`Shift`], and that moves only by what the cameras agree on: the faults
//! of single cameras and faces point to different sides and cancel, a changed light does not.

use std::collections::HashMap;

use super::control::shared;

/// How far a white balance is from the look's own.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shift {
    pub mired: f64,
    pub tint: f64,
}

/// The cameras must agree on so much before all of them move: about 280 K, as for one camera.
const START: Shift = Shift {
    mired: 12.0,
    tint: 5.0,
};
/// A wish older than this no longer counts: the camera sees no calm face now.
const FRESH_MS: u64 = 5_000;

#[derive(Debug, Clone, Default)]
pub struct White {
    common: Option<Shift>,
    /// What would make the skin right that a camera sees, and when it said so.
    wishes: HashMap<String, (Shift, u64)>,
}

/// The part all of `shifts` have in common, each axis by itself.
fn agreed(shifts: &[Shift]) -> Shift {
    let Some((first, rest)) = shifts.split_first() else {
        return Shift::default();
    };
    Shift {
        mired: shared(first.mired, rest.iter().map(|s| s.mired)),
        tint: shared(first.tint, rest.iter().map(|s| s.tint)),
    }
}

impl White {
    pub fn wish(&mut self, id: &str, shift: Shift, now: u64) {
        self.wishes.insert(id.to_string(), (shift, now));
    }

    /// The light is another one: what the cameras asked for before counts no more.
    pub fn another_light(&mut self) {
        self.wishes.clear();
    }

    /// The shift for all cameras of `group`, those on automatic, with where each is now (`None` =
    /// it does not say). `None` for a camera that is alone: it steers by its own picture. One
    /// camera of several is no witness for the others, so then nothing moves. While
    /// it is `locked` it says where they would go, and keeps where they are: what was asked for in the
    /// light before is not made up for later.
    pub fn common(
        &mut self,
        group: &[(String, Option<Shift>)],
        locked: bool,
        now: u64,
    ) -> Option<Shift> {
        if group.len() < 2 {
            self.common = None;
            return None;
        }
        // After a start of the service, or with a new camera, from where they already are.
        let common = *self.common.get_or_insert_with(|| {
            let known: Vec<Shift> = group.iter().filter_map(|g| g.1).collect();
            agreed(&known)
        });
        let fresh = |at: u64| at <= now && now - at <= FRESH_MS;
        let wishes: Vec<Shift> = group
            .iter()
            .filter_map(|(id, _)| self.wishes.get(id))
            .filter(|w| fresh(w.1))
            .map(|w| w.0)
            .collect();
        if wishes.len() >= 2 {
            let to = agreed(&wishes);
            if (to.mired - common.mired).abs() >= START.mired
                || (to.tint - common.tint).abs() >= START.tint
            {
                if locked {
                    return Some(to);
                }
                tracing::info!(from = ?common, ?to, cameras = wishes.len(), "grader: the common white moves");
                self.common = Some(to);
            }
        }
        self.common
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mired: f64) -> Shift {
        Shift { mired, tint: 0.0 }
    }

    fn group(shifts: [f64; 3]) -> Vec<(String, Option<Shift>)> {
        let named = |(i, s)| (format!("cam{i}"), Some(at(s)));
        shifts.into_iter().enumerate().map(named).collect()
    }

    #[test]
    fn it_moves_only_by_what_all_agree_on() {
        for (wishes, to) in [
            ([-30.0, 20.0, -5.0], 0.0),
            ([-30.0, -20.0, -25.0], -20.0),
            ([-30.0, -20.0, 0.0], 0.0),
            // Too little to be seen.
            ([-11.0, -30.0, -30.0], 0.0),
        ] {
            let mut white = White::default();
            for (i, w) in wishes.into_iter().enumerate() {
                white.wish(&format!("cam{i}"), at(w), 1_000);
            }
            let common = white.common(&group([0.0; 3]), false, 2_000);
            assert_eq!(common, Some(at(to)), "{wishes:?}");
        }
    }

    #[test]
    fn one_witness_or_old_ones_move_nothing_and_a_camera_alone_has_no_common_white() {
        let mut white = White::default();
        white.wish("cam0", at(-30.0), 10_000);
        white.wish("cam1", at(-30.0), 1_000);
        assert_eq!(white.common(&group([0.0; 3]), false, 10_000), Some(at(0.0)));
        assert_eq!(white.common(&group([0.0; 3])[..1], false, 10_000), None);
    }

    #[test]
    fn while_locked_it_says_where_they_would_go_and_makes_up_for_nothing() {
        let mut white = White::default();
        white.wish("cam0", at(-30.0), 1_000);
        white.wish("cam1", at(-20.0), 1_000);
        assert_eq!(white.common(&group([0.0; 3]), true, 1_000), Some(at(-20.0)));
        white.another_light();
        assert_eq!(white.common(&group([0.0; 3]), false, 1_000), Some(at(0.0)));
    }

    #[test]
    fn after_a_restart_it_begins_where_the_cameras_are() {
        let mut white = White::default();
        assert_eq!(
            white.common(&group([-22.0, -20.0, -21.0]), false, 0),
            Some(at(-20.0))
        );
        let mut apart = White::default();
        assert_eq!(
            apart.common(&group([-22.0, 9.0, 0.0]), false, 0),
            Some(at(0.0))
        );
    }
}
