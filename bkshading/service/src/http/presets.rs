//! The venue's preset routes (shading#69): `GET /api/presets`, `PUT`/`DELETE
//! /api/presets/:name`, `POST /api/presets/:name/recall`. Every refusal is a 200 `{error}`
//! (Chromium logs every 4xx as a console error); a failed file write is a 500 `{"error":
//! "write"}`.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};

use bkshading_proto::preset::TallyKnowledge;

use super::{capped_body, post_client, AppState};
use crate::aggregator::ForwardError;
use crate::presets::PresetError;
use crate::preview::store::wall_clock_ms;

/// `GET /api/presets` (shading#69): the venue's presets.
pub(super) async fn get_presets(State(state): State<AppState>) -> Response {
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
pub(super) async fn save_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Response {
    let views = state.live.borrow().cameras.clone();
    let store = state.presets.clone();
    let peer = post_client(peer, &headers);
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
pub(super) async fn delete_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
) -> Response {
    let store = state.presets.clone();
    let peer = post_client(peer, &headers);
    let n = name.clone();
    match tokio::task::spawn_blocking(move || store.delete(&n, &peer)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "deleted": name.trim() })).into_response(),
        Ok(Err(e)) => preset_error(e),
        Err(e) => preset_error(PresetError::Write(e.to_string())),
    }
}

/// Whether the service knows the tally now (shading#69 review): no `[tally]` = `Off`; a configured
/// tally that answers with OBS connected = `Known`; otherwise `Unknown` (every iris then waits for
/// the operator, the camera on air cannot be told).
pub fn tally_knowledge(state: &AppState) -> TallyKnowledge {
    if state.config.tally.poll_url().is_none() {
        TallyKnowledge::Off
    } else if state.agg.tally().is_some_and(|t| t.obs_connected) {
        TallyKnowledge::Known
    } else {
        TallyKnowledge::Unknown
    }
}

/// `POST /api/presets/:name/recall {all | cameras, confirmPgm, onlyAperture, lookFrom}`
/// (shading#69): writes each target camera ITS OWN stored values, or the colours of the camera
/// `lookFrom` (shading#146), through the same path as a panel press: `forward_set`
/// and the immediate push, cameras in parallel. A camera in PGM, or every camera while a
/// configured tally is not known, keeps its iris unless `confirmPgm` names it; an unknown, offline
/// or absent camera is skipped and named. The body is read as text (any content type, at most
/// 64 KiB): a body that is not a recall is 200 `{"error": "malformed"}`, never a 4xx. Always 200:
/// `{preset, results}` or `{error}`.
pub(super) async fn recall_preset(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Body,
) -> Response {
    use bkshading_proto::preset::{
        not_applied_of, plan_recall, PresetRefusal, RecallAnswer, RecallRequest, RecallResult,
    };
    let client = post_client(peer, &headers);
    let text = match capped_body(body, state.presets.budget(), &client, "presets recall").await {
        Ok(text) => text,
        Err(refusal) => return *refusal,
    };
    let req: RecallRequest = match serde_json::from_str(&text) {
        Ok(req) => req,
        Err(e) => {
            if state.presets.budget().line(&client, wall_clock_ms()) {
                tracing::warn!(client, error = %e, "presets: recall refused, not a recall body");
            }
            let word = PresetRefusal::Malformed.text();
            return Json(serde_json::json!({ "error": word })).into_response();
        }
    };
    let Some(preset) = state.presets.get(&name) else {
        if state.presets.budget().line(&client, wall_clock_ms()) {
            tracing::warn!(client, name, "presets: recall of an unknown preset");
        }
        return Json(serde_json::json!({ "error": "not-found" })).into_response();
    };
    let views = state.live.borrow().cameras.clone();
    let tally = tally_knowledge(&state);
    let plan = match plan_recall(&preset, &views, &req, tally) {
        Ok(plan) => plan,
        Err(r) => return Json(serde_json::json!({ "error": r.text() })).into_response(),
    };
    tracing::info!(client, preset = %preset.name, all = req.all,
        cameras = ?plan.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        confirm_pgm = ?req.confirm_pgm.iter().take(plan.len()).collect::<Vec<_>>(),
        only_aperture = req.only_aperture, look_from = ?req.look_from, tally = ?tally, "presets: recall");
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
            let _turn = crate::grade::ride_run::hand(&state, &cam.id, &write).await;
            match state.agg.forward_set(cam, &write).await {
                Ok(relay_state) => {
                    let not_applied = relay_state
                        .as_ref()
                        .map(|rs| not_applied_of(&write, &rs.not_applied))
                        .unwrap_or_default();
                    if let Some(rs) = relay_state {
                        state.agg.publish_update(&state.live_tx, cam, rs);
                    }
                    RecallResult::written(&step.id, step.skipped, not_applied, step.rounded)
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
            skipped = ?r.skipped, not_applied = ?r.not_applied, rounded = ?r.aperture_rounded,
            reason = ?r.reason,
            "presets: recall result");
    }
    Json(RecallAnswer {
        preset: preset.name,
        results,
    })
    .into_response()
}
