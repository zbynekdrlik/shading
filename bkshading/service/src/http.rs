//! The service web panel + JSON API.
//!
//! Serves the responsive 4+4 shading panel (top preview placeholder, bottom parameters per
//! camera) and the aggregation API. Web assets are embedded (`include_str!`) so the binary
//! is self-contained on the strih PC. The service version is injected into the served HTML
//! (version-on-dashboard) so it is readable straight from the DOM.

use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Path, Query, State,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::{get, post, put},
    Router,
};
use bkshading_proto::bluetooth::{
    BleActionAnswer, BleNameRequest, BlePairRequest, BlePinRequest, TransportRequest,
};
use bkshading_proto::layout::{LayoutDoc, LayoutPut};
use bkshading_proto::rig::{parse_state, ChangeError, PowerState};
use bkshading_proto::wire::{
    Aggregate, NotAppliedReason, RelayState, ServerMsg, SetRequest, CAMERA_STATUS_HEADER,
    NOT_APPLIED_REASON_HEADER,
};
use rust_embed::RustEmbed;
use tokio::sync::watch;

use crate::aggregator::{aggregate_with_camera_update, Aggregator, ForwardError};
use crate::client_budget::{client_of, ClientBudget, CF_CLIENT_HEADER, MAX_POST_BODY_BYTES};
use crate::config::{CameraConfig, ServiceConfig};
use crate::layout::{LayoutStore, SaveError};
use crate::lifecycle::LifecycleLog;
use crate::obs::ObsWatch;
use crate::presence::PresenceTable;
use crate::presets::{PresetError, PresetStore};
use crate::preview::store::{wall_clock_ms, PreviewStore};
use crate::registry::{announced_address, valid_relay_id, Registration, RelayRegistry};
use crate::usage::UsageStore;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServiceConfig>,
    pub agg: Arc<Aggregator>,
    /// Latest JPEG preview frame per camera, written by the per-camera preview workers.
    pub previews: PreviewStore,
    /// The latest aggregate, published by the single background pump task (issue 808 WS
    /// milestone). `/ws` clients subscribe to this; keeping the receiver here means there is
    /// always at least one receiver, so the pump's `send` never fails for "no receivers".
    pub live: watch::Receiver<Arc<Aggregate>>,
    /// The publish handle for the live aggregate (issue 1337), shared with the pump. `set_params`
    /// uses it to push an IMMEDIATE per-camera confirmation over the WS after a successful write,
    /// instead of waiting up to 2 s for the next pump tick (the owner's "číslo sa hneď zmení").
    pub live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
    /// Self-registered relays (issue 808): a handheld SBC announces itself here.
    pub registry: RelayRegistry,
    /// The venue's panel layout (shading#16): `GET`/`PUT /api/layout`, pushed over `/ws`.
    pub layout: LayoutStore,
    /// The panel's per-control usage log (shading#43): `POST`/`GET /api/usage`.
    pub usage: UsageStore,
    /// The panels' page-lifecycle log (shading#44): `POST`/`GET /api/panel/lifecycle`.
    pub lifecycle: LifecycleLog,
    /// The venue's shading presets (shading#69): `/api/presets`.
    pub presets: PresetStore,
    /// The panels heard from (shading#68): `GET /api/panels`, `/api/status` `panels`.
    pub presence: PresenceTable,
    /// The named panels' machine OBS (shading#68): `/api/status` `panels.<name>.obs`.
    pub obs: ObsWatch,
}

/// The operator panel (shading#16, Leptos CSR): Trunk's `bkshading/panel/dist/`, embedded at build
/// time so the service stays one self-contained binary. Served at `/` (the switch, v0.2.10: the old
/// JS panel is gone; `/next/` redirects here). The dist carries the page, the WASM, the manifest,
/// the service worker and the icons. CI builds the real bundle before every service build that
/// ships; native-only jobs create a placeholder `dist/index.html` first (the folder must exist).
#[derive(RustEmbed)]
#[folder = "../panel/dist/"]
pub struct PanelAssets;

/// Where the panel is served (Trunk `public_url`).
pub const PANEL_PREFIX: &str = "/";

