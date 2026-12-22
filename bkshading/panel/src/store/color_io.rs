//! The browser side of the colour wheels (shading#83; the rules are `behave::color`): the paced
//! writes of each camera and the switch to Blackmagic RAW. The senders live in the store, so the
//! last value of a drag goes out even when the wheels are closed right after it.

use std::time::Duration;

use bkshading_proto::color::{ColorSet, ColorState, RawCodecAnswer};
use bkshading_proto::wire::CameraView;
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::{net, Store};
use crate::behave::color::{not_taken, Sent, SEND_TIMEOUT_MS};
use crate::behave::refusal::header_reason;

impl Store {
    /// Writes `set` to camera `id`, paced.
    pub fn write_color(&self, id: &str, set: &ColorSet) {
        let now = net::now_ms();
        self.colors
            .update(|c| c.entry(id.to_string()).or_default().push(set, now));
        pump(*self, id.to_string());
    }

    /// The colours to show for `cam` (tracked).
    pub fn shown_color(&self, cam: &CameraView) -> Option<ColorState> {
        let reported = cam.state.as_ref()?.color?;
        let now = self.now.get().max(net::now_ms());
        Some(self.colors.with(|c| match c.get(&cam.id) {
            Some(s) => s.shown(&reported, now),
            None => reported,
        }))
    }

    /// Tells the senders what the cameras report now; after every state.
    pub(super) fn settle_colors(&self) {
        self.settle(true);
    }

    /// `news` = the state has just arrived. After an answer it may be older than the write, so a
    /// refusal in it is not about that write.
    fn settle(&self, news: bool) {
        let settled = self.colors.with_untracked(|c| {
            let mut c = c.clone();
            self.cameras.with_untracked(|cams| {
                for cam in cams {
                    let reported = cam.state.as_ref().and_then(|s| s.color);
                    if let (Some(s), Some(state)) = (c.get_mut(&cam.id), reported) {
                        s.reported(&state, news && not_taken(cam).is_some());
                    }
                }
            });
            c
        });
        if self.colors.with_untracked(|c| *c != settled) {
            self.colors.set(settled);
        }
    }

    /// Why the last colour write of camera `id` failed (tracked).
    pub fn color_failure(&self, id: &str) -> Option<&'static str> {
        let now = self.now.get().max(net::now_ms());
        self.colors.with(|c| c.get(id).and_then(|s| s.failure(now)))
    }
}

/// Starts what may start now; comes back when the pace allows the rest.
fn pump(store: Store, id: String) {
    let now = net::now_ms();
    let step = store
        .colors
        .try_update(|c| {
            let s = c.get_mut(&id)?;
            Some((s.next(now), s.wait(now)))
        })
        .flatten();
    match step {
        Some((Some(set), _)) => spawn_local(async move {
            let sent = put_color(&id, &set).await;
            let now = net::now_ms();
            store.colors.update(|c| {
                if let Some(s) = c.get_mut(&id) {
                    s.answered(sent, now);
                }
            });
            store.settle(false);
            pump(store, id);
        }),
        Some((None, Some(wait))) => set_timeout(
            move || pump(store, id),
            Duration::from_millis(wait.ceil().max(1.0) as u64),
        ),
        _ => {}
    }
}

async fn put_color(id: &str, set: &ColorSet) -> Sent {
    let url = format!("/api/cameras/{}/params", js_sys::encode_uri_component(id));
    let body = serde_json::json!({ "color": set }).to_string();
    let started = net::now_ms();
    match net::fetch_within("PUT", &url, Some(body), SEND_TIMEOUT_MS).await {
        Ok(a) if (200..300).contains(&a.status) => Sent::Ok,
        Ok(a) => {
            leptos::logging::log!(
                "[color] {id} {} -> {} in {:.0} ms ({:?})",
                set.summary(),
                a.status,
                net::now_ms() - started,
                a.reason
            );
            Sent::Failed(header_reason(a.reason.as_deref()))
        }
        Err(e) => {
            leptos::logging::log!("[color] {id} {} failed: {e}", set.summary());
            Sent::Failed(None)
        }
    }
}

/// Asks the service to switch camera `id` to Blackmagic RAW; `None` = no usable answer.
pub async fn switch_to_raw(id: &str) -> Option<RawCodecAnswer> {
    let url = format!(
        "/api/cameras/{}/raw-codec",
        js_sys::encode_uri_component(id)
    );
    match net::fetch_within("POST", &url, None, SEND_TIMEOUT_MS).await {
        Ok(a) => {
            leptos::logging::log!("[color] {id} raw-codec -> {} {}", a.status, a.text);
            serde_json::from_str(&a.text).ok()
        }
        Err(e) => {
            leptos::logging::log!("[color] {id} raw-codec failed: {e}");
            None
        }
    }
}
