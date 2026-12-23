//! Relay aggregation — the service polls each camera's relay and assembles the panel view.
//!
//! M1 model: poll on demand when the panel asks (`GET /api/cameras`). A background WS push
//! of the aggregate is M2. Each relay is reached over plain HTTP on the LAN; a relay that
//! does not answer within the timeout is reported `reachable: false` (never a panic — the
//! panel greys that block out).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use bkshading_proto::bluetooth::{BleActionAnswer, BleRefusal};
use bkshading_proto::color::{RawCodecAnswer, RawCodecRefusal};
use bkshading_proto::control::control_status;
use bkshading_proto::lut::lut_mismatches;
use bkshading_proto::mapping::fps_settable;
use bkshading_proto::wire::{
    resolve_grab, shutter_mismatch, summarize_set_request, Aggregate, CameraView, FpsSync,
    RegistrationView, RelayState, SetRequest, Transport,
};

use bkshading_proto::wire::{NotAppliedReason, CAMERA_STATUS_HEADER, NOT_APPLIED_REASON_HEADER};

use crate::config::{CameraConfig, ServiceConfig};
use crate::keep::{ColorKeep, Outcome};
use crate::power::ServicePower;
use crate::preview::store::{wall_clock_ms, PreviewStore};
use crate::record::{Learn, Moment, RecordBook};
use crate::registry::RelayRegistry;
use crate::settings::SettingsStore;
use crate::tally::{apply_tally, TallyState};

/// Pure assembly of a [`CameraView`] from a camera's config and its (optional) relay state.
/// Split out so the mapping — including "has NDI preview iff `ndi_preview` is configured"
/// and the issue-809 fps-vs-grab sync verdict — is unit-testable without any HTTP.
///
/// `preview_live` (issue 808) is whether the preview store holds a FRESH frame for this camera
/// right now. The caller reads it from the store, so this function stays pure. It is ignored
/// for a camera without an `ndi_preview`: a params-only camera is never preview-live.
pub fn camera_view(
    cam: &CameraConfig,
    state: Option<RelayState>,
    preview_live: bool,
) -> CameraView {
    // issue 809: compare the camera's reported project fps against the box's grab mode.
    // A camera-offline / unreachable state carries `fps100 = None`, which classifies as
    // Unknown (never a false mismatch).
    let camera_fps100 = state.as_ref().and_then(|s| s.params.fps100);
    // issue 809: DERIVE the effective grab from the box's live reported capture rate when the
    // relay reports one (the ACTUAL capture mode — a box-side mode change is then followed
    // automatically), else fall back to the static config; and VALIDATE the two against each
    // other so a stale config surfaces (`desync`) instead of silently mis-comparing.
    let reported_capture = state.as_ref().and_then(|s| s.capture_fps);
    let resolution = resolve_grab(cam.grab_fps, reported_capture);
    let fps_sync = FpsSync::classify(camera_fps100, resolution.effective);
    // issue 1402: offer the explicit "align to grab" write only when the camera would TAKE it —
    // the grab x100 is exactly one of its d006 project-fps choices (the SAME `fps_settable` rule
    // the relay's write refusal uses). A 60 grab on a BMPCC (6000 is not a d006 choice), no
    // caps (offline / an older relay without the choice list) or no grab -> no offer.
    let fps_align_settable = match (
        resolution.effective,
        state.as_ref().and_then(|s| s.caps.as_ref()),
    ) {
        (Some(grab), Some(caps)) => grab
            .checked_mul(100)
            .is_some_and(|wanted| fps_settable(&caps.fps_choices, wanted)),
        _ => false,
    };
    // A camera is preview-capable iff it has an NDI source configured (a handheld without a
    // feed has none -> params-only block); it is preview-LIVE only while that is true AND the
    // store holds a fresh frame (issue 808).
    let has_preview = cam.ndi_preview.is_some();
    // shading#14: whether the panel can control this camera, and why not.
    let control = control_status(state.as_ref());
    // shading#47: the camera's read shutter against its own expected one; the venue's comes with
    // `SettingsStore::apply` before the view is published.
    let read_shutter = state.as_ref().and_then(|s| s.params.shutter);
    let shutter_mismatch = shutter_mismatch(cam.expected_shutter, read_shutter);
    // shading#47: the camera's display LUT state against the one the config expects.
    let expected_display_lut = cam.expected_display_lut.clone().unwrap_or_default();
    let lut_mismatch = !lut_mismatches(
        &expected_display_lut,
        state.as_ref().and_then(|s| s.lut.as_ref()),
    )
    .is_empty();
    CameraView {
        id: cam.id.clone(),
        label: cam.label.clone(),
        transport: cam.transport,
        has_preview,
        preview_live: has_preview && preview_live,
        reachable: state.is_some(),
        relay_refused: false,
        grab_fps: resolution.effective,
        grab_fps_desync: resolution.desync,
        fps_sync,
        fps_align_settable,
        state,
        registration: None,
        address: static_address(cam),
        tally: None,
        control,
        expected_shutter: cam.expected_shutter,
        shutter_mismatch,
        expected_display_lut,
        lut_mismatch,
        record: None,
    }
}

