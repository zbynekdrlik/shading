//! Matching the cameras with the colour chart (shading#86), a sheet docked at the bottom like the
//! skin helper: what to do next, the picture with the found chart (or to tap its corners in), the
//! patches beside the reference's, and the buttons. The rules are `behave::chart`, the IO
//! `store::chart_io`.

use std::time::Duration;

use bkshading_proto::chart::{ChartReport, ChartRole, ChartStatus, PUBLISHED};
use bkshading_proto::grade::GradePress;
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::chart::{
    css, forget_question, headline, next_step, note, outline as outline_of, pointing,
    proposal_lines, reference_question, refusal_text, state_text, yes_text, APPLY_TEXT, ASK_MS,
    CLEAR_TEXT, FORGET_REFERENCE_TEXT, FORGET_REFERENCE_TITLE, FORGET_TEXT, FORGET_TITLE,
    PATCHES_NOTE, PATCHES_OWN, PATCHES_SAMPLE, PICTURE_ALT, READ_TEXT, REFERENCE_TEXT, TITLE,
    UNDO_TEXT,
};
use crate::behave::grade::{question, CANCEL_TEXT};
use crate::behave::skin::{day_text, NO_ANSWER};
use crate::components::color::focus;
use crate::store::grade_io::Failure;
use crate::store::{chart_io, net, Store};

/// The sheet of the camera whose "Zladiť…" was pressed, or nothing.
#[component]
pub fn ChartMatcher() -> impl IntoView {
    let store = expect_context::<Store>();
    // A camera that left the config takes its sheet with it.
    let open = Memo::new(move |_| {
        store
            .chart_for
            .get()
            .filter(|id| store.camera(id).is_some())
    });
    move || open.get().map(|id| view! { <Sheet id=id /> })
}

