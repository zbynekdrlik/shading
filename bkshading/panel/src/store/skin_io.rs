//! The browser side of the skin helper (shading#85; the rules are `behave::skin`): the question
//! that keeps a camera measured, the write of a proposal and its way back, the reference.

use bkshading_proto::skin::{SkinReferencePut, SkinReport, WhiteBalance};
use leptos::prelude::*;

use super::{net, Store};
use crate::behave::refusal::{header_reason, reason_text};
use crate::behave::skin::TIMEOUT_MS;

const REFERENCE_URL: &str = "/api/skin/reference";

fn camera_url(id: &str, tail: &str) -> String {
    format!("/api/cameras/{}/{tail}", js_sys::encode_uri_component(id))
}

/// What the service measures on camera `id`; asking is what keeps it measured. `None` = no answer.
pub async fn ask(id: &str) -> Option<SkinReport> {
    let answer = net::fetch_within("GET", &camera_url(id, "skin"), None, TIMEOUT_MS).await;
    serde_json::from_str(&answer.ok()?.text).ok()
}

impl Store {
    /// The white balance camera `id` had before the last applied proposal (tracked).
    pub fn skin_back(&self, id: &str) -> Option<WhiteBalance> {
        self.skin_undo
            .with(|u| u.get(id).and_then(|v| v.last().copied()))
    }

    /// Writes a proposal and remembers the way back; `Err` says why it did not get through.
    pub async fn skin_apply(
        &self,
        id: &str,
        from: WhiteBalance,
        to: WhiteBalance,
    ) -> Result<(), &'static str> {
        write(id, to).await?;
        self.skin_undo
            .update(|u| u.entry(id.to_string()).or_default().push(from));
        Ok(())
    }

    /// Writes the white balance from before the last applied proposal.
    pub async fn skin_go_back(&self, id: &str) -> Result<(), &'static str> {
        let back = self
            .skin_undo
            .with_untracked(|u| u.get(id).and_then(|v| v.last().copied()));
        let Some(back) = back else { return Ok(()) };
        write(id, back).await?;
        self.skin_undo.update(|u| {
            if let Some(v) = u.get_mut(id) {
                v.pop();
            }
        });
        Ok(())
    }
}

async fn write(id: &str, to: WhiteBalance) -> Result<(), &'static str> {
    let body = serde_json::json!({ "kelvin": to.kelvin, "tint": to.tint }).to_string();
    let sent = net::fetch_within(
        "PUT",
        &camera_url(id, "params"),
        Some(body.clone()),
        TIMEOUT_MS,
    )
    .await;
    match sent {
        Ok(a) if (200..300).contains(&a.status) => {
            leptos::logging::log!("[skin] {id} {body} -> {}", a.status);
            Ok(())
        }
        Ok(a) => {
            leptos::logging::log!("[skin] {id} {body} -> {} ({:?})", a.status, a.reason);
            Err(reason_text(header_reason(a.reason.as_deref())))
        }
        Err(e) => {
            leptos::logging::log!("[skin] {id} {body} failed: {e}");
            Err(reason_text(None))
        }
    }
}

/// Makes the skin of camera `id` the venue's reference, or removes it (`None`). Whether it was
/// stored.
pub async fn set_reference(id: Option<String>) -> bool {
    let (method, body) = match id {
        Some(camera) => (
            "PUT",
            serde_json::to_string(&SkinReferencePut { camera }).ok(),
        ),
        None => ("DELETE", None),
    };
    match net::fetch_within(method, REFERENCE_URL, body, TIMEOUT_MS).await {
        Ok(a) => {
            leptos::logging::log!("[skin] reference {method} -> {} {}", a.status, a.text);
            serde_json::from_str::<serde_json::Value>(&a.text)
                .is_ok_and(|v| v.get("reference").is_some())
        }
        Err(e) => {
            leptos::logging::log!("[skin] reference {method} failed: {e}");
            false
        }
    }
}
