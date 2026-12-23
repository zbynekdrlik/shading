//! The relay's camera session: one Blackmagic camera driven through its REST API (shading#6).
//!
//! The owner's decision (shading#6, 9.11.2026): the relay talks to the camera through the
//! official Blackmagic REST API over the camera's own USB-C CDC-NCM link, not the `gphoto2` CLI.
//! [`rest`] is the HTTP client, [`discover`] finds the camera's address on that link, and the pure
//! mapping lives in `bkshading_proto::read`. What this module keeps from the PTP relay:
//! - the read floor (issue 1229): `/api/state` is served from a cache between real reads, so the
//!   service's 2 s poll never becomes a steady stream of requests on the shared USB bus;
//! - the single-flight FIFO write gate (issue 1309/1337): concurrent SETs never write at once, and
//!   20 rapid clicks are 20 in-order camera writes;
//! - the `notApplied` report (issue 1343), now from the read-back after each write;
//! - the outside-change report (shading#46, [`drift`]): a plain read that differs from the relay's
//!   last write or read, with no write in between, is logged at WARN and kept in the state.
//!
//! What REST made obsolete is gone: the persistent `gphoto2 --shell`, the paced key reads, and the
//! 0x5007 aperture converge/settle (issue 1452). `GET lens/iris` returns the f-stop the lens
//! actually landed on.
//!
//! [`focus`] (shading#74) is the one path past all of that: single focus commands for autofocus.
//!
//! [`ble`] is the second transport (shading#45, the gimbal handheld only): the same HTTP API and
//! `RelayState` over Bluetooth LE, for a camera whose USB-C another device holds.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use bkshading_proto::mapping::aperture_probe_target;
use bkshading_proto::read::{
    fps_supported, iris_moved, not_applied_keys, params_and_caps, plan_writes, FpsNotSettable,
    RestWrite, WriteBasis,
};
use bkshading_proto::wire::{
    summarize_set_request, NotAppliedReason, OfflineReason, RelayState, SetQueue, SetRequest,
    SubmitAction,
};

pub mod ble;
pub mod color;
pub mod discover;
pub mod drift;
pub mod focus;
mod lens_memory;
pub mod lut;
pub mod offline;
mod reads;
pub mod record;
pub mod rest;

pub use discover::{
    camera_links, parse_inet, parse_lease, peer_of, CameraLink, DiscoverPaths,
    BLACKMAGIC_USB_VENDOR, CAMERA_LINK_DRIVER,
};
pub use drift::{DriftTracker, Unsettled, DRIFT_KEYS};
pub use lens_memory::{FocalKey, LensMemory};
pub use reads::{
    parse_capture_fps_env, parse_min_read_interval_env, read_is_fresh, wall_clock_ms, InstantClock,
    MonoClock, DEFAULT_MIN_READ_INTERVAL_MS, MAX_MIN_READ_INTERVAL_MS,
};
pub use rest::{
    parse_camera_addr, CameraAddr, RestClient, RestError, WriteFailed, CAMERA_HTTP_PORT,
    REST_TIMEOUT,
};

/// The model the relay reports when the camera names itself nowhere (no `system/product`, no USB
/// product string, e.g. a fixed `--camera` address on a 6K at fw 8.6).
pub const FALLBACK_CAMERA_MODEL: &str = "Blackmagic camera";

/// How long the relay waits after a write that moved the iris before reading it back: the iris
/// motor takes about a second to land (live on cam5), and the read-back is what the panel shows.
pub const APERTURE_READBACK_DELAY_MS: u64 = 1000;

/// A write drain that has run this long answers its caller and hands any still-queued SETs to a
/// background drain (shading#6): the service's write client gives up at 10 s, and a run of aperture
/// steps costs ~0.4-3 s per press (0.2.5).
pub const DRAIN_ANSWER_BUDGET_MS: u64 = 6000;

/// How long an `apertureStep` probe waits for the iris to leave its current f-stop before it widens
/// the target (shading#6). 0.2.1 waited 1.2 s; live 10.11.2026 a `GET lens/iris` after a
/// `PUT lens/iris` reads the moved `apertureStop` within <= 340 ms on cam5 (Pocket 4K fw 9.8) and
/// ~220 ms on cam3 (6K fw 8.6), so 0.5 s covers it with margin (0.2.5). Only the wait shrinks,
/// never the 1/16-stop increment: a probe that lands is waited out until two reads agree, so the
/// next probe is never written while the iris travels.
pub const IRIS_PROBE_WAIT_MS: u64 = 500;

/// The most probes one `apertureStep` writes that the iris does not follow before the press gives
/// up (1/16 stop each, so 3/8 stop of travel). The first probe that crosses the midpoint to the
/// next native step lands, so a lens with steps up to 3/4 stop apart still lands within this;
/// cam5's widest live case (its zoom-shifted 4.4 end against a description min of 4.1) needs 4.
/// An iris that follows nothing (auto exposure, a manual lens, a cam7-class body) costs at most
/// this many waits and is reported in `notApplied` as `apertureStep`.
pub const MAX_DEAD_APERTURE_PROBES: u32 = 6;

/// A write drain that has run this long reads back WITHOUT the iris wait from then on (shading#6):
/// SETs that keep arriving during read-backs add rounds, and the first caller's PUT must answer
/// well inside the service's 10 s write-client timeout. The next poll shows the landed iris.
pub const DRAIN_SETTLE_BUDGET_MS: u64 = 4000;

/// The longest a cached read is used as a write's basis (shading#6), shorter than the read floor:
/// a format, shutter-unit or iris change made on the camera body shortly before a click is seen.
pub const WRITE_BASIS_MAX_AGE_MS: u64 = 2000;

/// How the relay finds its camera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraLocator {
    /// A fixed address (`--camera` / `BKSHADING_CAMERA`).
    Fixed(CameraAddr),
    /// The DHCP server on the camera's `cdc_ncm` link ([`discover`]), at `port`.
    Discover { paths: DiscoverPaths, port: u16 },
}

impl CameraLocator {
    /// The default: discovery on the real sysfs + networkd lease paths, HTTP port 80.
    pub fn discover() -> Self {
        CameraLocator::Discover {
            paths: DiscoverPaths::default(),
            port: CAMERA_HTTP_PORT,
        }
    }

    /// The addresses to try this time (each with the USB product string of the camera behind it,
    /// when discovery found one), one line describing how they were found, and whether discovery
    /// found a camera link at all (shading#14: a link without an address is not a missing link).
    fn candidates(&self) -> (Vec<(CameraAddr, Option<String>)>, String, bool) {
        match self {
            CameraLocator::Fixed(addr) => (
                vec![(addr.clone(), None)],
                format!("fixed address {addr}"),
                true,
            ),
            CameraLocator::Discover { paths, port } => {
                let links = camera_links(paths);
                let addrs = links
                    .iter()
                    .filter_map(|l| {
                        l.camera_ip.map(|ip| {
                            (
                                CameraAddr {
                                    host: ip.to_string(),
                                    port: *port,
                                },
                                l.usb_product.clone(),
                            )
                        })
                    })
                    .collect();
                (addrs, discover::describe(&links), !links.is_empty())
            }
        }
    }
}

