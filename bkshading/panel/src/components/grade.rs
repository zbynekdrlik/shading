//! The automatic grader's part of the skin sheet (shading#90): the mode on top of it, and, while
//! it is on, what it does and why it waits, the look, its changes and the buttons in place of the
//! skin helper's. The rules are `behave::grade`, the IO `store::grade_io`.

use bkshading_proto::grade::{
    GradeMode, GradePress, GradePut, GradeReport, LookView, ReassessState, MAX_LOOK_NAME,
};
use bkshading_proto::skin::FaceBox;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::alerts::clock_text;
use crate::behave::grade::{
    change_lines, explanation, headline, log_text, look_text, note, question, reassess_refusal,
    reassess_text, refusal_text, ride_runs, ride_text, APPLY_TEXT, CANCEL_TEXT, CONFIRM_TEXT,
    DELETE_TEXT, DELETE_TITLE, EMPTY_LOG, MODES, MODE_LABEL, NAME_HINT, REASSESS_TEXT,
    REASSESS_TITLE, REASSESS_UNDO_TEXT, RIDE_TEXT, RIDE_TITLE, SAVE_TEXT, SAVE_TITLE,
    SCENE_LOOK_HINT, SCENE_LOOK_TEXT, STOP_TEXT, SUGGEST_TEXT, UNDO_TEXT,
};
use crate::behave::skin::NO_ANSWER;
use crate::components::color::focus;
use crate::store::grade_io::{self, Failure};
use crate::store::{net, Store};

/// The sheet's grading state. Cheap to copy (signals).
#[derive(Clone, Copy)]
pub struct Grading {
    id: StoredValue<String>,
    pub report: RwSignal<Option<GradeReport>>,
    looks: RwSignal<Vec<LookView>>,
    /// The sheet's one line for what went wrong.
    failure: RwSignal<Option<&'static str>>,
    busy: RwSignal<bool>,
    /// A press that waits for "yes, although it is in program", and the question.
    pending: RwSignal<Option<(&'static str, GradePress, &'static str)>>,
    asking: StoredValue<bool>,
}

/// Takes the square off a report that is no longer true.
pub fn forget_face<R: Send + Sync + 'static>(
    report: RwSignal<Option<R>>,
    face: fn(&mut R) -> &mut Option<FaceBox>,
) {
    report.maybe_update(|r| r.as_mut().is_some_and(|r| face(r).take().is_some()));
}

impl Grading {
    pub fn new(id: StoredValue<String>, failure: RwSignal<Option<&'static str>>) -> Self {
        let g = Grading {
            id,
            report: RwSignal::new(None),
            looks: RwSignal::new(Vec::new()),
            failure,
            busy: RwSignal::new(false),
            pending: RwSignal::new(None),
            asking: StoredValue::new(false),
        };
        spawn_local(async move {
            if let Ok(looks) = grade_io::looks().await {
                g.looks.try_set(looks);
            }
        });
        g
    }

    /// Whether the grader works on this camera (tracked).
    pub fn on(&self) -> bool {
        self.mode() != GradeMode::Off
    }

    fn mode(&self) -> GradeMode {
        self.report
            .with(|r| r.as_ref().map(|r| r.mode).unwrap_or_default())
    }

    /// Reads the report; the sheet calls it once a second, which keeps a proposal fresh.
    pub fn ask(self) {
        if self.asking.try_get_value().unwrap_or(true) || !net::page_visible() {
            return;
        }
        self.asking.set_value(true);
        spawn_local(async move {
            let got = grade_io::report(&self.id.get_value()).await;
            // The sheet may be closed by now.
            if self.asking.try_set_value(false).is_some() {
                return;
            }
            // While a press is under way its own answer is the newer one.
            match got {
                Ok(r) if !self.busy.get_untracked() => self.show(r),
                Ok(_) => {}
                // Nobody knows where the face is now.
                Err(_) => forget_face(self.report, |r| &mut r.face),
            }
        });
    }

    fn show(&self, r: GradeReport) {
        if self
            .report
            .try_with_untracked(|now| now.as_ref() != Some(&r))
            == Some(true)
        {
            self.report.set(Some(r));
        }
    }

    fn start(&self) {
        self.busy.set(true);
        self.failure.set(None);
        self.pending.set(None);
        // The pressed button turns off while it works: the focus stays in the sheet, for Escape.
        focus("[data-role=\"skin\"]");
    }