/// The panel's phase-1 address (shading#16): an old bookmark or an app installed from it is sent
/// to [`PANEL_PREFIX`].
pub const OLD_PANEL_PREFIX: &str = "/next";

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(|| async { panel_file("index.html") }))
        .route("/api/version", get(version))
        .route("/api/status", get(rig_status))
        .route("/api/state", put(put_state))
        .route("/api/cameras", get(cameras))
        .route("/api/cameras/:id/params", put(set_params))
        .route("/api/cameras/:id/ble/pair", post(ble_pair))
        .route("/api/cameras/:id/ble/pin", post(ble_pin))
        .route("/api/cameras/:id/ble/cancel", post(ble_cancel))
        .route("/api/cameras/:id/ble/scan", post(ble_scan))
        .route("/api/cameras/:id/ble/name", put(ble_name))
        .route("/api/cameras/:id/transport", put(set_transport))
        .route("/api/cameras/:id/preview.jpg", get(preview_jpg))
        .route("/api/preview/viewer", post(preview_viewer))
        .route("/api/panels", get(get_panels))
        .route("/api/presets", get(get_presets))
        .route("/api/presets/:name", put(save_preset).delete(delete_preset))
        .route("/api/presets/:name/recall", post(recall_preset))
        .route("/api/relays/register", post(register_relay))
        .route("/api/layout", get(get_layout).put(put_layout))
        .route("/api/usage", get(get_usage).post(post_usage))
        .route(
            bkshading_proto::lifecycle::LIFECYCLE_URL,
            get(get_lifecycle).post(post_lifecycle),
        )
        .route("/ws", get(ws_upgrade))
        // shading#16's switch: the panel moved from /next/ to /.
        .route("/next", get(to_panel))
        .route("/next/", get(to_panel))
        .route("/next/*path", get(to_panel))
        // The panel's files, and the page for a client-side address.
        .route("/*path", get(panel_path))
        .with_state(state)
}

