//! The sound of the program on the page `/view` (shading#148). When to play and to connect is
//! `wstack_listen::rules`', the player is its `play`; here are the key, the volume and the connection.

use futures::future::{abortable, AbortHandle};
use js_sys::Uint8Array;
use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsValue;
use wstack_listen::play;
use wstack_listen::rules::{gain, Act, Listen, AGAIN_MS, OPENING_MS, SILENT_MS, VOLUME};

use super::line::{self, Patience};
use crate::behave::view::unheard;

#[derive(Clone, Copy)]
struct Hearing {
    /// Where the service has it.
    path: &'static str,
    rules: RwSignal<Listen>,
    connection: StoredValue<Option<AbortHandle>>,
}

impl Hearing {
    fn act(self, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::Play => play::start(),
                Act::Silence => play::stop(),
                Act::Open => self.open(),
                Act::OpenAgain(turn) => spawn_local(async move {
                    line::pause(AGAIN_MS).await;
                    if self.rules.with_untracked(|rules| rules.is_due(turn)) {
                        self.open();
                    }
                }),
                Act::Close => {
                    if let Some(connection) = self.connection.get_value() {
                        connection.abort();
                    }
                }
            }
        }
    }

    fn open(self) {
        let (follow, connection) = abortable(self.follow());
        self.connection.set_value(Some(connection));
        spawn_local(async move {
            // aborted = nobody wants it any more
            if follow.await.is_ok() {
                let acts = self.rules.try_update(Listen::closed);
                self.act(acts.unwrap_or_default());
            }
        });
    }

    async fn follow(self) {
        let Some(url) = line::address(self.path) else {
            return;
        };
        let patience = Patience {
            first: f64::from(OPENING_MS),
            then: f64::from(SILENT_MS),
        };
        line::follow(&url, patience, move |data| self.hear(&data)).await;
    }

    /// A packet, or why there is none.
    fn hear(self, data: &JsValue) {
        let why = data.as_string();
        if why.is_none() {
            play::feed(&Uint8Array::new(data).to_vec());
        }
        let mut acts = Vec::new();
        // fifty come in a second, and the page is drawn again only when something is new
        self.rules.maybe_update(|rules| {
            let before = rules.clone();
            rules.opened();
            match why {
                None => acts = rules.packet(play::player()),
                Some(why) => rules.told(why),
            }
            *rules != before
        });
        self.act(acts);
    }

    fn press(self) {
        let acts = self.rules.try_update(|rules| rules.press(play::can()));
        self.act(acts.unwrap_or_default());
    }
}

/// The key, with the volume beside it while it is on, and why nothing is heard.
#[component]
pub fn Sound(path: &'static str) -> impl IntoView {
    let hearing = Hearing {
        path,
        rules: RwSignal::default(),
        connection: StoredValue::default(),
    };
    let volume = RwSignal::new(VOLUME);
    Effect::new(move |_| play::set_gain(gain(volume.get())));
    // a browser that stopped the sound lets it go on only then
    for event in ["visibilitychange", "pointerup"] {
        window_event_listener_untyped(event, |_| play::resume());
    }
    let is_on = Memo::new(move |_| hearing.rules.with(Listen::is_on));
    let trouble = Memo::new(move |_| hearing.rules.with(|rules| unheard(rules.phase())));
    view! {
        <div class="view-sound">
            {move || trouble.get().map(|why| view! {
                <p role="status" data-testid="view-unheard">{why}</p>
            })}
            <Show when=move || is_on.get()>
                <input
                    type="range"
                    min="0"
                    max="1"
                    step="0.01"
                    aria-label="Hlasitosť"
                    title="Hlasitosť v tomto okne"
                    data-testid="view-volume"
                    prop:value=move || volume.get().to_string()
                    on:input:target=move |e| {
                        if let Ok(place) = e.target().value().parse() {
                            volume.set(place);
                        }
                    }
                />
            </Show>
            <button
                type="button"
                class="view-listen"
                data-testid="view-listen"
                aria-label="Zvuk programu"
                aria-pressed=move || is_on.get().to_string()
                title=move || if is_on.get() { "Vypnúť zvuk programu" } else { "Zapnúť zvuk programu" }
                on:click=move |_: ev::MouseEvent| hearing.press()
            >
                <svg viewBox="0 0 24 24" aria-hidden="true">
                    <path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5z" />
                    {move || if is_on.get() {
                        view! { <path class="stroke" d="M15.5 9a4 4 0 0 1 0 6M18 6.5a7.8 7.8 0 0 1 0 11" /> }
                    } else {
                        view! { <path class="stroke" d="M15.5 9.5l5 5M20.5 9.5l-5 5" /> }
                    }}
                </svg>
            </button>
        </div>
    }
}
