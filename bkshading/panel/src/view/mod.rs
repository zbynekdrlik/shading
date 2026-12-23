//! The page `/view` (shading#82): the picture vswitcher draws for shading, in a window of its own.
//! It shares only the code with the panel: no store, no `/ws`, no beat. The picture is `player`'s;
//! the editor of its layout (`editor`, `layout_io`) works also without one.

mod editor;
mod layout_io;
mod player;
mod webcodecs;

use leptos::ev;
use leptos::html::Canvas;
use leptos::prelude::*;

use crate::behave::view::{Decoder, Numbers};
use crate::store::net::fetch_within;
use editor::{failure, Fields, Settings};
use layout_io::Editor;

/// Where the page is.
pub const PATH: &str = "/view";

/// What the page shows beside the picture.
#[derive(Clone, Copy)]
pub struct Shown {
    pub secure: bool,
    pub notice: RwSignal<Option<(&'static str, &'static str)>>,
    /// The program's own words to the notice, technical.
    pub detail: RwSignal<String>,
    /// The size of the last picture drawn.
    pub picture: RwSignal<Option<(u32, u32)>>,
    pub stream: RwSignal<String>,
    pub decoder: RwSignal<Decoder>,
    /// The numbers are open; they are not counted for nobody.
    pub open: RwSignal<bool>,
    pub numbers: RwSignal<Option<Numbers>>,
    pub lost: RwSignal<u64>,
    pub clock_error: RwSignal<Option<f64>>,
}

/// Whether this address is the view's.
pub fn is_here() -> bool {
    let path = web_sys::window().and_then(|w| w.location().pathname().ok());
    path.as_deref() == Some(PATH)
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
pub fn ViewPage() -> impl IntoView {
    let window = web_sys::window();
    // `/view?stats` opens with the numbers
    let search = window
        .as_ref()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let shown = Shown {
        secure: window.is_some_and(|w| w.is_secure_context()),
        notice: RwSignal::new(None),
        detail: RwSignal::new(String::new()),
        picture: RwSignal::new(None),
        stream: RwSignal::new(String::new()),
        decoder: RwSignal::new(Decoder::None),
        open: RwSignal::new(search == "?stats"),
        numbers: RwSignal::new(None),
        lost: RwSignal::new(0),
        clock_error: RwSignal::new(None),
    };
    let canvas = NodeRef::<Canvas>::new();
    canvas.on_load(move |canvas| player::start(canvas, shown));
    let editor = Editor::start();
    // the picture's own rectangle in the window, which can have another shape
    let ratio = Memo::new(move |_| {
        let size = shown.picture.get().or_else(|| {
            let state = editor.state.read();
            state.as_ref().map(|s| (s.layout.width, s.layout.height))
        });
        size.map(|(width, height)| format!("--ratio:{}", f64::from(width) / f64::from(height)))
    });
    let no_picture = Signal::derive(move || shown.notice.with(Option::is_some));
    let toggle = move || shown.open.update(|open| *open = !*open);
    window_event_listener(ev::keydown, move |e| {
        if e.key().eq_ignore_ascii_case("i") && !e.ctrl_key() && !e.meta_key() && !e.repeat() {
            toggle();
        }
        if e.key() == "Escape" {
            editor.choose(None);
        }
    });
    let of = move |f: fn(&Numbers) -> String| {
        shown
            .numbers
            .with(|n| n.as_ref().map_or("–".to_string(), f))
    };
    view! {
        <main class="view" class:view-off=no_picture class:view-laid=move || editor.state.with(Option::is_some)>
            <canvas node_ref=canvas data-testid="view-canvas"></canvas>
            <div class="view-picture" class:view-bare=no_picture style=move || ratio.get() data-testid="view-fields">
                <Fields editor=editor bare=no_picture />
            </div>
            <Show when=move || shown.notice.with(Option::is_some)>
                <p
                    class="view-notice"
                    role="status"
                    data-testid="view-notice"
                    data-why=move || shown.notice.get().map(|n| n.0)
                    title=move || shown.detail.get()
                >
                    {move || shown.notice.get().map(|n| n.1)}
                </p>
            </Show>
            <button
                type="button"
                class="view-info"
                data-testid="view-info"
                title="Údaje o obraze (kláves I)"
                aria-expanded=move || shown.open.get().to_string()
                on:click=move |_| toggle()
            >
                "i"
            </button>
            <Show when=move || shown.open.get()>
                <dl class="view-stats" data-testid="view-stats">
                    <dt>"Oneskorenie"</dt>
                    <dd data-testid="view-delay">
                        {move || ms(shown.numbers.with(|n| n.as_ref()?.delay.map(|d| d.0)))}
                    </dd>
                    <dt>"najdlhšie za 3 s"</dt>
                    <dd>{move || ms(shown.numbers.with(|n| n.as_ref()?.delay.map(|d| d.1)))}</dd>
                    <dt>"strižňa"</dt>
                    <dd>{move || of(|n| ms(Some(n.card_ms)))}</dd>
                    <dt>"cesta"</dt>
                    <dd>{move || of(|n| ms(n.way_ms))}</dd>
                    <dt>"dekódovanie"</dt>
                    <dd>{move || of(|n| ms(Some(n.decode_ms)))}</dd>
                    <dt>"presnosť hodín"</dt>
                    <dd>{move || format!("± {}", ms(shown.clock_error.get()))}</dd>
                    <dt>"Stratené snímky"</dt>
                    <dd data-testid="view-lost">{move || shown.lost.get()}</dd>
                    <dt>"Snímky za sekundu"</dt>
                    <dd data-testid="view-rate">{move || of(|n| format!("{:.1}", n.per_second))}</dd>
                    <dt>"Dátový tok"</dt>
                    <dd>{move || of(|n| format!("{:.1} Mbit/s", n.mbit))}</dd>
                    <dt>"Obraz"</dt>
                    <dd data-testid="view-stream">{move || shown.stream.get()}</dd>
                    <dt>"Dekodér"</dt>
                    <dd data-testid="view-decoder">
                        {move || match shown.decoder.get() {
                            Decoder::None => "–",
                            Decoder::Hardware => "grafická karta",
                            Decoder::Software => "procesor (softvér)",
                            Decoder::Unsupported => "žiadny",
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