/// `GET /api/usage` (shading#43): per control (page, control, camera) the count, the distinct
/// days, the first and the last use; the operators' only, the automation's apart on
/// `?include=automation`.
async fn get_usage(State(state): State<AppState>, Query(q): Query<UsageQuery>) -> Response {
    let include = q.include.as_deref() == Some("automation");
    // The summary shares a lock with the append (a file write, a daily prune): off the workers.
    let store = state.usage.clone();
    match tokio::task::spawn_blocking(move || store.summary(include)).await {
        Ok(summary) => Json(summary).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "usage: the summary task failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(serde::Deserialize)]
struct UsageQuery {
    include: Option<String>,
}

/// The client a panel post counts against (`client_budget::client_of`: the peer's IP, or the
/// Cloudflare tunnel's named client when the peer is loopback).
fn post_client(peer: std::net::SocketAddr, headers: &axum::http::HeaderMap) -> String {
    client_of(
        peer,
        headers.get(CF_CLIENT_HEADER).and_then(|v| v.to_str().ok()),
    )
}

/// The body of an unauthenticated panel post, at most [`MAX_POST_BODY_BYTES`] (shading#44
/// review): a larger or unreadable body is the refusal `too-large`, a body that is not UTF-8
/// `malformed`. Both are answers (200 `{error}`), never a 4xx (Chromium logs every 4xx as a
/// console error). The refusal's WARN line counts against the client's line `budget`. `Err` is
/// the answer to send.
pub async fn capped_body(
    body: axum::body::Body,
    budget: &ClientBudget,
    client: &str,
    what: &str,
) -> Result<String, Box<Response>> {
    let refuse = |word: &'static str| {
        if budget.line(client, wall_clock_ms()) {
            tracing::warn!(client, refusal = word, "{what}: post refused");
        }
        Box::new(Json(serde_json::json!({ "error": word })).into_response())
    };
    let bytes = axum::body::to_bytes(body, MAX_POST_BODY_BYTES)
        .await
        .map_err(|_| refuse("too-large"))?;
    String::from_utf8(bytes.to_vec()).map_err(|_| refuse("malformed"))
}

/// `POST /api/usage` (shading#43): a batch of the panel's control uses. The body is read as JSON
/// whatever its content type: the panel's `sendBeacon` on page hide sends `text/plain`.
async fn post_usage(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let body = match capped_body(body, state.usage.budget(), &client, "usage").await {
        Ok(text) => text,
        Err(refusal) => return *refusal,
    };
    // The append writes a file: off the async workers.
    let store = state.usage.clone();
    match tokio::task::spawn_blocking(move || {
        usage_post_response(&store, &body, &peer.to_string(), &client)
    })
    .await
    {
        Ok(resp) => resp,
        Err(e) => {
            tracing::error!(error = %e, "usage: the record task failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "write" })),
            )
                .into_response()
        }
    }
}

/// The pure decision of `POST /api/usage`: a refused batch is an ANSWER, 200 with its word
/// (Chromium logs every 4xx as a console error, the panel's console must stay clean). A client
/// over its row budget has its extra events dropped (`dropped` in the answer, one WARN per
/// window).
pub fn usage_post_response(store: &UsageStore, body: &str, peer: &str, client: &str) -> Response {
    let now = crate::usage::now_ms();
    let mut dropped = 0;
    let recorded = bkshading_proto::usage::parse_batch(body).and_then(|mut batch| {
        let admitted = store.budget().admit(client, batch.events.len(), now);
        dropped = batch.events.len() - admitted;
        batch.events.truncate(admitted);
        store.record(&batch, peer, now)
    });
    match recorded {
        Ok(rec) => {
            let mut answer =
                serde_json::json!({ "stored": rec.stored, "persisted": rec.persisted });
            if dropped > 0 {
                answer["dropped"] = dropped.into();
            }
            Json(answer).into_response()
        }
        // `full` is logged once per streak by the store.
        Err(refusal @ bkshading_proto::usage::UsageRefusal::Full) => {
            Json(serde_json::json!({ "error": refusal.text() })).into_response()
        }
        Err(refusal) => {
            if store.budget().line(client, now) {
                tracing::warn!(
                    peer,
                    refusal = refusal.text(),
                    bytes = body.len(),
                    "usage: batch refused"
                );
            }
            Json(serde_json::json!({ "error": refusal.text() })).into_response()
        }
    }
}

/// `GET /api/panel/lifecycle` (shading#44): the last panel lifecycle events, oldest first.
async fn get_lifecycle(State(state): State<AppState>) -> Response {
    Json(state.lifecycle.list()).into_response()
}

/// `POST /api/panel/lifecycle` (shading#44): a batch of a panel's page transitions. The body is
/// read as JSON whatever its content type: the panel's `sendBeacon` on hide/freeze sends
/// `text/plain`.
async fn post_lifecycle(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    match capped_body(body, state.lifecycle.budget(), &client, "panel lifecycle").await {
        Ok(text) => lifecycle_post_response(&state.lifecycle, &text, &client),
        Err(refusal) => *refusal,
    }
}

/// The pure decision of `POST /api/panel/lifecycle`: a refused batch is an ANSWER, 200 with its
/// word (Chromium logs every 4xx as a console error, the panel's console must stay clean). The
/// answer is `{stored}`, with `duplicates` (already stored, by panel + seq) and `dropped` (over
/// the client's line budget) when there are any.
pub fn lifecycle_post_response(log: &LifecycleLog, body: &str, client: &str) -> Response {
    let now = wall_clock_ms();
    match bkshading_proto::lifecycle::parse_batch(body) {
        Ok(batch) => {
            let rec = log.record(&batch, client, now);
            let mut answer = serde_json::json!({ "stored": rec.stored });
            if rec.duplicates > 0 {
                answer["duplicates"] = rec.duplicates.into();
            }
            if rec.dropped > 0 {
                answer["dropped"] = rec.dropped.into();
            }
            Json(answer).into_response()
        }
        Err(refusal) => {
            if log.budget().line(client, now) {
                tracing::warn!(
                    client,
                    refusal = refusal.text(),
                    bytes = body.len(),
                    "panel lifecycle: batch refused"
                );
            }
            Json(serde_json::json!({ "error": refusal.text() })).into_response()
        }
    }
}

/// `POST /api/relays/register` (issue 808): a relay announces `{id, port}`; the service keeps the
/// address the request came FROM, so a handheld on venue WiFi is found whatever DHCP gave it.
async fn register_relay(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Json(reg): Json<Registration>,
) -> Response {
    if !valid_relay_id(&reg.id) || reg.port == 0 {
        tracing::warn!(peer = %peer, "relay registration refused: bad id or port");
        return StatusCode::BAD_REQUEST.into_response();
    }
    let address = announced_address(peer.ip(), reg.port);
    let now = std::time::Instant::now();
    let fresh = state.registry.lookup(&reg.id, now).is_none();
    match state.registry.register(&reg.id, address.clone(), now) {
        Some(old) => tracing::info!(id = %reg.id, from = %old, to = %address, "relay moved"),
        None if fresh => tracing::info!(id = %reg.id, address = %address, "relay registered"),
        None => {}
    }
    Json(serde_json::json!({ "id": reg.id, "address": address })).into_response()
}

/// Upgrades a `GET /ws` to a WebSocket that receives a live push of the whole aggregate:
/// the current state on connect, then a fresh state on every change (issue 808). Push-only —
/// writes stay on `PUT /api/cameras/:id/params`; this is the single-source-of-truth channel
/// the owner asked for (server pushes, every panel sees the same state).
async fn ws_upgrade(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| ws_push(socket, state.live.clone(), state.layout.subscribe()))
}

