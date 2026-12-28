//! The browser side of the automatic grader (shading#90; the rules are `behave::grade`): which
//! cameras are graded (for the cards), one camera's report, the settings, the presses, the looks.

use std::collections::BTreeMap;
use std::time::Duration;

use bkshading_proto::grade::{
    GradeAllPut, GradeBadge, GradePress, GradePut, GradeRefusal, GradeReport, LookPut, LookView,
    ReassessView,
};
use bkshading_proto::scene::VenueView;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::{net, Store};
use crate::behave::grade::BADGES_MS;
use crate::behave::skin::TIMEOUT_MS;

#[derive(Deserialize)]
struct Refused {
    error: GradeRefusal,
}

#[derive(Deserialize)]
struct Badges {
    cameras: BTreeMap<String, GradeBadge>,
    reassess: ReassessView,
    #[serde(default, rename = "sceneLook")]
    scene_look: Option<bool>,
    #[serde(default)]
    venue: Option<VenueView>,
}

fn show(store: Store, b: Badges) {
    if store.grades.with_untracked(|g| *g != b.cameras) {
        store.grades.set(b.cameras);
    }
    if store.reassess.get_untracked() != b.reassess {
        store.reassess.set(b.reassess);
    }
    if store.scene_look.get_untracked() != b.scene_look {
        store.scene_look.set(b.scene_look);
    }
    if store.venue.with_untracked(|v| *v != b.venue) {
        store.venue.set(b.venue);
    }
}

/// A press of "Prehodnotiť farby", or of its way back (`"/undo"`).
pub async fn reassess(store: Store, tail: &str) -> Result<(), Failure> {
    let url = format!("/api/grade/reassess{tail}");
    show(store, call::<Badges>("POST", &url, None).await?);
    Ok(())
}

/// Switches the look after a change of scene.
pub async fn set_scene_look(store: Store, on: bool) -> Result<(), Failure> {
    let put = GradeAllPut {
        scene_look: Some(on),
    };
    show(
        store,
        call::<Badges>("PUT", "/api/grade", body(&put)).await?,
    );
    Ok(())
}

#[derive(Deserialize)]
struct Looks {
    looks: Vec<LookView>,
}

/// Why a call brought nothing: the service's own word, or no usable answer.
pub type Failure = Option<GradeRefusal>;

pub(super) async fn call<T: DeserializeOwned>(
    method: &str,
    url: &str,
    body: Option<String>,
) -> Result<T, Failure> {
    let answer = net::fetch_within(method, url, body.clone(), TIMEOUT_MS).await;
    let text = answer.map_err(|_| None)?.text;
    if method != "GET" {
        leptos::logging::log!(
            "[grade] {method} {url} {} -> {text:.200}",
            body.unwrap_or_default()
        );
    }
    if let Ok(r) = serde_json::from_str::<Refused>(&text) {
        return Err(Some(r.error));
    }
    serde_json::from_str(&text).map_err(|_| None)
}

pub(super) fn body(v: &impl serde::Serialize) -> Option<String> {
    serde_json::to_string(v).ok()
}

fn camera_url(id: &str, tail: &str) -> String {
    format!(
        "/api/cameras/{}/grade{tail}",
        js_sys::encode_uri_component(id)
    )
}

fn look_url(name: &str) -> String {
    format!("/api/looks/{}", js_sys::encode_uri_component(name))
}

pub async fn report(id: &str) -> Result<GradeReport, Failure> {
    call("GET", &camera_url(id, ""), None).await
}

pub async fn set(id: &str, put: GradePut) -> Result<GradeReport, Failure> {
    call("PUT", &camera_url(id, ""), body(&put)).await
}

/// A press of `apply`, `undo` or `stop`.
pub async fn press(id: &str, what: &str, press: GradePress) -> Result<GradeReport, Failure> {
    let url = camera_url(id, &format!("/{what}"));
    call("POST", &url, body(&press)).await
}

pub async fn looks() -> Result<Vec<LookView>, Failure> {
    call::<Looks>("GET", "/api/looks", None)
        .await
        .map(|l| l.looks)
}

pub async fn save_look(name: &str, camera: &str) -> Result<Vec<LookView>, Failure> {
    let camera = camera.to_string();
    call::<Looks>("PUT", &look_url(name), body(&LookPut { camera }))
        .await
        .map(|l| l.looks)
}

pub async fn delete_look(name: &str, camera: &str) -> Result<Vec<LookView>, Failure> {
    let camera = camera.to_string();
    call::<Looks>("DELETE", &look_url(name), body(&LookPut { camera }))
        .await
        .map(|l| l.looks)
}

/// Reads which cameras are graded, once now and then every [`BADGES_MS`] while somebody can see
/// the page and the service answers.
pub fn start(store: Store) {
    let ask = move || {
        if !net::page_visible() || !store.ws_open.get_untracked() {
            return;
        }
        spawn_local(async move {
            if let Ok(b) = call::<Badges>("GET", "/api/grade", None).await {
                show(store, b);
            }
        });
    };
    set_interval(ask, Duration::from_millis(BADGES_MS));
}
