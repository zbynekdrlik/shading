//! The Bluetooth LE transport (shading#45; owner exception 14.12.2026, the gimbal handheld only):
//! the camera's USB-C belongs to the gimbal, so the relay drives the camera over BLE with the
//! Blackmagic Camera Control Protocol.
//!
//! [`BleSession`] plays the role [`super::CameraSession`] plays for REST: `detect`, `read_state`
//! and `submit` behind the same HTTP API, the same `RelayState`, the same not-applied semantics and
//! the same outside-change tracking ([`super::DriftTracker`]). The radio sits behind the
//! [`BleLink`] trait (`bluez.rs` is the real one, on `bluer`); the link pushes what the camera
//! notifies into a [`BleSink`]. Tests drive the session with an in-process fake link.
//!
//! What the live Pocket 4K does (shading#45 comments 7700327131, 7701821769) and how the session
//! follows it:
//! - it sends its whole state (op 2) only on a NEW connection, so a fresh state dump is a real
//!   reconnect ([`BleLink::request_state`]); [`BleSession::maintain`] decides when (after a write
//!   burst, periodically, after a link up with no values);
//! - it never echoes the relay's own writes, so a SET puts the written values into the model at
//!   once ("written, unconfirmed") and answers without waiting; the next dump confirms them, and a
//!   value the camera did not take reads as an outside change from the written value;
//! - it pushes changes made by another controller (REST, its menu), so those show unasked.
//!
//! A read is the last value per parameter ([`BleModel`]): no polling, no read floor.
//!
//! shading#45 line (e), live cam4-shading 18.12.2026:
//! - the lens's ends are LEARNED, as the REST relay learns them ([`super::LensMemory`]): BLE gives
//!   no lens range (0.3's ends are unverified, `fNumberChoices` is the body's list), so two
//!   aperture steps the same way whose confirming reports show the same f-number found that end
//!   (one alone may be a write the camera ignored for another reason). `irisRangePos`
//!   then reads 0 / 1 there (the panel's min/max), and a further step toward it writes nothing
//!   (`notApplied: apertureStep`, `lens-end`);
//! - a SET waits only for a link that is UP, never for a state dump to go quiet (the camera keeps
//!   sending packets after its dump: the wait ran into its 8 s bound on every press). While a dump
//!   is open, its FIRST report of a parameter the relay wrote after that dump started is not
//!   applied: it is the camera's value from before the write (the camera never echoes a write); a
//!   later report of it is another controller's push and is applied.
//!
//! shading#45 line (e2), live cam4-shading 18.12.2026 (v0.2.35): the confirm-reconnect after each
//! write (~7.5 s) held the next press (`waited_ms=5513`), although the camera reports an aperture
//! write's result over the open link within 46-225 ms. So a reconnect confirms only a write the
//! camera has NOT reported, and no reconnect starts within [`BleTiming::after_write`] of a write.
//! The first report after an aperture step can still carry the f-number from before the move: a
//! report of the start stop counts as "did not move" only from a dump that began after the write
//! or after [`BleTiming::iris_settle`]; earlier, the step waits for the landing report.

#[cfg(all(feature = "ble", target_os = "linux"))]
pub mod bluez;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use bkshading_proto::ble_read::{
    ble_fnumber_grid, ble_fps_supported, ble_has_shading_state, ble_params_and_caps,
    plan_ble_writes, BleModel, BleWrite, BleWriteBasis,
};
use bkshading_proto::ccp::{self, decode_all, params, Param, Value};
use bkshading_proto::read::not_applied_keys;
use bkshading_proto::wire::{
    summarize_set_request, NotAppliedReason, OfflineReason, RelayState, SetRequest, ShadingParams,
};

use super::drift::{self, DriftTracker, Unsettled};
use super::reads::wall_clock_ms;
use super::ApplyOutcome;
use super::{FocalKey, LensMemory};

/// When the relay asks the camera for a fresh state dump (shading#45, live test comment
/// 7701821769). The camera sends its whole state ONLY on a NEW connection (a re-subscribe on a live
/// link sends nothing) and never echoes the relay's own writes, so a dump = a real reconnect, and a
/// write stands in the model as "written, unconfirmed" until the next dump. Changes made by another
/// controller (REST, the camera's menu) the camera pushes on its own.
#[derive(Debug, Clone, Copy)]
pub struct BleTiming {
    /// A reconnect-dump this long after the last write of a burst confirms the written values the
    /// camera did not report; no reconnect of any kind starts sooner after a write (an operator's
    /// presses are never held behind one, shading#45 line e2).
    pub after_write: Duration,
    /// A reconnect-dump this long after the last one when nothing asked for one.
    pub periodic: Duration,
    /// A link up that brought no values (the camera sent no dump) is redone after this long.
    pub no_state_retry: Duration,
    /// A dump is complete after this long without a packet.
    pub dump_quiet: Duration,
    /// A dump is over this long after its link up even when the camera never goes quiet (it keeps
    /// sending packets after its dump): the confirming and periodic reconnects wait for its end.
    pub dump_max: Duration,
    /// A link up with no packet at all within this long logs "no state dump".
    pub dump_absent: Duration,
    /// The after-write reconnect-dump comes at most once per this long (an operator pressing every
    /// few seconds must not reconnect the weak radio on every burst; each SET in a reconnect waits).
    pub min_reconnect_gap: Duration,
    /// A reconnect not back within this long: the camera is offline (values dropped). Only a
    /// backstop: a failed connect attempt reports the link lost at once. Above the BlueZ link's
    /// summed bounds (two disconnects 2x5 s + connect 20 s + services 15 s = 45 s); a reconnect
    /// slower than that is declared offline first and comes back online at its link up.
    pub refresh_stale: Duration,
    /// How long a SET waits for a reconnect in progress (the link is down meanwhile) before it
    /// gives up. A state dump in progress is never waited for (shading#45 line e).
    pub write_wait: Duration,
    /// A written value no report confirmed within this long is logged "never confirmed".
    pub pending_max: Duration,
    /// An aperture step's report of the stop it started from counts as "the iris did not move"
    /// only this long after the write (or from a dump that began after it): an earlier one may be
    /// the camera's value from before the move (live: age_ms=46, the iris then landed elsewhere).
    pub iris_settle: Duration,
}

