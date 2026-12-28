//! How the BLE session judges the camera's reports of the relay's writes and when it asks for a
//! reconnect-dump (shading#45 lines e, e2). Split from `ble.rs` (its size budget): these are
//! `LinkState`'s write-resolution rules and the pure `dump_due`.
//!
//! Live cam4-shading 18.12.2026 (v0.2.35): the camera reports an aperture write's result over the
//! open link within 46-225 ms, and that FIRST report can still carry the f-number from before the
//! move. So a report of the aperture's start stop is trusted only from a dump that began after the
//! write or after [`BleTiming::iris_settle`]; earlier the write stays pending (`Pending.early`) and
//! either another stop resolves it or [`LinkState::settle_early_aperture`] does after the settle.

use std::time::{Duration, Instant};

use bkshading_proto::ccp::{params, Param, Value};

use super::{BleTiming, LinkState};

/// Colour writes without a pause (a drag, the exposure ride) hold every reconnect off for this many
/// periods; then one goes anyway, or nothing would ever be confirmed (shading#83).
pub(super) const COLOR_HOLDS_PERIODS: u32 = 4;

impl LinkState {
    /// An aperture step ended where it started (`dir`, the f-number `before`): one such step is an
    /// end candidate, a second the same way at the same stop learns the end (one alone may be a
    /// write the camera ignored for another reason).
    fn step_did_not_move(&mut self, dir: i64, before: f64, age_ms: u64) {
        let centi = (before * 100.0).round() as i64;
        let focal = self.focal();
        if self.end_candidate == Some((focal, centi, dir)) {
            self.end_candidate = None;
            self.lens.note_end(focal, before, dir);
            tracing::info!(
                dir, at = before, focal_mm = ?focal, age_ms,
                "a second aperture step did not move the iris: that end of the lens, learned"
            );
        } else {
            self.end_candidate = Some((focal, centi, dir));
            tracing::info!(
                dir, at = before, focal_mm = ?focal, age_ms,
                "the aperture step did not move the iris: a lens end if the next step that way does not either"
            );
        }
    }

    /// A report of a written parameter: confirms the write, or tells that the camera did not
    /// take it (the drift tracker then shows it as an outside change from the written value). A
    /// report of the aperture's start stop that came too early to tell keeps the write pending
    /// (`Pending.early`) unless `settled` (the iris settle passed, [`Self::settle_early_aperture`]).
    pub(super) fn resolve_pending(&mut self, p: Param, got: &Value, settled: bool) {
        let Some(mut w) = self.pending.remove(&p) else {
            return;
        };
        let age = w.at.elapsed();
        let age_ms = age.as_millis() as u64;
        let reported_f = match got {
            Value::Fixed16(av) if p == params::APERTURE_FSTOP => {
                av.first().map(|a| 2f64.powf(a / 2.0))
            }
            _ => None,
        };
        let centi = |f: f64| (f * 100.0).round() as i64;
        let at_start = reported_f
            .zip(w.from)
            .is_some_and(|(f, from)| centi(f) == centi(from));
        if at_start && !settled {
            let dump_after_write = self.dump.as_ref().is_some_and(|d| d.since > w.at);
            if !dump_after_write && age < self.iris_settle {
                tracing::debug!(
                    param = %p, from = ?w.from, age_ms,
                    "an early aperture report shows the stop before the write: waiting for the iris to land"
                );
                w.early.get_or_insert_with(Instant::now);
                self.pending.insert(p, w);
                return;
            }
        }
        // How long after an early report of the start stop this one came (the live check of the
        // 1 s settle: a landing later than it would have been judged "did not move").
        let after_early_ms = w
            .early
            .map(|e| e.elapsed().as_millis() as u64)
            .filter(|_| !settled);
        if let (Some((dir, before)), Some(f)) = (w.step, reported_f) {
            if centi(f) == centi(before) {
                self.step_did_not_move(dir, before, age_ms);
            } else {
                self.end_candidate = None;
            }
        }
        match &w.wrote {
            None => {
                tracing::info!(param = %p, camera = ?got, age_ms, after_early_ms, "camera reports the result of the relay's Bluetooth write")
            }
            Some(v) if same_value(v, got) => {
                tracing::info!(param = %p, value = ?got, age_ms, after_early_ms, "Bluetooth write confirmed by the camera")
            }
            Some(v) if p == params::APERTURE_FSTOP => {
                // The camera snaps an aperture to the lens's own step.
                tracing::info!(param = %p, wrote = ?v, camera = ?got, age_ms, after_early_ms, "camera put the aperture on the lens's own step")
            }
            Some(v) => tracing::warn!(
                param = %p, wrote = ?v, camera = ?got, age_ms,
                "the camera reports another value than the relay's Bluetooth write (not applied, \
                 or another controller changed it since)"
            ),
        }
    }

