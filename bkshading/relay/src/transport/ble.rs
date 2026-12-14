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
//! The camera pushes a parameter whenever it changes, so a read is the last value the camera
//! reported per parameter ([`BleModel`]) — no polling, no read floor. A write is confirmed when the
//! camera's own notifications show the written value; keys it never confirms are `notApplied`.

#[cfg(all(feature = "ble", target_os = "linux"))]
pub mod bluez;

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use bkshading_proto::ble_read::{
    ble_fnumber_grid, ble_fps_supported, ble_params_and_caps, plan_ble_writes, BleModel, BleWrite,
    BleWriteBasis,
};
use bkshading_proto::ccp::{self, decode_all, params, Param};
use bkshading_proto::read::{iris_moved, not_applied_keys};
use bkshading_proto::wire::{
    summarize_set_request, NotAppliedReason, OfflineReason, RelayState, SetRequest,
};

use super::drift::{self, DriftTracker, Unsettled};
use super::reads::wall_clock_ms;
use super::ApplyOutcome;

/// How long a write waits for a camera state dump that shows the written values. The camera does
/// NOT echo a write (live Pocket 4K, shading#45 comment 7700327131: no notification within 4 s of a
/// WB write), so after the writes the relay asks for a fresh state dump ([`BleLink::request_state`])
/// and judges the write from it. The iris travels (~220-340 ms on REST, live 2026-11), so a dump
/// that does not show the written values yet is asked again until this bound.
pub const BLE_READBACK_WAIT_MS: u64 = 1500;
/// A state dump is complete when no packet arrived for this long after its first one.
pub const BLE_DUMP_QUIET_MS: u64 = 150;
/// The pause before asking again after a complete dump that did not show every written value.
pub const BLE_REDUMP_GAP_MS: u64 = 300;

/// A write that could not reach the camera over BLE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BleLinkError {
    /// No BLE connection to the camera (off, out of range, not paired): nothing was written.
    NotConnected,
    /// The connection is up but the write failed (the GATT write was refused or timed out).
    Write(String),
    /// The writes went out but the camera sent no state to judge them by within the bound.
    NoState,
    /// The link dropped after the writes went out (the camera may hold them).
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
                "camera offline: the Bluetooth link dropped after the write went out (the camera \
                 may hold it)",
            ),
            BleLinkError::NoState => f.write_str(
                "camera not answering: the write went out over Bluetooth but the camera sent no \
                 state to confirm it",
            ),
        }
    }
}

impl std::error::Error for BleLinkError {}

/// The radio. Blocking (the session runs in `spawn_blocking`, like the REST client).
pub trait BleLink: Send + Sync {
    /// Writes one Camera Control packet to the Outgoing characteristic.
    fn write_control(&self, packet: &[u8]) -> std::result::Result<(), BleLinkError>;
    /// Asks the camera for a fresh dump of its whole state on the Incoming characteristic (the
    /// camera sends it on subscribe, op 2; BlueZ: re-subscribe). Returns at once; the dump arrives
    /// through [`BleSink::incoming`].
    fn request_state(&self) -> std::result::Result<(), BleLinkError>;
}

#[derive(Debug, Default)]
struct LinkState {
    connected: bool,
    camera: Option<String>,
    status: Option<u8>,
    model: BleModel,
    /// The smallest and largest f-number seen on this link: the slider grid widens to them.
    seen_stops: Option<(f64, f64)>,
    /// Bumped on every notified packet, so a waiter knows something new arrived.
    updates: u64,
    /// When the last packet arrived (a dump is complete after [`BLE_DUMP_QUIET_MS`] of quiet).
    last_update: Option<Instant>,
    /// The last ND value logged (it is not on the wire).
    nd_logged: Option<f64>,
}

