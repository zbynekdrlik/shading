//! Under the header: the scene and whether it is live (shading#136), at a venue whose Companion is
//! asked for the scene, and the stage lights where they are asked for. Switched off the service asks nobody.

use leptos::prelude::*;

use crate::behave::venue::{lights_line, venue_line, LIGHTS_TITLE, VENUE_TITLE};
use crate::store::Store;

#[component]
pub fn VenueLine() -> impl IntoView {
    let store = expect_context::<Store>();
    let lights = move || store.venue.with(|v| lights_line(v.as_ref()));
    view! {
        <p
            class="venue"
            data-role="venue"
            title=VENUE_TITLE
            hidden=move || store.service_off.get() || store.venue.with(Option::is_none)
        >
            {move || store.venue.with(|v| venue_line(v.as_ref()))}
        </p>
        <p
            class="venue"
            data-role="lights"
            title=LIGHTS_TITLE
            hidden=move || store.service_off.get() || lights().is_empty()
        >
            {lights}
        </p>
    }
}
