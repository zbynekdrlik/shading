//! The presses (shading#87): every camera in its own task, so a slow or broken one holds up
//! neither the others nor their state on the panel, and a caller that hangs up stops nothing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_proto::record::{
    RecordAnswer, RecordOutcome, RecordPress, RecordRefusal, RecordResult, RecordWord,
};
use bkshading_proto::wire::Aggregate;
use tokio::sync::watch;

use crate::aggregator::Aggregator;
use crate::config::{CameraConfig, ServiceConfig};
use crate::http::AppState;

/// The relay's longest honest answer: 2 s for each of its two turns, 3 s for each of the two ways to
/// ask, 3 s until the camera follows, and the short reads between them.
pub const RECORD_TIMEOUT: Duration = Duration::from_secs(20);

struct Rig {
    agg: Arc<Aggregator>,
    live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
}

/// The cameras a press without a list is for, and those it leaves out on purpose.
///
/// A start: every camera the panel shows. One that is hidden there is left out and named.
/// A stop: every camera that says whether it records, and every one that should, hidden or not. One
/// that is switched off and was never asked to record is no failed stop.
fn everyone(
    state: &AppState,
    cfg: &ServiceConfig,
    press: RecordPress,
) -> (Vec<CameraConfig>, Vec<RecordOutcome>) {
    let live = state.live_tx.borrow().clone();
    let hidden = state.layout.current().hidden;
    let book = state.agg.record();
    let (mut take, mut left) = (Vec::new(), Vec::new());
    for cam in &cfg.cameras {
        let view = live.cameras.iter().find(|v| v.id == cam.id);
        let says = view
            .and_then(|v| v.state.as_ref())
            .and_then(|s| s.recording.as_ref());
        match press {
            RecordPress::Start if view.is_none() => {}
            RecordPress::Start if hidden.contains(&cam.id) => {
                left.push(RecordOutcome::refused(&cam.id, RecordRefusal::Hidden));
            }
            RecordPress::Stop if says.is_none() && !book.expects(&cam.id) => {}
            _ => take.push(cam.clone()),
        }
    }
    (take, left)
}

/// A press on `ids`, or on every camera. Answers when the last camera is done.
pub async fn press(
    state: &AppState,
    press: RecordPress,
    ids: Option<Vec<String>>,
    by: &str,
) -> RecordResult {
    let cfg = &state.config;
    let (take, mut done) = match &ids {
        None => everyone(state, cfg, press),
        Some(ids) => {
            let find = |id: &String| cfg.cameras.iter().find(|c| &c.id == id).cloned();
            let unknown = ids.iter().filter(|id| find(id).is_none());
            (
                ids.iter().filter_map(find).collect(),
                unknown
                    .map(|id| RecordOutcome::refused(id, RecordRefusal::UnknownCamera))
                    .collect(),
            )
        }
    };
    let named: Vec<&str> = take.iter().map(|c| c.id.as_str()).collect();
    tracing::info!(client = by, ?press, all = ids.is_none(), cameras = ?named, "recording: pressed");
    let tasks = take.into_iter().map(|cam| {
        let rig = Rig {
            agg: state.agg.clone(),
            live_tx: state.live_tx.clone(),
        };
        let id = cam.id.clone();
        let task = tokio::spawn(async move { one(rig, cam, press).await });
        async move {
            task.await.unwrap_or_else(|e| {
                tracing::error!(id, error = %e, "recording: the task failed");
                RecordOutcome::refused(&id, RecordRefusal::Unknown)
            })
        }
    });
    done.extend(futures::future::join_all(tasks).await);
    done.sort_by_key(|o| cfg.cameras.iter().position(|c| c.id == o.id));
    let result = RecordResult::of(press, done);
    tracing::info!(client = by, ?press, ok = result.ok, cameras = ?result.cameras, "recording: answered");
    result
}

async fn one(rig: Rig, cam: CameraConfig, press: RecordPress) -> RecordOutcome {
    let book = rig.agg.record().clone();
    if !rig.agg.power().is_on() {
        return RecordOutcome::refused(&cam.id, RecordRefusal::ServiceOff);
    }
    let joins = book.working(&cam.id) == Some(press);
    let turn = book.turn(&cam.id);
    let mut turn = turn.lock().await;
    if let (true, Some((last, outcome))) = (joins, &*turn) {
        if *last == press {
            // The same press from somewhere else while it ran: one answer for both.
            tracing::info!(id = %cam.id, ?press, "recording: joined the press under way");
            return outcome.clone();
        }
    }
    *turn = None;
    book.begin(&cam.id, press);
    book.save_soon().await;
    rig.agg.republish(&rig.live_tx);
    let answer = rig.agg.forward_record(&cam, press).await;
    let RecordAnswer {
        ok,
        refusal,
        camera_status,
        state,
    } = answer;
    if refusal == Some(RecordRefusal::Bluetooth) {
        // The panel says so in its card; it is no camera that should record and does not.
        book.unwant(&cam.id);
    }
    // It does already what was asked.
    let there = matches!(
        (press, refusal),
        (RecordPress::Start, Some(RecordRefusal::AlreadyRecording))
            | (RecordPress::Stop, Some(RecordRefusal::NotRecording))
    );
    let says: Option<RecordWord> = state
        .as_ref()
        .and_then(|s| s.recording.as_ref())
        .map(|r| r.state);
    tracing::info!(id = %cam.id, ?press, ok, ?refusal, ?camera_status, ?says, "recording: camera done");
    let began = ok && press == RecordPress::Start;
    rig.agg
        .finish_record(&rig.live_tx, &cam, began, state.map(|s| *s));
    book.save_soon().await;
    let outcome = RecordOutcome {
        id: cam.id,
        ok: ok || there,
        refusal: refusal.filter(|_| !there),
        camera_status,
    };
    *turn = Some((press, outcome.clone()));
    outcome
}

impl Aggregator {
    /// Asks the camera's relay to start or stop its recording.
    async fn forward_record(&self, cam: &CameraConfig, press: RecordPress) -> RecordAnswer {
        let Some(address) = self.address_of(cam) else {
            tracing::error!(id = %cam.id, ?press, "recording -> relay not registered (or stale)");
            return RecordAnswer::refused(RecordRefusal::RelayUnreachable);
        };
        let url = format!("http://{address}{}", press.url());
        let start = Instant::now();
        let sent = self
            .write_client()
            .post(&url)
            .timeout(RECORD_TIMEOUT)
            .send()
            .await;
        let read = match sent {
            Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => {
                tracing::warn!(id = %cam.id, ?press, "recording -> the relay is too old for it");
                return RecordAnswer::refused(RecordRefusal::RelayTooOld);
            }
            Ok(r) => r.json::<RecordAnswer>().await,
            Err(e) => Err(e),
        };
        read.unwrap_or_else(|e| {
            let latency_ms = start.elapsed().as_millis() as u64;
            tracing::error!(id = %cam.id, ?press, latency_ms, error = %e, "recording -> no usable answer of the relay");
            RecordAnswer::refused(RecordRefusal::RelayUnreachable)
        })
    }
}