    fn done<T>(&self, result: Result<T, Failure>) -> Option<T> {
        self.busy.try_set(false);
        match result {
            Ok(v) => Some(v),
            Err(why) => {
                self.failure
                    .try_set(Some(why.map_or(NO_ANSWER, refusal_text)));
                None
            }
        }
    }

    fn set(self, put: GradePut) {
        self.start();
        spawn_local(async move {
            let got = grade_io::set(&self.id.get_value(), put).await;
            match self.done(got) {
                Some(r) => self.show(r),
                // The controls show what the service has, not what was pressed.
                None => self.report.try_update(|_| ()).unwrap_or_default(),
            }
        });
    }

    /// Applies the proposal that is on the screen now, whatever is measured while it asks.
    fn apply(self) {
        let shown = self
            .report
            .with_untracked(|r| r.as_ref().map(|r| r.proposal.clone()));
        self.press(
            "apply",
            GradePress {
                proposal: shown.unwrap_or_default(),
                confirm: false,
            },
        );
    }

    fn rides(self) -> bool {
        self.report.with(|r| r.as_ref().is_some_and(ride_runs))
    }

    fn press(self, what: &'static str, press: GradePress) {
        self.start();
        spawn_local(async move {
            let got = grade_io::press(&self.id.get_value(), what, press.clone()).await;
            if let Err(Some(why)) = &got {
                if let Some(q) = question(*why) {
                    self.busy.try_set(false);
                    self.pending.try_set(Some((what, press, q)));
                    // A stop has switched it off already.
                    self.ask();
                    return;
                }
            }
            match self.done(got) {
                Some(r) => self.show(r),
                None => self.ask(),
            }
        });
    }
}

/// Under the header while the colours of a camera on automatic are locked (shading#90).
#[component]
pub fn Reassess() -> impl IntoView {
    let store = expect_context::<Store>();
    let busy = RwSignal::new(false);
    let failure = RwSignal::new(None::<&'static str>);
    let state = move || store.reassess.with(|r| r.state);
    // What came of it since, here or on another panel, counts more than an old refusal.
    Effect::new(move |_| {
        store.reassess.track();
        failure.set(None);
    });
    let running = move || matches!(state(), ReassessState::Measuring | ReassessState::Moving);
    let press = move |tail: &'static str| {
        busy.set(true);
        failure.set(None);
        spawn_local(async move {
            let got = grade_io::reassess(store, tail).await;
            busy.set(false);
            failure.set(got.err().map(|why| why.map_or(NO_ANSWER, reassess_refusal)));
        });
    };
    view! {
        <div class="reassess" data-role="reassess" hidden=move || !store.reassess.with(|r| r.possible)>
            <button
                type="button"
                data-role="reassess-start"
                title=REASSESS_TITLE
                disabled=move || busy.get() || running()
                on:click=move |_| press("")
            >
                {REASSESS_TEXT}
            </button>
            <button
                type="button"
                data-role="reassess-undo"
                disabled=move || busy.get() || !store.reassess.with(|r| r.undo)
                on:click=move |_| press("/undo")
            >
                {REASSESS_UNDO_TEXT}
            </button>
            <span role="status" data-role="reassess-text" data-state=move || super::word(&state())>
                {move || failure.get().unwrap_or_else(|| reassess_text(state()))}
            </span>
        </div>
    }
}

