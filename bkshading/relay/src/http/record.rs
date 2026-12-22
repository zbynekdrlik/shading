//! `POST /api/record/start` and `/stop` (shading#87): record on the camera's own card. Always 200
//! with a [`RecordAnswer`]; `ok` only when the camera itself said so afterwards.

use axum::extract::State;
use axum::response::{IntoResponse, Json, Response};
use bkshading_proto::record::{RecordAnswer, RecordPress, RecordRefusal};

use super::{error_json, Backend, Shared};

pub(super) async fn start(state: State<Shared>) -> Response {
    press(state, RecordPress::Start).await
}

pub(super) async fn stop(state: State<Shared>) -> Response {
    press(state, RecordPress::Stop).await
}

async fn press(State(shared): State<Shared>, press: RecordPress) -> Response {
    if !shared.power.is_on() {
        tracing::info!(?press, "recording refused: the relay is switched off");
        return Json(RecordAnswer::refused(RecordRefusal::RelayOff)).into_response();
    }
    let backend = shared.backend.clone();
    let answer = tokio::task::spawn_blocking(move || match backend {
        Backend::Rest(s) => s.record(press),
        Backend::Ble(_) => RecordAnswer::refused(RecordRefusal::Bluetooth),
    })
    .await;
    match answer {
        Ok(mut a) => {
            a.state = a.state.map(|s| Box::new(shared.with_bluetooth(*s)));
            Json(a).into_response()
        }
        Err(e) => error_json(500, &e.to_string()),
    }
}
