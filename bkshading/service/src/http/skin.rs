//! The skin helper's routes (shading#85): `GET /api/cameras/:id/skin` (the verdict; the question
//! itself is what keeps the camera measured) and `PUT` / `DELETE /api/skin/reference`. A proposal
//! is applied by the panel through `PUT /api/cameras/:id/params`, never here. Refusals are 200
//! `{error}` (Chromium logs every 4xx as a console error); an unknown camera of the GET is 404.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use bkshading_proto::skin::{SkinReference, SkinReferencePut, SkinRefusal, SkinReport, SkinStatus};

use super::{capped_body, post_client, AppState};
use crate::preview::store::wall_clock_ms;
use crate::skin::propose::{coloured_light, judge, Balance};
use crate::skin::watch::View;

pub(super) async fn get_skin(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !state.config.cameras.iter().any(|c| c.id == id) {
        return (StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response();
    }
    Json(report(&state, &id, wall_clock_ms())).into_response()
}

fn report(state: &AppState, id: &str, now: u64) -> SkinReport {
    let reference = state.skin_reference.get();
    let balance = {
        let live = state.live.borrow();
        let view = live.cameras.iter().find(|c| c.id == id);
        Balance::of(view.and_then(|c| c.state.as_ref()))
    };
    let seen = state.previews.skin().ask(id, balance.now, now);
    let live = state
        .previews
        .is_live(id, now, state.config.preview.max_frame_age_ms());
    let report = match seen {
        _ if !live => SkinReport::only(SkinStatus::NoPicture),
        View::Not(why) => SkinReport::only(why),
        View::Steady(reading) => judge(reading, reference.as_ref(), &balance),
    };
    SkinReport {
        reference,
        faces: state.previews.skin().source(id, now),
        face: state.previews.skin().square(id, now),
        ..report
    }
}

fn refused(why: SkinRefusal) -> Response {
    Json(serde_json::json!({ "error": why.text() })).into_response()
}

/// `PUT /api/skin/reference {"camera"}`: the skin the service measures on that camera now becomes
/// the venue's reference (its own steady reading, never a value from the panel). 200
/// `{reference}`, a refusal 200 `{error}`, 500 `{error: "write"}`.
pub(super) async fn put_reference(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let what = "skin reference";
    let text = match capped_body(body, state.presets.budget(), &client, what).await {
        Ok(text) => text,
        Err(refusal) => return *refusal,
    };
    let Ok(SkinReferencePut { camera }) = serde_json::from_str(&text) else {
        return refused(SkinRefusal::Malformed);
    };
    if !state.config.cameras.iter().any(|c| c.id == camera) {
        return refused(SkinRefusal::UnknownCamera);
    }
    let now = wall_clock_ms();
    let Some(reading) = state.previews.skin().reading(&camera, now) else {
        return refused(SkinRefusal::NoReading);
    };
    if coloured_light(&reading.color) {
        return refused(SkinRefusal::ColouredLight);
    }
    let next = SkinReference {
        camera,
        color: reading.color,
        saved_at_ms: now,
    };
    store(state, Some(next), client).await
}

/// `DELETE /api/skin/reference`: back to the general skin line. 200 `{reference: null}`.
pub(super) async fn delete_reference(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
) -> Response {
    let client = post_client(peer, &headers);
    store(state, None, client).await
}

async fn store(state: AppState, next: Option<SkinReference>, client: String) -> Response {
    let answer = serde_json::json!({ "reference": next });
    // The save writes and flushes a file: off the async workers.
    let saved = tokio::task::spawn_blocking(move || state.skin_reference.set(next, &client)).await;
    match saved {
        Ok(Ok(())) => Json(answer).into_response(),
        failed => {
            if let Err(e) = failed {
                tracing::error!(error = %e, "skin reference: the save task failed");
            }
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "write" })),
            )
                .into_response()
        }
    }
}