/// Sends one push message; false when the client is gone or the message did not serialize.
async fn ws_send(socket: &mut WebSocket, msg: &ServerMsg) -> bool {
    match serde_json::to_string(msg) {
        Ok(text) => socket.send(Message::Text(text)).await.is_ok(),
        Err(e) => {
            tracing::warn!(error = %e, "ws: serialize push failed");
            false
        }
    }
}

/// Pushes to one connected panel: the venue layout first (shading#16), then the current
/// aggregate, then whichever changes next — a new aggregate from the pump, or a new layout after a
/// save. A client that goes away is detected on the next `send`; a dropped sender (`changed()` =
/// `Err`) ends the loop. Inbound frames are not read (push-only) — a browser panel sends nothing.
async fn ws_push(
    mut socket: WebSocket,
    mut rx: watch::Receiver<Arc<Aggregate>>,
    mut layout_rx: watch::Receiver<Arc<LayoutDoc>>,
) {
    // `borrow_and_update` marks the current values seen, so `changed()` below only fires on the
    // NEXT update (no duplicate initial send).
    let layout = layout_rx.borrow_and_update().clone();
    if !ws_send(&mut socket, &ServerMsg::Layout((*layout).clone())).await {
        return;
    }
    let snapshot = rx.borrow_and_update().clone();
    if !ws_send(&mut socket, &ServerMsg::State((*snapshot).clone())).await {
        return;
    }
    loop {
        let msg = tokio::select! {
            // Push-only: an inbound frame is never acted on, but a Close (or the end of the
            // stream) ends this loop at once instead of at the next send.
            inbound = socket.recv() => match inbound {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => continue,
            },
            changed = rx.changed() => {
                if changed.is_err() {
                    break; // pump dropped (service shutting down)
                }
                ServerMsg::State((*rx.borrow_and_update().clone()).clone())
            }
            changed = layout_rx.changed() => {
                if changed.is_err() {
                    break; // layout store dropped
                }
                ServerMsg::Layout((*layout_rx.borrow_and_update().clone()).clone())
            }
        };
        if !ws_send(&mut socket, &msg).await {
            break; // client gone
        }
    }
}

/// `GET /api/layout` (shading#16): the venue's panel layout.
async fn get_layout(State(state): State<AppState>) -> Json<LayoutDoc> {
    Json(state.layout.current())
}

/// `PUT /api/layout {rev, order, hidden}` (shading#16): saves the panel's ARRANGE edit. 200
/// `{rev}`; 200 `{"error":"stale"}` when `rev` is not the current revision (another device saved
/// first); 200 `{"error":"invalid"}` for a repeated id or a hidden id outside the order (a refusal
/// is an answer, never a 4xx: Chromium logs those as console errors, shading#16); 500
/// `{"error":"write"}` when the file write failed (nothing changed). On a taken save every `/ws` client
/// gets the new layout.
async fn put_layout(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Json(put): Json<LayoutPut>,
) -> Response {
    // The save writes and flushes a file: off the async workers.
    let store = state.layout.clone();
    match tokio::task::spawn_blocking(move || layout_put_response(&store, &put, &peer.to_string()))
        .await
    {
        Ok(resp) => resp,
        Err(e) => {
            tracing::error!(error = %e, "layout: the save task failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "write" })),
            )
                .into_response()
        }
    }
}

/// The pure decision of `PUT /api/layout`, split out so its status contract is tested without an
/// HTTP server.
pub fn layout_put_response(store: &LayoutStore, put: &LayoutPut, peer: &str) -> Response {
    match store.save(put, peer) {
        Ok(doc) => Json(serde_json::json!({ "rev": doc.rev })).into_response(),
        // shading#16: a refusal (stale revision, invalid document) is an ANSWER, 200 with its word:
        // Chromium logs every 4xx as a console error, and the panel's console must stay clean.
        Err(SaveError::Refused(refusal)) => {
            Json(serde_json::json!({ "error": refusal.text() })).into_response()
        }
        Err(SaveError::Write(_)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "write" })),
        )
            .into_response(),
    }
}

/// `GET /next...` (the panel's phase-1 address): a permanent redirect to the panel at `/`.
async fn to_panel() -> Response {
    axum::response::Redirect::permanent(PANEL_PREFIX).into_response()
}

