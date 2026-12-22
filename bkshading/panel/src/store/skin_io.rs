//! The browser side of the skin helper (shading#85; the rules are `behave::skin`): the question
//! that keeps a camera measured, the write of a proposal and its way back, the reference.

use bkshading_proto::skin::{SkinProposal, SkinReferencePut, SkinReport, WhiteBalance};
use leptos::prelude::*;

use super::{net, Store};
use crate::behave::refusal::{header_reason, reason_text};
use crate::behave::skin::{way_back, TIMEOUT_MS};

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
    /// The white balance the way back of camera `id` leads to, and its place in the list (tracked).
    fn skin_step(&self, id: &str) -> Option<(usize, WhiteBalance)> {
        let cam = self.camera(id);
        self.skin_undo.with(|u| {
            let earlier = u.get(id)?;
            let at = way_back(earlier, cam.as_ref())?;
            Some((at, earlier[at]))
        })
    }

    /// Where the way back of camera `id` leads (tracked).
    pub fn skin_back(&self, id: &str) -> Option<WhiteBalance> {
        self.skin_step(id).map(|(_, back)| back)
    }

    /// Writes a proposal; `Err` says why it did not get through. The way back is remembered first:
    /// a write whose answer got lost may still have reached the camera.
    pub async fn skin_apply(&self, id: &str, p: SkinProposal) -> Result<(), &'static str> {
        self.skin_undo.update(|u| {
            let earlier = u.entry(id.to_string()).or_default();
            if earlier.last() != Some(&p.from) {
                earlier.push(p.from);
            }
        });
        write(id, p.to).await
    }

    /// Writes the white balance from before the last applied proposal.
    pub async fn skin_go_back(&self, id: &str) -> Result<(), &'static str> {
        let Some((at, back)) = untrack(|| self.skin_step(id)) else {
            return Ok(());
        };
        write(id, back).await?;
        self.skin_undo.update(|u| {
            if let Some(earlier) = u.get_mut(id) {
                // The step itself stays: the camera may have refused it. Once it has the values,
                // `way_back` leads past it.
                earlier.truncate(at + 1);
            }
        });
        Ok(())
    }
}

async fn write(id: &str, to: WhiteBalance) -> Result<(), &'static str> {
    let values = serde_json::json!({ "kelvin": to.kelvin, "tint": to.tint });
    match net::put_params(id, values, Some(TIMEOUT_MS)).await {
        Ok((status, _)) if (200..300).contains(&status) => Ok(()),
        Ok((_, reason)) => Err(reason_text(header_reason(reason.as_deref()))),
        Err(_) => Err(reason_text(None)),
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