impl LinkState {
    fn grid(&self) -> Vec<f64> {
        ble_fnumber_grid(self.seen_stops)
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
    /// The link is up (the camera's model name from the Device Information Service when read).
    pub fn connected(&self, camera: Option<String>) {
        let mut s = lock(&self.shared.state);
        tracing::info!(camera = ?camera, "Bluetooth link to the camera up");
        s.connected = true;
        s.camera = camera;
        drop(s);
        self.shared.changed.notify_all();
    }

    /// The link dropped: nothing the camera reported before is current any more.
    pub fn disconnected(&self, why: &str) {
        let mut s = lock(&self.shared.state);
        if s.connected {
            tracing::warn!(why, "Bluetooth link to the camera down");
        }
        s.connected = false;
        s.status = None;
        s.model.clear();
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

    /// One Incoming Camera Control notification: every command 0 packet in it updates the model.
    pub fn incoming(&self, bytes: &[u8]) {
        let mut s = lock(&self.shared.state);
        for item in decode_all(bytes) {
            match item {
                Ok(cmd) => {
                    let changed = s.model.apply(&cmd);
                    if changed {
                        tracing::debug!(param = %cmd.param, value = ?cmd.value, "camera reported");
                    }
                    if cmd.param == params::APERTURE_FSTOP {
                        if let Some(f) = s.model.fnumber() {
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
        s.updates += 1;
        s.last_update = Some(Instant::now());
        drop(s);
        self.shared.changed.notify_all();
    }
}

/// Asks the link for a state dump after a write: a link that is gone by then is "lost after the
/// write" (the packets went out), never "nothing written".
fn request_dump(link: &dyn BleLink) -> std::result::Result<(), BleLinkError> {
    link.request_state().map_err(|e| match e {
        BleLinkError::NotConnected => BleLinkError::LostAfterWrite,
        e => e,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The BLE camera session (shading#45).
pub struct BleSession {
    version: String,
    capture_fps: Option<i64>,
    readback_wait: Duration,
    shared: Arc<Shared>,
    link: Mutex<Option<Arc<dyn BleLink>>>,
    /// One write at a time: a second SET waits for the first one's read-back.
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
            readback_wait: Duration::from_millis(BLE_READBACK_WAIT_MS),
            shared: Arc::new(Shared {
                state: Mutex::new(LinkState::default()),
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

    /// Tests shorten the read-back wait.
    pub fn with_readback_wait_ms(mut self, ms: u64) -> Self {
        self.readback_wait = Duration::from_millis(ms);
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
        s.connected.then(|| {
            s.camera
                .clone()
                .unwrap_or_else(|| "Blackmagic camera".into())
        })
    }

    fn state_of(&self, s: &LinkState) -> RelayState {
        let mut st = RelayState::offline(self.version.clone());
        st.capture_fps = self.capture_fps;
        if !s.connected || s.model.is_empty() {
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
        st.caps = Some(caps);
        st.fps_supported = ble_fps_supported(&s.model);
        st
    }

    fn note_online_transition(&self, state: &RelayState) {
        let mut last = lock(&self.last_online);
        if *last != Some(state.online) {
            tracing::info!(camera = ?state.camera, online = state.online, "camera (Bluetooth) online={}", state.online);
            *last = Some(state.online);
        }
    }

    /// The camera's state as it last reported it. Compared for outside changes unless a write of
    /// this relay is in flight (shading#46). Never blocks on the radio.
    pub fn read_state(&self) -> RelayState {
        let gen = self.write_gen.load(Ordering::SeqCst);
        let mut state = {
            let s = lock(&self.shared.state);
            self.state_of(&s)
        };
        self.note_online_transition(&state);
        let mut drift = lock(&self.drift);
        // Not while a write runs, and not when one started or ended since the snapshot: its rebase
        // may be newer than this snapshot, which would then read as an outside change.
        let compare = state.online
            && !self.in_flight.load(Ordering::SeqCst)
            && self.write_gen.load(Ordering::SeqCst) == gen;
        if compare {
            for c in drift.observe(&state.params, wall_clock_ms(), Instant::now()) {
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

    /// Writes a SET over BLE and waits for the camera to confirm it — the entry point of
    /// `PUT /api/params`. One write at a time (a concurrent SET waits its turn); the answer is the
    /// state after the read-back, with `notApplied` + `notAppliedReason` filled like REST.
    pub fn submit(&self, req: &SetRequest) -> Result<ApplyOutcome> {
        let _gate = lock(&self.write_gate);
        self.in_flight.store(true, Ordering::SeqCst);
        self.write_gen.fetch_add(1, Ordering::SeqCst);
        let out = self.write_and_confirm(req);
        self.write_gen.fetch_add(1, Ordering::SeqCst);
        self.in_flight.store(false, Ordering::SeqCst);
        if out.is_err() {
            // The camera may hold part of the write.
            lock(&self.drift).forget();
        }
        out
    }

    fn write_and_confirm(&self, req: &SetRequest) -> Result<ApplyOutcome> {
        let (basis, grid, before_f) = {
            let s = lock(&self.shared.state);
            if !s.connected {
                return Err(BleLinkError::NotConnected.into());
            }
            let grid = s.grid();
            (
                BleWriteBasis::from_model(&s.model, &grid),
                grid,
                s.model.fnumber(),
            )
        };
        let plan = plan_ble_writes(req, &basis)?;
        let link = lock(&self.link).clone().ok_or(BleLinkError::NotConnected)?;
        for w in &plan {
            let packet = w.command().encode()?;
            let t0 = Instant::now();
            link.write_control(&packet).inspect_err(|e| {
                tracing::warn!(write = ?w, packet = %hex(&packet), error = %e, "Bluetooth write failed");
            })?;
            tracing::info!(
                write = ?w, packet = %hex(&packet), ms = t0.elapsed().as_millis() as u64,
                "Bluetooth write"
            );
        }
        let stepped = req.aperture_step.is_some_and(|s| s != 0);
        let deadline = Instant::now() + self.readback_wait;
        let quiet = Duration::from_millis(BLE_DUMP_QUIET_MS);
        let gap = Duration::from_millis(BLE_REDUMP_GAP_MS);
        // The parameters the camera reports this write's effect under. Only a report of one of
        // them AFTER the dump request counts: the tail of an earlier dump, or a value the model
        // already held, never confirms a write.
        let mut watched: Vec<Param> = plan.iter().map(BleWrite::reported_as).collect();
        watched.sort();
        watched.dedup();
        let fresh =
            |s: &LinkState, since: u64, p: &Param| s.model.arrived(*p).is_some_and(|a| a > since);
        let all_fresh = |s: &LinkState, since: u64| watched.iter().all(|p| fresh(s, since, p));
        let any_fresh = |s: &LinkState, since: u64| watched.iter().any(|p| fresh(s, since, p));
        let confirmed = |s: &LinkState, since: u64| -> bool {
            if !all_fresh(s, since) {
                return false;
            }
            let (p, _) = ble_params_and_caps(&s.model, &grid);
            let values = not_applied_keys(req, &p, &grid).is_empty();
            let step = !stepped || iris_moved(before_f, s.model.fnumber()) == Some(true);
            values && step
        };
        // The camera does not echo a write: judge it from a fresh state dump, asked again while
        // the dump does not show the written values yet (a travelling iris) and time is left.
        let mut since = lock(&self.shared.state).model.seq();
        let mut dumps = 0u32;
        let mut any_state = plan.is_empty();
        if !plan.is_empty() {
            request_dump(&*link)?;
            dumps += 1;
        }
        let mut s = lock(&self.shared.state);
        while s.connected && !plan.is_empty() {
            any_state |= any_fresh(&s, since);
            if confirmed(&s, since) {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            // The dump answered: every watched parameter reported again, or (a camera whose dump
            // leaves one out) at least one and then quiet.
            let dump_done = all_fresh(&s, since)
                || (any_fresh(&s, since) && s.last_update.is_some_and(|t| now - t >= quiet));
            if dump_done {
                if now + gap >= deadline {
                    break;
                }
                drop(s);
                std::thread::sleep(gap);
                s = lock(&self.shared.state);
                if !s.connected || confirmed(&s, since) {
                    // A report that came during the pause already shows the write.
                    continue;
                }
                since = s.model.seq();
                drop(s);
                request_dump(&*link)?;
                dumps += 1;
                s = lock(&self.shared.state);
                continue;
            }
            let wake = match s.last_update {
                Some(t) if any_fresh(&s, since) => (t + quiet).min(deadline),
                _ => deadline,
            };
            s = self
                .shared
                .changed
                .wait_timeout(s, wake.saturating_duration_since(now))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        if !s.connected {
            // The link dropped while the camera confirmed: offline, like REST, never "kept value".
            tracing::warn!(set = %summarize_set_request(req), "Bluetooth link dropped during a write");
            return Err(BleLinkError::LostAfterWrite.into());
        }
        if !any_state {
            tracing::warn!(
                set = %summarize_set_request(req), dumps,
                "Bluetooth write sent, but the camera sent no state to confirm it"
            );
            return Err(BleLinkError::NoState.into());
        }
        let all_seen = plan.is_empty() || confirmed(&s, since);
        let after_f = s.model.fnumber();
        let mut state = self.state_of(&s);
        drop(s);
        self.note_online_transition(&state);

        let mut not_applied = not_applied_keys(req, &state.params, &grid);
        let moved = iris_moved(before_f, after_f) == Some(true);
        if req.aperture_norm.is_some() && moved {
            // The iris landed on the lens's own step: the camera applied it.
            not_applied.retain(|k| k != "apertureNorm");
        }
        for k in &not_applied {
            state
                .not_applied_reason
                .insert(k.clone(), NotAppliedReason::CameraKeptValue);
        }
        if stepped && !moved {
            // The camera clamps the ordinal at the lens's end; BLE cannot tell the end from an
            // iris the camera does not drive, and the end is the common case.
            not_applied.push("apertureStep".into());
            state
                .not_applied_reason
                .insert("apertureStep".into(), NotAppliedReason::LensEnd);
        }
        state.not_applied = not_applied;

        let mut drift = lock(&self.drift);
        if all_seen {
            drift.rebase(
                &state.params,
                Unsettled {
                    // A travelling iris can be confirmed on a value it passes on the way (REST
                    // marks every step and every unwaited iris write the same way).
                    aperture: stepped || req.aperture_norm.is_some(),
                    white_balance: req.auto_wb == Some(true),
                    shutter: false,
                },
            );
        } else {
            // A late notification of this write must not read as an outside change.
            drift.forget();
        }
        state.outside_changes = drift.changes(Instant::now());
        drop(drift);
        tracing::info!(
            set = %summarize_set_request(req), writes = plan.len(), confirmed = all_seen,
            dumps, not_applied = ?state.not_applied, "Bluetooth SET applied"
        );
        Ok(ApplyOutcome::Applied {
            count: plan.len(),
            state: Box::new(state),
        })
    }
}
