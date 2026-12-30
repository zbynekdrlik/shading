//! The page `/view` (shading#82): the picture vswitcher draws for shading, in a window of its own.
//! `/view-big` (shading#150) is the same page with another picture, one source large.
//! It shares only the code with the panel: no store, no `/ws`, no beat. The picture is
//! `wstack_view`'s; the editor of its layout (`editor`, `layout_io`) works also without one.

mod editor;
mod layout_io;
mod line;
mod sound;

use leptos::ev;
use leptos::html::Canvas;
use leptos::prelude::*;

use wstack_view::page::{Player, Shown};
use wstack_view::rules::{Decoder, Numbers};

use crate::behave::view::notice;
use crate::behave::view_link::{self, ViewPlace};
use crate::store::net::fetch_within;
use editor::{failure, Fields, Settings};
use layout_io::Editor;
use sound::Sound;

/// Which of the pages this address is, `None` for the panel's.
pub fn here() -> Option<&'static ViewPlace> {
    view_link::at(&web_sys::window()?.location().pathname().ok()?)
}

/// Whether the service is there. A browser does not say why a WebSocket was refused.
async fn service_answers() -> bool {
    let answer = fetch_within("GET", "/api/version", None, 2000).await;
    answer.is_ok_and(|a| a.status == 200)
}

fn ms(value: Option<f64>) -> String {
    value.map_or("–".into(), |v| format!("{v:.1} ms"))
}

#[component]
pub fn ViewPage(place: &'static ViewPlace) -> impl IntoView {
    // `/view?stats` opens with the numbers
    let search = web_sys::window().and_then(|w| w.location().search().ok());
    let open = RwSignal::new(search.as_deref() == Some("?stats"));
    let shown = RwSignal::new(Shown::default());
    let why = Memo::new(move |_| shown.with(|s| s.why.map(notice)));
    let size = Memo::new(move |_| {
        let stream = shown.with(|s| s.stream.as_ref().map(|s| (s.width, s.height)));
        stream.map(|(width, height)| (u32::from(width), u32::from(height)))
    });
    let canvas = NodeRef::<Canvas>::new();
    // it plays for as long as the page lives
    let player = StoredValue::new_local(None);
    canvas.on_load(move |canvas| {
        let tell = move |now: &Shown| shown.set(now.clone());
        player.set_value(Some(Player::new(canvas, place.picture, tell)));
    });
    let editor = Editor::start(place);
    // the picture's own rectangle in the window, which can have another shape
    let ratio = Memo::new(move |_| {
        let ratio = size.get().or_else(|| {
            let state = editor.state.read();
            state.as_ref().map(|s| (s.layout.width, s.layout.height))
        });
        ratio.map(|(width, height)| format!("--ratio:{}", f64::from(width) / f64::from(height)))
    });
    let no_picture = Signal::derive(move || why.get().is_some());
    let toggle = move || open.update(|open| *open = !*open);
    window_event_listener(ev::keydown, move |e| {
        if e.key().eq_ignore_ascii_case("i") && !e.ctrl_key() && !e.meta_key() && !e.repeat() {
            toggle();
        }
        if e.key() == "Escape" {
            editor.choose(None);
        }
    });
    let of = move |f: fn(&Numbers) -> String| {
        shown.with(|s| s.numbers.as_ref().map_or("–".to_string(), f))
    };
    view! {
        <main class="view" class:view-off=no_picture class:view-laid=move || editor.state.with(Option::is_some)>
            <canvas node_ref=canvas data-testid="view-canvas"></canvas>
            <div class="view-picture" class:view-bare=no_picture style=move || ratio.get() data-testid="view-fields">
                <Fields editor=editor bare=no_picture />
            </div>
            <Show when=move || no_picture.get()>
                <p
                    class="view-notice"
                    role="status"
                    data-testid="view-notice"
                    data-why=move || why.get().map(|n| n.0)
                    title=move || shown.with(|s| s.detail.clone())
                >
                    {move || why.get().map(|n| n.1)}
                </p>
            </Show>
            {place.sound.map(|path| view! { <Sound path=path /> })}
            <button
                type="button"
                class="view-info"
                data-testid="view-info"
                title="Údaje o obraze (kláves I)"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| toggle()
            >
                "i"
            </button>
            <Show when=move || open.get()>
                <dl class="view-stats" data-testid="view-stats">
                    <dt>"Oneskorenie"</dt>
                    <dd data-testid="view-delay">
                        {move || ms(shown.with(|s| s.numbers.as_ref()?.delay.map(|d| d.0)))}
                    </dd>
                    <dt>"najdlhšie za 3 s"</dt>
                    <dd>{move || ms(shown.with(|s| s.numbers.as_ref()?.delay.map(|d| d.1)))}</dd>
                    <dt>"strižňa"</dt>
                    <dd>{move || of(|n| ms(Some(n.card_ms)))}</dd>
                    <dt>"cesta"</dt>
                    <dd>{move || of(|n| ms(n.way_ms))}</dd>
                    <dt>"dekódovanie"</dt>
                    <dd>{move || of(|n| ms(Some(n.decode_ms)))}</dd>
                    <dt>"presnosť hodín"</dt>
                    <dd>{move || format!("± {}", ms(shown.with(|s| s.clock_error_ms)))}</dd>
                    <dt>"Stratené snímky"</dt>
                    <dd data-testid="view-lost">{move || shown.with(|s| s.lost)}</dd>
                    <dt>"Snímky za sekundu"</dt>
                    <dd data-testid="view-rate">{move || of(|n| format!("{:.1}", n.per_second))}</dd>
                    <dt>"Dátový tok"</dt>
                    <dd>{move || of(|n| format!("{:.1} Mbit/s", n.mbit))}</dd>
                    <dt>"Obraz"</dt>
                    <dd data-testid="view-stream">{move || shown.with(|s| {
                            let stream = s.stream.as_ref();
                            stream.map(|s| format!("{}×{} · {}", s.width, s.height, s.codec))
                        })}</dd>
                    <dt>"Dekodér"</dt>
                    <dd data-testid="view-decoder">
                        {move || match shown.with(|s| s.decoder) {
                            None => "–",
                            Some(Decoder::Hardware) => "grafická karta",
                            Some(Decoder::Software) => "procesor (softvér)",
                            Some(Decoder::None) => "žiadny",
                        }}
                    </dd>
                    <dt>"Verzia"</dt>
                    <dd data-testid="view-version">{crate::version_text()}</dd>
                </dl>
            </Show>
            <div class="view-notes">
                <Show when=move || editor.is_closed()>{failure(editor)}</Show>
                {move || {
                    let why = editor.away.get()?;
                    Some(view! { <p role="status" data-testid="view-away">{why}</p> })
                }}
            </div>
            <div class="view-picture" style=move || ratio.get()>
                <Settings editor=editor />
            </div>
        </main>
    }
}
