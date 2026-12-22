//! The recording presses (shading#87): `POST /api/record/start` and `/stop`. What the cameras do
//! afterwards comes with the push; the answer only tells what did not work.

use bkshading_proto::record::{RecordAsk, RecordPress, RecordResult};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::{net, Store};
use crate::behave::record::{result_text, PRESS_TIMEOUT_MS};

/// Sends `press` for `camera`, or for every camera.
pub fn press(store: Store, press: RecordPress, camera: Option<String>) {
    let all = camera.is_none();
    if all {
        store.record_busy.update(|b| b.push(press));
    }
    store.show_record_result(None);
    let ask = RecordAsk {
        cameras: camera.map(|id| vec![id]),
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
        store.show_record_result(result_text(result.as_ref(), press, name));
        if all {
            store.record_busy.update(|b| b.retain(|p| *p != press));
        }
    });
}