/// The address the service dials without a registration (shading#28): a plain `address`, or a
/// `register:<id>` camera's `fallback_address` (`None` without one).
pub fn static_address(cam: &CameraConfig) -> Option<String> {
    if crate::registry::registered_id(&cam.address).is_some() {
        cam.fallback_address.clone()
    } else {
        Some(cam.address.clone())
    }
}

/// One relay poll's outcome: its state, or whether its host refused the connection (shading#39).
#[derive(Default)]
struct Polled {
    state: Option<RelayState>,
    refused: bool,
}

/// Whether `e` is a refused TCP connection: nothing listens on the relay port (a rejecting
/// firewall looks the same). A timeout, no route or an unresolved name is not a refusal. Checked
/// on Linux, where the strih boxes run; not measured on Windows, where a refused connect may
/// outlast the 1.5 s poll timeout (it then reads as a plain unreachable).
fn connection_refused(e: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(e);
    while let Some(err) = cause {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::ConnectionRefused {
                return true;
            }
        }
        cause = err.source();
    }
    false
}

/// Issue 1431: whether the panel lists `cam` now. A venue camera always; a `visiting` camera
/// (the other venue's, a joint event) only once its relay, or the cambox with its id (shading#39),
/// has announced itself (`registration` is `Some`, stale or fresh), so a normal event shows only
/// the venue's own cameras.
pub fn camera_listed(cam: &CameraConfig, registration: Option<&RegistrationView>) -> bool {
    !cam.visiting || registration.is_some()
}

/// Rebuilds ONE camera's view (from its config + a fresh relay state) inside a copy of `current`
/// (issue 1337) — the pure core of the immediate-confirmation WS push after a shading write. Every
/// OTHER camera is untouched; if the camera id is not in the aggregate (config changed underneath)
/// the copy is returned unchanged. Pure — Tier-0 tested, so the "push only this camera, no re-poll"
/// decision is verified without standing up an HTTP server.
///
/// The camera's `preview_live` is carried over from its current view (issue 808): preview
/// liveness comes from the preview store at pump time, not from the relay, so a shading click
/// must not flip a live preview to the placeholder until the next pump tick.
pub fn aggregate_with_camera_update(
    current: &Aggregate,
    cam: &CameraConfig,
    relay_state: RelayState,
) -> Aggregate {
    let mut agg = current.clone();
    if let Some(slot) = agg.cameras.iter_mut().find(|c| c.id == cam.id) {
        let registration = slot.registration.take();
        let tally = slot.tally;
        *slot = camera_view(cam, Some(relay_state), slot.preview_live);
        slot.registration = registration;
        // shading#25: the tally comes from the tally service, not the relay.
        slot.tally = tally;
    }
    agg
}

/// The per-camera freshness rule between the pump and a write's confirmation (shading#27), pure.
///
/// The pump's `snapshot` polled every relay from `polled_from` on; a write whose relay answer
/// arrived AFTER that (`last_write_done[id] > polled_from`) already published a newer view of its
/// camera (`aggregate_with_camera_update`), and the snapshot may have read that relay before the
/// write landed. Such a camera keeps its `current` RELAY half (the state and what is derived from
/// it: reachability, the fps-vs-grab verdict, the control status); everything the service knows on
/// its own (registration, preview liveness, address, tally) comes from the snapshot, as does every
/// other camera. The snapshot's camera list and version win (a camera missing from `current` is
/// taken from the snapshot whatever its stamp). Live PP cam6, v0.2.10: f/3.8 flicked back to f/3.7
/// ~0.9 s after the press, then settled at the next pump tick.
pub fn merge_fresher(
    current: &Aggregate,
    snapshot: Aggregate,
    polled_from: Instant,
    last_write_done: &HashMap<String, Instant>,
) -> Aggregate {
    let mut merged = snapshot;
    for view in &mut merged.cameras {
        let written_after = last_write_done
            .get(&view.id)
            .is_some_and(|done| *done > polled_from);
        if !written_after {
            continue;
        }
        if let Some(fresher) = current.cameras.iter().find(|c| c.id == view.id) {
            tracing::debug!(id = %view.id, "pump snapshot older than the last write: kept the confirmed relay state");
            view.state = fresher.state.clone();
            view.reachable = fresher.reachable;
            view.relay_refused = fresher.relay_refused;
            view.grab_fps = fresher.grab_fps;
            view.grab_fps_desync = fresher.grab_fps_desync;
            view.fps_sync = fresher.fps_sync;
            view.fps_align_settable = fresher.fps_align_settable;
            view.control = fresher.control;
            // shading#47: derived from the relay's shutter, so it follows the kept state.
            view.shutter_mismatch = fresher.shutter_mismatch;
            view.lut_mismatch = fresher.lut_mismatch;
        }
    }
    merged
}