impl Default for BleTiming {
    fn default() -> Self {
        BleTiming {
            after_write: Duration::from_millis(BLE_DUMP_AFTER_WRITE_MS),
            periodic: Duration::from_millis(BLE_DUMP_PERIOD_MS),
            no_state_retry: Duration::from_millis(10_000),
            dump_quiet: Duration::from_millis(BLE_DUMP_QUIET_MS),
            dump_max: Duration::from_millis(BLE_DUMP_MAX_MS),
            dump_absent: Duration::from_millis(5_000),
            min_reconnect_gap: Duration::from_millis(10_000),
            refresh_stale: Duration::from_millis(60_000),
            write_wait: Duration::from_millis(BLE_WRITE_WAIT_MS),
            pending_max: Duration::from_millis(2 * BLE_DUMP_PERIOD_MS),
            iris_settle: Duration::from_millis(BLE_IRIS_SETTLE_MS),
        }
    }
}

/// The reconnect-dump after a write burst settles (an operator presses several times in a row,
/// a few seconds apart: live cam4 18.12.2026, shading#45 line e2; 2 s until v0.2.35 put a ~7.5 s
/// reconnect between two presses). Only for writes the camera did not report.
pub const BLE_DUMP_AFTER_WRITE_MS: u64 = 10_000;
/// How long an aperture step's iris may travel before a report of its start stop means "did not
/// move" (the REST relay measured the iris landing within <= 340 ms; shading#45 line e2).
pub const BLE_IRIS_SETTLE_MS: u64 = 1_000;
/// The periodic reconnect-dump. Outside changes arrive by push; this only re-reads everything.
pub const BLE_DUMP_PERIOD_MS: u64 = 45_000;
/// A dump is complete after this much quiet. Until then a report of a value the relay wrote after
/// the dump started is dropped, so a dump packet the camera generated before the write never
/// overwrites the written value (a SET does not wait for the quiet, shading#45 line e).
pub const BLE_DUMP_QUIET_MS: u64 = 150;
/// A dump is over this long after its link up, quiet or not (shading#45 line e review: the live
/// camera keeps sending packets after its dump, so quiet alone may never end the watch, and while it
/// is open no reconnect may start). A whole dump is a few dozen packets, far inside it.
pub const BLE_DUMP_MAX_MS: u64 = 2_000;
/// A SET's wait for a reconnect in progress; under the service's 10 s write client.
pub const BLE_WRITE_WAIT_MS: u64 = 8_000;

/// A write that could not reach the camera over BLE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BleLinkError {
    /// No BLE connection to the camera (off, out of range, not paired): nothing was written.
    NotConnected,
    /// The connection is up but the write failed (the GATT write was refused or timed out).
    Write(String),
    /// The link dropped after part of the writes went out (the camera may hold them).
    LostAfterWrite,
}

impl fmt::Display for BleLinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BleLinkError::NotConnected => f.write_str(
                "camera offline: no Bluetooth connection to the camera, nothing written",
            ),
            BleLinkError::Write(e) => write!(f, "Bluetooth write to the camera failed: {e}"),
            BleLinkError::LostAfterWrite => f.write_str(
                "camera offline: the Bluetooth link dropped after part of the write went out (the \
                 camera may hold it)",
            ),
        }
    }
}

impl std::error::Error for BleLinkError {}

/// The radio. Blocking (the session runs in `spawn_blocking`, like the REST client).
pub trait BleLink: Send + Sync {
    /// Writes one Camera Control packet to the Outgoing characteristic.
    fn write_control(&self, packet: &[u8]) -> std::result::Result<(), BleLinkError>;
    /// Asks the camera for a fresh dump of its whole state: the link RECONNECTS (the camera sends
    /// its state only on a new connection; a re-subscribe on a live link sends nothing, live
    /// comment 7701821769). Returns at once. The link does not report the planned drop
    /// ([`BleSink::disconnected`] is for a link that is lost); it reports the new link up with
    /// [`BleSink::connected`] and the dump through [`BleSink::incoming`].
    fn request_state(&self) -> std::result::Result<(), BleLinkError>;
}

