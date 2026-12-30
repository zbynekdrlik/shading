//! The automatic grader's routes (shading#90): `GET /api/grade` (every camera's mode and state, and the
//! scene), `PUT /api/grade` (what holds for all cameras), `POST /api/grade/reassess` and `…/undo` (a
//! new look at the locked colours), `GET` / `PUT /api/cameras/:id/grade`,
//! `POST …/grade/{suggest,apply,undo,stop}`, and the looks. A refusal is 200 `{error}` (Chromium logs every 4xx
//! as a console error); an unknown camera or press is 404, a failed file write 500 `{error: "write"}`.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use bkshading_proto::grade::{GradeAllPut, GradePress, GradePut, GradeRefusal, LookPut};

use super::{capped_body, post_client, AppState};
use crate::config::CameraConfig;
use crate::grade::{reassess, run, scene_look};
use crate::preview::store::wall_clock_ms;

pub(super) type Peer = ConnectInfo<std::net::SocketAddr>;

pub(super) fn camera(state: &AppState, id: &str) -> Result<CameraConfig, Box<Response>> {
    let found = state.config.cameras.iter().find(|c| c.id == id).cloned();
    found.ok_or_else(|| {
        Box::new((StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response())
    })
}

pub(super) fn refused(why: GradeRefusal) -> Response {
    let answer = Json(serde_json::json!({ "error": why }));
    if why == GradeRefusal::Write {
        (StatusCode::INTERNAL_SERVER_ERROR, answer).into_response()
    } else {
        answer.into_response()
    }
}

/// The body as `T`; an empty one is `{}`.
pub(super) async fn body_of<T: serde::de::DeserializeOwned>(
    state: &AppState,
    body: axum::body::Body,
    client: &str,
) -> Result<T, Box<Response>> {
    let text = capped_body(body, state.presets.budget(), client, "grader").await?;
    let text = if text.trim().is_empty() { "{}" } else { &text };
    serde_json::from_str(text).map_err(|_| Box::new(refused(GradeRefusal::Malformed)))
}

pub(super) async fn badges(State(state): State<AppState>) -> Response {
    let view = reassess::view(&state);
    let mut answer = serde_json::json!({
        "cameras": state.grade.badges(),
        "reassess": view,
        "sceneLook": state.grade.store.scene_look(),
    });
    let venue = &state.config.venue;
    if venue.scene_url().is_some() {
        answer["venue"] = serde_json::json!(state.grade.venue.view(venue));
    }
    Json(answer).into_response()
}

/// `PUT /api/grade`: the switch for a look after a change of scene.
pub(super) async fn put_all(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let put: GradeAllPut = match body_of(&state, body, &client).await {
        Ok(put) => put,
        Err(answer) => return *answer,
    };
    if let Some(on) = put.scene_look {
        if let Err(why) = scene_look::switch(&state, on, &client).await {
            return refused(why);
        }
    }
    badges(State(state)).await
}

/// `POST /api/grade/reassess`, without a body: a Companion button sends the same.
pub(super) async fn reassess(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
) -> Response {
    let client = post_client(peer, &headers);
    match reassess::press(&state, &client, wall_clock_ms()) {
        Ok(()) => badges(State(state)).await,
        Err(why) => refused(why),
    }
}

pub(super) async fn reassess_undo(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
) -> Response {
    let client = post_client(peer, &headers);
    match reassess::undo(&state, &client, wall_clock_ms()).await {
        Ok(()) => badges(State(state)).await,
        Err(why) => refused(why),
    }
}

pub(super) async fn get_grade(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match camera(&state, &id) {
        Ok(cam) => Json(run::report(&state, &cam.id, wall_clock_ms())).into_response(),
        Err(answer) => *answer,
    }
}

/// The report after a press, or its refusal.
fn answer(state: &AppState, id: &str, done: Result<(), GradeRefusal>) -> Response {
    match done {
        Ok(()) => Json(run::report(state, id, wall_clock_ms())).into_response(),
        Err(why) => refused(why),
    }
}

pub(super) async fn put_grade(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let cam = match camera(&state, &id) {
        Ok(cam) => cam,
        Err(answer) => return *answer,
    };
    let put: GradePut = match body_of(&state, body, &client).await {
        Ok(put) => put,
        Err(answer) => return *answer,
    };
    let done = run::set(&state, &cam, put, &client, wall_clock_ms()).await;
    answer(&state, &id, done)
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
    let press: GradePress = match body_of(&state, body, &client).await {
        Ok(press) => press,
        Err(answer) => return *answer,
    };
    let (confirm, now) = (press.confirm, wall_clock_ms());
    let done = match what.as_str() {
        "suggest" => run::suggest(&state, &cam.id, now),
        "apply" => run::apply(&state, &cam, &press, now).await,
        "undo" => run::undo(&state, &cam, confirm, now).await,
        "stop" => run::stop(&state, &cam, confirm, &client, now).await,
        _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    tracing::info!(camera = %id, client, press = what, confirm, refused = ?done.err(), "grader: pressed");
    answer(&state, &id, done)
}

pub(super) async fn get_looks(State(state): State<AppState>) -> Response {
    Json(serde_json::json!({ "looks": state.grade.store.doc().looks() })).into_response()
}

async fn looks_after(state: AppState, done: Result<(), GradeRefusal>) -> Response {
    match done {
        Ok(()) => get_looks(State(state)).await,
        Err(why) => refused(why),
    }
}

/// `PUT /api/looks/<name> {"camera"}`: what the service measures and reads on that camera now,
/// never a value from the panel.
pub(super) async fn put_look(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let LookPut { camera: id } = match body_of(&state, body, &client).await {
        Ok(put) => put,
        Err(answer) => return *answer,
    };
    let Ok(cam) = camera(&state, &id) else {
        return refused(GradeRefusal::UnknownCamera);
    };
    let done = run::save_look(&state, &name, &cam, &client, wall_clock_ms()).await;
    looks_after(state, done).await
}

/// `DELETE /api/looks/<name> {"camera"?}`: that camera goes over to the default look.
pub(super) async fn delete_look(
    State(state): State<AppState>,
    ConnectInfo(peer): Peer,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Body,
) -> Response {
    let client = post_client(peer, &headers);
    let LookPut { camera } = match body_of(&state, body, &client).await {
        Ok(put) => put,
        Err(answer) => return *answer,
    };
    let done = run::delete_look(&state, name, camera, &client).await;
    looks_after(state, done).await
}