/// Polls relays and assembles the aggregate the panel renders.
#[derive(Clone)]
pub struct Aggregator {
    /// The POLL client (issue 1229 read-floor cadence): a short TOTAL timeout so one slow/down
    /// relay never stalls the ~2 s pump snapshot.
    client: reqwest::Client,
    /// The WRITE client (issue 1337): a dedicated `PUT /api/params` client with a 1 s CONNECT
    /// timeout but a 10 s TOTAL timeout — the relay's write-burst can legitimately take ~1 s to
    /// apply + read back, and the old 1.5 s TOTAL (shared with the poll client) timed out mid-apply
    /// so the panel never got a confirmation and the owner clicked again ("ani sa nezdvihne kým
    /// nepoklikám viackrát"). Separate client so tuning the write path never touches the poll path.
    write_client: reqwest::Client,
    version: String,
    /// Self-registered relays (issue 808): resolves a `register:<id>` camera address.
    registry: RelayRegistry,
    /// When each camera's last write got its relay answer with the post-write state (shading#27):
    /// the pump keeps the confirmed view of a camera written after its snapshot's polls started.
    last_write_done: Arc<Mutex<HashMap<String, Instant>>>,
    /// The latest tally from the strih tally service (shading#25), `None` while off / unknown.
    /// Every snapshot carries it, so the pump and `GET /api/cameras` never drop it.
    tally: Arc<Mutex<Option<TallyState>>>,
    /// The service's HTTPS state (shading#41), `None` without `[tls]`: every snapshot carries
    /// its status as `Aggregate.tls`.
    tls: Arc<Mutex<Option<Arc<crate::tls::TlsState>>>>,
    /// The service's on/off (shading#54): while off no relay is polled or written.
    power: Arc<ServicePower>,
    /// Which cameras should record on their cards, and since when they do (shading#87).
    record: Arc<RecordBook>,
    /// The venue's settings (shading#98): the shutter each camera is checked against.
    settings: SettingsStore,
    /// Each camera's last colours (shading#100).
    keep: ColorKeep,
}

impl Aggregator {
    pub fn new(version: impl Into<String>) -> anyhow::Result<Self> {
        Self::with_registry(version, RelayRegistry::new())
    }

