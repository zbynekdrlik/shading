//! The venue's settings (shading#98): `GET` / `PUT /api/settings`. A refusal is a 200 `{error}`
//! (Chromium logs every 4xx as a console error); a failed file write is a 500 `{"error": "write"}`.

use axum::{
    extract::{ConnectInfo, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use bkshading_proto::settings::{SettingsPut, MALFORMED};

use super::{capped_body, post_client, AppState};
use crate::preview::store::wall_clock_ms;

pub(super) async fn get_settings(State(state): State<AppState>) -> Response {
    Json(state.agg.settings().current()).into_response()
}

/// `PUT /api/settings {"expectedShutter": 60 | null}`: stored, then every panel gets a view judged
/// by it at once. No camera is written.
pub(super) async fn put_settings(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let budget = state.presets.budget();
    let text = match capped_body(body, budget, &client, "settings").await {
        Ok(text) => text,
        Err(refusal) => return *refusal,
    };
    let put: SettingsPut = match serde_json::from_str(&text) {
        Ok(put) => put,
        Err(e) => {
            if budget.line(&client, wall_clock_ms()) {
                tracing::warn!(client, error = %e, "settings: refused");
            }
            return Json(serde_json::json!({ "error": MALFORMED })).into_response();
        }
    };
    // The save writes and flushes a file: off the async workers.
    let store = state.agg.settings().clone();
    match tokio::task::spawn_blocking(move || store.set(&put, &client)).await {
        Ok(Ok(changed)) => {
            state.agg.republish(&state.live_tx);
            return Json(changed).into_response();
        }
        // The store logged why.
        Ok(Err(_)) => {}
        Err(e) => tracing::error!(error = %e, "settings: the save task failed"),
    }
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "write" })),
    )
        .into_response()
}
