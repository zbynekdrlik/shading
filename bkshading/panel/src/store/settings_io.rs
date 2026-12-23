//! The browser side of the settings sheet (shading#98; the rules are `behave::settings`): reads and
//! changes `/api/settings`. The cards' red lines follow from the service's own push.

use bkshading_proto::settings::{SettingsPut, SETTINGS_URL};
use leptos::prelude::*;

use super::{net, Store};
use crate::behave::settings::{read_answer, refusal_text, saved_note};

/// A hung request would leave the buttons off for good.
const TIMEOUT_MS: u64 = 10_000;

/// Reads the settings. While a press is under way its answer is the newer word.
pub async fn load(store: Store) {
    let answer = net::fetch_within("GET", SETTINGS_URL, None, TIMEOUT_MS).await;
    if store.settings_saving.get_untracked() {
        return;
    }
    let word = match answer.map(|a| read_answer(&a.text)) {
        Ok(Ok(settings)) => {
            store.settings.set(Some(settings));
            return;
        }
        Ok(Err(word)) => word,
        Err(e) => {
            leptos::logging::log!("[settings] read failed: {e}");
            None
        }
    };
    let text = refusal_text(word.as_deref()).to_string();
    store.settings_note.set(Some((text, true)));
}

/// Asks the service for `choice` (`None` = do not check). One press at a time.
pub async fn choose(store: Store, choice: Option<i64>) {
    if store.settings_saving.get_untracked() {
        return;
    }
    store.settings_saving.set(true);
    let body = serde_json::to_string(&SettingsPut {
        expected_shutter: choice,
    })
    .unwrap_or_default();
    let answer = net::fetch_within("PUT", SETTINGS_URL, Some(body), TIMEOUT_MS).await;
    let note = match answer.map(|a| read_answer(&a.text)) {
        Ok(Ok(settings)) => {
            leptos::logging::log!("[settings] expected shutter {choice:?} stored");
            store.settings.set(Some(settings));
            (saved_note(choice), false)
        }
        Ok(Err(word)) => {
            leptos::logging::log!("[settings] {choice:?} refused: {word:?}");
            (refusal_text(word.as_deref()).to_string(), true)
        }
        Err(e) => {
            leptos::logging::log!("[settings] {choice:?} failed: {e}");
            (refusal_text(None).to_string(), true)
        }
    };
    store.settings_note.set(Some(note));
    store.settings_saving.set(false);
}