    /// An aggregator that resolves `register:<id>` addresses through `registry` (issue 808).
    pub fn with_registry(
        version: impl Into<String>,
        registry: RelayRegistry,
    ) -> anyhow::Result<Self> {
        // The relays are on the rig LAN: never through a proxy, which would answer in their place.
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(1500))
            .build()?;
        let write_client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(1000))
            .timeout(Duration::from_millis(10_000))
            .build()?;
        Ok(Aggregator {
            client,
            write_client,
            version: version.into(),
            registry,
            last_write_done: Arc::new(Mutex::new(HashMap::new())),
            tally: Arc::new(Mutex::new(None)),
            tls: Arc::new(Mutex::new(None)),
            power: Arc::new(ServicePower::default()),
            record: Arc::new(RecordBook::default()),
            settings: SettingsStore::default(),
            keep: ColorKeep::default(),
        })
    }

    /// This aggregator with the service's on/off (shading#54).
    pub fn with_power(mut self, power: Arc<ServicePower>) -> Self {
        self.power = power;
        self
    }

    /// This aggregator with the stored record of the recordings (shading#87).
    pub fn with_record(mut self, record: Arc<RecordBook>) -> Self {
        self.record = record;
        self
    }

    pub fn record(&self) -> &Arc<RecordBook> {
        &self.record
    }

    /// This aggregator with the venue's settings (shading#98).
    pub fn with_settings(mut self, settings: SettingsStore) -> Self {
        self.settings = settings;
        self
    }

    pub fn settings(&self) -> &SettingsStore {
        &self.settings
    }

    /// This aggregator with the cameras' kept colours (shading#100).
    pub fn with_keep(mut self, keep: ColorKeep) -> Self {
        self.keep = keep;
        self
    }

    pub fn keep(&self) -> &ColorKeep {
        &self.keep
    }

    /// The last step of every view before it is published: what the service itself holds against
    /// it now (the expected shutter, the recordings). A snapshot polled before a change of the
    /// settings is judged by the new ones.
    fn judge(&self, agg: &mut Aggregate, learn: Learn<'_>) {
        self.settings.apply(agg);
        self.record.apply(agg, Moment::now(), learn);
    }

    pub(crate) fn write_client(&self) -> &reqwest::Client {
        &self.write_client
    }

    /// Where the camera's relay is reached now.
    pub(crate) fn address_of(&self, cam: &CameraConfig) -> Option<String> {
        let fallback = cam.fallback_address.as_deref();
        self.registry
            .resolve_camera(&cam.address, fallback, Instant::now())
    }

    /// The service's on/off (shading#54).
    pub fn power(&self) -> &Arc<ServicePower> {
        &self.power
    }

    /// Publishes a pump snapshot (shading#27, shading#25): under the channel's lock, so the view it
    /// replaces, the write stamps and the tally are all read at the moment of the publish. A write
    /// confirmed while the snapshot's polls ran (stamped before or during this call) keeps its
    /// camera's relay state; the tally is the one stored now (the tally task may have moved it
    /// while the polls ran; it publishes under this same lock). Lock order: the channel, then the
    /// stamp / tally mutexes; nothing takes them the other way round.
    pub fn publish_snapshot(
        &self,
        live_tx: &watch::Sender<Arc<Aggregate>>,
        snapshot: Aggregate,
        polled_from: Instant,
    ) {
        live_tx.send_modify(|current| {
            // shading#54: a snapshot polled while on, published after `PUT /api/state off` landed,
            // would overwrite the off view with stale cameras (the pump then parks). Read under the
            // channel's lock: `put_state` publishes the off view under the same lock after the flip.
            if !snapshot.off && !self.power.is_on() {
                tracing::debug!(
                    "pump snapshot dropped: the service was switched off while it polled"
                );
                return;
            }
            let merged = merge_fresher(current, snapshot, polled_from, &self.last_writes());
            let mut next = apply_tally(&merged, self.tally().as_ref());
            self.judge(&mut next, Learn::All);
            *current = Arc::new(next);
        });
    }

    /// Publishes the current view judged anew, no relay polled: a recording press began
    /// (shading#87), the settings changed (shading#98).
    pub fn republish(&self, live_tx: &watch::Sender<Arc<Aggregate>>) {
        live_tx.send_modify(|current| {
            let mut next = Aggregate::clone(current);
            self.judge(&mut next, Learn::Nobody);
            *current = Arc::new(next);
        });
    }

    /// The press on `cam` is over (shading#87), with the state its relay answered. `began` = it began to record on it. Both land in one
    /// publish, so no view judges the camera by what it said before the press.
    pub fn finish_record(
        &self,
        live_tx: &watch::Sender<Arc<Aggregate>>,
        cam: &CameraConfig,
        began: bool,
        relay_state: Option<RelayState>,
    ) {
        if relay_state.is_some() {
            self.note_write_done(&cam.id);
        }
        let says = relay_state.as_ref().and_then(|s| s.recording.as_ref());
        let still_records = says.is_some_and(|r| r.is_recording());
        live_tx.send_modify(|current| {
            self.record.finish(&cam.id, began, still_records);
            let (mut next, learn) = match relay_state {
                Some(state) if self.power.is_on() => (
                    aggregate_with_camera_update(current, cam, state),
                    Learn::One(cam.id.as_str()),
                ),
                _ => (Aggregate::clone(current), Learn::Nobody),
            };
            self.judge(&mut next, learn);
            *current = Arc::new(next);
        });
    }

    /// Pushes an immediate single-camera update over the live WS channel (issue 1337): rebuilds ONLY
    /// `cam`'s view from the state the relay answered a write with, and republishes. A no-op if the
    /// camera vanished from the config in between. The pump keeps publishing full snapshots on its
    /// own cadence; this just shortcuts the confirmation of a just-applied write.
    pub fn publish_update(
        &self,
        live_tx: &watch::Sender<Arc<Aggregate>>,
        cam: &CameraConfig,
        relay_state: RelayState,
    ) {
        // Under the channel's lock (shading#27): the pump's merge and this update never interleave.
        live_tx.send_modify(|current| {
            // shading#54: a write answered after the service went off must not bring a camera back
            // into the off view.
            if !self.power.is_on() {
                return;
            }
            let mut next = aggregate_with_camera_update(current, cam, relay_state);
            self.judge(&mut next, Learn::One(&cam.id));
            *current = Arc::new(next);
        });
    }

    /// Attaches the service's HTTPS state (shading#41): every later snapshot reports it.
    pub fn set_tls(&self, tls: Arc<crate::tls::TlsState>) {
        *self.tls.lock().unwrap_or_else(|e| e.into_inner()) = Some(tls);
    }

    /// `Aggregate.tls` now: `None` without `[tls]`.
    pub fn tls_status(&self) -> Option<bkshading_proto::wire::TlsStatus> {
        self.tls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|tls| tls.status())
    }

    /// The tally every snapshot applies (shading#25).
    pub fn tally(&self) -> Option<TallyState> {
        *self.tally.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stores the tally the tally task read (shading#25).
    pub fn set_tally(&self, tally: Option<TallyState>) {
        *self.tally.lock().unwrap_or_else(|e| e.into_inner()) = tally;
    }

    /// The write stamps [`merge_fresher`] reads (a copy: one entry per camera).
    pub fn last_writes(&self) -> HashMap<String, Instant> {
        self.last_write_done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Records that `id`'s write just got its post-write state from the relay (shading#27).
    pub fn note_write_done(&self, id: &str) {
        self.last_write_done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), Instant::now());
    }

    /// One aggregate snapshot across every configured camera. `previews` is the preview store
    /// the per-camera workers fill; each camera's `preview_live` is read from it after the relay
    /// polls, against `cfg.preview`'s freshness bound (issue 808).
    pub async fn snapshot(&self, cfg: &ServiceConfig, previews: &PreviewStore) -> Aggregate {
        self.snapshot_timed(cfg, previews).await.0
    }

    /// [`Self::snapshot`] and the moment its relay polls started (`polled_from`, taken BEFORE any
    /// poll), for the pump's [`merge_fresher`] (shading#27).
    pub async fn snapshot_timed(
        &self,
        cfg: &ServiceConfig,
        previews: &PreviewStore,
    ) -> (Aggregate, Instant) {
        let polled_from = Instant::now();
        // issue 1431: a visiting camera (the other venue's) is listed, and polled, only once its
        // relay has announced itself here; a normal event lists only the venue's own cameras.
        // shading#39: the cambox with the camera's own id (`camN`) counts too, so a camera on an
        // Orange stays listed while its Orange is off. Presence only: control and the shown
        // registration come from the relay in `address`, never from that cambox.
        let listed: Vec<&CameraConfig> = cfg
            .cameras
            .iter()
            .filter(|cam| {
                let now = Instant::now();
                let present = self
                    .registry
                    .view_for(&cam.address, now)
                    .or_else(|| self.registry.status(&cam.id, now));
                // shading#87: a camera that should record is never dropped from the page.
                camera_listed(cam, present.as_ref()) || self.record.expects(&cam.id)
            })
            .collect();
        // Poll every relay CONCURRENTLY: /api/cameras latency is bounded by the SLOWEST relay
        // (~one client timeout), not the SUM — the normal M1 state has several relays down, and
        // each unreachable relay would otherwise burn a full connect timeout in series.
        // shading#54: a switched-off service polls nothing (every camera reads not reached).
        let off = !self.power.is_on();
        let states = if off {
            listed.iter().map(|_| Polled::default()).collect()
        } else {
            futures::future::join_all(listed.iter().map(|cam| self.poll_state(cam))).await
        };
        // Read the clock AFTER the polls (up to one client timeout), so liveness is judged at the
        // moment the snapshot is published.
        let now_ms = wall_clock_ms();
        let now = Instant::now();
        let max_age_ms = cfg.preview.max_frame_age_ms();
        let cameras = listed
            .into_iter()
            .zip(states)
            .map(|(cam, polled)| {
                // An off service holds no preview receiver: a frame stored just before is not live.
                let live = !off && previews.is_live(&cam.id, now_ms, max_age_ms);
                let mut view = camera_view(cam, polled.state, live);
                view.relay_refused = polled.refused;
                view.registration = self.registry.view_for(&cam.address, now);
                view
            })
            .collect();
        let agg = Aggregate {
            version: self.version.clone(),
            cameras,
            tls: self.tls_status(),
            off,
            view: cfg.view_link(),
        };
        let mut agg = apply_tally(&agg, self.tally().as_ref());
        self.judge(&mut agg, Learn::Nobody);
        (agg, polled_from)
    }

    /// Reads one relay's `/api/state`, returning `None` if unreachable / malformed.
    async fn poll_state(&self, cam: &CameraConfig) -> Polled {
        let Some(address) = self.registry.resolve_camera(
            &cam.address,
            cam.fallback_address.as_deref(),
            Instant::now(),
        ) else {
            tracing::debug!(id = %cam.id, address = %cam.address, "relay not registered (or stale)");
            return Polled::default();
        };
        let url = format!("http://{address}/api/state");
        match self.client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => Polled {
                state: resp.json::<RelayState>().await.ok(),
                refused: false,
            },
            Ok(resp) => {
                // issue 1309: DEBUG, not WARN — the per-poll (~2 s) reachability state is logged
                // ONCE per transition by `monitor::reach_transitions` in the pump; a per-poll WARN
                // here is the 365 KB/run "relay unreachable" spam the ticket measured.
                tracing::debug!(id = %cam.id, status = %resp.status(), "relay state non-200");
                Polled::default()
            }
            Err(e) => {
                tracing::debug!(id = %cam.id, error = %e, "relay unreachable");
                Polled {
                    state: None,
                    refused: connection_refused(&e),
                }
            }
        }
    }

    /// Forwards a shading write to the camera's relay (`PUT /api/params`). issue 1309 logs EVERY
    /// forward (id, params, status, latency, error body); issue 1337 uses the dedicated 10 s write
    /// client (so a legitimately ~1 s relay apply no longer times out mid-write) AND returns the
    /// relay's projected state from the `{"applied":n,"state":{...}}` body so the caller can push an
    /// immediate confirmation to the panel. A 202 queued write (or a body without `state`) yields
    /// `Ok(None)` — no immediate state; the pump's next snapshot / burst-close read covers it.
    pub async fn forward_set(
        &self,
        cam: &CameraConfig,
        req: &SetRequest,
    ) -> anyhow::Result<Option<RelayState>> {
        let Some(color) = &req.color else {
            return self.send_set(cam, req).await;
        };
        let press = self.keep.asked(&cam.id, color, wall_clock_ms());
        let result = self.send_set(cam, req).await;
        let outcome = match &result {
            Ok(Some(state)) => Outcome::State(state),
            Err(e) if surely_not_sent(e) => Outcome::NotSent,
            Ok(None) | Err(_) => Outcome::Unknown,
        };
        self.keep.done(&cam.id, press, outcome, wall_clock_ms());
        result
    }

    /// The write itself, unknown to the colour keeper.
    pub(crate) async fn send_set(
        &self,
        cam: &CameraConfig,
        req: &SetRequest,
    ) -> anyhow::Result<Option<RelayState>> {
        let params = summarize_set_request(req);
        if !self.power.is_on() {
            tracing::info!(id = %cam.id, params = %params, "PUT /api/params refused: the service is switched off");
            return Err(ForwardError {
                message: "the shading service is switched off: nothing sent".into(),
                reason: Some(NotAppliedReason::ServiceOff.as_str().to_string()),
                camera_status: None,
            }
            .into());
        }
        let Some(address) = self.registry.resolve_camera(
            &cam.address,
            cam.fallback_address.as_deref(),
            Instant::now(),
        ) else {
            tracing::error!(id = %cam.id, params = %params, address = %cam.address,
                "PUT /api/params -> relay not registered (or stale)");
            return Err(ForwardError {
                message: format!("relay {} is not registered", cam.id),
                reason: Some(NotAppliedReason::RelayUnreachable.as_str().to_string()),
                camera_status: None,
            }
            .into());
        };
        let url = format!("http://{address}/api/params");
        let start = Instant::now();
        let result = self.write_client.put(&url).json(req).send().await;
        let latency_ms = start.elapsed().as_millis() as u64;
        match result {
            Ok(resp) if resp.status().is_success() => {
                let status = resp.status();
                // issue 1337: parse the relay's returned state (present on a 200 applied write).
                let state = resp
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .as_ref()
                    .and_then(|b| b.get("state"))
                    .and_then(|s| serde_json::from_value::<RelayState>(s.clone()).ok());
                tracing::info!(id = %cam.id, params = %params, status = %status, latency_ms,
                    has_state = state.is_some(), "PUT /api/params -> relay ok");
                if state.is_some() {
                    // shading#27: the caller publishes this post-write state; a pump snapshot
                    // polled before now must not replace it.
                    self.note_write_done(&cam.id);
                }
                Ok(state)
            }
            Ok(resp) => {
                let status = resp.status();
                // shading#17: the relay's reason headers (a relay older than 0.2.14 sends none).
                let header = |name: &str| {
                    resp.headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string)
                };
                // Passed on as the relay's own word (a newer relay's value reaches the panel as
                // it was sent), only when it is a plain kebab-case token.
                let reason = header(NOT_APPLIED_REASON_HEADER)
                    .map(|w| w.trim().to_string())
                    .filter(|w| reason_token_ok(w));
                let camera_status =
                    header(CAMERA_STATUS_HEADER).and_then(|v| v.trim().parse::<u16>().ok());
                let body = resp.text().await.unwrap_or_default();
                let body_tail: String = body.chars().take(500).collect();
                tracing::error!(id = %cam.id, params = %params, status = %status, latency_ms,
                    reason = ?reason, camera_status = ?camera_status,
                    body = %body_tail, "PUT /api/params -> relay non-2xx");
                Err(ForwardError {
                    message: format!("relay {} returned {}", cam.id, status),
                    reason,
                    camera_status,
                }
                .into())
            }
            Err(e) => {
                tracing::error!(id = %cam.id, params = %params, latency_ms, error = %e,
                    "PUT /api/params -> relay unreachable");
                let message = format!("relay {} unreachable: {e}", cam.id);
                Err(anyhow::Error::new(e).context(ForwardError {
                    message,
                    reason: Some(NotAppliedReason::RelayUnreachable.as_str().to_string()),
                    camera_status: None,
                }))
            }
        }
    }
}

