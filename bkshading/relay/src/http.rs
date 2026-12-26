//! The relay's local HTTP API, consumed by the `bkshading` aggregation service.
//!
//! Mirrors the dev2 MVP `pybridge` endpoint shape (`/healthz`, live state, write) so the
//! service can treat a cambox relay and a future SBC relay uniformly. The blocking camera
//! REST calls run in `spawn_blocking` so the async runtime is never stalled.

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{rejection::ExtensionRejection, ConnectInfo, State},
    http::{HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, post, put},
    Router,
};
use bkshading_proto::bluetooth::{BleNameRequest, BlePairRequest, BlePinRequest, TransportRequest};
use bkshading_proto::color::ColorRefused;
use bkshading_proto::read::FpsNotSettable;
use bkshading_proto::record::{START_URL, STOP_URL};
use bkshading_proto::rig::{parse_state, ChangeError};
use bkshading_proto::wire::{
    NotAppliedReason, OfflineReason, RelayState, SetRequest, CAMERA_STATUS_HEADER,
    NOT_APPLIED_REASON_HEADER,
};

use crate::admin::BleAdmin;
use crate::power::{RelayPower, RigInfo};
use crate::transport::ble::{BleLinkError, BleSession};
use crate::transport::color::without_color;
use crate::transport::rest::{CameraOffline, RestError};
use crate::transport::{ApplyOutcome, CameraSession};

pub mod color;
pub mod focus;
pub mod record;

/// Who asks. An error is a server that was started without the address of its clients.
type Peer = Result<ConnectInfo<std::net::SocketAddr>, ExtensionRejection>;

/// The camera session behind the API: REST over the camera's USB-C (the default) or Bluetooth LE
/// (shading#45). Both answer the same routes with the same `RelayState`.
#[derive(Clone)]
pub enum Backend {
    Rest(Arc<CameraSession>),
    Ble(Arc<BleSession>),
}

impl From<Arc<CameraSession>> for Backend {
    fn from(s: Arc<CameraSession>) -> Self {
        Backend::Rest(s)
    }
}

impl From<Arc<BleSession>> for Backend {
    fn from(s: Arc<BleSession>) -> Self {
        Backend::Ble(s)
    }
}

impl Backend {
    /// Blocking: run it in `spawn_blocking`.
    pub fn detect(&self) -> Option<String> {
        match self {
            Backend::Rest(s) => s.detect(),
            Backend::Ble(s) => s.detect(),
        }
    }

    /// Blocking: run it in `spawn_blocking`.
    pub fn read_state(&self) -> RelayState {
        match self {
            Backend::Rest(s) => s.read_state(),
            Backend::Ble(s) => s.read_state(),
        }
    }

    /// Blocking: run it in `spawn_blocking`.
    pub fn submit(&self, req: &SetRequest) -> anyhow::Result<ApplyOutcome> {
        match self {
            Backend::Rest(s) => s.submit(req),
            Backend::Ble(s) => without_color(req, |r| s.submit(r)),
        }
    }

    pub fn version(&self) -> String {
        match self {
            Backend::Rest(s) => s.version(),
            Backend::Ble(s) => s.version(),
        }
    }
}

/// What the routes share: the camera session and, on a relay started by `main`, its Bluetooth
/// controls (shading#45). Without them `RelayState.bluetooth` stays `None` and the three Bluetooth
/// routes answer 404 (a test router built from a session alone).
#[derive(Clone)]
struct Shared {
    backend: Backend,
    admin: Option<Arc<BleAdmin>>,
    /// The relay's on/off (shading#54); a router without one is always on, never switchable.
    power: Arc<RelayPower>,
    /// What `GET /api/status` reports about the relay itself (shading#54).
    rig: Arc<RigInfo>,
    /// The one address besides this box that may use the focus routes (shading#94).
    focus_peer: Option<Ipv4Addr>,
    /// The machines `/api/focus` refused (shading#74, one log line per machine).
    focus_refused: focus::Refused,
}

impl Shared {
    fn with_bluetooth(&self, mut st: RelayState) -> RelayState {
        if let Some(a) = &self.admin {
            st.bluetooth = Some(a.view());
        }
        st
    }

    /// The state an off relay answers, read from nothing (shading#54).
    fn off_state(&self) -> RelayState {
        let mut st = RelayState::offline(self.backend.version());
        st.offline_reason = Some(OfflineReason::RelayOff);
        self.with_bluetooth(st)
    }
}

