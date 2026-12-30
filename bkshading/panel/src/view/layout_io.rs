//! The editor's way to the service (shading#82): the layout comes over a WebSocket, the commands go
//! over HTTP. What is shown is only what vswitcher confirmed.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use bkshading_proto::view::{Layout, ViewAnswer, ViewCommand, ViewNews, ViewRequest, ViewState};
use js_sys::Promise;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::behave::view_layout::{
    area_of, away_text, failure_text, follow, place_name, Place, LOST_TEXT,
};
use crate::behave::view_link::ViewPlace;
use crate::store::conn::{reconnect_delay, socket_url};
use crate::store::net::{fetch_within, perf_now};

/// The service speaks every second. After so long without a word it is gone, ms.
const SILENT_MS: f64 = 4000.0;
/// The service answers a command within three seconds, whatever vswitcher does.
const ANSWER_MS: u64 = 5000;
const LONGEST_PAUSE_MS: u32 = 3000;

/// What the editor knows. Cheap to copy (signals).
#[derive(Clone, Copy)]
pub struct Editor {
    at: &'static ViewPlace,
    /// `None` while nobody can say how the layout is.
    pub state: RwSignal<Option<ViewState>>,
    /// Why it is not known.
    pub away: RwSignal<Option<&'static str>>,
    /// The field whose settings are open.
    pub chosen: RwSignal<Option<Place>>,
    /// The command without an answer yet.
    pub busy: RwSignal<Option<ViewCommand>>,
    /// What was not done and why, and the technical reason.
    pub failure: RwSignal<Option<(String, String)>>,
    /// The layout that `chosen` counts in.
    last: StoredValue<Option<Layout>>,
}

impl Editor {
    /// Starts listening to the service, for as long as the page lives.
    pub fn start(at: &'static ViewPlace) -> Self {
        let editor = Self {
            at,
            state: RwSignal::new(None),
            away: RwSignal::new(None),
            chosen: RwSignal::new(None),
            busy: RwSignal::new(None),
            failure: RwSignal::new(None),
            last: StoredValue::new(None),
        };
        spawn_local(editor.listen());
        editor
    }

    /// Opens the settings of `place`, or closes them when they are open.
    pub fn choose(self, place: Option<Place>) {
        self.failure.set(None);
        self.chosen
            .update(|now| *now = place.filter(|_| *now != place));
    }

    /// Whether the layout is on the screen without the settings of a field.
    pub fn is_closed(self) -> bool {
        self.state.with(Option::is_some) && self.chosen.get().is_none()
    }

    /// Asks for a change at `place`. One at a time: what the next one means depends on this one.
    pub fn send(self, place: Place, command: ViewCommand) {
        if self.busy.with_untracked(Option::is_some) {
            return;
        }
        let meant = self.state.with_untracked(|state| {
            let state = state.as_ref()?;
            let area = area_of(state, place)?;
            Some((place_name(state, place), (area.cols, area.rows)))
        });
        let Some((name, split)) = meant else {
            return;
        };
        self.failure.set(None);
        self.busy.set(Some(command.clone()));
        let body = serde_json::json!(ViewRequest { split, command }).to_string();
        spawn_local(async move {
            let answer = fetch_within("POST", self.at.command, Some(body.clone()), ANSWER_MS)
                .await
                .and_then(|a| {
                    let answer = serde_json::from_str::<ViewAnswer>(&a.text);
                    answer.map_err(|e| format!("HTTP {}: {e}", a.status))
                });
            leptos::logging::log!("[view] {body} -> {answer:?}");
            self.busy.set(None);
            let failure = failure_text(answer);
            // by now the operator can be at another field
            self.failure
                .set(failure.map(|(why, detail)| (format!("{name}: {why}"), detail)));
        });
    }

    fn hear(self, news: ViewNews) {
        match news {
            ViewNews::State(state) => {
                let before = self.last.get_value();
                let chosen = self.chosen.get_untracked();
                if let (Some(before), Some(place)) = (before, chosen) {
                    let now = follow(&before, &state.layout, place);
                    if now != chosen {
                        self.chosen.set(now);
                    }
                }
                self.last.set_value(Some(state.layout.clone()));
                self.away.set(None);
                self.state.set(Some(state));
            }
            ViewNews::Away { why } => self.lose(away_text(why)),
            ViewNews::Alive => {}
        }
    }

    /// The layout is not known any more, so none is shown.
    fn lose(self, why: Option<&'static str>) {
        self.state.set(None);
        self.away.set(why);
    }

    async fn listen(self) {
        let Some(location) = web_sys::window().map(|w| w.location()) else {
            return;
        };
        let url = socket_url(
            &location.protocol().unwrap_or_default(),
            &location.host().unwrap_or_default(),
            self.at.layout,
        );
        let mut attempt = 0;
        loop {
            if self.connection(&url).await {
                attempt = 0;
                self.lose(Some(LOST_TEXT));
            } else {
                // a service without vswitcher has no layout, and the notice in the middle says it
                let is_there = super::service_answers().await;
                self.lose((!is_there).then_some(LOST_TEXT));
            }
            pause(reconnect_delay(attempt).min(LONGEST_PAUSE_MS)).await;
            attempt += 1;
        }
    }

    /// One connection, until it ends or is silent. Gives whether anything came.
    async fn connection(self, url: &str) -> bool {
        let Ok(ws) = web_sys::WebSocket::new(url) else {
            return false;
        };
        let heard = Rc::new(Cell::new(perf_now()));
        let came = Rc::new(Cell::new(false));
        let on_message = Closure::<dyn FnMut(_)>::new({
            let (heard, came) = (heard.clone(), came.clone());
            move |event: web_sys::MessageEvent| {
                heard.set(perf_now());
                came.set(true);
                let text = event.data().as_string().unwrap_or_default();
                match serde_json::from_str(&text) {
                    Ok(news) => self.hear(news),
                    Err(e) => leptos::logging::log!("[view] {e}: {text}"),
                }
            }
        });
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        let mut watch = None;
        let ended = Promise::new(&mut |resolve, _| {
            ws.set_onclose(Some(&resolve));
            let heard = heard.clone();
            let look = move || {
                if perf_now() - heard.get() > SILENT_MS {
                    // the promise takes the first call only
                    let _ = resolve.call0(&JsValue::NULL);
                }
            };
            watch = set_interval_with_handle(look, Duration::from_millis(500)).ok();
        });
        // it is never rejected
        let _ = JsFuture::from(ended).await;
        if let Some(watch) = watch {
            watch.clear();
        }
        ws.set_onmessage(None);
        ws.set_onclose(None);
        // nothing is wrong when it is closed already
        let _ = ws.close();
        came.get()
    }
}

async fn pause(ms: u32) {
    let done = Promise::new(&mut |resolve, _| {
        set_timeout(
            move || {
                let _ = resolve.call0(&JsValue::NULL);
            },
            Duration::from_millis(u64::from(ms)),
        );
    });
    let _ = JsFuture::from(done).await;
}