impl Aggregator {
    /// Forwards one of the Orange's Bluetooth actions (shading#45) to the camera's relay, with the
    /// write client bounded by [`BLE_ACTION_TIMEOUT`]: `POST /api/ble/pair`, `POST /api/ble/pin`,
    /// `POST /api/ble/cancel`, `POST /api/ble/scan`, `PUT /api/ble/name`, `PUT /api/transport`. The relay's status and typed answer come back as sent; no relay = 502
    /// `relay-unreachable`. Only a handheld (`sbc-relay`) block may do it: Bluetooth is the gimbal
    /// handheld's exception (the owner's 14.12.2026 ruling), so any other block answers 409
    /// `not-handheld`, nothing sent.
    pub async fn forward_ble(
        &self,
        cam: &CameraConfig,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> (u16, BleActionAnswer) {
        if !self.power.is_on() {
            tracing::info!(id = %cam.id, path, "Bluetooth action refused: the service is switched off");
            return (409, BleActionAnswer::refused(BleRefusal::ServiceOff));
        }
        if cam.transport != Transport::SbcRelay {
            tracing::warn!(id = %cam.id, path, transport = ?cam.transport,
                "Bluetooth action refused: not a handheld (sbc-relay) block");
            return (409, BleActionAnswer::refused(BleRefusal::NotHandheld));
        }
        let unreachable = || (502, BleActionAnswer::refused(BleRefusal::RelayUnreachable));
        let Some(address) = self.registry.resolve_camera(
            &cam.address,
            cam.fallback_address.as_deref(),
            Instant::now(),
        ) else {
            tracing::error!(id = %cam.id, path, "Bluetooth action -> relay not registered (or stale)");
            return unreachable();
        };
        let url = format!("http://{address}{path}");
        let start = Instant::now();
        let result = self
            .write_client
            .request(method.clone(), &url)
            .json(&body)
            .timeout(BLE_ACTION_TIMEOUT)
            .send()
            .await;
        let latency_ms = start.elapsed().as_millis() as u64;
        match result {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let text = resp.text().await.unwrap_or_default();
                match serde_json::from_str::<BleActionAnswer>(&text) {
                    Ok(answer) => {
                        tracing::info!(id = %cam.id, %method, path, status, latency_ms,
                            ok = answer.ok, refusal = ?answer.refusal, restarting = answer.restarting,
                            "Bluetooth action -> relay answered");
                        (status, answer)
                    }
                    Err(e) => {
                        // An older relay (no such route: 404 text) or a broken answer.
                        let tail: String = text.chars().take(300).collect();
                        tracing::error!(id = %cam.id, %method, path, status, latency_ms,
                            error = %e, body = %tail, "Bluetooth action -> relay answer unreadable");
                        (502, BleActionAnswer::refused(BleRefusal::Other))
                    }
                }
            }
            Err(e) => {
                tracing::error!(id = %cam.id, %method, path, latency_ms, error = %e,
                    "Bluetooth action -> relay unreachable");
                unreachable()
            }
        }
    }
}