    /// An aperture write whose early report showed its start stop, and no other stop since: the
    /// iris had [`BleTiming::iris_settle`] to travel, so the camera's value stands (a step that did
    /// not move, an absolute write the lens did not follow).
    pub(super) fn settle_early_aperture(&mut self, now: Instant, t: &BleTiming) {
        let p = params::APERTURE_FSTOP;
        let due = self.pending.get(&p).is_some_and(|w| {
            w.early.is_some() && now.saturating_duration_since(w.at) >= t.iris_settle
        });
        if !due {
            return;
        }
        if let Some(got) = self.model.get(p).cloned() {
            tracing::debug!(param = %p, "no other aperture stop within the iris settle");
            self.resolve_pending(p, &got, true);
        }
    }

    /// Drops written values no report confirmed within `pending_max` OF THE REQUEST covering them
    /// (the last request, asked after the write): a write the operator's burst kept from its
    /// confirm-reconnect stays until one was asked for and had its time (reviews of shading#45
    /// line e2), so it is never "never reported" without a dump, nor while that dump runs.
    pub(super) fn expire_pending(&mut self, now: Instant, t: &BleTiming) {
        let last_request = self.last_request;
        let expired: Vec<Param> = self
            .pending
            .iter()
            .filter(|(_, w)| {
                last_request
                    .is_some_and(|r| r >= w.at && now.saturating_duration_since(r) >= t.pending_max)
            })
            .map(|(p, _)| *p)
            .collect();
        for p in expired {
            if let Some(w) = self.pending.remove(&p) {
                tracing::warn!(param = %p, wrote = ?w.wrote, "the camera never reported the relay's Bluetooth write");
            }
        }
    }
}

/// Whether the camera's report holds the written value: every written element equal (a fixed16
/// within one 5.11 step; a Kelvin written alone compares only the Kelvin). Pure.
fn same_value(wrote: &Value, got: &Value) -> bool {
    match (wrote, got) {
        (Value::Fixed16(a), Value::Fixed16(b)) => {
            b.len() >= a.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1.0 / 2048.0)
        }
        (Value::I16(a), Value::I16(b)) => b.len() >= a.len() && b[..a.len()] == a[..],
        (Value::I32(a), Value::I32(b)) => b.len() >= a.len() && b[..a.len()] == a[..],
        (a, b) => a == b,
    }
}

/// Which reconnect-dump is due, if any (pure over the state): none while a reconnect, a dump or a
/// write is in progress or the link is down, and none within `after_write` of the last write (a
/// burst of presses is never held behind a reconnect, shading#45 line e2); else after a write burst
/// the camera did not report, after a link up that brought no values, or periodically.
///
/// Residual (review of line e2): a write the camera never reports (WB; ISO/shutter unverified)
/// still gets its ~7.5 s confirm-reconnect `after_write` (10 s) after the last press, and the
/// periodic one comes 45 s after the last dump once the writes are quiet: a press landing in either
/// waits for the link, logged with the reconnect's reason (`BleSession::wait_for_link`).
/// Known (review round 2): a second aperture write sent while the first is `early` inherits the
/// first's `from`, so the first's landing also resolves the second; for a step that only clears
/// the end candidate (the next report or dump shows the true stop).
pub(super) fn dump_due(s: &LinkState, now: Instant, t: &BleTiming) -> Option<&'static str> {
    if !s.connected || s.refresh.is_some() || s.dump.is_some() || s.writing || s.writing_color {
        return None;
    }
    let since = |at: Option<Instant>| at.map(|a| now.saturating_duration_since(a));
    // The last reconnect asked for, or the link up when none was (a link up brings a dump).
    let last_dump = match (s.last_request, s.up_at) {
        (Some(r), Some(u)) => Some(r.max(u)),
        (r, u) => r.or(u),
    };
    let quiet = since(last_dump).unwrap_or(Duration::MAX);
    let writes_quiet = since(s.last_write).is_none_or(|d| d >= t.after_write)
        && (since(s.last_color_write).is_none_or(|d| d >= t.after_write)
            || quiet >= t.periodic.saturating_mul(COLOR_HOLDS_PERIODS));
    // A write since the last request the camera has not reported at all (an early aperture report
    // is a report: `settle_early_aperture` judges it, no reconnect needed). A colour write asks for
    // none (shading#83): the next exposure press would wait for it. The periodic one confirms it.
    let unreported = s.pending.iter().any(|(p, w)| {
        p.category != params::COLOR_GROUP
            && w.early.is_none()
            && s.last_request.is_none_or(|r| w.at >= r)
    });
    if s.write_since_request
        && writes_quiet
        && unreported
        && since(last_dump).is_none_or(|d| d >= t.min_reconnect_gap)
    {
        return Some("confirm the relay's writes");
    }
    if !s.has_state() && quiet >= t.no_state_retry {
        return Some("the link came up with no state");
    }
    if quiet >= t.periodic && writes_quiet {
        return Some("periodic");
    }
    None
}
