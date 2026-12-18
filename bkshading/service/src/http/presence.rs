//! The panels' beat and presence routes (shading#68): `POST /api/preview/viewer` with a
//! [`bkshading_proto::presence::PanelBeat`] body and `GET /api/panels`.

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};

use super::{capped_body, post_client, AppState};
use crate::presence::PresenceTable;
use crate::preview::store::wall_clock_ms;

/// `POST /api/preview/viewer` (shading#19, shading#68): a panel's 2 s beat. The body (since
/// v0.2.38) is a [`bkshading_proto::presence::PanelBeat`]: the page's id, name, visibility and
/// socket, kept for `GET /api/panels` and `/api/status`. A VISIBLE beat, or an older panel's empty
/// body, counts as a preview viewer (the NDI receivers connect only while someone can see the
/// pictures). Always `204`: a refused beat is logged, never a 4xx (Chromium logs those).
pub(super) async fn preview_viewer(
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
                if presence.budget().line(client, now_ms) {
                    tracing::warn!(client, refusal = r.text(), "panel beat refused");
                }
            }
            beat.visible
        }
        Err(e) => {
            // A broken client repeats this every 2 s: one line per client per budget window.
            if presence.budget().line(client, now_ms) {
                tracing::warn!(client, error = %e, "panel beat: not a beat, counted as a viewer");
            }
            true
        }
    }
}

/// `GET /api/panels` (shading#68): every panel heard in the last 10 minutes.
pub(super) async fn get_panels(State(state): State<AppState>) -> Response {
    Json(state.presence.list(wall_clock_ms())).into_response()
}