/// Builds the relay router. `GET /healthz` liveness, `GET /api/detect` model probe,
/// `GET /api/state` live shading state, `PUT /api/params` write, and the rig-service contract's
/// `GET /api/status` + `PUT /api/state` (shading#54; this router is never switchable), and the
/// `PUT` / `GET /api/focus` and `GET /api/focus-assist` for this box itself (shading#74), and
/// `POST /api/color/raw-codec` (shading#83), `POST /api/record/start` and `/stop` (shading#87).
pub fn router(session: impl Into<Backend>) -> Router {
    RelayApi::new(session).router()
}

/// [`router`] plus the Bluetooth controls (shading#45): `POST /api/ble/pair`,
/// `POST /api/ble/pin`, `POST /api/ble/cancel`, `POST /api/ble/scan`, `PUT /api/ble/name`,
/// `PUT /api/transport`, and `RelayState.bluetooth` in every state.
pub fn router_with_admin(session: impl Into<Backend>, admin: Arc<BleAdmin>) -> Router {
    RelayApi::new(session).with_admin(admin).router()
}

/// Everything the relay's router serves (shading#54 added the on/off and the status).
pub struct RelayApi {
    backend: Backend,
    admin: Option<Arc<BleAdmin>>,
    power: Arc<RelayPower>,
    rig: Arc<RigInfo>,
    focus_peer: Option<Ipv4Addr>,
}

impl RelayApi {
    /// The camera routes only: no Bluetooth controls, always on, never switchable, the machine
    /// from [`bkshading_proto::rig::MACHINE_FILE`].
    pub fn new(session: impl Into<Backend>) -> Self {
        let backend = session.into();
        let rig = Arc::new(RigInfo::new(backend.version()));
        RelayApi {
            backend,
            admin: None,
            power: Arc::new(RelayPower::fixed("this relay has no state store")),
            rig,
            focus_peer: None,
        }
    }

    pub fn with_admin(mut self, admin: Arc<BleAdmin>) -> Self {
        self.admin = Some(admin);
        self
    }

    pub fn with_power(mut self, power: Arc<RelayPower>) -> Self {
        self.power = power;
        self
    }

    pub fn with_rig(mut self, rig: RigInfo) -> Self {
        self.rig = Arc::new(rig);
        self
    }

    /// The one address besides this box that may use the focus routes ([`focus::focus_peer`]).
    pub fn with_focus_peer(mut self, peer: Option<Ipv4Addr>) -> Self {
        self.focus_peer = peer;
        self
    }

    pub fn router(self) -> Router {
        if let Some(admin) = &self.admin {
            // Camera-touching Bluetooth actions start only while the relay is on (shading#54).
            admin.set_start_gate(self.power.clone());
        }
        build(Shared {
            backend: self.backend,
            admin: self.admin,
            power: self.power,
            rig: self.rig,
            focus_peer: self.focus_peer,
            focus_refused: focus::Refused::default(),
        })
    }
}

fn build(shared: Shared) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/api/detect", get(detect))
        .route("/api/state", get(state).put(put_state))
        .route("/api/status", get(status))
        .route("/api/params", put(set_params))
        .route("/api/color/raw-codec", post(color::raw_codec))
        .route(START_URL, post(record::start))
        .route(STOP_URL, post(record::stop))
        .route("/api/focus", get(focus::get_focus).put(focus::put_focus))
        .route("/api/focus-assist", get(focus::get_focus_assist))
        .route("/api/ble/pair", post(ble_pair))
        .route("/api/ble/pin", post(ble_pin))
        .route("/api/ble/cancel", post(ble_cancel))
        .route("/api/ble/scan", post(ble_scan))
        .route("/api/ble/name", put(ble_name))
        .route("/api/transport", put(set_transport))
        .with_state(shared)
}

/// `GET /api/status` (rig-service contract v2, shading#54): app, version, run, health, machine,
/// on/off. Reads no camera.
async fn status(State(s): State<Shared>) -> Response {
    let (rig, power) = (s.rig.clone(), s.power.clone());
    match tokio::task::spawn_blocking(move || rig.status(&power)).await {
        Ok(st) => Json(st).into_response(),
        Err(e) => error_json(500, &e.to_string()),
    }
}

fn error_json(status: u16, text: &str) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(serde_json::json!({ "error": text }))).into_response()
}

