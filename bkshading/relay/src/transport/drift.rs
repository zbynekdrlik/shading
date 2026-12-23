//! Camera values changed OUTSIDE shading (shading#46). Pure: no IO, the read time is passed in.
//!
//! 12.12.2026 (SNV, cam6): the iris went back from f/4.0 to f/3.7 and ISO from 1250 to 1000 with
//! no relay write in between; the relay's journal had nothing, the panel just "jumped". The
//! session keeps one [`DriftTracker`]: every plain read is compared with the BASELINE (the relay's
//! last write read-back or last read), and a value that moved is an outside change, logged at
//! WARN and kept in [`RelayState::outside_changes`](bkshading_proto::wire::RelayState).
//!
//! The rules the session follows (`transport.rs`):
//! - a plain read ([`DriftTracker::observe`]) compares and re-bases;
//! - a write's read-back ([`DriftTracker::rebase`]) only re-bases: the relay moved the values;
//! - a read while a write is in flight is neither (the relay's own half-done write);
//! - a failed write [`DriftTracker::forget`]s the baseline (the camera may hold part of it);
//! - a read-back that cannot have seen a value settle drops that value's baseline
//!   ([`Unsettled`]): the next plain read takes it quietly;
//! - an f-number that moved while the zoom did is the lens, not a hand (shading#97).

use std::collections::VecDeque;
use std::time::Instant;

use bkshading_proto::read::iris_moved;
use bkshading_proto::wire::{OutsideChange, ShadingParams, OUTSIDE_CHANGES_MAX};

/// The watched values, in [`DriftTracker`]'s slot order. ND and gain are not read by the relay.
pub const DRIFT_KEYS: [&str; 5] = ["aperture", "iso", "shutter", "kelvin", "tint"];

/// The f-number is kept at two decimals (`apertureAv` round-trips through `2 log2 f`) and
/// compared with the relay's own iris tolerance ([`iris_moved`], 0.05): a real lens step is >= 0.1.
const APERTURE_DECIMALS: f64 = 100.0;

/// The values a write's read-back may have read before they settled on the camera (shading#46).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Unsettled {
    /// The iris may still travel: an iris press (its walk can end on an unagreed read or a probe
    /// the iris follows late), or an absolute iris write read back without the iris wait.
    pub aperture: bool,
    /// An auto white balance settles after its PUT answered: kelvin and tint.
    pub white_balance: bool,
    /// A frame-rate write: in shutter-angle mode the denominator follows the new rate.
    pub shutter: bool,
}

/// The watched values of one read, `None` where the camera did not report it.
pub fn drift_values(p: &ShadingParams) -> [Option<f64>; 5] {
    let aperture = p
        .aperture_av
        .filter(|av| av.is_finite())
        .map(|av| (2f64.powf(av / 2.0) * APERTURE_DECIMALS).round() / APERTURE_DECIMALS);
    [
        aperture,
        p.iso.map(|v| v as f64),
        p.shutter.map(|v| v as f64),
        p.kelvin.map(|v| v as f64),
        p.tint.map(|v| v as f64),
    ]
}

/// Whether two reads of watched value `i` differ: the aperture within the iris tolerance is the
/// same stop.
fn differs(i: usize, before: f64, now: f64) -> bool {
    if i == 0 {
        iris_moved(Some(before), Some(now)) == Some(true)
    } else {
        before != now
    }
}

/// The baseline of the watched values and the last outside changes (each with the monotonic
/// instant it was seen, for its age).
#[derive(Debug, Default, Clone)]
pub struct DriftTracker {
    base: [Option<f64>; 5],
    /// The last focal length a read reported.
    focal: Option<i64>,
    /// The zoom moved in the last read. The iris is read before the zoom, so the end of a zoom can
    /// show in the f-number one read later.
    zoomed: bool,
    changes: VecDeque<(OutsideChange, Instant)>,
}

impl DriftTracker {
    /// A plain read: every value that differs from its baseline is an outside change (returned,
    /// newest last, and kept); then the read becomes the baseline. A value the read does not
    /// report keeps its baseline, so a change made while the camera was offline (USB-C out) is
    /// reported when it is back.
    /// An aperture within the tolerance keeps its baseline, so a slow creep still adds up.
    pub fn observe(&mut self, p: &ShadingParams, at_ms: u64, now: Instant) -> Vec<OutsideChange> {
        let zooms = p.focal_mm.is_some() && self.focal.is_some() && p.focal_mm != self.focal;
        if zooms || self.zoomed {
            self.base[0] = None;
        }
        self.zoomed = zooms;
        self.focal = p.focal_mm.or(self.focal);
        let mut found = Vec::new();
        for (i, value) in drift_values(p).into_iter().enumerate() {
            let Some(value) = value else { continue };
            match self.base[i] {
                Some(before) if differs(i, before, value) => {
                    found.push(OutsideChange {
                        key: DRIFT_KEYS[i].to_string(),
                        from: before,
                        to: value,
                        at_ms,
                        age_ms: Some(0),
                    });
                    self.base[i] = Some(value);
                }
                Some(_) => {}
                None => self.base[i] = Some(value),
            }
        }
        for c in &found {
            if self.changes.len() == OUTSIDE_CHANGES_MAX {
                self.changes.pop_front();
            }
            self.changes.push_back((c.clone(), now));
        }
        found
    }