/// `GET /<path>`: an embedded panel file, or the panel page for a path without a dot (a reload on
/// a client-side address). An unknown `api/...` path stays a 404 (never the page as an API answer).
async fn panel_path(Path(path): Path<String>) -> Response {
    if path == "api" || path.starts_with("api/") {
        tracing::debug!(path, "no such api route");
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    if path.contains('.') {
        panel_file(&path)
    } else {
        panel_file("index.html")
    }
}

/// Whether a file name carries a content hash (12 or more hex characters in a row, as Trunk names
/// the panel's JS and WASM): such a file never changes and may be cached for good.
pub fn has_content_hash(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.as_bytes()
        .windows(12)
        .any(|w| w.iter().all(u8::is_ascii_hexdigit))
}

/// One embedded panel file with its type and cache rule, or 404. The page, the service worker and
/// the manifest are `no-cache` (always revalidated: a new release shows at the next load);
/// content-hashed files are immutable.
pub fn panel_file(path: &str) -> Response {
    let Some(file) = <PanelAssets as RustEmbed>::get(path) else {
        tracing::debug!(path, "panel: no such file");
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let mime = mime_guess::from_path(path)
        .first_or_octet_stream()
        .to_string();
    let cache = if has_content_hash(path) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, cache.to_string()),
        ],
        file.data.into_owned(),
    )
        .into_response()
}

/// `GET /api/status` (rig-service contract v2, shading#54): app, version, run, health, machine,
/// on/off. Polls no relay.
async fn rig_status(State(state): State<AppState>) -> Response {
    let s = state.clone();
    match tokio::task::spawn_blocking(move || status_now(&s)).await {
        Ok(st) => Json(st).into_response(),
        Err(e) => error_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

fn status_now(state: &AppState) -> bkshading_proto::rig::RigStatus {
    let mut status = state.agg.power().status(
        VERSION,
        &bkshading_proto::rig::process_run_id(),
        &state.config.machine_file,
        state.config.machine.as_ref(),
        &state.config.check_problems(),
    );
    // shading#68: the named panels (and their machine's OBS), additive in contract v2.
    let now = wall_clock_ms();
    status.panels = Some(bkshading_proto::presence::status_map(
        &state.presence.list(now).panels,
        &state.obs.status(now),
    ));
    status
}

fn error_json(status: StatusCode, text: &str) -> Response {
    (status, Json(serde_json::json!({ "error": text }))).into_response()
}

/// `PUT /api/state {"state": "on"|"off"}` (shading#54): 202 + the status read back; 400 `{"error"}`
/// for a bad body or a service that is not switchable; 409 while another change runs; 500 when the
/// state file could not be written (nothing changed). Off disconnects the NDI previews at once and
/// publishes the no-poll view to every panel; on lets the pump poll at its next tick. Every
/// applied change is an INFO line with its caller. No token: the rig LAN is the trust boundary.
async fn put_state(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<std::net::SocketAddr>>,
    body: axum::body::Bytes,
) -> Response {
    let caller = peer.map_or_else(|| "unknown".to_string(), |ConnectInfo(a)| a.to_string());
    let want = match parse_state(&body) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(caller = %caller, error = %e, "PUT /api/state refused: bad body");
            return error_json(StatusCode::BAD_REQUEST, &ChangeError::BadRequest(e).text());
        }
    };
    let s = state.clone();
    let changed = tokio::task::spawn_blocking(move || {
        let previews = s.previews.clone();
        s.agg.power().change(want, |now| {
            previews.set_suspended(now == PowerState::Off);
        })
    })
    .await;
    let change = match changed {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            tracing::warn!(caller = %caller, want = %want.as_str(), error = %e.text(), "PUT /api/state not applied");
            let code =
                StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return error_json(code, &e.text());
        }
        Err(e) => return error_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if change.from == change.to {
        tracing::info!(caller = %caller, state = %change.to.as_str(), "service state unchanged (already in force)");
    } else {
        tracing::info!(caller = %caller, from = %change.from.as_str(), to = %change.to.as_str(), "service state changed");
        if change.to == PowerState::Off {
            // The tally is no longer followed, and every panel sees the off view now (no poll).
            state.agg.set_tally(None);
            let idle = state.agg.snapshot(&state.config, &state.previews).await;
            state
                .live_tx
                .send_modify(|current| *current = Arc::new(idle));
        }
    }
    let s = state.clone();
    match tokio::task::spawn_blocking(move || status_now(&s)).await {
        Ok(st) => (StatusCode::ACCEPTED, Json(st)).into_response(),
        Err(e) => error_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn version() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "version": VERSION }))
}

async fn cameras(State(state): State<AppState>) -> Json<Aggregate> {
    Json(state.agg.snapshot(&state.config, &state.previews).await)
}

