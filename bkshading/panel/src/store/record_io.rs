//! The recording presses (shading#87): `POST /api/record/start` and `/stop`. What the cameras do
//! afterwards comes with the push; the answer only tells what did not work.

use bkshading_proto::record::{RecordAsk, RecordPress, RecordResult};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::{net, Store};
use crate::behave::record::{told, PRESS_TIMEOUT_MS};

/// Sends `press` for `camera`, or for every camera.
pub fn press(store: Store, press: RecordPress, camera: Option<String>) {
    let all = camera.is_none();
    if all {
        store.record_busy.update(|b| b.push(press));
    }
    let shown = store.record_result.get_untracked();
    if shown.is_some_and(|t| t.is_old_with(camera.as_deref())) {
        store.record_result.set(None);
    }
    let ask = RecordAsk {
        cameras: camera.clone().map(|id| vec![id]),
        confirm: press == RecordPress::Stop,
    };
    spawn_local(async move {
        let body = serde_json::to_string(&ask).ok();
        let answer = net::fetch_within("POST", press.url(), body, PRESS_TIMEOUT_MS).await;
        let text = answer.map(|a| a.text);
        leptos::logging::log!("[record] {press:?} {ask:?} -> {text:?}");
        let result: Option<RecordResult> =
            text.ok().and_then(|text| serde_json::from_str(&text).ok());
        let name = |id: &str| {
            let cams = store.cameras.try_get_untracked().unwrap_or_default();
            let cam = cams.into_iter().find(|c| c.id == id);
            cam.map_or_else(|| id.to_string(), |c| c.label)
        };
        if let Some(t) = told(result.as_ref(), press, camera.as_deref(), name) {
            store.show_record_result(t);
        }
        if all {
            store.record_busy.update(|b| b.retain(|p| *p != press));
        }
    });
}