/// The outcome of a [`CameraSession::submit`] (issue 1309 single-flight; issue 1337 immediate
/// response). `Applied` = this call ran the write(s) now and carries the count PLUS the camera's
/// state read back after them, so the service pushes a confirmation at once. `Queued` = a write
/// was already in flight, so this SET was appended to the FIFO queue and will be applied IN ORDER
/// by that in-flight worker (never two concurrent writes — the issue-1309 guarantee).
#[derive(Debug, Clone, PartialEq)]
pub enum ApplyOutcome {
    Applied {
        count: usize,
        state: Box<RelayState>,
    },
    Queued,
}

/// RAII guard around the single-flight write drain (issue 1309): while `armed`, its `Drop` resets
/// the [`SetQueue`] gate so a PANIC inside a write can never leave shading permanently wedged
/// (`in_flight` stuck true -> every later SET queues forever).
struct FlightGuard<'a> {
    queue: &'a Mutex<SetQueue>,
    armed: bool,
}

impl FlightGuard<'_> {
    /// Abort the flight (drop in-flight + pending) and disarm the guard, logging every dropped,
    /// already-acknowledged follow-up at warn.
    fn disarm_and_abort(&mut self, why: &str) {
        self.armed = false;
        let dropped = lock(self.queue).abort();
        for req in &dropped {
            tracing::warn!(
                dropped = %summarize_set_request(req), why,
                "shading SET dropped: a queued follow-up (already acknowledged) was not applied"
            );
        }
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.disarm_and_abort("the in-flight write panicked; single-flight gate reset");
        }
    }
}

/// Poison-immune lock: a panic under a lock must not wedge every later request.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One cached read (issue 1229): the state, the write basis it gave (when the camera answered) and
/// when it was read. A write inside the read floor plans on this basis instead of reading again.
struct CachedRead {
    state: RelayState,
    basis: Option<WriteBasis>,
    read_at_ms: u64,
}

/// The camera the session talks to: its client and model, found once and kept until a read fails.
#[derive(Debug, Clone)]
struct Link {
    client: RestClient,
    model: String,
}

/// One real read: the state to report and, when the camera answered, the basis to plan writes on.
struct Reading {
    state: RelayState,
    basis: Option<WriteBasis>,
}

/// The writes of one drain, accumulated for the read-back comparison.
#[derive(Default)]
struct DrainLog {
    count: usize,
    written: SetRequest,
    aperture_written: bool,
    /// Keys to report as not applied that the read-back comparison cannot see (an `apertureStep`
    /// the iris did not follow), each with why (shading#17).
    not_applied: Vec<(String, NotAppliedReason)>,
    /// An `apertureStep` ran in this round.
    stepped: bool,
    /// An absolute iris write (`apertureNorm`) may still be travelling: the next step waits it out
    /// once, then clears this.
    iris_travelling: bool,
}

impl DrainLog {
    /// `key` was not applied, for `reason` (shading#17). The first reason for a key stays.
    fn refuse(&mut self, key: &str, reason: NotAppliedReason) {
        if !self.not_applied.iter().any(|(k, _)| k == key) {
            self.not_applied.push((key.to_string(), reason));
        }
    }
}

/// One camera the relay owns, driven through its REST API.
pub struct CameraSession {
    locator: CameraLocator,
    version: String,
    /// The box's capture-mode fps (issue 809), reported in every state (a box property).
    capture_fps: Option<i64>,
    /// Minimum interval between real reads (issue 1229).
    min_read_interval_ms: u64,
    clock: Box<dyn MonoClock>,
    timeout: Duration,
    aperture_readback_delay_ms: u64,
    drain_settle_budget_ms: u64,
    iris_probe_wait_ms: u64,
    drain_answer_budget_ms: u64,
    /// The last real read. The lock is held ACROSS a read, so concurrent `/api/state` requests
    /// coalesce to one camera read per floor.
    read_cache: Mutex<Option<CachedRead>>,
    /// Last online/offline state: one info line per flip (issue 1309).
    last_online: Mutex<Option<bool>>,
    /// The camera found by the last successful probe; dropped when a read fails, so a camera that
    /// went away (or got a new lease) is found again.
    link: Mutex<Option<Link>>,
    /// The last discovery description, logged only when it changes.
    last_discovery: Mutex<Option<String>>,
    /// Endpoints already logged as not served by this camera (logged once each).
    reported_missing: Mutex<std::collections::BTreeSet<String>>,
    /// The lowest and highest f-stop this link has reported, for the slider grid of a lens with
    /// no `lens/iris/description`. Reset with the link.
    seen_stops: Mutex<Option<(f64, f64)>>,
    /// The lens's steps and ends learned per focal length (shading#6, 0.2.5). Reset with the link.
    /// A leaf lock: never held across camera IO.
    lens: Mutex<LensMemory>,
    /// Single-flight FIFO gate for writes (issue 1309/1337).
    set_queue: Mutex<SetQueue>,
    /// The baseline of the watched values and the outside changes seen (shading#46). A leaf lock:
    /// never held across camera IO.
    drift: Mutex<DriftTracker>,
    /// The display LUT reads (shading#47): the display list per link, the last state logged.
    lut: lut::LutReader,
    /// The colour corrector's own lane (shading#83).
    color: color::ColorLane,
    /// Recording on the camera's card, its own lane as well (shading#87).
    record: record::RecordLane,
    /// Held over a write of `system/format`: a frame rate and a codec switch each send the whole
    /// format, so one must not write back what the other just changed (shading#83). A recording is
    /// not started meanwhile (shading#87).
    format_io: Mutex<()>,
    /// Focus commands and reads past every lock above (shading#74).
    focus: Arc<focus::FocusLane>,
}

impl CameraSession {
    pub fn new(locator: CameraLocator, version: impl Into<String>) -> Self {
        CameraSession {
            locator,
            version: version.into(),
            capture_fps: None,
            min_read_interval_ms: DEFAULT_MIN_READ_INTERVAL_MS,
            clock: Box::new(InstantClock::new()),
            timeout: REST_TIMEOUT,
            aperture_readback_delay_ms: APERTURE_READBACK_DELAY_MS,
            drain_settle_budget_ms: DRAIN_SETTLE_BUDGET_MS,
            iris_probe_wait_ms: IRIS_PROBE_WAIT_MS,
            drain_answer_budget_ms: DRAIN_ANSWER_BUDGET_MS,
            read_cache: Mutex::new(None),
            last_online: Mutex::new(None),
            link: Mutex::new(None),
            last_discovery: Mutex::new(None),
            reported_missing: Mutex::new(std::collections::BTreeSet::new()),
            seen_stops: Mutex::new(None),
            lens: Mutex::new(LensMemory::default()),
            set_queue: Mutex::new(SetQueue::default()),
            drift: Mutex::new(DriftTracker::default()),
            lut: lut::LutReader::default(),
            color: color::ColorLane::default(),
            record: record::RecordLane::default(),
            format_io: Mutex::new(()),
            focus: Arc::new(focus::FocusLane::new(
                focus::FOCUS_TIMEOUT,
                focus::FOCUS_MAX_WAIT,
            )),
        }
    }

    /// Sets the box's capture-mode fps this relay reports (issue 809).
    pub fn with_capture_fps(mut self, capture_fps: Option<i64>) -> Self {
        self.capture_fps = capture_fps;
        self
    }