async fn set_params(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SetRequest>,
) -> Response {
    let Some(cam) = state.config.cameras.iter().find(|c| c.id == id) else {
        return (StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response();
    };
    match state.agg.forward_set(cam, &req).await {
        Ok(relay_state) => {
            // issue 1337: push an IMMEDIATE confirmation over the WS if the relay returned its
            // projected state, instead of waiting for the next ~2 s pump tick. Only THIS camera's
            // view is rebuilt + replaced in the current aggregate (no re-poll of every relay).
            if let Some(rs) = relay_state {
                push_camera_update(&state, cam, rs);
            }
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Err(e) => forward_error_response(&e),
    }
}

/// One of the Orange's Bluetooth actions (shading#45), typed on the way in, forwarded to the
/// block's relay; the relay's status and answer go back to the panel as they came.
async fn forward_ble(
    state: &AppState,
    id: &str,
    method: reqwest::Method,
    path: &str,
    body: serde_json::Value,
) -> Response {
    let Some(cam) = state.config.cameras.iter().find(|c| c.id == id) else {
        return (StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response();
    };
    let (status, answer) = state.agg.forward_ble(cam, method, path, body).await;
    ble_answer(status, answer)
}

/// The header carrying the relay's own status of a Bluetooth action.
pub const RELAY_STATUS_HEADER: &str = "x-bkshading-relay-status";

/// A Bluetooth action's answer to the panel: ALWAYS 200 with the typed answer (its `ok` +
/// `refusal` say what happened), the relay's own status in [`RELAY_STATUS_HEADER`]. Chromium logs
/// every 4xx/5xx as a console error, and a busy relay or a PIN sent after the timeout is an
/// ordinary outcome, never an error of the page (the layout PUT's rule).
pub fn ble_answer(status: u16, answer: BleActionAnswer) -> Response {
    (
        StatusCode::OK,
        [(RELAY_STATUS_HEADER, status.to_string())],
        Json(answer),
    )
        .into_response()
}

fn ble_body<T: serde::Serialize>(req: &T) -> serde_json::Value {
    serde_json::to_value(req).unwrap_or(serde_json::Value::Null)
}

async fn ble_pair(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<BlePairRequest>,
) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::POST,
        "/api/ble/pair",
        ble_body(&req),
    )
    .await
}

async fn ble_pin(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<BlePinRequest>,
) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::POST,
        "/api/ble/pin",
        ble_body(&req),
    )
    .await
}

/// "Zrušiť": ends the Orange's running pairing (shading#45 v0.2.25).
async fn ble_cancel(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::POST,
        "/api/ble/cancel",
        serde_json::json!({}),
    )
    .await
}

/// "Hľadať znova": the Blackmagic cameras in the Orange's Bluetooth range (shading#45 v0.2.25).
async fn ble_scan(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::POST,
        "/api/ble/scan",
        serde_json::json!({}),
    )
    .await
}

/// The operator's own name for a Bluetooth camera, kept on the Orange (shading#45 v0.2.25).
async fn ble_name(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<BleNameRequest>,
) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::PUT,
        "/api/ble/name",
        ble_body(&req),
    )
    .await
}

async fn set_transport(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<TransportRequest>,
) -> Response {
    forward_ble(
        &state,
        &id,
        reqwest::Method::PUT,
        "/api/transport",
        ble_body(&req),
    )
    .await
}

/// The panel's answer to a write that failed on its way to the camera: `502` with the error text
/// (unchanged), plus the additive `x-bkshading-reason` (and `x-bkshading-camera-status`) headers
/// the relay gave, or `relay-unreachable` when the relay could not be reached (shading#17). Pure.
pub fn forward_error_response(e: &anyhow::Error) -> Response {
    // shading#54: a switched-off service sent nothing; that is a conflict with its state, not an
    // upstream failure.
    let off = e
        .downcast_ref::<ForwardError>()
        .is_some_and(|fe| fe.reason.as_deref() == Some(NotAppliedReason::ServiceOff.as_str()));
    let status = if off {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_GATEWAY
    };
    let mut resp = (status, e.to_string()).into_response();
    if let Some(fe) = e.downcast_ref::<ForwardError>() {
        let headers = resp.headers_mut();
        if let Some(word) = fe.reason.as_deref() {
            if let Ok(v) = header::HeaderValue::from_str(word) {
                headers.insert(NOT_APPLIED_REASON_HEADER, v);
            }
        }
        if let Some(status) = fe.camera_status {
            headers.insert(CAMERA_STATUS_HEADER, status.into());
        }
    }
    resp
}