impl Aggregator {
    /// Asks the camera's relay to switch it to Blackmagic RAW (shading#83,
    /// `POST /api/color/raw-codec`). A relay older than 0.2.44 has no such route: `not-supported`.
    pub async fn forward_raw_codec(&self, cam: &CameraConfig) -> RawCodecAnswer {
        if !self.power.is_on() {
            tracing::info!(id = %cam.id, "raw-codec switch refused: the service is switched off");
            return RawCodecAnswer::refused(RawCodecRefusal::ServiceOff);
        }
        let Some(address) = self.registry.resolve_camera(
            &cam.address,
            cam.fallback_address.as_deref(),
            Instant::now(),
        ) else {
            tracing::error!(id = %cam.id, "raw-codec switch -> relay not registered (or stale)");
            return RawCodecAnswer::refused(RawCodecRefusal::RelayUnreachable);
        };
        let url = format!("http://{address}/api/color/raw-codec");
        let start = Instant::now();
        let result = self.write_client.post(&url).send().await;
        let latency_ms = start.elapsed().as_millis() as u64;
        let resp = match result {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(id = %cam.id, latency_ms, error = %e, "raw-codec switch -> relay unreachable");
                return RawCodecAnswer::refused(RawCodecRefusal::RelayUnreachable);
            }
        };
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            tracing::warn!(id = %cam.id, latency_ms, "raw-codec switch -> the relay is too old for it");
            return RawCodecAnswer::refused(RawCodecRefusal::NotSupported);
        }
        let text = resp.text().await.unwrap_or_default();
        match serde_json::from_str::<RawCodecAnswer>(&text) {
            Ok(answer) => {
                tracing::info!(id = %cam.id, status = %status, latency_ms, ok = answer.ok,
                    refusal = ?answer.refusal, codec = ?answer.codec, "raw-codec switch -> relay answered");
                if answer.state.is_some() {
                    self.note_write_done(&cam.id);
                }
                answer
            }
            Err(e) => {
                let tail: String = text.chars().take(300).collect();
                tracing::error!(id = %cam.id, status = %status, latency_ms, error = %e, body = %tail,
                    "raw-codec switch -> relay answer unreadable");
                RawCodecAnswer::refused(RawCodecRefusal::Unknown)
            }
        }
    }
}

