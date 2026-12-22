//! The colour chart's routes (shading#86): `GET /api/cameras/:id/chart` (the report),
//! `GET …/chart.jpg` (the picture of the last reading) and `POST
//! …/chart/{read,reference,apply,undo,forget}`. As for the grader a refusal is 200 `{error}`.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Json, Response},
};
use bkshading_proto::chart::ChartRead;
use bkshading_proto::grade::{GradePress, GradeRefusal};

use super::grade::{body_of, camera, refused, Peer};
use super::{post_client, AppState};
use crate::chart::run;
use crate::chart::watch::Now;
use crate::preview::store::wall_clock_ms;

pub(super) async fn get_chart(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match camera(&state, &id) {
        Ok(cam) => Json(run::report(&state, &cam.id, wall_clock_ms())).into_response(),
        Err(answer) => *answer,
    }
}

pub(super) async fn chart_jpg(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let cam = match camera(&state, &id) {
        Ok(cam) => cam,
        Err(answer) => return *answer,
    };
    let no_store = (header::CACHE_CONTROL, "no-store");
    match state.previews.chart().now(&cam.id, wall_clock_ms()) {
        Now::Done(t) if t.jpeg.is_some() => (
            [(header::CONTENT_TYPE, "image/jpeg"), no_store],
            t.jpeg.map(|j| j.to_vec()).unwrap_or_default(),
        )
            .into_response(),
        _ => (StatusCode::NO_CONTENT, [no_store]).into_response(),
    }
}

pub(super) async fn press(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    Path((id, what)): Path<(String, String)>,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let cam = match camera(&state, &id) {
        Ok(cam) => cam,
        Err(answer) => return *answer,
    };
    let now = wall_clock_ms();
    let done: Result<(), GradeRefusal> = if what == "read" {
        match body_of::<ChartRead>(&state, body, &client).await {
            Ok(ask) => run::read(&state, &cam, ask, now).await,
            Err(answer) => return *answer,
        }
    } else {
        let press: GradePress = match body_of(&state, body, &client).await {
            Ok(press) => press,
            Err(answer) => return *answer,
        };
        match what.as_str() {
            "reference" => run::reference(&state, &id, &client, now).await,
            "apply" => run::apply(&state, &cam, &press, now).await,
            "undo" => run::undo(&state, &cam, press.confirm, now).await,
            "forget" => run::forget(&state, &id, &client).await,
            _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
        }
    };
    tracing::info!(camera = %id, client, press = what, refused = ?done.err(), "chart: pressed");
    match done {
        Ok(()) => Json(run::report(&state, &id, wall_clock_ms())).into_response(),
        Err(why) => refused(why),
    }
}