/// A press that waits for a "yes", and its question.
type Pending = (&'static str, GradePress, String);

#[component]
fn Sheet(id: String) -> impl IntoView {
    let store = expect_context::<Store>();
    let id = StoredValue::new(id);
    let report = RwSignal::new(None::<ChartReport>);
    let silent = RwSignal::new(false);
    let failure = RwSignal::new(None::<&'static str>);
    let busy = RwSignal::new(false);
    let pending = RwSignal::new(None::<Pending>);
    let points = RwSignal::new(Vec::<[f64; 2]>::new());

    let show = move |r: ChartReport| {
        if report.with_untracked(|now| now.as_ref() != Some(&r)) {
            // Points in an older picture say nothing about this one.
            let taken = |r: Option<&ChartReport>| r.and_then(|r| r.taken_ms);
            if report.with_untracked(|now| taken(now.as_ref())) != taken(Some(&r)) {
                points.set(Vec::new());
            }
            report.set(Some(r));
        }
    };
    let asking = StoredValue::new(false);
    let ask = move || {
        if asking.try_get_value().unwrap_or(true) || !net::page_visible() {
            return;
        }
        asking.set_value(true);
        spawn_local(async move {
            let got = chart_io::report(&id.get_value()).await;
            // The sheet may be closed by now.
            if asking.try_set_value(false).is_some() {
                return;
            }
            silent.set(got.is_err());
            // While a press is under way its own answer is the newer one.
            if let (Ok(r), false) = (got, busy.get_untracked()) {
                show(r);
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
            "[data-role=\"camera-block\"][data-id=\"{me}\"] [data-role=\"chart-open\"]"
        ));
        store.chart_for.set(None);
    };

    // The pressed button turns off while it works: the focus stays in the sheet, for Escape.
    let start = move || {
        busy.set(true);
        failure.set(None);
        pending.set(None);
        focus("[data-role=\"chart\"]");
    };
    let done = move |got: Result<ChartReport, Failure>| {
        // The sheet may be closed by now.
        if busy.try_set(false).is_some() {
            return;
        }
        match got {
            Ok(r) => show(r),
            Err(why) => {
                failure.set(Some(why.map_or(NO_ANSWER, refusal_text)));
                ask();
            }
        }
    };
    let read = move |corners| {
        start();
        spawn_local(async move { done(chart_io::read(&id.get_value(), corners).await) });
    };
    let press = move |what: &'static str, press: GradePress| {
        start();
        spawn_local(async move {
            let got = chart_io::press(&id.get_value(), what, press.clone()).await;
            match &got {
                Err(Some(why)) if question(*why).is_some() => {
                    busy.try_set(false);
                    let q = question(*why).unwrap_or_default().to_string();
                    pending.try_set(Some((what, press, q)));
                }
                _ => done(got),
            }
        });
    };

    let name = move |camera: &str| {
        store
            .camera(camera)
            .map_or_else(|| camera.to_string(), |c| c.label)
    };
    let label = move || name(&id.get_value());
    let has = move |f: fn(&ChartReport) -> bool| report.with(|r| r.as_ref().is_some_and(f));
    // A text about the report that names the reference camera.
    let say = move |f: fn(&ChartReport, &str) -> String| {
        report.with(|r| {
            r.as_ref()
                .map(|r| {
                    let of = r.reference.as_ref().map(|x| name(&x.camera));
                    f(r, &of.unwrap_or_default())
                })
                .unwrap_or_default()
        })
    };
    let when = |ms: u64| {
        let at = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        day_text(
            at.get_date(),
            at.get_month() + 1,
            at.get_hours(),
            at.get_minutes(),
        )
    };
    let state_line = move || {
        report.with(|r| {
            let Some(r) = r else { return String::new() };
            let of = r.reference.as_ref();
            let matched = r.matched.as_ref().map(|m| when(m.saved_ms));
            state_text(
                r,
                &of.map(|x| name(&x.camera)).unwrap_or_default(),
                &of.map(|x| when(x.taken_ms)).unwrap_or_default(),
                matched.as_deref(),
            )
        })
    };
    let status = move || {
        report.with(|r| {
            r.as_ref()
                .map(|r| super::word(&r.status))
                .unwrap_or_default()
        })
    };
    let trouble = move || {
        failure
            .get()
            .or_else(|| silent.get().then_some(NO_ANSWER))
            .unwrap_or_default()
    };
    let reading = move || has(|r| r.status == ChartStatus::Reading);
    let is_reference = move || has(|r| r.role == ChartRole::Reference);

    let set_reference = move |_| {
        let q = report.with_untracked(|r| {
            let r = r.as_ref()?;
            let of = r.reference.as_ref().map(|x| name(&x.camera));
            reference_question(r, &of.unwrap_or_default())
        });
        match q {
            Some(q) => pending.set(Some(("reference", GradePress::default(), q))),
            None => press("reference", GradePress::default()),
        }
    };
    let forget = move |_| match report.with_untracked(|r| forget_question(r.as_ref()?)) {
        Some(q) => pending.set(Some(("forget", GradePress::default(), q))),
        None => press("forget", GradePress::default()),
    };
    // What is on the screen now, whatever happens while it asks.
    let apply = move |_| {
        let proposal = report.with_untracked(|r| r.as_ref().map(|r| r.proposal.clone()));
        press(
            "apply",
            GradePress {
                proposal: proposal.unwrap_or_default(),
                confirm: false,
            },
        );
    };
    let point = Callback::new(move |at: [f64; 2]| {
        points.update(|p| p.push(at));
        if let Ok(corners) = <[[f64; 2]; 4]>::try_from(points.get_untracked()) {
            read(Some(corners));
        }
    });

    view! {
        <section
            node_ref=sheet
            class="colors skin chart"
            role="dialog"
            tabindex="-1"
            data-role="chart"
            data-usage-camera=""
            data-id=move || id.get_value()
            data-status=status
            aria-labelledby="chart-title"
            on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Escape" { close() }
        >
            <div class="chead">
                <h2 id="chart-title">{TITLE}" · "<span data-role="chart-camera">{label}</span></h2>
                <span class="ctrouble" data-role="chart-trouble" role="status">{trouble}</span>
                <button type="button" data-role="chart-close" on:click=move |_| close()>"Zavrieť"</button>
            </div>
            <div class="sbody">
                <View id=id report=report points=points busy=busy point=point />
                <div class="ssay gsay" role="status">
                    <strong data-role="chart-headline">{move || say(headline)}</strong>
                    <p data-role="chart-next">{move || say(next_step)}</p>
                    <ul data-role="chart-proposal">
                        {move || report.with(|r| {
                            let lines = r.as_ref().map(proposal_lines).unwrap_or_default();
                            lines.into_iter().map(|l| view! { <li>{l}</li> }).collect_view()
                        })}
                    </ul>
                    <p class="sdim" data-role="chart-note">{move || say(|r, _| note(r))}</p>
                </div>
                <div class="sdo">
                    <button
                        type="button"
                        class="sapply"
                        data-role="chart-read"
                        disabled=move || busy.get() || reading() || report.with(Option::is_none)
                        on:click=move |_| read(None)
                    >
                        {READ_TEXT}
                    </button>
                    <button
                        type="button"
                        class="sapply"
                        data-role="chart-apply"
                        disabled=move || busy.get() || !has(|r| {
                            !r.proposal.is_empty() || r.keeps
                        })
                        on:click=apply
                    >
                        {APPLY_TEXT}
                    </button>
                    <button
                        type="button"
                        data-role="chart-undo"
                        disabled=move || busy.get() || reading() || !has(|r| r.undo)
                        on:click=move |_| press("undo", GradePress::default())
                    >
                        {UNDO_TEXT}
                    </button>
                    <button
                        type="button"
                        data-role="chart-reference"
                        disabled=move || busy.get() || !has(|r| r.status == ChartStatus::Read)
                        on:click=set_reference
                    >
                        {REFERENCE_TEXT}
                    </button>
                </div>
            </div>
            <div class="cask">
                <div class="gask" class:gone=move || pending.with(Option::is_none) role="alert">
                    <span data-role="chart-question">{move || pending.get().map(|p| p.2).unwrap_or_default()}</span>
                    <button
                        type="button"
                        class="yes"
                        data-role="chart-confirm"
                        on:click=move |_| if let Some((what, p, _)) = pending.get_untracked() {
                            press(what, GradePress { confirm: true, ..p })
                        }
                    >
                        {move || yes_text(pending.with(|p| p.as_ref().map_or("", |p| p.0)))}
                    </button>
                    <button type="button" data-role="chart-cancel" on:click=move |_| pending.set(None)>
                        {CANCEL_TEXT}
                    </button>
                </div>
                <div class="sref" class:gone=move || pending.with(Option::is_some)>
                    <span data-role="chart-state">{state_line}</span>
                    <button
                        type="button"
                        data-role="chart-forget"
                        title=move || if is_reference() { FORGET_REFERENCE_TITLE } else { FORGET_TITLE }
                        disabled=move || busy.get() || !(is_reference() || has(|r| r.matched.is_some()))
                        on:click=forget
                    >
                        {move || if is_reference() { FORGET_REFERENCE_TEXT } else { FORGET_TEXT }}
                    </button>
                </div>
            </div>
        </section>
    }
}

/// The picture of the last reading, and the patches.
#[component]
fn View(
    id: StoredValue<String>,
    report: RwSignal<Option<ChartReport>>,
    points: RwSignal<Vec<[f64; 2]>>,
    busy: RwSignal<bool>,
    point: Callback<[f64; 2]>,
) -> impl IntoView {
    let taken = Memo::new(move |_| report.with(|r| r.as_ref()?.taken_ms));
    let corners = Memo::new(move |_| report.with(|r| r.as_ref()?.corners));
    let tap = Memo::new(move |_| {
        taken.get().is_some() && report.with(|r| r.as_ref().is_some_and(|r| pointing(r.status)))
    });
    let picture = NodeRef::<html::Div>::new();
    let click = move |e: ev::MouseEvent| {
        let Some(p) = picture.get_untracked() else {
            return;
        };
        let b = p.get_bounding_client_rect();
        if !tap.get_untracked() || busy.get_untracked() || b.width() <= 0.0 || b.height() <= 0.0 {
            return;
        }
        let at = [
            (f64::from(e.client_x()) - b.left()) / b.width(),
            (f64::from(e.client_y()) - b.top()) / b.height(),
        ];
        point.run(at.map(|v| v.clamp(0.0, 1.0)));
    };
    // The patches of this camera and of the reference; before a reading the published ones.
    let patches = Memo::new(move |_| {
        report.with(|r| {
            let r = r.as_ref().filter(|r| !r.patches.is_empty());
            let sample = || PUBLISHED.map(|p| p.map(|v| f64::from(v) / 255.0)).to_vec();
            let own = r.map_or_else(sample, |r| r.patches.clone());
            let goal = r.filter(|r| !r.goal.is_empty()).map(|r| r.goal.clone());
            let text = match (&r, &goal) {
                (None, _) => PATCHES_SAMPLE,
                (_, None) => PATCHES_OWN,
                _ => PATCHES_NOTE,
            };
            let ignored = r.map(|r| r.ignored.clone()).unwrap_or_default();
            (own.clone(), goal.unwrap_or(own), ignored, text)
        })
    });
    let dots = move || {
        points.with(|p| {
            p.iter()
                .map(|[x, y]| {
                    let at = format!("left:{:.2}%;top:{:.2}%", x * 100.0, y * 100.0);
                    view! { <i data-role="chart-point" style=at></i> }
                })
                .collect_view()
        })
    };
    let outline = move || {
        corners.get().map(|c| {
            let at: Vec<String> = outline_of(&c)
                .iter()
                .map(|[x, y]| format!("{x:.2},{y:.2}"))
                .collect();
            view! {
                <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                    <polygon data-role="chart-outline" points=at.join(" ") vector-effect="non-scaling-stroke" />
                </svg>
            }
        })
    };
    view! {
        <div class="cview">
            <div
                class="cpicture"
                class:tap=tap
                hidden=move || taken.get().is_none()
                node_ref=picture
                data-role="chart-picture"
                data-usage=""
                on:click=click
            >
                {move || taken.get().map(|t| view! {
                    <img src=chart_io::picture_url(&id.get_value(), t) alt=PICTURE_ALT draggable="false" />
                })}
                {outline}
                {dots}
            </div>
            <button
                type="button"
                class="cclear"
                data-role="chart-clear"
                hidden=move || points.with(Vec::is_empty) || busy.get()
                on:click=move |_| points.set(Vec::new())
            >
                {CLEAR_TEXT}
            </button>
            <figure class="cpatches">
                <div class="cgrid" aria-hidden="true">
                    {move || patches.with(|(own, goal, ignored, _)| {
                        own.iter().zip(goal).enumerate().map(|(i, (a, b))| {
                            let split = format!("background:linear-gradient(90deg,{} 50%,{} 50%)", css(a), css(b));
                            view! { <span data-role="chart-patch" class:out=ignored.contains(&i) style=split></span> }
                        }).collect_view()
                    })}
                </div>
                <figcaption data-role="chart-patches-note">{move || patches.with(|p| p.3)}</figcaption>
            </figure>
        </div>
    }
}
