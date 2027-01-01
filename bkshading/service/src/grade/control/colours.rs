//! The white one camera asks for while people move (shading#136). A preacher who walks is brighter and darker
//! every few seconds, so he is never calm, but the colour of his skin stands: on 31.12.2026 the middle of
//! a minute hardly moved for forty minutes. So while the colours are locked, or looked at anew, that
//! middle counts and not the calm.
//!
//! Only the kelvin comes from it. The hue went to and fro more, as another side of the face or another
//! person came, and that is what the tint would follow.

use std::collections::VecDeque;

use super::super::white::Shift;
use crate::skin::propose::{PER_MIRED, PER_TINT};

/// So long a reading counts.
const LAST_MS: u64 = 60_000;
/// The oldest one must be so old, and there must be so many: one a second while a face is found.
const SPAN_MS: u64 = 30_000;
const ENOUGH: usize = 20;
/// So many mireds come nearest to what one unit of tint does.
const PER_UNIT: f64 = (PER_MIRED.0 * PER_TINT.0 + PER_MIRED.1 * PER_TINT.1)
    / (PER_MIRED.0 * PER_MIRED.0 + PER_MIRED.1 * PER_MIRED.1);

/// What the readings asked for in mireds, had the tint been the look's own.
#[derive(Debug, Clone, Default)]
pub(super) struct Colours(VecDeque<(u64, f64)>);

impl Colours {
    pub fn forget(&mut self) {
        self.0.clear();
    }

    pub fn push(&mut self, now: u64, wish: Shift) {
        self.0.push_back((now, wish.mired + PER_UNIT * wish.tint));
    }

    /// The middle of the last readings at `now` for a camera that keeps `tint`; `None` = too few.
    pub fn middle(&mut self, now: u64, tint: f64) -> Option<Shift> {
        self.0.retain(|(at, _)| *at <= now && now - at < LAST_MS);
        let oldest = self.0.front()?.0;
        if now - oldest < SPAN_MS || self.0.len() < ENOUGH {
            return None;
        }
        let mut all: Vec<f64> = self.0.iter().map(|(_, mired)| *mired).collect();
        all.sort_by(f64::total_cmp);
        Some(Shift {
            mired: all[all.len() / 2] - PER_UNIT * tint,
            tint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mired: f64, tint: f64) -> Shift {
        Shift { mired, tint }
    }

    #[test]
    fn the_middle_of_a_minute_counts_once_there_is_enough() {
        let mut colours = Colours::default();
        for second in 0..=70u64 {
            let now = second * 1_000;
            // Every third reading is far off.
            let far = second % 3 == 0;
            colours.push(now, if far { at(90.0, 0.0) } else { at(20.0, 0.0) });
            let enough = (second >= 30).then_some(at(20.0, 0.0));
            assert_eq!(colours.middle(now, 0.0), enough, "{second}");
        }
        assert_eq!(colours.0.len(), 60);
        // Nobody is found for a while, and then all of them are too old.
        assert_eq!(colours.middle(105_000, 0.0), Some(at(20.0, 0.0)));
        assert_eq!(colours.middle(115_000, 0.0), None, "too few");
        assert_eq!(colours.middle(140_000, 0.0), None);
    }

    #[test]
    fn a_few_readings_are_not_enough_and_a_clock_that_stepped_back_starts_again() {
        let mut colours = Colours::default();
        for second in (0..38u64).step_by(2) {
            colours.push(second * 1_000, at(20.0, 0.0));
        }
        assert_eq!(colours.middle(37_000, 0.0), None);
        colours.push(38_000, at(20.0, 0.0));
        assert_eq!(colours.middle(38_000, 0.0), Some(at(20.0, 0.0)));
        assert_eq!(colours.middle(1_000, 0.0), None);
        colours.forget();
        assert_eq!(colours.middle(38_000, 0.0), None);
    }

    #[test]
    fn a_wish_for_tint_counts_by_what_kelvin_can_do_of_it() {
        let asks = |wish: Shift, tint: f64| {
            let mut colours = Colours::default();
            (0..40).for_each(|second| colours.push(second * 1_000, wish));
            colours.middle(39_000, tint).unwrap()
        };
        let more = asks(at(20.0, 10.0), 0.0);
        assert!(
            (more.mired - 25.7).abs() < 0.1 && more.tint == 0.0,
            "{more:?}"
        );
        // A camera that has this tint asks for no more than before.
        let has = asks(at(20.0, 10.0), 10.0);
        assert!(
            (has.mired - 20.0).abs() < 1e-9 && has.tint == 10.0,
            "{has:?}"
        );
    }
}
