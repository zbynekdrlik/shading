//! The settings sheet (shading#98): the venue's default shutter, and the look at the colours after a
//! change of scene (shading#136). Opened from the header's gear.

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::settings::{choices, label, own_cameras_line, SHUTTER_HINT};
use crate::components::grade::SceneLook;
use crate::store::{settings_io, Store};

#[component]
pub fn Settings() -> impl IntoView {
    let store = expect_context::<Store>();
    let dialog = NodeRef::<html::Dialog>::new();
    // What the cards are checked against: it moves when another panel changes the settings, and an
    // open sheet then reads them again.
    let on_cards = Memo::new(move |_| {
        store.cameras.with(|cams| {
            cams.iter()
                .map(|c| (c.id.clone(), c.expected_shutter))
                .collect::<Vec<_>>()
        })
    });

    Effect::new(move |_| {
        let Some(d) = dialog.get() else {
            return;
        };
        match store.settings_open.get() {
            true => {
                // Read, not only tracked: a memo nobody has read yet follows nothing.
                on_cards.with(|_| ());
                // Back after an outage: what the sheet shows may be old, or nothing.
                store.ws_open.track();
                if !d.open() {
                    store.settings.set(None);
                    store.settings_note.set(None);
                    if let Err(e) = d.show_modal() {
                        leptos::logging::warn!("[settings] cannot open: {e:?}");
                    }
                }
                spawn_local(settings_io::load(store));
            }
            false if d.open() => d.close(),
            _ => {}
        }
    });

    // `None` = the service did not say yet what holds: nothing is offered or pressed.
    let shown = Memo::new(move |_| {
        store
            .settings
            .with(|s| s.as_ref().map(|s| s.expected_shutter))
    });
    let own = move || {
        let ids = store
            .settings
            .with(|s| s.as_ref().map(|s| s.own_cameras.clone()))
            .unwrap_or_default();
        let names: Vec<String> = ids
            .into_iter()
            .map(|id| store.camera(&id).map_or(id, |c| c.label))
            .collect();
        own_cameras_line(&names)
    };

    view! {
        <dialog
            node_ref=dialog
            id="settings"
            class="info presets settings"
            data-role="settings"
            aria-labelledby="settings-title"
            on:close=move |_| store.settings_open.set(false)
        >
            <h2 id="settings-title">"Nastavenia"</h2>
            <h3 id="settings-shutter-title">"Predvolená uzávierka"</h3>
            <p class="hint">{SHUTTER_HINT}</p>
            <div class="pacts" role="group" aria-labelledby="settings-shutter-title">
                <For
                    each=move || shown.get().map(choices).unwrap_or_default()
                    key=|choice| *choice
                    let:choice
                >
                    <button
                        type="button"
                        data-role="settings-shutter"
                        data-value=choice.map_or("off".to_string(), |v| v.to_string())
                        aria-pressed=move || (shown.get() == Some(choice)).to_string()
                        disabled=move || store.settings_saving.get()
                        on:click=move |_| spawn_local(settings_io::choose(store, choice))
                    >
                        {label(choice)}
                    </button>
                </For>
            </div>
            <p class="hint own" data-role="settings-own" hidden=move || own().is_none()>
                {move || own().unwrap_or_default()}
            </p>
            <p
                class="pnote"
                class:bad=move || store.settings_note.with(|n| n.as_ref().is_some_and(|n| n.1))
                data-role="settings-note"
                role="status"
            >
                {move || store.settings_note.get().map(|n| n.0).unwrap_or_default()}
            </p>
            <SceneLook />
            <form method="dialog">
                <button type="submit" data-role="settings-close">"Zavrieť"</button>
            </form>
        </dialog>
    }
}