/// `PUT /api/state {"state": "on"|"off"}` (shading#54): 202 + the status read back; 400 `{"error"}`
/// for a bad body, a relay that is not switchable, or a Bluetooth action in progress; 409 while
/// another change runs; 500 when the state could not be saved (nothing changed). Every applied
/// change is an INFO line with its caller. No token: the rig LAN is the trust boundary, as for
/// every other route.
async fn put_state(State(s): State<Shared>, peer: Peer, body: Bytes) -> Response {
    let caller = peer.map_or_else(|_| "unknown".to_string(), |ConnectInfo(a)| a.to_string());
    let want = match parse_state(&body) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(caller = %caller, error = %e, "PUT /api/state refused: bad body");
            return error_json(400, &ChangeError::BadRequest(e).text());
        }
    };
    let shared = s.clone();
    let result = tokio::task::spawn_blocking(move || {
        let admin = shared.admin.clone();
        let out = shared.power.change(want, |_| match &admin {
            Some(a) if a.busy() => Err(
                "a Bluetooth pairing or switch is running on this relay; try again when it ends"
                    .into(),
            ),
            _ => Ok(()),
        });
        (out, shared.rig.status(&shared.power))
    })
    .await;
    match result {
        Ok((Ok(change), status)) => {
            if change.from == change.to {
                tracing::info!(caller = %caller, state = %change.to.as_str(), "relay state unchanged (already in force)");
            } else {
                tracing::info!(caller = %caller, from = %change.from.as_str(), to = %change.to.as_str(), "relay state changed");
            }
            (StatusCode::ACCEPTED, Json(status)).into_response()
        }
        Ok((Err(e), _)) => {
            tracing::warn!(caller = %caller, want = %want.as_str(), error = %e.text(), "PUT /api/state not applied");
            error_json(e.http_status(), &e.text())
        }
        Err(e) => error_json(500, &e.to_string()),
    }
}

fn answer(status: u16, body: bkshading_proto::bluetooth::BleActionAnswer) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(body)).into_response()
}

fn no_admin() -> Response {
    (StatusCode::NOT_FOUND, "no Bluetooth controls on this relay").into_response()
}

