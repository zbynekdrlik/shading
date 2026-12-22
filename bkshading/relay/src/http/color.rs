//! `POST /api/color/raw-codec` (shading#83): switch the camera to Blackmagic RAW, the only codec
//! family the colour corrector acts with. Always 200 with a [`RawCodecAnswer`]; a refusal is a word
//! in it. The relay does not know the tally: the service refuses the switch for a camera in PGM
//! before it calls this.

use axum::extract::State;
use axum::response::{IntoResponse, Json, Response};
use bkshading_proto::color::{RawCodecAnswer, RawCodecRefusal};

use super::{error_json, Backend, Shared};

pub(super) async fn raw_codec(State(shared): State<Shared>) -> Response {
    if !shared.power.is_on() {
        tracing::info!("raw-codec switch refused: the relay is switched off");
        return Json(RawCodecAnswer::refused(RawCodecRefusal::RelayOff)).into_response();
    }
    let backend = shared.backend.clone();
    let answer = tokio::task::spawn_blocking(move || match backend {
        Backend::Rest(s) => s.switch_to_raw(),
        Backend::Ble(_) => RawCodecAnswer::refused(RawCodecRefusal::NotSupported),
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
