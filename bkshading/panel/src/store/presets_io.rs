//! The browser side of the preset dialog (shading#69; the rules are `behave::presets`): list,
//! save, delete and recall over `/api/presets`. Every answer is a 200 (a refusal is `{error}`), so
//! the console stays clean; the outcome lands in the store's note / recall.

use bkshading_proto::preset::{merge_results, PresetList, RecallAnswer, RecallRequest, SaveAnswer};
use leptos::prelude::*;

use super::{net, Store};
use crate::behave::presets::{recall_summary, refusal_text, save_note};

fn url(name: &str) -> String {
    format!("/api/presets/{}", js_sys::encode_uri_component(name))
}

/// The refusal word of an answer body, if it is one.
fn error_word(text: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .get("error")?
        .as_str()
        .map(str::to_string)
}

fn refuse(store: Store, word: Option<&str>) {
    store
        .preset_note
        .set(Some((refusal_text(word).to_string(), true)));
}

/// Reads the list.
pub async fn load(store: Store) {
    match net::fetch_text("GET", "/api/presets", None, None).await {
        Ok(a) => match serde_json::from_str::<PresetList>(&a.text) {
            Ok(list) => {
                leptos::logging::log!("[presets] {} stored", list.presets.len());
                store.presets.set(list.presets);
            }
            Err(e) => leptos::logging::log!("[presets] list not readable: {e}"),
        },
        Err(e) => {
            leptos::logging::log!("[presets] list failed: {e}");
            refuse(store, None);
        }
    }
}

/// Saves the cameras' current values as `name` (the service reads them itself).
pub async fn save(store: Store, name: String) {
    // An empty name has no address to save to: refused here, as the service would.
    if bkshading_proto::preset::clean_name(&name).is_err() {
        refuse(store, Some("invalid-name"));
        return;
    }
    match net::fetch_text("PUT", &url(&name), None, None).await {
        Ok(a) => match serde_json::from_str::<SaveAnswer>(&a.text) {
            Ok(ans) => {
                leptos::logging::log!("[presets] saved {:?}: {}", ans.saved.name, a.text);
                store.preset_note.set(Some((save_note(&ans), false)));
                load(store).await;
            }
            Err(_) => {
                leptos::logging::log!("[presets] save {name:?} -> {} {}", a.status, a.text);
                refuse(store, error_word(&a.text).as_deref());
            }
        },
        Err(e) => {
            leptos::logging::log!("[presets] save {name:?} failed: {e}");
            refuse(store, None);
        }
    }
}

/// Deletes `name`.
pub async fn delete(store: Store, name: String) {
    match net::fetch_text("DELETE", &url(&name), None, None).await {
        Ok(a) => {
            leptos::logging::log!("[presets] delete {name:?} -> {}", a.text);
            match error_word(&a.text) {
                Some(w) => refuse(store, Some(&w)),
                None => store
                    .preset_note
                    .set(Some((format!("Zmazaný preset „{name}“"), false))),
            }
            load(store).await;
        }
        Err(e) => {
            leptos::logging::log!("[presets] delete {name:?} failed: {e}");
            refuse(store, None);
        }
    }
}

/// Recalls `name` per `req`; the answer is shown per camera. A `confirm` (the iris of one camera
/// held back by the recall on screen) replaces only that camera's line.
pub async fn recall(store: Store, name: String, req: RecallRequest, confirm: bool) {
    let body = serde_json::to_string(&req).unwrap_or_default();
    let url = format!("{}/recall", url(&name));
    match net::fetch_text("POST", &url, Some(body.clone()), None).await {
        Ok(a) => match serde_json::from_str::<RecallAnswer>(&a.text) {
            Ok(ans) => {
                leptos::logging::log!("[presets] recall {name:?} {body} -> {}", a.text);
                let shown = match store.recall.get_untracked() {
                    Some(prev) if confirm && prev.preset == ans.preset => {
                        merge_results(&prev, &ans)
                    }
                    _ => ans,
                };
                store
                    .preset_note
                    .set(Some((recall_summary(&shown.preset, &shown.results), false)));
                store.recall.set(Some(shown));
            }
            Err(_) => {
                leptos::logging::log!("[presets] recall {name:?} -> {} {}", a.status, a.text);
                refuse(store, error_word(&a.text).as_deref());
            }
        },
        Err(e) => {
            leptos::logging::log!("[presets] recall {name:?} failed: {e}");
            refuse(store, None);
        }
    }
}