async fn ble_pair(State(s): State<Shared>, Json(req): Json<BlePairRequest>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    // Off the runtime (locks, a scan, the rw window). While the relay is off the admin refuses
    // it `relay-off` through its start gate (shading#54), with no change landing in between.
    match tokio::task::spawn_blocking(move || admin.start_pairing(&req)).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn ble_pin(State(s): State<Shared>, Json(req): Json<BlePinRequest>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    match tokio::task::spawn_blocking(move || admin.pin(&req)).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn ble_cancel(State(s): State<Shared>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    match tokio::task::spawn_blocking(move || admin.cancel()).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn ble_scan(State(s): State<Shared>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    // Off the runtime (locks, a scan, the rw window). While the relay is off the admin refuses
    // it `relay-off` through its start gate (shading#54), with no change landing in between.
    match tokio::task::spawn_blocking(move || admin.scan()).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn ble_name(State(s): State<Shared>, Json(req): Json<BleNameRequest>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    // The rw window: off the runtime.
    match tokio::task::spawn_blocking(move || admin.set_name(&req)).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn set_transport(State(s): State<Shared>, Json(req): Json<TransportRequest>) -> Response {
    let Some(admin) = s.admin else {
        return no_admin();
    };
    // Off the runtime (locks, a scan, the rw window). While the relay is off the admin refuses
    // it `relay-off` through its start gate (shading#54), with no change landing in between.
    match tokio::task::spawn_blocking(move || admin.switch_transport(&req)).await {
        Ok((status, body)) => answer(status, body),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn healthz() -> &'static str {
    "ok"
}

async fn detect(State(shared): State<Shared>) -> Json<serde_json::Value> {
    if !shared.power.is_on() {
        return Json(serde_json::json!({ "camera": null }));
    }
    let s = shared.backend.clone();
    let camera = tokio::task::spawn_blocking(move || s.detect())
        .await
        .unwrap_or(None);
    Json(serde_json::json!({ "camera": camera }))
}

async fn state(State(shared): State<Shared>) -> Json<RelayState> {
    if !shared.power.is_on() {
        return Json(shared.off_state());
    }
    let s = shared.backend.clone();
    let st = tokio::task::spawn_blocking(move || s.read_state())
        .await
        .unwrap_or_else(|_| RelayState::offline(shared.backend.version()));
    Json(shared.with_bluetooth(st))
}

async fn set_params(State(shared): State<Shared>, Json(req): Json<SetRequest>) -> Response {
    if !shared.power.is_on() {
        tracing::info!("PUT /api/params refused: the relay is switched off");
        let mut resp = (
            StatusCode::BAD_GATEWAY,
            "the relay is switched off: nothing written",
        )
            .into_response();
        resp.headers_mut().insert(
            HeaderName::from_static(NOT_APPLIED_REASON_HEADER),
            HeaderValue::from_static(NotAppliedReason::RelayOff.as_str()),
        );
        return resp;
    }
    let s = shared.backend.clone();
    // issue 1309/1337: funnel through the single-flight FIFO gate so rapid SETs never write to the
    // camera at once. An `Applied` write returns 200 with the applied count AND the state read back
    // after it (`{"applied": n, "state": {...}}`) so the service can push an immediate confirmation
    // to the panel; a SET that queued behind an in-flight write returns 202 `{"queued": true}` (it
    // is applied in order by the in-flight worker).
    match tokio::task::spawn_blocking(move || s.submit(&req)).await {
        Ok(Ok(ApplyOutcome::Applied { count, state })) => (
            StatusCode::OK,
            Json(serde_json::json!({ "applied": count, "state": shared.with_bluetooth(*state) })),
        )
            .into_response(),
        Ok(Ok(ApplyOutcome::Queued)) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "queued": true })),
        )
            .into_response(),
        Ok(Err(e)) => set_error_response(&e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// The answer to a failed `PUT /api/params`: the status of [`set_error_status`], the error's text
/// (both unchanged, the pinned contract), plus the additive `x-bkshading-reason` header and, for a
/// camera refusal, `x-bkshading-camera-status` (shading#17). A failure the relay cannot classify
/// carries no header. Pure.
pub fn set_error_response(e: &anyhow::Error) -> Response {
    let mut resp = (set_error_status(e), e.to_string()).into_response();
    if let Some((reason, camera_status)) = set_error_reason(e) {
        let headers = resp.headers_mut();
        headers.insert(
            HeaderName::from_static(NOT_APPLIED_REASON_HEADER),
            HeaderValue::from_static(reason.as_str()),
        );
        if let Some(status) = camera_status {
            headers.insert(HeaderName::from_static(CAMERA_STATUS_HEADER), status.into());
        }
    }
    resp
}

/// Why a write failed, from its error chain (shading#17): a `fps` the camera does not list or a
/// colour outside its range = `not-in-choices`; the camera's own non-2xx = `camera-refused` with its status; no answer =
/// `camera-not-answering`; no camera found, nothing written = `camera-offline`. Anything else (an
/// undecodable answer, a missing value) is not classified: `None`, no header. Pure.
pub fn set_error_reason(e: &anyhow::Error) -> Option<(NotAppliedReason, Option<u16>)> {
    if e.is::<FpsNotSettable>() || e.is::<ColorRefused>() {
        return Some((NotAppliedReason::NotInChoices, None));
    }
    if e.is::<CameraOffline>() {
        return Some((NotAppliedReason::CameraOffline, None));
    }
    match e.downcast_ref::<BleLinkError>() {
        Some(BleLinkError::NotConnected | BleLinkError::LostAfterWrite) => {
            return Some((NotAppliedReason::CameraOffline, None))
        }
        Some(BleLinkError::Write(_)) => return Some((NotAppliedReason::CameraNotAnswering, None)),
        None => {}
    }
    match e.downcast_ref::<RestError>() {
        Some(RestError::Status { status, .. }) => {
            Some((NotAppliedReason::CameraRefused, Some(*status)))
        }
        Some(RestError::Transport(_)) => Some((NotAppliedReason::CameraNotAnswering, None)),
        Some(RestError::Decode(_)) | None => None,
    }
}

/// The HTTP status a failed `PUT /api/params` answers with. A `fps` the camera does not list
/// (issue 1402, [`FpsNotSettable`]) or a colour outside the camera's range (shading#83,
/// [`ColorRefused`]) is the CLIENT's error, decided before anything reached the
/// camera: `422 Unprocessable Entity`, with the named message listing the camera's own choices.
/// Every other failure is the camera's (offline, no answer, a refused PUT), an upstream failure,
/// not our bug: `502 Bad Gateway`. Pure, so the mapping is unit-tested without an HTTP server.
pub fn set_error_status(e: &anyhow::Error) -> StatusCode {
    if e.is::<FpsNotSettable>() || e.is::<ColorRefused>() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::BAD_GATEWAY
    }
}