    /// A write's read-back: the read becomes the baseline, nothing is reported. A value the
    /// read-back did not report, or one it may have read before it settled (`unsettled`), has no
    /// baseline, so the next plain read takes it quietly.
    pub fn rebase(&mut self, p: &ShadingParams, unsettled: Unsettled) {
        self.base = drift_values(p);
        if unsettled.aperture {
            self.base[0] = None;
        }
        if unsettled.shutter {
            self.base[2] = None;
        }
        if unsettled.white_balance {
            self.base[3] = None;
            self.base[4] = None;
        }
    }

    /// A write failed part-way: the camera may hold part of it, so no value has a baseline.
    pub fn forget(&mut self) {
        self.base = [None; 5];
    }

    /// The kept outside changes, oldest first, each with its age at `now`.
    pub fn changes(&self, now: Instant) -> Vec<OutsideChange> {
        self.changes
            .iter()
            .map(|(c, seen)| OutsideChange {
                age_ms: Some(now.saturating_duration_since(*seen).as_millis() as u64),
                ..c.clone()
            })
            .collect()
    }
}

/// The WARN line's value text: an integer as such, the f-number with its decimals.
pub fn drift_value_text(key: &str, v: f64) -> String {
    if key == "aperture" {
        format!("f/{v}")
    } else {
        format!("{}", v as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;
    use std::time::Duration;

    const IRIS: Unsettled = Unsettled {
        aperture: true,
        white_balance: false,
        shutter: false,
    };

    /// One fixed instant, so `ageMs` is 0 unless a test moves the clock.
    fn t0() -> Instant {
        static T: OnceLock<Instant> = OnceLock::new();
        *T.get_or_init(Instant::now)
    }

    fn params(f: Option<f64>, iso: Option<i64>, shutter: Option<i64>) -> ShadingParams {
        ShadingParams {
            aperture_av: f.map(|f: f64| 2.0 * f.log2()),
            iso,
            shutter,
            kelvin: Some(5600),
            tint: Some(0),
            ..Default::default()
        }
    }

    #[test]
    fn the_first_read_is_only_the_baseline_46() {
        let mut t = DriftTracker::default();
        assert!(t
            .observe(&params(Some(4.0), Some(1250), Some(100)), 1, t0())
            .is_empty());
        assert!(t.changes(t0()).is_empty());
    }

    #[test]
    fn a_read_that_differs_with_no_write_is_an_outside_change_46() {
        // 12.12. cam6: landed f/4.0 at 18:35:48, read f/3.7 at 18:35:57 with zero PUTs; ISO
        // 1250 -> 1000 at 18:36:01.
        let mut t = DriftTracker::default();
        t.rebase(
            &params(Some(4.0), Some(1250), Some(100)),
            Unsettled::default(),
        );
        let found = t.observe(&params(Some(3.7), Some(1000), Some(100)), 1_000, t0());
        let keys: Vec<_> = found
            .iter()
            .map(|c| (c.key.as_str(), c.from, c.to, c.at_ms))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("aperture", 4.0, 3.7, 1_000),
                ("iso", 1250.0, 1000.0, 1_000)
            ]
        );
        assert_eq!(t.changes(t0()), found, "age 0 at the read");
        // The new value is the baseline: the same read again is no change.
        assert!(t
            .observe(&params(Some(3.7), Some(1000), Some(100)), 2_000, t0())
            .is_empty());
        assert_eq!(t.changes(t0()).len(), 2);
    }

    #[test]
    fn a_write_read_back_rebases_without_a_change_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(Some(4.0), Some(1250), Some(100)), 1, t0());
        t.rebase(
            &params(Some(4.4), Some(1600), Some(50)),
            Unsettled::default(),
        );
        assert!(t
            .observe(&params(Some(4.4), Some(1600), Some(50)), 2, t0())
            .is_empty());
        assert!(t.changes(t0()).is_empty());
    }

    #[test]
    fn an_unsettled_iris_read_back_does_not_flag_the_landing_46() {
        let mut t = DriftTracker::default();
        t.rebase(&params(Some(4.2), Some(800), Some(50)), IRIS);
        // The iris finished travelling after the read-back: no outside change.
        assert!(t
            .observe(&params(Some(4.4), Some(800), Some(50)), 2, t0())
            .is_empty());
        // From now on it is watched again.
        let found = t.observe(&params(Some(3.7), Some(800), Some(50)), 3, t0());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "aperture");
    }

    #[test]
    fn a_value_missing_from_a_read_back_has_no_baseline_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(Some(4.0), Some(1250), Some(100)), 1, t0());
        t.rebase(&params(Some(4.0), None, Some(100)), Unsettled::default());
        assert!(t
            .observe(&params(Some(4.0), Some(1600), Some(100)), 2, t0())
            .is_empty());
    }

    #[test]
    fn an_offline_read_keeps_the_baseline_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(Some(4.0), Some(1250), Some(100)), 1, t0());
        assert!(t.observe(&ShadingParams::default(), 2, t0()).is_empty());
        let found = t.observe(&params(Some(4.0), Some(1250), Some(60)), 3, t0());
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].from, found[0].to), (100.0, 60.0));
    }

    #[test]
    fn forget_drops_every_baseline_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(Some(4.0), Some(1250), Some(100)), 1, t0());
        t.forget();
        assert!(t
            .observe(&params(Some(2.8), Some(400), Some(50)), 2, t0())
            .is_empty());
    }

    #[test]
    fn the_same_f_stop_through_av_is_no_change_46() {
        let mut t = DriftTracker::default();
        let av = 2.0 * 3.7f64.log2();
        let a = ShadingParams {
            aperture_av: Some(av),
            ..Default::default()
        };
        let b = ShadingParams {
            aperture_av: Some(av + 1e-9),
            ..Default::default()
        };
        t.observe(&a, 1, t0());
        assert!(t.observe(&b, 2, t0()).is_empty());
    }

    #[test]
    fn only_the_last_changes_are_kept_46() {
        let mut t = DriftTracker::default();
        for i in 0..(OUTSIDE_CHANGES_MAX as i64 + 5) {
            t.observe(&params(None, Some(100 + i), None), i as u64, t0());
        }
        let kept = t.changes(t0());
        assert_eq!(kept.len(), OUTSIDE_CHANGES_MAX);
        assert_eq!(
            kept.last().unwrap().to,
            (100 + OUTSIDE_CHANGES_MAX as i64 + 4) as f64
        );
        assert!(kept.windows(2).all(|w| w[0].at_ms < w[1].at_ms));
    }

    #[test]
    fn an_aperture_within_the_iris_tolerance_is_no_change_but_a_creep_adds_up_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(Some(4.0), None, None), 1, t0());
        assert!(t
            .observe(&params(Some(4.01), None, None), 2, t0())
            .is_empty());
        assert!(t
            .observe(&params(Some(4.04), None, None), 3, t0())
            .is_empty());
        // The baseline stayed 4.0, so 4.06 is a change from 4.0.
        let found = t.observe(&params(Some(4.06), None, None), 4, t0());
        assert_eq!((found[0].from, found[0].to), (4.0, 4.06));
    }

    #[test]
    fn an_unsettled_white_balance_or_shutter_drops_only_those_baselines_46() {
        let p = |k: i64, tint: i64, shutter: i64| ShadingParams {
            aperture_av: Some(4.0),
            iso: Some(800),
            shutter: Some(shutter),
            kelvin: Some(k),
            tint: Some(tint),
            ..Default::default()
        };
        let mut t = DriftTracker::default();
        let wb = Unsettled {
            white_balance: true,
            ..Default::default()
        };
        t.rebase(&p(5600, 0, 50), wb);
        // Auto WB landed after the read-back: kelvin and tint taken quietly.
        assert!(t.observe(&p(4300, 2, 50), 1, t0()).is_empty());
        let shutter = Unsettled {
            shutter: true,
            ..Default::default()
        };
        t.rebase(&p(4300, 2, 50), shutter);
        assert!(t.observe(&p(4300, 2, 60), 2, t0()).is_empty());
        // The ISO kept its baseline through both.
        let found = t.observe(&p(4300, 2, 60), 3, t0());
        assert!(found.is_empty());
        t.rebase(&p(4300, 2, 60), shutter);
        let found = t.observe(
            &ShadingParams {
                iso: Some(1600),
                ..p(4300, 2, 60)
            },
            4,
            t0(),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "iso");
    }

    #[test]
    fn the_age_is_counted_on_the_monotonic_clock_46() {
        let mut t = DriftTracker::default();
        t.observe(&params(None, Some(800), None), 1, t0());
        t.observe(&params(None, Some(1600), None), 0, t0());
        let later = t0() + Duration::from_millis(90_000);
        let c = t.changes(later);
        assert_eq!(c[0].age_ms, Some(90_000));
        // at_ms 0 = a relay wall clock before NTP: the age does not depend on it.
        assert_eq!(c[0].at_ms, 0);
    }

    #[test]
    fn the_value_text_names_the_f_number_46() {
        assert_eq!(drift_value_text("aperture", 3.7), "f/3.7");
        assert_eq!(drift_value_text("iso", 1250.0), "1250");
    }
}
