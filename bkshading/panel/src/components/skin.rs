//! The skin helper of one camera (shading#85), docked at the bottom like the colour wheels: the
//! camera's picture with a square round the measured face, what the service reads on it, what is wrong with it in a sentence, the proposal with its
//! button, the way back and the venue's reference. While it is open it asks once a second, and
//! only that keeps the camera measured. The rules are `behave::skin`, the IO `store::skin_io`.

use std::time::Duration;

use bkshading_proto::skin::{SkinColor, SkinReading, SkinReport, SkinStatus};
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::skin::{
    advice, applicable, brightness_text, can_be_reference, css, day_text, headline, is_answer,
    is_used, line_end, not_taken, place, reference_text, square_style, undo_text, APPLY_TEXT,
    ASK_MS, NOT_SAVED, NO_ANSWER, READY, REFERENCE_CLEAR_TEXT, REFERENCE_TEXT, REFERENCE_TITLE,
    SUGGEST_TEXT, UNDO_TEXT,
};
use crate::components::color::focus;
use crate::components::grade::{forget_face, GradeDo, GradeLook, GradeModes, GradeSay, Grading};
use crate::components::preview::Preview;
use crate::store::{net, skin_io, Store};

/// The helper of the camera whose "Pleť" was pressed, or nothing.
#[component]
pub fn SkinHelper() -> impl IntoView {
    let store = expect_context::<Store>();
    // A camera that left the config takes its sheet with it.
    let open = Memo::new(move |_| store.skin_for.get().filter(|id| store.camera(id).is_some()));
    move || open.get().map(|id| view! { <Sheet id=id /> })
}

