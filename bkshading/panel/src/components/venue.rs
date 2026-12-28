//! Under the header: the scene and whether it is live (shading#136), at a venue whose Companion is
//! asked for the scene. Switched off the service asks nobody.

use leptos::prelude::*;

use crate::behave::venue::{venue_line, VENUE_TITLE};
use crate::store::Store;

#[component]
pub fn VenueLine() -> impl IntoView {
    let store = expect_context::<Store>();
    view! {
        <p
            class="venue"
            data-role="venue"
            title=VENUE_TITLE
            hidden=move || store.service_off.get() || store.venue.with(Option::is_none)
        >
            {move || store.venue.with(|v| venue_line(v.as_ref()))}
        </p>
    }
}
