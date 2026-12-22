//! `POST /api/cameras/:id/raw-codec` (shading#83): switch one camera to Blackmagic RAW, the only
//! codec family the colour corrector acts with. A switch disturbs the picture for a moment, so a
//! camera in program is refused here; the relay refuses one that records. Always 200 with a
//! [`RawCodecAnswer`] (Chromium logs every 4xx as a console error); an unknown camera is 404.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use bkshading_proto::color::{RawCodecAnswer, RawCodecRefusal};
use bkshading_proto::preset::{has_tally_number, TallyKnowledge};
use bkshading_proto::wire::Tally;

use super::presets::tally_knowledge;
use super::{post_client, AppState};
use crate::tally::camera_tally;

/// Why the switch may not go to camera `id` now, by the tally. A camera the tally cannot name
/// (a handheld id) is never in program by it.
pub fn tally_refusal(
    id: &str,
    tally: Option<Tally>,
    knowledge: TallyKnowledge,
) -> Option<RawCodecRefusal> {
    if tally == Some(Tally::Pgm) {
        return Some(RawCodecRefusal::InProgram);
    }
    (knowledge == TallyKnowledge::Unknown && has_tally_number(id))
        .then_some(RawCodecRefusal::TallyUnknown)
}

pub(super) async fn raw_codec(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some(cam) = state.config.cameras.iter().find(|c| c.id == id) else {
        return (StatusCode::NOT_FOUND, format!("no camera '{id}'")).into_response();
    };
    let client = post_client(peer, &headers);
    let tally = camera_tally(&cam.id, state.agg.tally().as_ref());
    if let Some(refusal) = tally_refusal(&cam.id, tally, tally_knowledge(&state)) {
        tracing::warn!(id = %cam.id, client, refusal = ?refusal, "switch to Blackmagic RAW refused: nothing sent");
        return Json(RawCodecAnswer::refused(refusal)).into_response();
    }
    tracing::info!(id = %cam.id, client, "switch to Blackmagic RAW asked for");
    let keys = vec![crate::grade::values::CODEC.to_string()];
    state.grade.hand(&cam.id, keys, &client).await;
    let mut answer = state.agg.forward_raw_codec(cam).await;
    if let Some(relay_state) = answer.state.take() {
        state.agg.publish_update(&state.live_tx, cam, *relay_state);
    }
    Json(answer).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_on_air_or_maybe_on_air_is_refused() {
        use RawCodecRefusal::{InProgram, TallyUnknown};
        use TallyKnowledge::{Known, Off, Unknown};
        let r = tally_refusal;
        assert_eq!(r("cam1", Some(Tally::Pgm), Known), Some(InProgram));
        assert_eq!(r("cam1", Some(Tally::Pvw), Known), None);
        assert_eq!(r("cam1", None, Known), None);
        assert_eq!(r("cam1", None, Off), None);
        assert_eq!(r("cam1", None, Unknown), Some(TallyUnknown));
        assert_eq!(r("handheld", None, Unknown), None);
    }
}