    /// Sets the read floor (issue 1229).
    pub fn with_min_read_interval_ms(mut self, ms: u64) -> Self {
        self.min_read_interval_ms = ms;
        self
    }

    /// Injects a [`MonoClock`] (tests drive the floor without real sleeps).
    pub fn with_clock(mut self, clock: Box<dyn MonoClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the pause before the read-back after a write that moved the iris. Production keeps
    /// [`APERTURE_READBACK_DELAY_MS`]; tests shorten it.
    pub fn with_aperture_readback_delay_ms(mut self, ms: u64) -> Self {
        self.aperture_readback_delay_ms = ms;
        self
    }

    /// Sets the drain time after which read-backs skip the iris wait. Production keeps
    /// [`DRAIN_SETTLE_BUDGET_MS`]; tests shorten it.
    pub fn with_drain_settle_budget_ms(mut self, ms: u64) -> Self {
        self.drain_settle_budget_ms = ms;
        self
    }

    /// Sets how long an `apertureStep` probe waits for the iris to move before widening. Production
    /// keeps [`IRIS_PROBE_WAIT_MS`]; tests shorten it.
    pub fn with_iris_probe_wait_ms(mut self, ms: u64) -> Self {
        self.iris_probe_wait_ms = ms;
        self
    }

    /// Sets the drain time after which the caller is answered and the rest of the queue drains in
    /// the background. Production keeps [`DRAIN_ANSWER_BUDGET_MS`]; tests shorten it.
    pub fn with_drain_answer_budget_ms(mut self, ms: u64) -> Self {
        self.drain_answer_budget_ms = ms;
        self
    }

    /// Sets one camera request's deadline. Production keeps [`REST_TIMEOUT`]; a test that holds
    /// the camera's answer needs a longer one.
    pub fn with_rest_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn version(&self) -> String {
        self.version.clone()
    }

    fn offline(&self, camera: Option<String>, reason: OfflineReason) -> RelayState {
        RelayState {
            camera,
            capture_fps: self.capture_fps,
            offline_reason: Some(reason),
            ..RelayState::offline(self.version.clone())
        }
    }

    /// The camera to talk to: the one found before, else the first candidate address that answers
    /// `GET system/product` with a product name. Without one, why not (shading#14).
    fn link(&self) -> std::result::Result<Link, OfflineReason> {
        let mut cached = lock(&self.link);
        if let Some(l) = cached.as_ref() {
            return Ok(l.clone());
        }
        let (addrs, how, links_found) = self.locator.candidates();
        let mut tried: Vec<String> = Vec::new();
        let mut failures: Vec<OfflineReason> = Vec::new();
        for (addr, usb_product) in addrs {
            let client = RestClient::new(addr.clone(), self.timeout);
            match self.probe_camera(&client, usb_product) {
                Ok((model, confirmed_by)) => {
                    tracing::info!(
                        camera = %addr, model = %model, confirmed_by, found_by = %how,
                        "camera found (REST API answers)"
                    );
                    *lock(&self.last_discovery) = None;
                    let link = Link { client, model };
                    self.focus.set_camera(Some(&link.client));
                    *cached = Some(link.clone());
                    return Ok(link);
                }
                Err((e, why)) => {
                    failures.push(why);
                    tried.push(format!("{addr}: {e}"));
                }
            }
        }
        let reason = offline::lookup_reason(links_found, failures);
        let summary = if tried.is_empty() {
            how
        } else {
            format!("{how}; {}", tried.join("; "))
        };
        let mut last = lock(&self.last_discovery);
        if last.as_deref() != Some(summary.as_str()) {
            tracing::warn!(discovery = %summary, reason = ?reason, "no camera reachable over REST");
            *last = Some(summary);
        }
        Err(reason)
    }

    /// Tells a camera from anything else at `client`'s address, and names it (shading#6, 0.2.2).
    /// `system/product` names it when the firmware serves it. A firmware without it (the 6K at
    /// fw 8.6 answers 404) is confirmed by `GET lens/iris` 200, else `GET /system` 2xx, and named by
    /// the USB product string of the device behind the link, else "Blackmagic camera". A transport
    /// failure on the first probe ends it: nothing answers there.
    fn probe_camera(
        &self,
        client: &RestClient,
        usb_product: Option<String>,
    ) -> std::result::Result<(String, &'static str), (String, OfflineReason)> {
        let fail = |e: &RestError, what: String| (what, offline::probe_error_reason(e));
        let fallback = || {
            usb_product
                .clone()
                .unwrap_or_else(|| FALLBACK_CAMERA_MODEL.to_string())
        };
        match client.product() {
            Ok(p) => {
                if let Some(model) = p.model() {
                    return Ok((model, "system/product"));
                }
            }
            Err(RestError::Transport(e)) => return Err((e, OfflineReason::CameraNotAnswering)),
            Err(e) if not_served(&e) => self.note_missing(bkshading_proto::rest::PRODUCT, &e),
            // A 500/503 (a camera still booting) or a body that does not decode: not a firmware
            // fact. Do not settle for a fallback name; the next read probes again. A redirect
            // (307, Web media manager off on PP cam7) ends here too: REST is not served.
            Err(e) => return Err(fail(&e, format!("system/product: {e}"))),
        }
        match client.get_json::<bkshading_proto::rest::Iris>(bkshading_proto::rest::IRIS) {
            // Only a real f-stop proves a camera: `Iris` decodes any JSON object (every field is
            // optional), so `{}` or an error object must not pass.
            Ok(i) if i.aperture_stop.is_some_and(|f| f.is_finite() && f > 0.0) => {
                return Ok((fallback(), "lens/iris"))
            }
            Ok(_) => {}
            Err(RestError::Transport(e)) => return Err((e, OfflineReason::CameraNotAnswering)),
            Err(e) if not_served(&e) => self.note_missing(bkshading_proto::rest::IRIS, &e),
            Err(e) => return Err(fail(&e, format!("lens/iris: {e}"))),
        }
        match client.request("GET", "/system", None) {
            // The 6K answers 204; a 2xx with an empty or JSON-object body counts too. A catch-all web
            // server answering HTML does not.
            Ok(r) if r.status == 204
                || ((200..300).contains(&r.status)
                    && (r.body.trim().is_empty() || r.body.trim_start().starts_with('{'))) =>
            {
                Ok((fallback(), "/system"))
            }
            // A camera still booting answers 5xx: not answering yet, never "REST off".
            Ok(r) if r.status >= 500 => Err((
                format!("/system: status {} (camera not ready)", r.status),
                OfflineReason::CameraNotAnswering,
            )),
            // Something answers HTTP, but none of the three is a camera answer: REST is off.
            Ok(r) => Err((
                format!(
                    "not a Blackmagic REST camera: system/product, lens/iris and /system gave no camera answer (/system: status {})",
                    r.status
                ),
                OfflineReason::RestOff,
            )),
            Err(e) => Err((e, OfflineReason::CameraNotAnswering)),
        }
    }

    /// Logs an endpoint the camera does not serve (404/501), ONCE per relay run, at INFO: it is a
    /// firmware fact (the 6K at fw 8.6 has no lists or descriptions), not an error, and repeats
    /// every read. Anything else (a 500, an undecodable body) is not a firmware fact: it goes to
    /// [`Self::note_endpoint_failure`].
    fn note_missing(&self, path: &str, e: &RestError) {
        if lock(&self.reported_missing).insert(path.to_string()) {
            tracing::info!(
                endpoint = path,
                reason = %e,
                "camera does not serve this REST endpoint; using a default"
            );
        }
    }

    /// An endpoint that failed this cycle for a reason other than "not served": logged every time.
    fn note_endpoint_failure(&self, path: &str, e: &RestError) {
        tracing::warn!(endpoint = path, error = %e, "camera REST endpoint failed this cycle; its value is unknown");
    }

    fn forget_link(&self, why: &str) {
        *lock(&self.seen_stops) = None;
        lock(&self.lens).clear();
        lock(&self.reported_missing).clear();
        self.lut.forget();
        self.color.forget();
        self.record.forget();
        let mut link = lock(&self.link);
        // Under the link lock, as in `link()`, so the two copies change in the same order.
        self.focus.set_camera(None);
        if let Some(l) = link.take() {
            let (connections, requests) = l.client.traffic();
            tracing::warn!(camera = %l.client.addr, model = %l.model, why, connections, requests, "camera link dropped; it is looked up again on the next read");
        }
    }

    /// Model string of the attached camera (`system/product`), or `None`. Not floored: `/api/detect`
    /// is a rare manual probe, and once a camera is found this reuses it without a request.
    pub fn detect(&self) -> Option<String> {
        self.link().ok().map(|l| l.model)
    }

    /// One real read cycle, no cache: find the camera, GET every endpoint, assemble the state.
    fn read_now(&self) -> Reading {
        let link = match self.link() {
            Ok(link) => link,
            Err(reason) => {
                return Reading {
                    state: self.offline(None, reason),
                    basis: None,
                }
            }
        };
        match link.client.read_all() {
            Ok((read, missing)) => {
                // shading#14: not one endpoint answered (Web media manager switched off while the
                // link was held: every GET 307/404). Not controllable; look the camera up again.
                let total = bkshading_proto::rest::READ_ENDPOINTS.len();
                if let Some(reason) = offline::lost_rest_reason(&missing, total) {
                    tracing::warn!(camera = %link.client.addr, reason = ?reason, "no camera REST endpoint answered");
                    self.forget_link("no REST endpoint answered");
                    return Reading {
                        state: self.offline(Some(link.model), reason),
                        basis: None,
                    };
                }
                for (path, e) in &missing {
                    if not_served(e) {
                        self.note_missing(path, e);
                    } else {
                        self.note_endpoint_failure(path, e);
                    }
                }
                self.color
                    .set_codec(read.format.as_ref().and_then(|f| f.codec.clone()));
                let (mut params, mut caps) = params_and_caps(&read);
                let mut basis = WriteBasis::from_read(&read);
                self.widen_slider_grid(&read, &mut params, &mut caps, &mut basis);
                self.apply_lens_memory(&link, &read, &mut params);
                Reading {
                    state: RelayState {
                        online: true,
                        camera: Some(link.model),
                        params,
                        caps: Some(caps),
                        fps_supported: fps_supported(&read),
                        capture_fps: self.capture_fps,
                        version: self.version.clone(),
                        not_applied: Vec::new(),
                        offline_reason: None,
                        not_applied_reason: BTreeMap::new(),
                        outside_changes: Vec::new(),
                        bluetooth: None,
                        lut: None,
                        color: None,
                        recording: None,
                    },
                    basis: Some(basis),
                }
            }
            Err(e) => {
                tracing::warn!(camera = %link.client.addr, error = %e, "camera read failed");
                self.forget_link("a read failed");
                Reading {
                    state: self.offline(Some(link.model), OfflineReason::CameraNotAnswering),
                    basis: None,
                }
            }
        }
    }

    /// The lens memory's part of a read (shading#6, 0.2.5): remember the read f-stop under the
    /// current focal length, and report `irisRangePos` 0 / 1 while the iris sits on a learned end
    /// (the Pocket 4K's `normalised` never reaches 0 at a zoom's wide end). A focal length that
    /// cannot be read this cycle leaves the camera's value and learns nothing.
    fn apply_lens_memory(
        &self,
        link: &Link,
        read: &bkshading_proto::rest::RestRead,
        params: &mut bkshading_proto::wire::ShadingParams,
    ) {
        let Some(stop) = read
            .iris
            .as_ref()
            .and_then(|i| i.aperture_stop)
            .filter(|f| f.is_finite() && *f > 0.0)
        else {
            return;
        };
        let Some(focal) = self.read_focal(link) else {
            return;
        };
        params.focal_mm = focal;
        let mut lens = lock(&self.lens);
        lens.note_stop(focal, stop);
        if let Some(end) = lens.end_position(focal, stop) {
            params.iris_range_pos = Some(end);
        }
    }

    /// The focal length the lens memory is keyed by (`GET lens/zoom focalLength`): `Some(None)` =
    /// the firmware does not serve it (or gives no focal length), `None` = unknown this time (a
    /// failure: nothing is learned or used from the memory then).
    fn read_focal(&self, link: &Link) -> Option<FocalKey> {
        match link
            .client
            .get_json::<bkshading_proto::rest::Zoom>(bkshading_proto::rest::ZOOM)
        {
            Ok(z) => Some(z.focal_mm()),
            Err(e) if not_served(&e) => {
                self.note_missing(bkshading_proto::rest::ZOOM, &e);
                Some(None)
            }
            Err(e) => {
                self.note_endpoint_failure(bkshading_proto::rest::ZOOM, &e);
                None
            }
        }
    }

    /// No `lens/iris/description` (the 6K at fw 8.6): the slider grid spans the default range
    /// widened to EVERY f-stop this link has seen (sticky), so a fast lens's 1.8 stays on the slider
    /// after the iris left it and the grid does not change length between reads. The caps grid, the
    /// reported slider position and the write basis stay ONE grid.
    fn widen_slider_grid(
        &self,
        read: &bkshading_proto::rest::RestRead,
        params: &mut bkshading_proto::wire::ShadingParams,
        caps: &mut bkshading_proto::wire::CameraCaps,
        basis: &mut WriteBasis,
    ) {
        if basis.aperture_range.is_some() {
            return;
        }
        let stop = read
            .iris
            .as_ref()
            .and_then(|i| i.aperture_stop)
            .filter(|f| f.is_finite() && *f > 0.0);
        let mut seen = lock(&self.seen_stops);
        if let Some(f) = stop {
            *seen = Some(match *seen {
                Some((lo, hi)) => (lo.min(f), hi.max(f)),
                None => (f, f),
            });
        }
        let grid = bkshading_proto::mapping::widened_fnumber_grid(*seen);
        params.aperture_norm =
            stop.and_then(|f| bkshading_proto::mapping::nearest_choice_norm(f, &grid));
        caps.fnumber_choices = grid.clone();
        basis.fnumber_choices = grid;
    }

    fn note_online_transition(&self, state: &RelayState) {
        let mut last = lock(&self.last_online);
        if *last != Some(state.online) {
            if state.online {
                tracing::info!(camera = ?state.camera, "camera online");
            } else {
                tracing::info!(camera = ?state.camera, "camera offline");
            }
            *last = Some(state.online);
        }
    }

    /// The camera's live shading state, THROTTLED by the read floor (issue 1229): within
    /// `min_read_interval_ms` of the last real read it is served from the cache with no camera
    /// traffic. Never panics.
    pub fn read_state(&self) -> RelayState {
        let (state, real) = self.read_params_state();
        // shading#83: after the exposure read is stored and its lock released, so a write never
        // waits for the corrector's reads. A write that found the link again caches a state without
        // them, so an unread corrector does not wait for the floor.
        if state.online && (real || self.color.stale()) {
            self.read_color();
        }
        if state.online {
            self.read_record();
        }
        self.overlay(state)
    }

    /// Puts what the colour and the record lane know into a state about to be handed out.
    fn overlay(&self, state: RelayState) -> RelayState {
        self.overlay_record(self.overlay_color(state))
    }

    /// The state without the lanes' values, and whether it was a real read.
    fn read_params_state(&self) -> (RelayState, bool) {
        let mut cache = lock(&self.read_cache);
        let now_ms = self.clock.now_ms();
        if let Some(c) = cache.as_ref() {
            if read_is_fresh(Some(c.read_at_ms), now_ms, self.min_read_interval_ms) {
                return (c.state.clone(), false);
            }
        }
        let mut reading = self.read_now();
        self.note_online_transition(&reading.state);
        // shading#47: the display LUT is read on the plain read only (the read floor's cadence),
        // never on a write's read-back.
        if reading.state.online {
            reading.state.lut = self.read_lut();
        }
        // shading#46: a read while a write is in flight sees the relay's own half-done write.
        let in_flight = lock(&self.set_queue).in_flight();
        self.note_drift(&mut reading.state, !in_flight);
        *cache = Some(CachedRead {
            state: reading.state.clone(),
            basis: reading.basis,
            read_at_ms: now_ms,
        });
        (reading.state, true)
    }

    /// shading#46: compares a plain read with the baseline (`compare`) or only keeps it, and puts
    /// the outside changes seen so far into `state`. Each new change is one WARN line.
    fn note_drift(&self, state: &mut RelayState, compare: bool) {
        let mut drift = lock(&self.drift);
        if compare {
            for c in drift.observe(&state.params, wall_clock_ms(), std::time::Instant::now()) {
                let from = drift::drift_value_text(&c.key, c.from);
                let to = drift::drift_value_text(&c.key, c.to);
                tracing::warn!(
                    camera = ?state.camera, key = %c.key, from = %from, to = %to,
                    "camera value changed outside shading key={} from={from} to={to}", c.key
                );
            }
        } else {
            tracing::debug!("read during an in-flight write: not compared for outside changes");
        }
        state.outside_changes = drift.changes(std::time::Instant::now());
    }

    /// What a write plans on, and the camera it goes to: the cached read's basis while it is inside
    /// the read floor (no extra camera traffic per click), else one real read, which also refreshes
    /// the cache. `None` = the camera is offline.
    fn write_basis(&self) -> Option<(WriteBasis, Link)> {
        let mut cache = lock(&self.read_cache);
        let now_ms = self.clock.now_ms();
        let cached = cache
            .as_ref()
            .filter(|c| {
                read_is_fresh(
                    Some(c.read_at_ms),
                    now_ms,
                    self.min_read_interval_ms.min(WRITE_BASIS_MAX_AGE_MS),
                )
            })
            .and_then(|c| c.basis.clone());
        let basis = match cached {
            Some(b) => {
                tracing::debug!("write planned on the cached read (inside the read floor)");
                b
            }
            None => {
                let mut reading = self.read_now();
                self.note_online_transition(&reading.state);
                self.carry_lut(&mut reading.state);
                // shading#46: this read comes before the drain's first write, so it is compared.
                self.note_drift(&mut reading.state, true);
                *cache = Some(CachedRead {
                    state: reading.state,
                    basis: reading.basis.clone(),
                    read_at_ms: now_ms,
                });
                reading.basis?
            }
        };
        drop(cache);
        let link = lock(&self.link).clone()?;
        Some((basis, link))
    }

    /// Submits the exposure values of a write through the single-flight FIFO gate (issue
    /// 1309/1337); [`CameraSession::submit`] is the entry point of `PUT /api/params`. With no write in flight this call plans on the cached read (one
    /// real read when it is older than the floor), writes this SET and every SET that queues behind
    /// it IN ORDER, then reads the camera back (after [`APERTURE_READBACK_DELAY_MS`] when the iris
    /// was written) and returns that state with `notApplied` filled. The gate stays shut through
    /// the read-back; a SET that arrived during it is written in a further round. With a write in flight the SET is queued and `Queued`
    /// returned at once.
    fn submit_params(self: &Arc<Self>, req: &SetRequest) -> Result<ApplyOutcome> {
        let current = match lock(&self.set_queue).submit(req.clone()) {
            SubmitAction::Queued { total } => {
                tracing::info!(
                    set = %summarize_set_request(req), queued_total = total,
                    "shading SET queued behind an in-flight write (FIFO, applied in order)"
                );
                return Ok(ApplyOutcome::Queued);
            }
            SubmitAction::RunNow(r) => r,
        };
        self.drain(current, true)
    }

    /// Runs the in-flight drain from `current` (the gate is already shut for it). `own` = this
    /// thread answers a caller whose SET is `current` (its refusal is that caller's answer). Once
    /// the drain has run [`DRAIN_ANSWER_BUDGET_MS`] with SETs still queued (a run of aperture steps
    /// is ~0.4-3 s each), the caller is answered and the rest is drained IN ORDER on a handoff
    /// thread that keeps the gate shut, so the service's 10 s write client never times out.
    fn drain(self: &Arc<Self>, mut current: SetRequest, own: bool) -> Result<ApplyOutcome> {
        let mut guard = FlightGuard {
            queue: &self.set_queue,
            armed: true,
        };
        let Some((mut basis, link)) = self.write_basis() else {
            guard.disarm_and_abort("the camera is offline");
            *lock(&self.read_cache) = None;
            return Err(rest::CameraOffline.into());
        };
        let mut before_stop = basis.aperture_stop;
        let drain_started = std::time::Instant::now();
        let over_answer_budget =
            || drain_started.elapsed() >= Duration::from_millis(self.drain_answer_budget_ms);
        let mut log = DrainLog::default();
        let mut count = 0usize;
        let mut own_refusal: Option<anyhow::Error> = None;
        let mut own_set = own;
        let state = loop {
            // Write every queued SET, in order. The gate stays shut through the read-back below, so
            // a SET arriving meanwhile queues instead of writing inside this drain's read-back.
            loop {
                match self.apply_one(&link, &mut basis, &current, &mut log) {
                    Ok(()) => {}
                    Err(e) if e.is::<FpsNotSettable>() => {
                        // The CLIENT's error, decided before any write: the camera is untouched,
                        // so the queued follow-ups (other clients' SETs, already acknowledged) run.
                        if own_set {
                            own_refusal = Some(e);
                        }
                    }
                    Err(e) => {
                        // shading#46: the camera may hold part of the write, so no baseline. Both
                        // BEFORE the gate opens: a read that takes the cache once `in_flight` is
                        // false must already compare against nothing.
                        lock(&self.drift).forget();
                        *lock(&self.read_cache) = None;
                        guard.disarm_and_abort("a camera write failed");
                        return Err(e);
                    }
                }
                own_set = false;
                // The caller is answered after its OWN aperture press (a press can take up to
                // ~4.5 s) or once the drain passes the budget; what is still queued then goes to
                // the background handoff below, so the service's 10 s write client never waits on
                // a later press.
                if own && (current.aperture_step.is_some() || over_answer_budget()) {
                    break;
                }
                match lock(&self.set_queue).pop_pending() {
                    Some(next) => {
                        tracing::info!(set = %summarize_set_request(&next), "draining queued shading SET (FIFO, in order)");
                        current = next;
                    }
                    None => break,
                }
            }
            let settle =
                drain_started.elapsed() < Duration::from_millis(self.drain_settle_budget_ms);
            let (state, read_basis) = self.read_back(&log, before_stop, settle);
            count += log.count;
            let next = lock(&self.set_queue).finish();
            if let (Some(next), None) = (&next, &read_basis) {
                // The camera went away during the read-back: never write a late SET blind through
                // a dropped link. It (and anything queued behind it) is dropped and logged; this
                // caller's own SET was written and gets its answer.
                tracing::warn!(dropped = %summarize_set_request(next), "shading SET dropped: the camera went offline at the read-back");
                guard.disarm_and_abort("the camera went offline at the read-back");
                break state;
            }
            match next {
                Some(next) if own && (log.stepped || over_answer_budget()) => {
                    // Hand the rest of the FIFO to a thread that keeps the gate shut and answers
                    // nobody; this caller gets its answer now. Only a caller-facing drain hands
                    // off: a background drain simply keeps going.
                    tracing::info!(
                        next = %summarize_set_request(&next), budget_ms = self.drain_answer_budget_ms,
                        "answering the caller; the rest of the write queue continues in the background"
                    );
                    let me = Arc::clone(self);
                    let spawned = std::thread::Builder::new()
                        .name("bkshading-write-drain".into())
                        .spawn(move || match me.drain(next, false) {
                            Ok(_) => tracing::info!("background write drain finished"),
                            Err(e) => tracing::warn!(error = %e, "background write drain failed"),
                        });
                    match spawned {
                        // The background drain owns the shut gate now.
                        Ok(_) => guard.armed = false,
                        Err(e) => {
                            tracing::error!(error = %e, "cannot start the background write drain");
                            guard.disarm_and_abort("the background write drain could not start");
                        }
                    }
                    break state;
                }
                Some(next) => {
                    // A SET arrived during the read-back: another round, planned on what was read.
                    tracing::info!(set = %summarize_set_request(&next), "shading SET arrived during the read-back; writing it next");
                    current = next;
                    if let Some(b) = read_basis {
                        basis = b;
                    }
                    before_stop = basis.aperture_stop;
                    log = DrainLog::default();
                }
                None => {
                    guard.armed = false;
                    break state;
                }
            }
        };
        if let Some(refused) = own_refusal {
            return Err(refused);
        }
        Ok(ApplyOutcome::Applied {
            count,
            state: Box::new(self.overlay(state)),
        })
    }

    /// Plans and writes one SET. A frame-rate write moves the basis to the new rate, so a shutter
    /// angle in a later queued SET converts at it.
    fn apply_one(
        &self,
        link: &Link,
        basis: &mut WriteBasis,
        req: &SetRequest,
        log: &mut DrainLog,
    ) -> Result<()> {
        let writes = plan_writes(req, basis).map_err(|e| {
            tracing::warn!(set = %summarize_set_request(req), error = %e, "shading SET refused before any write");
            anyhow::Error::new(e)
        })?;
        tracing::info!(
            set = %summarize_set_request(req), writes = writes.len(), camera = %link.client.addr,
            "shading SET"
        );
        for w in &writes {
            let _format = matches!(w, RestWrite::FrameRate(_)).then(|| lock(&self.format_io));
            if let Err(WriteFailed { error: e, request }) = link.client.write(w) {
                // A slider position past the end of a lens with no description (the default range
                // 2.8..22 on an f/4 lens) may be refused as out of range: the camera did not take
                // that value, which is `notApplied`, not a failed write.
                if matches!(w, RestWrite::ApertureStop(_))
                    && basis.aperture_range.is_none()
                    && matches!(e, RestError::Status { status: 400, .. })
                {
                    tracing::info!(write = ?w, "aperture slider position refused as out of range (no lens range known)");
                    log.refuse("apertureNorm", NotAppliedReason::OutOfRange);
                    continue;
                }
                if matches!(e, RestError::Transport(_)) {
                    self.forget_link("a write got no answer");
                }
                let what = match e {
                    RestError::Transport(_) => "did not answer",
                    _ => "refused",
                };
                // The text stays as it was; the `RestError` rides along as the source, so the
                // HTTP layer can name the reason (shading#17).
                let msg = format!("camera {} {what} {request}: {e}", link.client.addr);
                return Err(rest::camera_err(e, msg));
            }
            log.count += 1;
            match w {
                RestWrite::FrameRate(label) => {
                    if let Some(f) = bkshading_proto::mapping::parse_frame_rate100(label) {
                        basis.fps100 = f;
                        basis.shutter_angles.clear();
                    }
                }
                RestWrite::ApertureStop(f) => {
                    log.aperture_written = true;
                    log.iris_travelling = true;
                    basis.aperture_stop = Some(*f);
                }
                _ => {}
            }
        }
        if let Some(dir) = req.aperture_step.filter(|d| *d != 0) {
            let landed = self.step_iris(link, basis, dir, log)?;
            if landed.is_some() {
                basis.aperture_stop = landed;
            }
        }
        merge_written(&mut log.written, req);
        Ok(())
    }

    /// One `apertureStep` press (shading#6, 0.2.1): from the camera's TRUE current f-stop, write a
    /// target [`APERTURE_PROBE_STOPS`] away, wait for the iris, and widen by the same increment
    /// until the iris lands on a different f-stop or the target reaches the lens range. The
    /// increment is below half of two adjacent native gaps, so the first landing is always the
    /// NEXT native step (1/3- or 1/6-stop lens, any zoom). Returns where the iris landed, `None`
    /// when the lens has no further step that way.
    ///
    /// 0.2.5 (live cam5, 108 mm): what a walk finds is remembered per focal length
    /// ([`LensMemory`]). A press whose next stop a walk already proved adjacent writes it directly
    /// (one PUT; a write the iris does not take falls back to the walk), and a press toward an end
    /// a walk already found is refused with no PUT. A press that finds the end reports
    /// `notApplied: apertureStep` (it was quiet before).
    ///
    /// [`APERTURE_PROBE_STOPS`]: bkshading_proto::mapping::APERTURE_PROBE_STOPS
    fn step_iris(
        &self,
        link: &Link,
        basis: &WriteBasis,
        dir: i64,
        log: &mut DrainLog,
    ) -> Result<Option<f64>> {
        let range = basis.aperture_range;
        if basis.aperture_controllable == Some(false) {
            tracing::warn!(
                dir,
                "aperture step refused: lens/iris/description says controllable=false"
            );
            log.refuse("apertureStep", NotAppliedReason::NotControllable);
            return Ok(None);
        }
        // An absolute iris write earlier in this round is still travelling: let it land first, so
        // the step starts from where the iris IS, not from a value it is passing through.
        if log.iris_travelling && self.aperture_readback_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.aperture_readback_delay_ms));
        }
        log.iris_travelling = false;
        log.stepped = true;
        let started = std::time::Instant::now();
        let (start, range_pos) = self.read_iris_position(link)?;
        // `None` = the focal length could not be read: the memory is neither used nor taught.
        let focal = self.read_focal(link);
        if let Some(f) = focal {
            lock(&self.lens).note_stop(f, start);
        }
        // shading#6 (0.2.3): the camera says the iris is already at the end this press heads for
        // (`lens/iris normalised` 0 = wide open, 1 = closed). No probe: there is no further step,
        // and on a firmware without a lens range six dead probes would cost ~7 s.
        if bkshading_proto::mapping::iris_at_end(range_pos, dir) {
            tracing::info!(
                dir,
                from = start,
                iris_range_pos = ?range_pos,
                "aperture step refused: the iris is at that end of the lens (lens/iris normalised)"
            );
            log.refuse("apertureStep", NotAppliedReason::LensEnd);
            return Ok(None);
        }
        if let Some(f) = focal {
            // 0.2.5: an end a walk already found at this focal length.
            if lock(&self.lens).is_end(f, start, dir) {
                tracing::info!(
                    dir,
                    from = start,
                    focal_mm = ?f,
                    "aperture step refused: a learned end of the lens at this focal length"
                );
                log.refuse("apertureStep", NotAppliedReason::LensEnd);
                return Ok(None);
            }
            let known = lock(&self.lens).neighbour(f, start, dir);
            if let Some(next) = known {
                if let Some(landed) = self.step_to_known(link, f, start, next, dir, log, started)? {
                    return Ok(Some(landed));
                }
            }
        }
        let mut probes = 0u32;
        for k in 1..=MAX_DEAD_APERTURE_PROBES {
            let Some(target) = aperture_probe_target(start, dir, k, range) else {
                tracing::info!(
                    dir,
                    from = start,
                    ?range,
                    probes,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "aperture step: the lens has no further step this way"
                );
                self.reached_end(focal, start, dir, log);
                return Ok(None);
            };
            let w = RestWrite::ApertureStop(target);
            if let Err(WriteFailed { error: e, request }) = link.client.write(&w) {
                // 400 = "out of range" (the manual): the target is past the end of the lens, which
                // a firmware without `lens/iris/description` only finds out this way. The end of
                // the lens, not an error.
                if range.is_none() && matches!(e, RestError::Status { status: 400, .. }) {
                    tracing::info!(dir, from = start, target, probes, "aperture step: the camera refuses the target as out of range; the end of the lens");
                    self.reached_end(focal, start, dir, log);
                    return Ok(None);
                }
                if matches!(e, RestError::Transport(_)) {
                    self.forget_link("an aperture probe got no answer");
                }
                let msg = format!(
                    "camera {} refused the aperture step {request}: {e}",
                    link.client.addr
                );
                return Err(rest::camera_err(e, msg));
            }
            probes += 1;
            log.count += 1;
            if let Some(landed) = self.wait_iris_move(link, start)? {
                tracing::info!(
                    dir,
                    from = start,
                    to = landed,
                    last_target = target,
                    probes,
                    focal_mm = ?focal.flatten(),
                    duration_ms = started.elapsed().as_millis() as u64,
                    "aperture step landed on the next lens step"
                );
                // A walk never skips a step: where it landed is the next one after `start`.
                if let Some(f) = focal {
                    lock(&self.lens).note_adjacent(f, start, landed);
                }
                return Ok(Some(landed));
            }
            tracing::debug!(
                dir,
                from = start,
                target,
                probe = k,
                "aperture probe: the iris did not move; widening"
            );
        }
        if range.is_none() {
            // No `lens/iris/description` (the 6K at fw 8.6): the lens's ends are unknown, so an
            // iris that follows none of the probes is at its end.
            tracing::info!(
                dir, from = start, probes,
                "aperture step: no move after the probe limit and no lens range; the end of the lens (or an iris that ignores writes)"
            );
            self.reached_end(focal, start, dir, log);
            return Ok(None);
        }
        // With range left this is an iris that does not follow (auto exposure, a manual lens),
        // not an end: reported, never learned.
        log.refuse("apertureStep", NotAppliedReason::IrisNotFollowing);
        tracing::warn!(
            dir,
            from = start,
            probes,
            "aperture step: no move after the probe limit"
        );
        Ok(None)
    }

    /// A press found no further step from `start` toward `dir`: report it (`notApplied:
    /// apertureStep`, 0.2.5) and remember the end for this focal length.
    fn reached_end(&self, focal: Option<FocalKey>, start: f64, dir: i64, log: &mut DrainLog) {
        if let Some(f) = focal {
            lock(&self.lens).note_end(f, start, dir);
            tracing::info!(dir, at = start, focal_mm = ?f, "aperture step: learned this end of the lens at this focal length");
        }
        log.refuse("apertureStep", NotAppliedReason::LensEnd);
    }

    /// Writes a neighbour a walk proved adjacent (0.2.5): ONE PUT, then the usual wait for the
    /// iris. `Some(landed)` when the iris moved; `None` when it did not, and the caller walks the
    /// lens as usual (the pair is forgotten). A landing elsewhere than `next` means the remembered
    /// ladder no longer fits this focal length: it is forgotten and the landing reported.
    #[allow(clippy::too_many_arguments)]
    fn step_to_known(
        &self,
        link: &Link,
        focal: FocalKey,
        start: f64,
        next: f64,
        dir: i64,
        log: &mut DrainLog,
        started: std::time::Instant,
    ) -> Result<Option<f64>> {
        let w = RestWrite::ApertureStop(next);
        if let Err(WriteFailed { error: e, request }) = link.client.write(&w) {
            if matches!(e, RestError::Status { status: 400, .. }) {
                tracing::info!(
                    dir,
                    from = start,
                    to = next,
                    "aperture step: the camera refuses the known neighbour; walking the lens"
                );
                lock(&self.lens).forget_adjacent(focal, start, next);
                return Ok(None);
            }
            if matches!(e, RestError::Transport(_)) {
                self.forget_link("an aperture write got no answer");
            }
            let msg = format!(
                "camera {} refused the aperture step {request}: {e}",
                link.client.addr
            );
            return Err(rest::camera_err(e, msg));
        }
        log.count += 1;
        match self.wait_iris_move(link, start)? {
            Some(landed) if (landed - next).abs() <= 0.005 => {
                tracing::info!(
                    dir,
                    from = start,
                    to = landed,
                    focal_mm = ?focal,
                    duration_ms = started.elapsed().as_millis() as u64,
                    "aperture step landed on the known next lens step (one write)"
                );
                lock(&self.lens).note_adjacent(focal, start, landed);
                Ok(Some(landed))
            }
            Some(landed) => {
                tracing::warn!(
                    dir,
                    from = start,
                    expected = next,
                    to = landed,
                    focal_mm = ?focal,
                    "aperture step: the known next step did not hold; the learned ladder for this focal length is forgotten"
                );
                let mut lens = lock(&self.lens);
                lens.forget_focal(focal);
                lens.note_stop(focal, landed);
                Ok(Some(landed))
            }
            None => {
                tracing::info!(
                    dir,
                    from = start,
                    to = next,
                    "aperture step: the iris did not take the known next step; walking the lens"
                );
                lock(&self.lens).forget_adjacent(focal, start, next);
                Ok(None)
            }
        }
    }

    /// The iris's true f-stop now (`GET lens/iris`), never a cached value.
    fn read_iris(&self, link: &Link) -> Result<f64> {
        self.read_iris_position(link).map(|(f, _)| f)
    }

    /// The iris's true f-stop now and its place in the lens range (`normalised` as
    /// `irisRangePos`, `None` when the camera does not give it), from one `GET lens/iris`.
    fn read_iris_position(&self, link: &Link) -> Result<(f64, Option<f64>)> {
        let iris: bkshading_proto::rest::Iris = link
            .client
            .get_json(bkshading_proto::rest::IRIS)
            .map_err(|e| {
            if matches!(e, RestError::Transport(_)) {
                self.forget_link("an iris read got no answer");
            }
            let msg = format!("camera {} iris read failed: {e}", link.client.addr);
            rest::camera_err(e, msg)
        })?;
        let stop = iris
            .aperture_stop
            .filter(|f| f.is_finite() && *f > 0.0)
            .ok_or_else(|| {
                anyhow::anyhow!("camera {} reports no apertureStop", link.client.addr)
            })?;
        Ok((
            stop,
            bkshading_proto::mapping::iris_range_pos(iris.normalised),
        ))
    }

    /// Waits up to `iris_probe_wait_ms` for the iris to leave `from`; once it has, until two reads in
    /// a row agree (it has landed). `None` = it never left `from` in time.
    fn wait_iris_move(&self, link: &Link, from: f64) -> Result<Option<f64>> {
        let poll = Duration::from_millis((self.iris_probe_wait_ms / 4).clamp(5, 100));
        let deadline = std::time::Instant::now() + Duration::from_millis(self.iris_probe_wait_ms);
        let mut last: Option<f64> = None;
        loop {
            std::thread::sleep(poll);
            let now = self.read_iris(link)?;
            let moved = (now - from).abs() > 0.005;
            if moved && last.is_some_and(|l| (l - now).abs() <= 0.005) {
                return Ok(Some(now));
            }
            last = moved.then_some(now);
            // A moving iris gets one more wait window to land; a still one gives up at the deadline.
            let limit = if moved {
                deadline + Duration::from_millis(self.iris_probe_wait_ms)
            } else {
                deadline
            };
            if std::time::Instant::now() >= limit {
                return Ok(last);
            }
        }
    }

    /// The authoritative read after a drain: it replaces the cache and carries `notApplied`.
    fn read_back(
        &self,
        log: &DrainLog,
        before_stop: Option<f64>,
        settle: bool,
    ) -> (RelayState, Option<WriteBasis>) {
        if log.aperture_written && self.aperture_readback_delay_ms > 0 {
            if settle {
                std::thread::sleep(Duration::from_millis(self.aperture_readback_delay_ms));
            } else {
                tracing::info!(
                    budget_ms = self.drain_settle_budget_ms,
                    "write drain over its settle budget: reading back without the iris wait"
                );
            }
        }
        let mut cache = lock(&self.read_cache);
        let reading = self.read_now();
        let mut state = reading.state;
        self.note_online_transition(&state);
        if state.online {
            let grid: Vec<f64> = state
                .caps
                .as_ref()
                .map(|c| c.fnumber_choices.clone())
                .unwrap_or_default();
            let mut not_applied = not_applied_keys(&log.written, &state.params, &grid);
            let after_stop = state.params.aperture_av.map(|av| 2f64.powf(av / 2.0));
            // A write that moved the iris is applied wherever the lens landed (its own step).
            let moved = iris_moved(before_stop, after_stop);
            if log.aperture_written && moved == Some(true) {
                not_applied.retain(|k| k != "apertureNorm");
            }
            if log.aperture_written {
                tracing::info!(
                    before = ?before_stop, after = ?after_stop, moved = ?moved,
                    "aperture read back after the write"
                );
            }
            // Refusals the comparison cannot see (an apertureStep the iris did not follow) go into
            // the state BEFORE it is cached, so the next /api/state still carries them.
            // shading#17: each key carries why; a key only the comparison found is one the camera
            // answered but kept (`camera-kept-value`).
            let mut reasons: BTreeMap<String, NotAppliedReason> = not_applied
                .iter()
                .map(|k| (k.clone(), NotAppliedReason::CameraKeptValue))
                .collect();
            for (k, reason) in &log.not_applied {
                if !not_applied.contains(k) {
                    not_applied.push(k.clone());
                }
                reasons.insert(k.clone(), *reason);
            }
            if !not_applied.is_empty() {
                tracing::warn!(not_applied = ?reasons, "shading write(s) NOT applied by the camera");
            }
            state.not_applied = not_applied;
            state.not_applied_reason = reasons;
        }
        // shading#46: the relay moved these values; the read-back is the new baseline, except for
        // a value it may have read before it settled, which the next plain read takes quietly.
        {
            let iris_waited = settle && self.aperture_readback_delay_ms > 0;
            let unsettled = Unsettled {
                aperture: log.stepped || (log.aperture_written && !iris_waited),
                white_balance: log.written.auto_wb == Some(true),
                shutter: log.written.fps.is_some(),
            };
            let mut drift = lock(&self.drift);
            drift.rebase(&state.params, unsettled);
            state.outside_changes = drift.changes(std::time::Instant::now());
        }
        self.carry_lut(&mut state);
        *cache = Some(CachedRead {
            state: state.clone(),
            basis: reading.basis.clone(),
            read_at_ms: self.clock.now_ms(),
        });
        (state, reading.basis)
    }
}

/// Whether an endpoint error means "this firmware does not serve it" (404/501), a fact to log
/// once, rather than a failure.
pub(crate) fn not_served(e: &RestError) -> bool {
    matches!(
        e,
        RestError::Status {
            status: 404 | 501,
            ..
        }
    )
}

/// Merges every present field of `req` into `acc` — a later SET's value wins — so the read-back
/// is compared with the LAST value asked for each key.
fn merge_written(acc: &mut SetRequest, req: &SetRequest) {
    if req.aperture_norm.is_some() {
        acc.aperture_norm = req.aperture_norm;
    }
    if req.iso.is_some() {
        acc.iso = req.iso;
    }
    if req.kelvin.is_some() {
        acc.kelvin = req.kelvin;
    }
    if req.tint.is_some() {
        acc.tint = req.tint;
    }
    if req.shutter.is_some() {
        acc.shutter = req.shutter;
    }
    if req.fps.is_some() {
        acc.fps = req.fps;
    }
    if req.auto_wb.is_some() {
        acc.auto_wb = req.auto_wb;
    }
    if req.aperture_step.is_some() {
        acc.aperture_step = req.aperture_step;
    }
}