#[component]
fn Sheet(id: String) -> impl IntoView {
    let store = expect_context::<Store>();
    let id = StoredValue::new(id);
    let cam = Memo::new(move |_| store.camera(&id.get_value()));
    let report = RwSignal::new(None::<SkinReport>);
    let silent = RwSignal::new(false);
    // shading#152: a press asks for one suggestion, and it stays until it is used or the next press.
    let looking = RwSignal::new(false);
    let suggested = RwSignal::new(None::<SkinReport>);
    // The last press's failure, and whether a press is under way.
    let failure = RwSignal::new(None::<&'static str>);
    let busy = RwSignal::new(false);

    // shading#90: the automatic grader of the same camera; while it is on, its texts and buttons
    // take the place of the helper's.
    let g = Grading::new(id, failure);
    let graded = Memo::new(move |_| g.on());

    let asking = StoredValue::new(false);
    let ask = move || {
        g.ask();
        if graded.try_get_untracked().unwrap_or(true) {
            // The grader's report has the face meanwhile.
            forget_face(report, |r| &mut r.face);
            return;
        }
        if asking.try_get_value().unwrap_or(true) || !net::page_visible() {
            return;
        }
        asking.set_value(true);
        spawn_local(async move {
            let got = skin_io::ask(&id.get_value()).await;
            // The sheet may be closed by now.
            if asking.try_set_value(false).is_some() {
                return;
            }
            silent.set(got.is_none());
            if let Some(r) = got {
                if looking.get_untracked() && is_answer(r.status) {
                    looking.set(false);
                    suggested.set(Some(r.clone()));
                }
                if report.with_untracked(|now| now.as_ref() != Some(&r)) {
                    report.set(Some(r));
                }
            }
        });
    };
    ask();
    if let Ok(timer) = set_interval_with_handle(ask, Duration::from_millis(ASK_MS)) {
        on_cleanup(move || timer.clear());
    }

    let sheet = NodeRef::<html::Section>::new();
    Effect::new(move |_| {
        if let Some(s) = sheet.get() {
            let _ = s.focus();
        }
    });
    // The focus goes back to the button that opened the sheet.
    let close = move || {
        let me = id.get_value();
        focus(&format!(
            "[data-role=\"camera-block\"][data-id=\"{me}\"] [data-role=\"skin-open\"]"
        ));
        store.skin_for.set(None);
    };

    let label = move || cam.with(|c| c.as_ref().map(|c| c.label.clone()).unwrap_or_default());
    let trouble = move || {
        failure
            .get()
            .or_else(|| cam.with(|c| c.as_ref().and_then(not_taken)))
            .or_else(|| silent.get().then_some(NO_ANSWER))
            .unwrap_or_default()
    };
    // The suggestion, or while it is looked for why there is none yet; `None` = nobody has asked.
    let said = Memo::new(move |_| {
        if !looking.get() {
            return suggested.get();
        }
        let now = report.get().filter(|r| !is_answer(r.status));
        Some(now.unwrap_or_else(|| SkinReport::only(SkinStatus::Measuring)))
    });
    let shown = move |text: fn(&SkinReport) -> String, ready: &str| {
        said.with(|r| r.as_ref().map_or_else(|| ready.to_string(), text))
    };
    let status = move || {
        said.with(|r| {
            r.as_ref()
                .map_or_else(|| "ready".to_string(), |r| super::word(&r.status))
        })
    };
    let reading = Memo::new(move |_| {
        if graded.get() {
            g.report.with(|r| r.as_ref()?.reading)
        } else {
            report.with(|r| r.as_ref()?.reading)
        }
    });
    let target = Memo::new(move |_| {
        if graded.get() {
            g.report.with(|r| r.as_ref()?.target.map(|t| t.color))
        } else {
            report.with(|r| r.as_ref()?.target)
        }
    });
    // While the service does not answer nobody knows where the face is (the grader's is forgotten).
    let face = Memo::new(move |_| {
        if graded.get() {
            g.report.with(|r| r.as_ref()?.face)
        } else if silent.get() {
            None
        } else {
            report.with(|r| r.as_ref()?.face)
        }
    });
    let live = Signal::derive(move || {
        cam.with(|c| c.as_ref().is_some_and(|c| c.has_preview && c.preview_live))
    });
    let loading = RwSignal::new(false);
    let proposal =
        Memo::new(move |_| said.with(|r| cam.with(|c| applicable(r.as_ref(), c.as_ref()))));
    let back = Memo::new(move |_| store.skin_back(&id.get_value()));
    let online =
        Memo::new(move |_| cam.with(|c| c.as_ref().is_some_and(crate::behave::block::is_online)));

    // The pressed button turns off while it works: the focus stays in the sheet, for Escape.
    let start = move || {
        busy.set(true);
        failure.set(None);
        focus("[data-role=\"skin\"]");
    };
    let done = move |why: Option<&'static str>| {
        busy.try_set(false);
        failure.try_set(why);
        ask();
    };
    let suggest = move |_| {
        failure.set(None);
        looking.set(true);
        ask();
    };
    let forget = move || {
        looking.try_set(false);
        suggested.try_set(None);
    };
    Effect::new(move |_| {
        if suggested.with(|r| cam.with(|c| is_used(r.as_ref(), c.as_ref()))) {
            suggested.set(None);
        }
    });
    let apply = move |_| {
        let Some(p) = proposal.get_untracked() else {
            return;
        };
        start();
        spawn_local(async move {
            done(store.skin_apply(&id.get_value(), p).await.err());
        });
    };
    let undo = move |_| {
        start();
        spawn_local(async move { done(store.skin_go_back(&id.get_value()).await.err()) });
    };
    let set_reference = move |on: bool| {
        start();
        spawn_local(async move {
            let stored = skin_io::set_reference(on.then(|| id.get_value())).await;
            if stored {
                forget();
            }
            done((!stored).then_some(NOT_SAVED));
        });
    };
    let steady = move || report.with(|r| can_be_reference(r.as_ref()));
    let referenced = Memo::new(move |_| report.with(|r| r.as_ref()?.reference.clone()));
    let reference_line = move || {
        referenced
            .with(|r| {
                let r = r.as_ref()?;
                let label = store
                    .camera(&r.camera)
                    .map_or_else(|| r.camera.clone(), |c| c.label);
                let at = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(r.saved_at_ms as f64));
                let when = day_text(
                    at.get_date(),
                    at.get_month() + 1,
                    at.get_hours(),
                    at.get_minutes(),
                );
                Some(reference_text(Some((&label, &when))))
            })
            .unwrap_or_else(|| reference_text(None))
    };

    view! {
        <section
            node_ref=sheet
            class="colors skin"
            role="dialog"
            tabindex="-1"
            data-role="skin"
            data-usage-camera=""
            data-id=move || id.get_value()
            data-status=status
            aria-labelledby="skin-title"
            on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Escape" { close() }
        >
            <div class="chead">
                <h2 id="skin-title">"Pleť · "<span data-role="skin-camera">{label}</span></h2>
                <span class="ctrouble" data-role="skin-trouble" role="status">{trouble}</span>
                <button type="button" data-role="skin-close" on:click=move |_| close()>"Zavrieť"</button>
            </div>
            <GradeModes g=g />
            <div class="sbody pic">
                <div class="sview" data-role="skin-view">
                    <Preview id=id.get_value() live=live busy=loading>
                        {move || face.get().map(|f| view! {
                            <span class="sface" data-role="skin-face" style=square_style(&f)></span>
                        })}
                    </Preview>
                </div>
                <Scope reading=reading target=target />
                <div class="ssay gsay" role="status" hidden=move || !graded.get()><GradeSay g=g /></div>
                <div class="sdo" hidden=move || !graded.get()><GradeDo g=g /></div>
                <div class="ssay" role="status" hidden=graded>
                    <strong data-role="skin-headline">{move || shown(headline, READY.0)}</strong>
                    <p data-role="skin-advice">{move || shown(advice, READY.1)}</p>
                    <p class="sdim" data-role="skin-brightness">
                        {move || said.with(|r| brightness_text(r.as_ref().and_then(|r| r.reading.as_ref())))}
                    </p>
                </div>
                <div class="sdo" hidden=graded>
                    <button
                        type="button"
                        class="ssuggest"
                        data-role="skin-suggest"
                        disabled=move || busy.get() || looking.get() || !online.get()
                        on:click=suggest
                    >
                        {SUGGEST_TEXT}
                    </button>
                    <button
                        type="button"
                        class="sapply"
                        data-role="skin-apply"
                        disabled=move || busy.get() || proposal.with(Option::is_none)
                        on:click=apply
                    >
                        {APPLY_TEXT}
                    </button>
                    <button
                        type="button"
                        data-role="skin-undo"
                        disabled=move || busy.get() || !online.get() || back.with(Option::is_none)
                        on:click=undo
                    >
                        {UNDO_TEXT}
                        <small data-role="skin-undo-to">{move || undo_text(back.get().as_ref())}</small>
                    </button>
                </div>
            </div>
            <div class="gmore" hidden=move || !graded.get()><GradeLook g=g /></div>
            <div class="sref" hidden=graded>
                <span data-role="skin-reference">{reference_line}</span>
                <button
                    type="button"
                    data-role="skin-reference-set"
                    title=REFERENCE_TITLE
                    disabled=move || busy.get() || !steady()
                    on:click=move |_| set_reference(true)
                >
                    {REFERENCE_TEXT}
                </button>
                <button
                    type="button"
                    data-role="skin-reference-clear"
                    disabled=move || busy.get() || referenced.with(Option::is_none)
                    on:click=move |_| set_reference(false)
                >
                    {REFERENCE_CLEAR_TEXT}
                </button>
            </div>
        </section>
    }
}