/// Pushes an immediate single-camera update over the live WS channel (issue 1337): take the
/// current aggregate, rebuild ONLY `cam`'s view from the relay-returned state, and republish. A
/// no-op if the camera vanished from the config in between. The pump keeps publishing full
/// snapshots on its own cadence; this just shortcuts the confirmation for a just-applied write.
fn push_camera_update(state: &AppState, cam: &CameraConfig, relay_state: RelayState) {
    // Under the channel's lock (shading#27): the pump's merge and this update never interleave.
    state.live_tx.send_modify(|current| {
        // shading#54: a write answered after the service went off must not bring a camera back
        // into the off view.
        if !state.agg.power().is_on() {
            return;
        }
        *current = Arc::new(aggregate_with_camera_update(current, cam, relay_state));
    });
}

/// `GET /api/cameras/:id/preview.jpg` — the camera's latest preview frame, served only while it
/// is fresh. The panel fetches it a few times a second while the camera view says `previewLive`.
async fn preview_jpg(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    preview_response(&state.config, &state.previews, &id, wall_clock_ms())
}

/// `POST /api/preview/viewer` (shading#19, shading#68): a panel's 2 s beat. The body (since
/// v0.2.37) is a [`bkshading_proto::presence::PanelBeat`]: the page's id, name, visibility and
/// socket, kept for `GET /api/panels` and `/api/status`. A VISIBLE beat, or an older panel's empty
/// body, counts as a preview viewer (the NDI receivers connect only while someone can see the
/// pictures). Always `204`: a refused beat is logged, never a 4xx (Chromium logs those).
async fn preview_viewer(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> StatusCode {
    let client = post_client(peer, &headers);
    let now = wall_clock_ms();
    let text = match capped_body(body, state.lifecycle.budget(), &client, "panel beat").await {
        Ok(text) => text,
        Err(_) => return StatusCode::NO_CONTENT,
    };
    if viewer_beat(&state.presence, &text, &client, now) {
        state.previews.viewer_seen(now);
    }
    StatusCode::NO_CONTENT
}

/// The pure half of the viewer beat: records a [`PanelBeat`] body in `presence`; whether the beat
/// counts as a preview viewer (a visible page, or an older panel's empty body).
pub fn viewer_beat(presence: &PresenceTable, body: &str, client: &str, now_ms: u64) -> bool {
    if body.trim().is_empty() {
        return true;
    }
    match serde_json::from_str::<bkshading_proto::presence::PanelBeat>(body) {
        Ok(beat) => {
            if let Err(r) = presence.beat(&beat, client, now_ms) {
                tracing::warn!(client, refusal = r.text(), "panel beat refused");
            }
            beat.visible
        }
        Err(e) => {
            tracing::warn!(client, error = %e, "panel beat: not a beat, counted as a viewer");
            true
        }
    }
}

/// `GET /api/panels` (shading#68): every panel heard in the last 10 minutes.
async fn get_panels(State(state): State<AppState>) -> Response {
    Json(state.presence.list(wall_clock_ms())).into_response()
}

/// `GET /api/presets` (shading#69): the venue's presets.
async fn get_presets(State(state): State<AppState>) -> Response {
    Json(state.presets.list()).into_response()
}

fn preset_error(e: PresetError) -> Response {
    match e {
        // A refusal is an ANSWER, 200 with its word (Chromium logs every 4xx as a console error).
        PresetError::Refused(r) => Json(serde_json::json!({ "error": r.text() })).into_response(),
        PresetError::Write(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "write" })),
        )
            .into_response(),
    }
}

/// `PUT /api/presets/:name` (shading#69): saves the CURRENT values of every controllable camera
/// (the service's own live view, never the panel's) as `name`; a preset of that name is replaced.
/// 200 `{saved, overwritten, missing}`; a refusal 200 `{error}`; 500 `{error: "write"}`.
async fn save_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Path(name): Path<String>,
) -> Response {
    let views = state.live.borrow().cameras.clone();
    let store = state.presets.clone();
    let peer = peer.to_string();
    let saved = tokio::task::spawn_blocking(move || {
        let (cameras, missing) = bkshading_proto::preset::capture(&views);
        store
            .save(&name, cameras, &peer, wall_clock_ms())
            .map(|(saved, overwritten)| bkshading_proto::preset::SaveAnswer {
                saved,
                overwritten,
                missing,
            })
    })
    .await;
    match saved {
        Ok(Ok(answer)) => Json(answer).into_response(),
        Ok(Err(e)) => preset_error(e),
        Err(e) => {
            tracing::error!(error = %e, "presets: the save task failed");
            preset_error(PresetError::Write(e.to_string()))
        }
    }
}

/// `DELETE /api/presets/:name` (shading#69): 200 `{deleted}`; 200 `{error: "not-found"}`.
async fn delete_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Path(name): Path<String>,
) -> Response {
    let store = state.presets.clone();
    let peer = peer.to_string();
    let n = name.clone();
    match tokio::task::spawn_blocking(move || store.delete(&n, &peer)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "deleted": name.trim() })).into_response(),
        Ok(Err(e)) => preset_error(e),
        Err(e) => preset_error(PresetError::Write(e.to_string())),
    }
}

