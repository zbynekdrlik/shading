//! Recording on the cameras' cards (shading#87; the rules and texts are `behave::record`): the strip
//! under the top bar for all of them, and each card's line. Nothing here changes its height.

use std::time::Duration;

use bkshading_proto::record::RecordPress;
use bkshading_proto::wire::CameraView;
use leptos::prelude::*;

use crate::behave::record::{
    line, stop_press, summary, Page, StopPress, AGAIN, ARMED_MS, LET_BE, START, STARTING,
    START_ALL, STOP, STOPPING, STOP_ALL, SURE, SURE_ALL,
};
use crate::store::{net, record_io, Store};

fn page(store: Store) -> Page {
    Page {
        connected: store.connected(),
        service_off: store.service_off.get(),
    }
}

/// A stop button: the first press asks, the second one stops. Always in the page (a button that
/// comes and goes with the camera's state would lose its signals under a running press).
#[component]
fn StopButton(
    role: &'static str,
    #[prop(into)] text: Signal<&'static str>,
    sure: &'static str,
    /// The camera, or every one.
    camera: Signal<Option<String>>,
    #[prop(into)] working: Signal<bool>,
    #[prop(into)] shown: Signal<bool>,
) -> impl IntoView {
    let store = expect_context::<Store>();
    let armed = RwSignal::new(None::<f64>);
    // A press asked for before it was hidden does not count when it is back.
    Effect::new(move |_| {
        if !shown.get() {
            armed.set(None);
        }
    });
    let on_click = move |_| {
        let now = net::perf_now();
        match stop_press(armed.get_untracked(), now) {
            StopPress::Ignore => {}
            StopPress::Go => {
                armed.set(None);
                record_io::press(store, RecordPress::Stop, camera.get_untracked());
            }
            StopPress::Arm => {
                armed.set(Some(now));
                let forget = move || {
                    // Gone with its card, or armed anew meanwhile.
                    if armed.try_get_untracked().flatten() == Some(now) {
                        armed.set(None);
                    }
                };
                set_timeout(forget, Duration::from_millis(ARMED_MS as u64));
            }
        }
    };
    view! {
        <button
            type="button"
            class="rec-btn"
            class:armed=move || armed.get().is_some()
            data-role=role
            hidden=move || !shown.get()
            disabled=working
            on:click=on_click
        >
            {move || match (working.get(), armed.get().is_some()) {
                (true, _) => STOPPING,
                (false, true) => sure,
                (false, false) => text.get(),
            }}
        </button>
    }
}

/// The strip under the top bar.
#[component]
pub fn RecordStrip() -> impl IntoView {
    let store = expect_context::<Store>();
    let sum = Memo::new(move |_| {
        let hidden = store.layout.with(|l| l.hidden.clone());
        store.cameras.with(|c| summary(c, &hidden, page(store)))
    });
    let result = move || {
        store
            .record_result
            .get()
            .map(|t| t.text)
            .unwrap_or_default()
    };
    let busy = move |press| store.record_busy.with(|b| b.contains(&press));
    view! {
        <section class="rec-strip" class:alarm=move || sum.with(|s| s.alarm) data-role="record-strip" aria-label="Nahrávanie na karty v kamerách">
            <button
                type="button"
                class="rec-btn"
                data-role="record-start-all"
                disabled=move || busy(RecordPress::Start)
                on:click=move |_| record_io::press(store, RecordPress::Start, None)
            >
                {move || if busy(RecordPress::Start) { STARTING } else { START_ALL }}
            </button>
            <StopButton
                role="record-stop-all"
                text=Signal::derive(|| STOP_ALL)
                sure=SURE_ALL
                camera=Signal::derive(|| None)
                working=Signal::derive(move || busy(RecordPress::Stop))
                shown=Signal::derive(|| true)
            />
            <div class="say">
                <div class="sum" data-role="record-summary" role="status" title=move || sum.with(|s| s.text.clone())>
                    {move || sum.with(|s| s.text.clone())}
                </div>
                <div class="res" data-role="record-result" role="status" title=result>{result}</div>
            </div>
        </section>
    }
}

/// A card's recording line.
#[component]
pub fn RecordLine(cam: Memo<Option<CameraView>>) -> impl IntoView {
    let store = expect_context::<Store>();
    let shown = Memo::new(move |_| cam.with(|c| c.as_ref().map(|c| line(c, page(store)))));
    let get = move |f: fn(&crate::behave::record::Line) -> String| {
        shown.with(|l| l.as_ref().map(f).unwrap_or_default())
    };
    let what = move || get(|l| l.what.clone());
    let more = move || get(|l| l.more.clone());
    let offers =
        Memo::new(move |_| shown.with(|l| l.as_ref().and_then(|l| l.offers.map(|o| (o, l.retry)))));
    let stopping = Memo::new(move |_| {
        shown.with(|l| {
            l.as_ref()
                .is_some_and(|l| l.working == Some(RecordPress::Stop))
        })
    });
    let retry = move || offers.get().is_some_and(|o| o.1);
    let id = move || cam.with(|c| c.as_ref().map(|c| c.id.clone()));
    let id_now = move || cam.with_untracked(|c| c.as_ref().map(|c| c.id.clone()));
    view! {
        <div class="rec" class:two=retry data-role="record" data-tone=move || get(|l| l.tone.word().into())>
            <div class="say" title=move || format!("{}\n{}", what(), more())>
                <span class="what" data-role="record-what">{what}</span>
                <span class="more" data-role="record-more">{more}</span>
            </div>
            <button
                type="button"
                class="rec-btn"
                data-role="record-start"
                hidden=move || !offers.get().is_some_and(|(press, retry)| retry || press == RecordPress::Start)
                on:click=move |_| record_io::press(store, RecordPress::Start, id_now())
            >
                {move || if retry() { AGAIN } else { START }}
            </button>
            <StopButton
                role="record-stop"
                text=Signal::derive(move || if retry() { LET_BE } else { STOP })
                sure=SURE
                camera=Signal::derive(id)
                working=stopping
                shown=Signal::derive(move || offers.get().is_some_and(|o| o.0 == RecordPress::Stop))
            />
        </div>
    }
}
