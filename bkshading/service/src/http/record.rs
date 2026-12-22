//! `POST /api/record/start` and `/stop` (shading#87): for every camera, or for those named in
//! `cameras`. The answer says for each camera what came of it. A press that is not understood is
//! 200 `{error}` and does nothing, like the other panel posts.

use axum::extract::{ConnectInfo, State};
use axum::response::{IntoResponse, Json, Response};
use bkshading_proto::record::{RecordAsk, RecordError, RecordPress};

use super::grade::Peer;
use super::{capped_body, post_client, AppState};
use crate::record::run;

pub(super) async fn start(
    state: State<AppState>,
    peer: Peer,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    press(state, peer, headers, body, RecordPress::Start).await
}

pub(super) async fn stop(
    state: State<AppState>,
    peer: Peer,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    press(state, peer, headers, body, RecordPress::Stop).await
}

async fn press(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
    press: RecordPress,
) -> Response {
    let client = post_client(peer, &headers);
    let text = match capped_body(body, state.presets.budget(), &client, "recording").await {
        Ok(text) => text,
        Err(answer) => return *answer,
    };
    let refuse = |why: RecordError| {
        tracing::warn!(client, ?press, ?why, "recording: press refused");
        Json(serde_json::json!({ "error": why })).into_response()
    };
    let text = if text.trim().is_empty() { "{}" } else { &text };
    let ask: RecordAsk = match serde_json::from_str(text) {
        Ok(ask) => ask,
        Err(_) => return refuse(RecordError::Malformed),
    };
    let ids = match ask.cameras {
        // An empty list is no "every camera".
        Some(ids) if ids.is_empty() => return refuse(RecordError::Malformed),
        Some(ids) => {
            let mut once: Vec<String> = Vec::new();
            for id in ids {
                if !once.contains(&id) {
                    once.push(id);
                }
            }
            Some(once)
        }
        None => None,
    };
    if press == RecordPress::Stop && !ask.confirm {
        return refuse(RecordError::Confirm);
    }
    Json(run::press(&state, press, ids, &client).await).into_response()
}