/// Whether a write that failed with `e` surely never reached the camera: the service or the relay is
/// off, the camera is offline, a value is out of range, the relay is not registered or did not take the connection.
fn surely_not_sent(e: &anyhow::Error) -> bool {
    if let Some(sent) = e.chain().find_map(|c| c.downcast_ref::<reqwest::Error>()) {
        return sent.is_connect();
    }
    let reason = e
        .downcast_ref::<ForwardError>()
        .and_then(|f| f.reason.as_deref());
    [
        NotAppliedReason::ServiceOff,
        NotAppliedReason::RelayOff,
        NotAppliedReason::CameraOffline,
        NotAppliedReason::NotInChoices,
        NotAppliedReason::RelayUnreachable,
    ]
    .iter()
    .any(|r| reason == Some(r.as_str()))
}

/// How long a forwarded Bluetooth action may take: a transport switch without an address scans
/// 6 s, then opens the root's rw window (up to 5 ro attempts 1 s apart). The write client's 10 s
/// would answer "relay unreachable" for a switch the relay did make.
pub const BLE_ACTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a forwarded write failed (shading#17): the text the service answers with, and the reason
/// (with the camera's own status for `camera-refused`) the panel shows. `reason` is `None` for a
/// relay older than 0.2.14, or a failure the relay could not classify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardError {
    pub message: String,
    /// A [`NotAppliedReason`] wire word, kept as sent so a newer relay's value passes through.
    pub reason: Option<String>,
    pub camera_status: Option<u16>,
}

impl std::fmt::Display for ForwardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ForwardError {}

/// Whether a relay's reason header is a plain kebab-case token (`[a-z0-9-]`, 1..=48), safe to
/// pass on to the panel unchanged.
pub fn reason_token_ok(word: &str) -> bool {
    (1..=48).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