/// The reading as a picture: the skin's place on a small vectorscope beside the target's, and the
/// two colours next to each other.
#[component]
fn Scope(reading: Memo<Option<SkinReading>>, target: Memo<Option<SkinColor>>) -> impl IntoView {
    let at = |c: Option<SkinColor>| c.map(|c| place(&c));
    let point = move || at(reading.get().map(|r| r.color));
    let goal = move || at(target.get());
    let swatch = move |c: Option<SkinColor>| {
        // Both at the same brightness: only the colour is compared.
        let light = reading.get().map_or(0.6, |r| r.brightness);
        c.map_or_else(|| "transparent".into(), |c| css(&c, light))
    };
    let (x, y) = line_end();
    view! {
        <div class="sscope" aria-hidden="true">
            <div class="sdisc">
                <svg viewBox="0 0 100 100">
                    <line x1="50" y1="50" x2=x y2=y />
                    {move || goal().map(|(x, y)| view! { <circle class="goal" data-role="skin-goal" cx=x cy=y r="6" /> })}
                    {move || point().map(|(x, y)| view! { <circle class="now" data-role="skin-point" cx=x cy=y r="4" /> })}
                </svg>
            </div>
            <div class="sswatch">
                <span data-role="skin-now" style:background=move || swatch(reading.get().map(|r| r.color))></span>
                <small>"teraz"</small>
                <span data-role="skin-target" style:background=move || swatch(target.get())></span>
                <small>"cieľ"</small>
            </div>
        </div>
    }
}