/// In the settings: whether that begins by itself after a change of scene (shading#136), at a venue whose
/// scene is known.
#[component]
pub fn SceneLook() -> impl IntoView {
    let store = expect_context::<Store>();
    let busy = RwSignal::new(false);
    let failure = RwSignal::new(None::<&'static str>);
    let on = move || store.scene_look.get() == Some(true);
    let press = move |_| {
        let next = !on();
        busy.set(true);
        failure.set(None);
        spawn_local(async move {
            let got = grade_io::set_scene_look(store, next).await;
            busy.set(false);
            failure.set(got.err().map(|why| why.map_or(NO_ANSWER, refusal_text)));
        });
    };
    view! {
        <div data-role="scene-look" hidden=move || store.venue.with(Option::is_none)>
            <h3>"Farby"</h3>
            <p class="hint">{SCENE_LOOK_HINT}</p>
            <div class="pacts">
                <button
                    type="button"
                    data-role="scene-look-switch"
                    aria-pressed=move || on().to_string()
                    disabled=move || busy.get() || store.scene_look.get().is_none()
                    on:click=press
                >
                    {SCENE_LOOK_TEXT}
                </button>
            </div>
            <p class="pnote" class:bad=true role="status" data-role="scene-look-note">
                {move || failure.get().unwrap_or_default()}
            </p>
        </div>
    }
}

/// The three modes, and under them the question before a write in program.
#[component]
pub fn GradeModes(g: Grading) -> impl IntoView {
    let modes = MODES
        .map(|(mode, word, text)| {
            view! {
                <button
                    type="button"
                    data-role=format!("grade-mode-{word}")
                    aria-pressed=move || (g.report.with(Option::is_some) && g.mode() == mode).to_string()
                    disabled=move || g.busy.get() || g.report.with(Option::is_none)
                    on:click=move |_| if g.mode() != mode {
                        g.set(GradePut { mode: Some(mode), ..GradePut::default() });
                    }
                >
                    {text}
                </button>
            }
        })
        .to_vec();
    view! {
        <div class="gtop">
        <div class="gmodes">
            <span class="glab" id="grade-mode-label">{MODE_LABEL}</span>
            <div class="seg" role="group" aria-labelledby="grade-mode-label">{modes}</div>
            <button
                type="button"
                class="gride"
                data-role="grade-ride"
                title=RIDE_TITLE
                aria-pressed=move || g.rides().to_string()
                disabled=move || g.busy.get() || g.mode() != GradeMode::Auto
                on:click=move |_| g.set(GradePut { ride: Some(!g.rides()), ..GradePut::default() })
            >
                {RIDE_TEXT}
            </button>
        </div>
        <div class="gask" class:gone=move || g.pending.with(Option::is_none) role="alert">
            <span data-role="grade-question">{move || g.pending.get().map(|p| p.2).unwrap_or_default()}</span>
            <button
                type="button"
                class="yes"
                data-role="grade-confirm"
                on:click=move |_| if let Some((what, press, _)) = g.pending.get_untracked() {
                    g.press(what, GradePress { confirm: true, ..press })
                }
            >
                {CONFIRM_TEXT}
            </button>
            <button type="button" data-role="grade-cancel" on:click=move |_| g.pending.set(None)>
                {CANCEL_TEXT}
            </button>
        </div>
        </div>
    }
}

/// What it does now and why.
#[component]
pub fn GradeSay(g: Grading) -> impl IntoView {
    let text = move |f: fn(&GradeReport) -> String| {
        g.report.with(|r| r.as_ref().map(f).unwrap_or_default())
    };
    let status = move || text(|r| super::word(&r.status));
    view! {
        <strong data-role="grade-headline" data-status=status>
            {move || text(|r| headline(r.mode, r.status).into())}
        </strong>
        <p data-role="grade-why">{move || text(explanation)}</p>
        <p data-role="grade-ride-says">{move || text(|r| ride_text(r).into())}</p>
        <ul data-role="grade-proposal">
            {move || g.report.with(|r| {
                let changes = r.as_ref().map(|r| change_lines(&r.proposal)).unwrap_or_default();
                changes.into_iter().map(|l| view! { <li>{l}</li> }).collect_view()
            })}
        </ul>
        <p class="sdim" data-role="grade-note">{move || text(|r| note(r).into())}</p>
    }
}

/// The buttons of the mode: suggest, apply and undo, or stop.
#[component]
pub fn GradeDo(g: Grading) -> impl IntoView {
    let has = move |f: fn(&GradeReport) -> bool| g.report.with(|r| r.as_ref().is_some_and(f));
    let auto = move || g.mode() == GradeMode::Auto;
    view! {
        <button
            type="button"
            class="ssuggest"
            data-role="grade-suggest"
            hidden=auto
            disabled=move || g.busy.get()
            on:click=move |_| g.press("suggest", GradePress::default())
        >
            {SUGGEST_TEXT}
        </button>
        <button
            type="button"
            class="sapply"
            data-role="grade-apply"
            hidden=auto
            disabled=move || g.busy.get() || !has(|r| !r.proposal.is_empty())
            on:click=move |_| g.apply()
        >
            {APPLY_TEXT}
        </button>
        <button
            type="button"
            data-role="grade-undo"
            hidden=auto
            disabled=move || g.busy.get() || !has(|r| !r.undo.is_empty())
            on:click=move |_| g.press("undo", GradePress::default())
        >
            {UNDO_TEXT}
        </button>
        <button
            type="button"
            data-role="grade-stop"
            hidden=move || !auto()
            disabled=move || g.busy.get()
            on:click=move |_| g.press("stop", GradePress::default())
        >
            {STOP_TEXT}
        </button>
    }
}

/// The look, its strength, the venue's own looks, and what the grader changed.
#[component]
pub fn GradeLook(g: Grading) -> impl IntoView {
    let name = RwSignal::new(String::new());
    // The strength under a finger that has not let go yet.
    let sliding = RwSignal::new(None::<u8>);
    let look = move || {
        g.report
            .with(|r| r.as_ref().map(|r| r.look.clone()).unwrap_or_default())
    };
    let strength = move || {
        sliding
            .get()
            .or_else(|| g.report.with(|r| r.as_ref().map(|r| r.strength)))
            .unwrap_or(100)
    };
    let own = move || {
        let look = look();
        g.looks
            .with(|l| l.iter().any(|l| l.name == look && !l.builtin))
    };
    let save = move |_| {
        let wanted = name.get_untracked();
        g.start();
        spawn_local(async move {
            let got = grade_io::save_look(&wanted, &g.id.get_value()).await;
            if let Some(looks) = g.done(got) {
                g.looks.try_set(looks);
                name.try_set(String::new());
            }
        });
    };
    let delete = move |_| {
        let wanted = look();
        g.start();
        spawn_local(async move {
            let got = grade_io::delete_look(&wanted, &g.id.get_value()).await;
            if let Some(looks) = g.done(got) {
                g.looks.try_set(looks);
                g.ask();
            }
        });
    };
    let log = move || {
        g.report.with(|r| {
            let lines = r.as_ref().map(|r| r.log.as_slice()).unwrap_or_default();
            if lines.is_empty() {
                return view! { <li>{EMPTY_LOG}</li> }.into_any();
            }
            lines
                .iter()
                .rev()
                .map(|l| {
                    let at = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(l.at_ms as f64));
                    let when = clock_text(at.get_hours(), at.get_minutes(), at.get_seconds());
                    view! { <li><time>{when}</time>" "{log_text(l)}</li> }
                })
                .collect_view()
                .into_any()
        })
    };
    view! {
        <div class="sref glook">
            <label>
                "Vzhľad "
                <select
                    data-role="grade-look"
                    disabled=move || g.busy.get()
                    on:change=move |e| g.set(GradePut { look: Some(event_target_value(&e)), ..GradePut::default() })
                >
                    {move || {
                        let now = look();
                        g.looks.get().into_iter().map(|l| {
                            let text = look_text(&l.name);
                            view! { <option value=l.name.clone() selected=l.name == now>{text}</option> }
                        }).collect_view()
                    }}
                </select>
            </label>
            <label class="gstrength">
                "Sila "
                <input
                    type="range"
                    min="0"
                    max="100"
                    step="5"
                    data-role="grade-strength"
                    disabled=move || g.busy.get()
                    prop:value=move || strength().to_string()
                    style:--p=move || format!("{}%", strength())
                    on:input=move |e| sliding.set(event_target_value(&e).parse().ok())
                    on:change=move |e| {
                        sliding.set(None);
                        g.set(GradePut { strength: event_target_value(&e).parse().ok(), ..GradePut::default() });
                    }
                />
                <output data-role="grade-strength-text">{move || format!("{} %", strength())}</output>
            </label>
        </div>
        <div class="sref gown">
            <input
                type="text"
                data-role="grade-look-name"
                aria-label=NAME_HINT
                placeholder=NAME_HINT
                maxlength=MAX_LOOK_NAME.to_string()
                prop:value=move || name.get()
                on:input=move |e| name.set(event_target_value(&e))
            />
            <button
                type="button"
                data-role="grade-look-save"
                title=SAVE_TITLE
                disabled=move || g.busy.get() || name.with(|n| n.trim().is_empty())
                on:click=save
            >
                {SAVE_TEXT}
            </button>
            <button
                type="button"
                data-role="grade-look-delete"
                title=DELETE_TITLE
                disabled=move || g.busy.get() || !own()
                on:click=delete
            >
                {DELETE_TEXT}
            </button>
        </div>
        <ul class="glog" data-role="grade-log" tabindex="0" aria-label="Čo automatika zmenila">{log}</ul>
    }
}