/// A reconnect asked for a state dump, not back yet.
#[derive(Debug, Clone, Copy)]
struct Refresh {
    reason: &'static str,
    since: Instant,
}

/// The state dump expected after a link up.
#[derive(Debug, Clone)]
struct DumpWatch {
    reason: &'static str,
    since: Instant,
    packets: u32,
    params: usize,
    /// Parameters reported since the link came up: the dump carries each once, so only the FIRST
    /// report of a parameter can be the dump's own (pre-write) value; a later one is a push.
    seen: BTreeSet<Param>,
    /// The link came up with no values (a new link after a lost one): a SET waits for this dump
    /// (bounded), so it never plans on half of it.
    fresh: bool,
}

/// A value the relay wrote and the camera has not reported since (it does not echo writes).
#[derive(Debug, Clone)]
struct Pending {
    /// The value written, or `None` when its result is unknown (an aperture step, auto WB).
    wrote: Option<Value>,
    at: Instant,
    /// An aperture step: its direction and the f-number the iris stood at before it (the first
    /// of several same-way steps before a report; `None` after mixed directions or an absolute
    /// write). A report of that same f-number = the step found that end of the lens.
    step: Option<(i64, f64)>,
    /// An aperture step whose report showed its start stop before the iris could have landed
    /// (`iris_settle`): reported, but not judged yet. A later stop resolves it as moved; none by
    /// `iris_settle` = it did not move (`BleSession::maintain`).
    early: Option<Instant>,
}

#[derive(Debug, Default)]
struct LinkState {
    connected: bool,
    camera: Option<String>,
    status: Option<u8>,
    model: BleModel,
    /// The smallest and largest f-number seen on this link: the slider grid widens to them.
    seen_stops: Option<(f64, f64)>,
    /// When the last packet arrived.
    last_update: Option<Instant>,
    /// The last ND value logged (it is not on the wire).
    nd_logged: Option<f64>,
    /// A reconnect for a state dump in progress: the panel keeps the last values meanwhile.
    refresh: Option<Refresh>,
    /// The dump after the last link up, until it is complete.
    dump: Option<DumpWatch>,
    /// When the link last came up, and when the last reconnect-dump was asked for.
    up_at: Option<Instant>,
    last_request: Option<Instant>,
    /// When the last write went out, and whether one went out since the last dump request.
    last_write: Option<Instant>,
    write_since_request: bool,
    /// A SET is writing: no reconnect starts under it.
    writing: bool,
    /// Written values the camera has not reported since, per reported parameter.
    pending: BTreeMap<Param, Pending>,
    /// The lens's learned ends (and stops seen), per focal length; cleared with the link.
    lens: LensMemory,
    /// A first step that did not move the iris: (focal length, stop in hundredths, direction).
    /// One such step is no proof (the camera may have ignored that write); a second one at the
    /// same stop the same way is, and learns the end. Cleared by any other reported stop.
    end_candidate: Option<(FocalKey, i64, i64)>,
    /// [`BleTiming::iris_settle`], kept here because the link's sink judges the reports.
    iris_settle: Duration,
}

impl LinkState {
    fn grid(&self) -> Vec<f64> {
        ble_fnumber_grid(self.seen_stops)
    }

    /// The lens memory's key: the zoom's focal length (0.7, mm) when the camera reports it.
    fn focal(&self) -> FocalKey {
        self.model.int(params::ZOOM_MM)
    }

    /// The link is gone or no longer trusted: what the camera reported, the written values it
    /// never reported and the lens learned on it (another camera or lens may follow).
    fn forget_camera(&mut self) {
        self.model.clear();
        self.pending.clear();
        self.lens.clear();
        self.end_candidate = None;
    }

    /// Whether a report of `p` arriving now is the open dump's value from BEFORE the relay's
    /// write of `p`: the dump's FIRST report of `p` (the dump carries each parameter once) while a
    /// write of `p` that went out after the dump started is pending (the camera never echoes a
    /// write). A later report of `p` in the same watch is another controller's push: applied.
    /// Records `p` as seen in the open dump.
    fn stale_dump_report(&mut self, p: Param) -> bool {
        let written_at = self.pending.get(&p).map(|w| w.at);
        let Some(d) = self.dump.as_mut() else {
            return false;
        };
        let first = d.seen.insert(p);
        first && written_at.is_some_and(|at| at >= d.since)
    }

    /// Up, or reconnecting for a dump (the last values stay shown).
    fn link_usable(&self) -> bool {
        self.connected || self.refresh.is_some()
    }

    /// The camera reported a shading value (not only its battery packets).
    fn has_state(&self) -> bool {
        ble_has_shading_state(&self.model)
    }

