//! The browser side of the settings sheet (shading#98; the rules are `behave::settings`): reads and
//! changes `/api/settings`. The cards' red lines follow from the service's own push.

use bkshading_proto::settings::{SettingsPut, SETTINGS_URL};
use leptos::prelude::*;

use super::{net, Store};
use crate::behave::settings::{read_answer, refusal_text, saved_note};

/// A hung request would leave the buttons off for good.
const TIMEOUT_MS: u64 = 10_000;

/// Asks the service; the settings of its answer are shown unless a newer question is under way.
/// `Ok` = whether they are; `Err` = the refusal's word, `None` without an answer.
async fn ask(store: Store, method: &str, body: Option<String>) -> Result<bool, Option<String>> {
    let mine = store
        .settings_ask
        .try_update_value(|n| {
            *n = n.wrapping_add(1);
            *n
        })
        .unwrap_or_default();
    let text = net::fetch_within(method, SETTINGS_URL, body, TIMEOUT_MS)
        .await
        .map_err(|e| {
            leptos::logging::log!("[settings] {method} failed: {e}");
            None
        })?
        .text;
    let settings = read_answer(&text).inspect_err(|word| {
        leptos::logging::log!("[settings] {method} refused: {word:?}");
    })?;
    let newest = store.settings_ask.get_value() == mine;
    if newest {
        store.settings.set(Some(settings));
    }
    Ok(newest)
}

/// Reads the settings. A failure is said only while there is nothing to show: a later read behind
/// the operator's back must not replace the note of a press.
pub async fn load(store: Store) {
    let empty = move || store.settings.with_untracked(Option::is_none);
    let first = empty();
    match ask(store, "GET", None).await {
        Ok(true) if first => store.settings_note.set(None),
        Ok(_) => {}
        Err(word) if empty() => {
            let text = refusal_text(word.as_deref()).to_string();
            store.settings_note.set(Some((text, true)));
        }
        Err(_) => {}
    }
}

/// Asks the service for `choice` (`None` = do not check). One press at a time.
pub async fn choose(store: Store, choice: Option<i64>) {
    if store.settings_saving.get_untracked() {
        return;
    }
    store.settings_saving.set(true);
    let put = SettingsPut {
        expected_shutter: choice,
    };
    let body = serde_json::to_string(&put).unwrap_or_default();
    let note = match ask(store, "PUT", Some(body)).await {
        Ok(_) => (saved_note(choice), false),
        Err(word) => (refusal_text(word.as_deref()).to_string(), true),
    };
    store.settings_note.set(Some(note));
    store.settings_saving.set(false);
    // Another panel may have changed it meanwhile, and a press without an answer may have landed.
    load(store).await;
}
