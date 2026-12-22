//! The root component: the header (version, connection, layout and mode pills, ARRANGE), the
//! connection banner, the camera cards, the #14 popup and the Bluetooth dialog (shading#45) (mockups arrange-v1 and theme-v4d).

use leptos::prelude::*;

use crate::components::bluetooth::BluetoothDialog;
use crate::components::camera_block::CameraBlock;
use crate::components::chart::ChartMatcher;
use crate::components::color::ColorWheels;
use crate::components::control_info::ControlInfo;
use crate::components::header::Header;
use crate::components::presets::Presets;
use crate::components::record::RecordStrip;
use crate::components::skin::SkinHelper;
use crate::store::{conn, look_io, net, Store};

/// The app.
#[component]
pub fn App() -> impl IntoView {
    let store = Store::new(net::now_ms());
    provide_context(store);
    // shading#44: the page's lifecycle (hidden, frozen, socket) reaches the service's journal;
    // started first, so the socket's first open is recorded.
    // shading#68: the panel's name (`?panel=`), before anything sends it.
    crate::store::presence_io::start();
    crate::store::lifecycle_io::start();
    net::start(store);
    crate::store::grade_io::start(store);
    // shading#43: every control's use, recorded generically (fleet rule airuleset#1450).
    crate::store::usage_io::start();
    crate::components::arrange::end_on_page_hide(store);

    // shading#24: the per-device layout and colour mode, read once, put on <html> on every change.
    let (layout, mode) = look_io::load();
    store.card_layout.set(layout);
    store.theme_mode.set(mode);
    Effect::new(move |_| look_io::apply(store.card_layout.get(), store.theme_mode.get()));

    let banner = move || {
        conn::banner_text(
            store.ws_open.get(),
            store.last_contact.get(),
            store.now.get(),
        )
    };
    let empty = move || store.heard.get() && store.cameras.with(Vec::is_empty);
    let ids = move || {
        store
            .blocks()
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<String>>()
    };

    view! {
        <div class="app" class:with-colors=move || store.sheet_open() data-testid="app" data-arrange=move || store.arrange.with(|a| a.is_on()).to_string()>
            // shading#87: the recording strip stays in sight with the bar when the cards scroll.
            <div class="top">
                <Header />
                <RecordStrip />
            </div>
            <div
                id="conn-banner"
                class="banner"
                data-role="conn-banner"
                role="alert"
                aria-live="assertive"
                hidden=move || banner().is_none()
            >
                {move || banner().unwrap_or_default()}
            </div>
            <main id="camera-grid" class="grid" aria-live="polite">
                <For each=ids key=|id: &String| id.clone() let:id>
                    <CameraBlock id=id />
                </For>
                <div class="drop-line" id="drop-line"></div>
            </main>
            <p class="empty-note" data-role="empty-note" hidden=move || !empty()>
                "Žiadne kamery v konfigurácii."
            </p>
            <ControlInfo />
            <BluetoothDialog />
            <Presets />
            <ColorWheels />
            <SkinHelper />
            <ChartMatcher />
        </div>
    }
}