    /// The values the drift tracker may compare: a value whose write has an unknown or snapped
    /// result (an aperture write, auto WB) is left out until the camera reports it, so neither
    /// the stale value before the dump nor the assumed one becomes a baseline the dump would then
    /// "change" (review finding on shading#45). A left-out value keeps its baseline, which the
    /// write's rebase cleared.
    fn drift_view(&self, p: &ShadingParams) -> ShadingParams {
        let mut v = p.clone();
        if self.pending.contains_key(&params::APERTURE_FSTOP) {
            v.aperture_av = None;
        }
        if self
            .pending
            .get(&params::WHITE_BALANCE)
            .is_some_and(|w| w.wrote.is_none())
        {
            v.kelvin = None;
            v.tint = None;
        }
        v
    }

    /// Ends the dump watch when the dump is complete (quiet after its packets) or never came, and
    /// logs it: the reason, the packets, the parameters, how long.
    fn settle_dump(&mut self, now: Instant, t: &BleTiming) {
        let Some(d) = &self.dump else { return };
        if d.packets > 0 {
            let last = self.last_update.unwrap_or(d.since);
            if now.saturating_duration_since(d.since) >= t.dump_max {
                tracing::info!(
                    reason = d.reason,
                    packets = d.packets,
                    params = d.params,
                    ms = t.dump_max.as_millis() as u64,
                    "camera state dump over at its bound (the camera kept sending)"
                );
                self.dump = None;
            } else if now.saturating_duration_since(last) >= t.dump_quiet {
                tracing::info!(
                    reason = d.reason,
                    packets = d.packets,
                    params = d.params,
                    ms = last.saturating_duration_since(d.since).as_millis() as u64,
                    "camera state dump received"
                );
                self.dump = None;
            }
        } else if now.saturating_duration_since(d.since) >= t.dump_absent {
            tracing::warn!(
                reason = d.reason,
                waited_ms = t.dump_absent.as_millis() as u64,
                "the camera sent no state dump after the link came up"
            );
            self.dump = None;
        }
    }