/// `POST /api/presets/:name/recall {all | cameras, confirmPgm}` (shading#69): writes each target
/// camera ITS OWN stored values through the same path as a panel press (`forward_set` + the
/// immediate push), cameras in parallel. A camera in PGM keeps its iris unless `confirmPgm` names
/// it; an unknown, offline or absent camera is skipped and named. Always 200: `{preset, results}`
/// or `{error}`.
async fn recall_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    Path(name): Path<String>,
    Json(req): Json<bkshading_proto::preset::RecallRequest>,
) -> Response {
    use bkshading_proto::preset::{not_applied_of, plan_recall, RecallAnswer, RecallResult};
    let Some(preset) = state.presets.get(&name) else {
        tracing::warn!(peer = %peer, name, "presets: recall of an unknown preset");
        return Json(serde_json::json!({ "error": "not-found" })).into_response();
    };
    let views = state.live.borrow().cameras.clone();
    let plan = match plan_recall(&preset, &views, &req) {
        Ok(plan) => plan,
        Err(r) => return Json(serde_json::json!({ "error": r.text() })).into_response(),
    };
    tracing::info!(peer = %peer, preset = %preset.name, all = req.all, cameras = ?req.cameras,
        confirm_pgm = ?req.confirm_pgm, "presets: recall");
    let writes = plan.into_iter().map(|step| {
        let state = state.clone();
        async move {
            let write = match step.write {
                Err(skip) => return RecallResult::skipped(&step.id, skip, step.skipped),
                Ok(w) => w,
            };
            let Some(cam) = state.config.cameras.iter().find(|c| c.id == step.id) else {
                return RecallResult::skipped(
                    &step.id,
                    bkshading_proto::preset::RecallSkip::UnknownCamera,
                    step.skipped,
                );
            };
            match state.agg.forward_set(cam, &write).await {
                Ok(relay_state) => {
                    let not_applied = relay_state
                        .as_ref()
                        .map(|rs| not_applied_of(&write, &rs.not_applied))
                        .unwrap_or_default();
                    if let Some(rs) = relay_state {
                        push_camera_update(&state, cam, rs);
                    }
                    RecallResult::written(&step.id, step.skipped, not_applied)
                }
                Err(e) => {
                    let reason = e
                        .downcast_ref::<ForwardError>()
                        .and_then(|fe| fe.reason.clone())
                        .unwrap_or_else(|| e.to_string());
                    RecallResult::failed(&step.id, step.skipped, reason)
                }
            }
        }
    });
    let results = futures::future::join_all(writes).await;
    for r in &results {
        tracing::info!(preset = %preset.name, camera = %r.id, outcome = ?r.outcome, skip = ?r.skip,
            skipped = ?r.skipped, not_applied = ?r.not_applied, reason = ?r.reason,
            "presets: recall result");
    }
    Json(RecallAnswer {
        preset: preset.name,
        results,
    })
    .into_response()
}

/// The pure preview-endpoint decision (issue 808), split out so its status contract is Tier-0
/// tested without an HTTP server:
/// - an unknown camera id -> `404`, the ONLY error status;
/// - a frame at most `config.preview.max_frame_age_ms()` old at `now_ms` -> `200` `image/jpeg`;
/// - no frame yet, a stale frame (the feed stopped), or a camera without an NDI preview ->
///   `204 No Content`, never a 4xx/5xx. Chromium logs every 4xx/5xx resource load as a console
///   error, and a stale frame served as live would freeze the operator's picture.
///
/// Every answer for a known camera is `Cache-Control: no-store`: a preview is always "now". A
/// fetch of a known camera with an NDI preview counts as a viewer (shading#19): it keeps the
/// receivers connected.
pub fn preview_response(
    config: &ServiceConfig,
    previews: &PreviewStore,
    id: &str,
    now_ms: u64,
) -> Response {
    let Some(cam) = config.cameras.iter().find(|c| c.id == id) else {
        return (StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response();
    };
    // Only a camera with a preview is a viewer: a tool polling a params-only camera must not keep
    // every receiver connected (review, shading#19).
    if cam.ndi_preview.is_some() {
        previews.viewer_seen(now_ms);
    }
    match previews.get_fresh(id, now_ms, config.preview.max_frame_age_ms()) {
        Some(frame) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            frame.jpeg.to_vec(),
        )
            .into_response(),
        None => (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response(),
    }
}