    /// A report of a written parameter: confirms the write, or tells that the camera did not
    /// take it (the drift tracker then shows it as an outside change from the written value).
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
    /// take it (the drift tracker then shows it as an outside change from the written value). An
    /// aperture step's report of its start stop that came too early to tell (shading#45 line e2)
    /// keeps the step open instead.
    fn resolve_pending(&mut self, p: Param, got: &Value) {
        let Some(mut w) = self.pending.remove(&p) else {
            return;
        };
        let age = w.at.elapsed();
        let age_ms = age.as_millis() as u64;
        if let (Some((dir, before)), Value::Fixed16(av)) = (w.step, got) {
            let now = av.first().map(|a| 2f64.powf(a / 2.0));
            let centi = (before * 100.0).round() as i64;
            if now.is_some_and(|f| (f * 100.0).round() as i64 == centi) {
                let dump_after_write = self.dump.as_ref().is_some_and(|d| d.since > w.at);
                if !dump_after_write && age < self.iris_settle {
                    tracing::debug!(
                        dir, at = before, age_ms,
                        "an early aperture report shows the start stop: waiting for the iris to land"
                    );
                    w.early.get_or_insert_with(Instant::now);
                    self.pending.insert(p, w);
                    return;
                }
                self.step_did_not_move(dir, before, age_ms);
            } else {
                self.end_candidate = None;
            }
        }
        match &w.wrote {
            None => {
                tracing::info!(param = %p, camera = ?got, age_ms, "camera reports the result of the relay's Bluetooth write")
            }
            Some(v) if same_value(v, got) => {
                tracing::info!(param = %p, value = ?got, age_ms, "Bluetooth write confirmed by the camera")
            }
            Some(v) if p == params::APERTURE_FSTOP => {
                // The camera snaps an aperture to the lens's own step.
                tracing::info!(param = %p, wrote = ?v, camera = ?got, age_ms, "camera put the aperture on the lens's own step")
            }
            Some(v) => tracing::warn!(
                param = %p, wrote = ?v, camera = ?got, age_ms,
                "the camera reports another value than the relay's Bluetooth write (not applied, \
                 or another controller changed it since)"
            ),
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

struct Shared {
    state: Mutex<LinkState>,
    changed: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Where the link reports what the camera says (cloneable, handed to the link at its start).
#[derive(Clone)]
pub struct BleSink {
    shared: Arc<Shared>,
}

impl BleSink {
    /// The link is up, a new connection (the camera's model name from the Device Information
    /// Service when read). The camera's state dump follows.
    pub fn connected(&self, camera: Option<String>) {
        let mut s = lock(&self.shared.state);
        let now = Instant::now();
        let (reason, reconnect_ms) = match s.refresh.take() {
            Some(r) => (
                r.reason,
                Some(now.saturating_duration_since(r.since).as_millis() as u64),
            ),
            None => ("new link", None),
        };
        tracing::info!(camera = ?camera, reason, reconnect_ms, "Bluetooth link to the camera up");
        s.connected = true;
        s.camera = camera;
        s.up_at = Some(now);
        s.dump = Some(DumpWatch {
            reason,
            since: now,
            packets: 0,
            params: 0,
            seen: BTreeSet::new(),
            fresh: !s.has_state(),
        });
        drop(s);
        self.shared.changed.notify_all();
    }

    /// The link is LOST (not a planned reconnect): nothing the camera reported before is current
    /// any more, and the written values it never reported are gone with it.
    pub fn disconnected(&self, why: &str) {
        let mut s = lock(&self.shared.state);
        if s.link_usable() {
            tracing::warn!(
                why,
                unconfirmed_writes = s.pending.len(),
                "Bluetooth link to the camera down"
            );
        }
        s.connected = false;
        s.status = None;
        s.forget_camera();
        s.refresh = None;
        s.dump = None;
        // The next link up brings a fresh dump anyway: no extra "confirm" reconnect after it.
        s.write_since_request = false;
        drop(s);
        self.shared.changed.notify_all();
    }

    /// A Camera Status notification (8-bit flags).
    pub fn status(&self, flags: u8) {
        let mut s = lock(&self.shared.state);
        if s.status != Some(flags) {
            tracing::info!(
                flags = format!("{flags:#04x}"),
                power_on = flags & ccp::status::POWER_ON != 0,
                paired = flags & ccp::status::PAIRED != 0,
                ready = flags & ccp::status::CAMERA_READY != 0,
                "camera Bluetooth status"
            );
        }
        s.status = Some(flags);
    }

    /// One Incoming Camera Control notification: every command 0 packet in it updates the model
    /// (a state dump, or a change another controller made, pushed by the camera).
    pub fn incoming(&self, bytes: &[u8]) {
        let mut s = lock(&self.shared.state);
        for item in decode_all(bytes) {
            match item {
                Ok(cmd) => {
                    if s.stale_dump_report(cmd.param) {
                        tracing::debug!(
                            param = %cmd.param, value = ?cmd.value,
                            "a dump report from before the relay's write: not applied"
                        );
                        continue;
                    }
                    let before = s.model.arrived(cmd.param);
                    let changed = s.model.apply(&cmd);
                    if changed {
                        tracing::debug!(param = %cmd.param, value = ?cmd.value, "camera reported");
                    }
                    if s.model.arrived(cmd.param) != before {
                        if let Some(d) = s.dump.as_mut() {
                            d.params += 1;
                        }
                        s.resolve_pending(cmd.param, &cmd.value);
                    }
                    if cmd.param == params::APERTURE_FSTOP {
                        if let Some(f) = s.model.fnumber() {
                            let focal = s.focal();
                            s.lens.note_stop(focal, f);
                            let c = (f * 100.0).round() as i64;
                            if s.end_candidate
                                .is_some_and(|(cf, cc, _)| cf != focal || cc != c)
                            {
                                s.end_candidate = None;
                            }
                            s.seen_stops = Some(match s.seen_stops {
                                Some((lo, hi)) => (lo.min(f), hi.max(f)),
                                None => (f, f),
                            });
                        }
                    }
                    if cmd.param == params::ND_FILTER {
                        let nd = s.model.nd_stop();
                        if nd != s.nd_logged {
                            tracing::info!(nd_stops = ?nd, "camera ND filter");
                            s.nd_logged = nd;
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, bytes = %hex(bytes), "undecodable camera packet")
                }
            }
        }
        if let Some(d) = s.dump.as_mut() {
            d.packets += 1;
        }
        s.last_update = Some(Instant::now());
        drop(s);
        self.shared.changed.notify_all();
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The BLE camera session (shading#45).
pub struct BleSession {
    version: String,
    capture_fps: Option<i64>,
    timing: BleTiming,
    shared: Arc<Shared>,
    link: Mutex<Option<Arc<dyn BleLink>>>,
    /// One write at a time.
    write_gate: Mutex<()>,
    in_flight: AtomicBool,
    /// Bumped at the start and the end of every write, so a read can tell a write ran meanwhile.
    write_gen: AtomicU64,
    drift: Mutex<DriftTracker>,
    last_online: Mutex<Option<bool>>,
}

impl BleSession {
    pub fn new(version: impl Into<String>) -> Self {
        BleSession {
            version: version.into(),
            capture_fps: None,
            timing: BleTiming::default(),
            shared: Arc::new(Shared {
                state: Mutex::new(LinkState {
                    iris_settle: BleTiming::default().iris_settle,
                    ..LinkState::default()
                }),
                changed: Condvar::new(),
            }),
            link: Mutex::new(None),
            write_gate: Mutex::new(()),
            in_flight: AtomicBool::new(false),
            write_gen: AtomicU64::new(0),
            drift: Mutex::new(DriftTracker::default()),
            last_online: Mutex::new(None),
        }
    }

    pub fn with_capture_fps(mut self, capture_fps: Option<i64>) -> Self {
        self.capture_fps = capture_fps;
        self
    }

    /// Tests shorten the dump timing.
    pub fn with_timing(mut self, timing: BleTiming) -> Self {
        self.timing = timing;
        lock(&self.shared.state).iris_settle = timing.iris_settle;
        self
    }

    /// Where the link reports the camera's notifications.
    pub fn sink(&self) -> BleSink {
        BleSink {
            shared: self.shared.clone(),
        }
    }

    /// Attaches the radio (the link is built with [`Self::sink`] first).
    pub fn set_link(&self, link: Arc<dyn BleLink>) {
        *lock(&self.link) = Some(link);
    }

    pub fn version(&self) -> String {
        self.version.clone()
    }

    /// The camera's model while the link is up.
    pub fn detect(&self) -> Option<String> {
        let s = lock(&self.shared.state);
        s.link_usable().then(|| {
            s.camera
                .clone()
                .unwrap_or_else(|| "Blackmagic camera".into())
        })
    }

    fn state_of(&self, s: &LinkState) -> RelayState {
        let mut st = RelayState::offline(self.version.clone());
        st.capture_fps = self.capture_fps;
        if !s.link_usable() || !s.has_state() {
            // The panel's "no link" text; BLE has no finer reason to give. A link whose camera has
            // not sent its initial payload yet has no values to show, so it is not online either.
            st.offline_reason = Some(OfflineReason::NoCameraLink);
            return st;
        }
        let grid = s.grid();
        let (params, caps) = ble_params_and_caps(&s.model, &grid);
        st.online = true;
        st.camera = Some(
            s.camera
                .clone()
                .unwrap_or_else(|| "Blackmagic camera".into()),
        );
        st.params = params;
        // A learned end of the lens (shading#45 line e): the panel's min / max.
        if let Some(f) = s.model.fnumber() {
            if let Some(end) = s.lens.end_position(s.focal(), f) {
                st.params.iris_range_pos = Some(end);
            }
        }
        st.caps = Some(caps);
        st.fps_supported = ble_fps_supported(&s.model);
        // shading#47: 1.15 Display LUT, as the camera last reported it.
        st.lut = bkshading_proto::ble_read::ble_lut(&s.model);
        st
    }

    fn note_online_transition(&self, state: &RelayState) {
        let mut last = lock(&self.last_online);
        if *last != Some(state.online) {
            tracing::info!(camera = ?state.camera, online = state.online, "camera (Bluetooth) online={}", state.online);
            *last = Some(state.online);
        }
    }

    /// The camera's state as it last reported it (or as the relay wrote it, unconfirmed).
    /// Compared for outside changes unless a write of this relay is in flight (shading#46). Never
    /// blocks on the radio.
    pub fn read_state(&self) -> RelayState {
        let gen = self.write_gen.load(Ordering::SeqCst);
        let (mut state, view) = {
            let s = lock(&self.shared.state);
            let state = self.state_of(&s);
            let view = s.drift_view(&state.params);
            (state, view)
        };
        self.note_online_transition(&state);
        let mut drift = lock(&self.drift);
        // Not while a write runs, and not when one started or ended since the snapshot: its rebase
        // may be newer than this snapshot, which would then read as an outside change.
        let compare = state.online
            && !self.in_flight.load(Ordering::SeqCst)
            && self.write_gen.load(Ordering::SeqCst) == gen;
        if compare {
            for c in drift.observe(&view, wall_clock_ms(), Instant::now()) {
                let from = drift::drift_value_text(&c.key, c.from);
                let to = drift::drift_value_text(&c.key, c.to);
                tracing::warn!(
                    camera = ?state.camera, key = %c.key, from = %from, to = %to,
                    "camera value changed outside shading key={} from={from} to={to}", c.key
                );
            }
        }
        state.outside_changes = drift.changes(Instant::now());
        state
    }

    /// The session's clock work, called every ~250 ms (`main.rs`; tests call it directly): ends a
    /// complete dump, gives up on a reconnect that does not come back, drops written values no
    /// report confirmed, and asks for a reconnect-dump when one is due (after a write burst,
    /// periodically, after a link up that brought no values). Never blocks on the radio.
    pub fn maintain(&self) {
        let t = self.timing;
        let now = Instant::now();
        let mut s = lock(&self.shared.state);
        s.settle_dump(now, &t);
        if let Some(r) = s.refresh {
            if now.saturating_duration_since(r.since) >= t.refresh_stale {
                tracing::warn!(
                    reason = r.reason,
                    waited_ms = t.refresh_stale.as_millis() as u64,
                    "the Bluetooth reconnect for a state dump did not come back: camera offline"
                );
                s.refresh = None;
                s.connected = false;
                s.forget_camera();
            }
        }
        // An aperture step whose early report showed its start stop and no other stop since: the
        // iris had its time to travel, so it did not move.
        let settled: Vec<Param> = s
            .pending
            .iter()
            .filter(|(_, w)| {
                w.early.is_some() && now.saturating_duration_since(w.at) >= t.iris_settle
            })
            .map(|(p, _)| *p)
            .collect();
        for p in settled {
            if let Some(Pending {
                step: Some((dir, before)),
                at,
                ..
            }) = s.pending.remove(&p)
            {
                let age_ms = now.saturating_duration_since(at).as_millis() as u64;
                tracing::info!(param = %p, at = before, age_ms, "camera reports the result of the relay's Bluetooth write: no other stop within the iris settle");
                s.step_did_not_move(dir, before, age_ms);
            }
        }
        let expired: Vec<Param> = s
            .pending
            .iter()
            .filter(|(_, w)| now.saturating_duration_since(w.at) >= t.pending_max)
            .map(|(p, _)| *p)
            .collect();
        for p in expired {
            if let Some(w) = s.pending.remove(&p) {
                tracing::warn!(param = %p, wrote = ?w.wrote, "the camera never reported the relay's Bluetooth write");
            }
        }
        let Some(reason) = dump_due(&s, now, &t) else {
            return;
        };
        let Some(link) = lock(&self.link).clone() else {
            return;
        };
        let (last_request, write_since_request) = (s.last_request, s.write_since_request);
        s.refresh = Some(Refresh { reason, since: now });
        s.last_request = Some(now);
        s.write_since_request = false;
        drop(s);
        tracing::info!(
            reason,
            "asking the camera for its state: Bluetooth reconnect"
        );
        if let Err(e) = link.request_state() {
            tracing::warn!(reason, error = %e, "could not start the Bluetooth reconnect");
            let mut s = lock(&self.shared.state);
            s.refresh = None;
            // Not asked after all: the writes still want their confirming dump.
            s.last_request = last_request;
            s.write_since_request |= write_since_request;
        }
        self.shared.changed.notify_all();
    }

    /// Writes a SET over BLE — the entry point of `PUT /api/params`. One write at a time. The
    /// camera does not echo a write, so the written values go into the model at once ("written,
    /// unconfirmed") and the answer does not wait for the camera; the next reconnect-dump confirms
    /// them, and a value the camera did not take then reads as an outside change from the written
    /// value. A SET that arrives while a reconnect is in progress waits for the link (bounded); one
    /// during a state dump writes at once, and the dump's reports of what it wrote are dropped.
    pub fn submit(&self, req: &SetRequest) -> Result<ApplyOutcome> {
        let _gate = lock(&self.write_gate);
        self.in_flight.store(true, Ordering::SeqCst);
        self.write_gen.fetch_add(1, Ordering::SeqCst);
        let out = self.write(req);
        {
            let mut s = lock(&self.shared.state);
            s.writing = false;
        }
        self.write_gen.fetch_add(1, Ordering::SeqCst);
        self.in_flight.store(false, Ordering::SeqCst);
        if out.is_err() {
            // The camera may hold part of the write.
            lock(&self.drift).forget();
        }
        out
    }

    /// Waits until the link is up (a reconnect in progress has no link to write to) and the camera
    /// has reported a shading value, bounded by [`BleTiming::write_wait`], then marks the session
    /// writing. A state dump in progress is NOT waited for (shading#45 line e): its reports of a
    /// value written meanwhile are dropped ([`LinkState::stale_dump_report`]).
    fn wait_for_link(
        &self,
    ) -> std::result::Result<std::sync::MutexGuard<'_, LinkState>, BleLinkError> {
        let t = self.timing;
        let deadline = Instant::now() + t.write_wait;
        let t0 = Instant::now();
        let mut s = lock(&self.shared.state);
        loop {
            let now = Instant::now();
            s.settle_dump(now, &t);
            let fresh_dump = s.dump.as_ref().is_some_and(|d| d.fresh);
            if s.connected && s.refresh.is_none() {
                if s.has_state() && (!fresh_dump || now >= deadline) {
                    break;
                }
                if s.dump.is_none() {
                    // A link with no state yet (the panel shows it offline): nothing to plan on.
                    return Err(BleLinkError::NotConnected);
                }
                // The first dump of a new link is on its way: its values are the plan's basis.
            }
            if !s.link_usable() || now >= deadline {
                return Err(BleLinkError::NotConnected);
            }
            s = self
                .shared
                .changed
                .wait_timeout(s, (deadline - now).min(Duration::from_millis(50)))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        let waited = t0.elapsed();
        if waited >= Duration::from_millis(50) {
            tracing::info!(
                waited_ms = waited.as_millis() as u64,
                "a SET waited for the Bluetooth reconnect"
            );
        }
        s.writing = true;
        Ok(s)
    }

    fn write(&self, req: &SetRequest) -> Result<ApplyOutcome> {
        let link = lock(&self.link).clone().ok_or(BleLinkError::NotConnected)?;
        let (basis, grid, at_end) = {
            let s = self.wait_for_link()?;
            let grid = s.grid();
            let dir = req.aperture_step.unwrap_or(0).signum();
            let at = s.model.fnumber();
            let at_end = dir != 0 && at.is_some_and(|f| s.lens.is_end(s.focal(), f, dir));
            if at_end {
                tracing::info!(
                    dir, from = ?at, focal_mm = ?s.focal(),
                    "aperture step refused: a learned end of the lens (Bluetooth)"
                );
            }
            (BleWriteBasis::from_model(&s.model, &grid), grid, at_end)
        };
        // A step toward a learned end writes nothing (the REST relay's `lens-end`).
        let req_owned;
        let req = if at_end {
            req_owned = SetRequest {
                aperture_step: None,
                ..req.clone()
            };
            &req_owned
        } else {
            req
        };
        let plan = plan_ble_writes(req, &basis)?;
        let t_all = Instant::now();
        for (i, w) in plan.iter().enumerate() {
            let packet = w.command().encode()?;
            let t0 = Instant::now();
            if let Err(e) = link.write_control(&packet) {
                tracing::warn!(write = ?w, packet = %hex(&packet), error = %e, "Bluetooth write failed");
                return Err(match e {
                    // Part of the SET went out: never "nothing written".
                    BleLinkError::NotConnected if i > 0 => BleLinkError::LostAfterWrite,
                    e => e,
                }
                .into());
            }
            tracing::info!(
                write = ?w, packet = %hex(&packet), ms = t0.elapsed().as_millis() as u64,
                "Bluetooth write"
            );
            let mut s = lock(&self.shared.state);
            // A step remembers where the iris stood (the first of same-way steps before a report),
            // so its report can tell the lens's end. Read before an assumed value changes it.
            let step = match w {
                BleWrite::ApertureStep(d) => {
                    let dir = i64::from(*d).signum();
                    match s.pending.get(&params::APERTURE_FSTOP) {
                        Some(p) => p.step.filter(|(pd, _)| *pd == dir),
                        None => s.model.fnumber().map(|f| (dir, f)),
                    }
                }
                _ => None,
            };
            // An assumed absolute aperture does not widen the slider grid (`seen_stops`): only the
            // camera's own reports do, and the dump shows where the lens landed.
            let assumed = w.assumed();
            if let Some(cmd) = &assumed {
                s.model.apply(cmd);
            }
            let now = Instant::now();
            s.pending.insert(
                w.reported_as(),
                Pending {
                    wrote: assumed.map(|c| c.value),
                    at: now,
                    step,
                    early: None,
                },
            );
            s.last_write = Some(now);
            s.write_since_request = true;
        }
        let (mut state, view) = {
            let s = lock(&self.shared.state);
            let state = self.state_of(&s);
            let view = s.drift_view(&state.params);
            (state, view)
        };
        self.note_online_transition(&state);
        // A key the plan could not write (a tint with no known Kelvin) shows as not applied.
        let not_applied = not_applied_keys(req, &state.params, &grid);
        for k in &not_applied {
            state
                .not_applied_reason
                .insert(k.clone(), NotAppliedReason::CameraKeptValue);
        }
        state.not_applied = not_applied;
        if at_end {
            state.not_applied.push("apertureStep".into());
            state
                .not_applied_reason
                .insert("apertureStep".into(), NotAppliedReason::LensEnd);
        }
        let stepped = req.aperture_step.is_some_and(|s| s != 0);
        let mut drift = lock(&self.drift);
        drift.rebase(
            &view,
            Unsettled {
                // The camera snaps an aperture to the lens's step, and a step's result is not
                // known before the dump: never an outside change.
                aperture: stepped || req.aperture_norm.is_some(),
                // Auto WB settles on a value only the dump shows.
                white_balance: req.auto_wb == Some(true),
                shutter: false,
            },
        );
        state.outside_changes = drift.changes(Instant::now());
        drop(drift);
        tracing::info!(
            set = %summarize_set_request(req), writes = plan.len(),
            ms = t_all.elapsed().as_millis() as u64, not_applied = ?state.not_applied,
            "Bluetooth SET written, unconfirmed until the camera's next state dump"
        );
        Ok(ApplyOutcome::Applied {
            count: plan.len(),
            state: Box::new(state),
        })
    }
}

/// Which reconnect-dump is due, if any (pure over the state): none while a reconnect, a dump or a
/// write is in progress or the link is down, and none within `after_write` of the last write (a
/// burst of presses is never held behind a reconnect, shading#45 line e2); else after a write burst
/// the camera did not report, after a link up that brought no values, or periodically.
fn dump_due(s: &LinkState, now: Instant, t: &BleTiming) -> Option<&'static str> {
    if !s.connected || s.refresh.is_some() || s.dump.is_some() || s.writing {
        return None;
    }
    let since = |at: Option<Instant>| at.map(|a| now.saturating_duration_since(a));
    // The last reconnect asked for, or the link up when none was (a link up brings a dump).
    let last_dump = match (s.last_request, s.up_at) {
        (Some(r), Some(u)) => Some(r.max(u)),
        (r, u) => r.or(u),
    };
    let writes_quiet = since(s.last_write).is_none_or(|d| d >= t.after_write);
    // A write since the last request the camera has not reported at all (an early aperture report
    // is a report: `maintain` judges it after `iris_settle`, no reconnect needed).
    let unreported = s
        .pending
        .values()
        .any(|w| w.early.is_none() && s.last_request.is_none_or(|r| w.at >= r));
    if s.write_since_request
        && writes_quiet
        && unreported
        && since(last_dump).is_none_or(|d| d >= t.min_reconnect_gap)
    {
        return Some("confirm the relay's writes");
    }
    let quiet = since(last_dump).unwrap_or(Duration::MAX);
    if !s.has_state() && quiet >= t.no_state_retry {
        return Some("the link came up with no state");
    }
    if quiet >= t.periodic && writes_quiet {
        return Some("periodic");
    }
    None
}
