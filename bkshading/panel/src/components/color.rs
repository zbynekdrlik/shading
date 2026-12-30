//! The colour wheels of one camera (shading#83): a sheet docked at the bottom, so the cards and
//! their pictures stay visible above it. Four wheels (balance) each with a luma slider and a reset,
//! contrast, saturation and hue, every number a field to type in, and the line that says when the
//! codec keeps the colours out of the picture. The rules are `behave::color`, the writes
//! `store::color_io`.

use bkshading_proto::color::{ColorSet, ColorState, Wheel, WheelKind};
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::behave::color::{
    balance_text, codec_notice, drag, give_button, given_text, in_program, key_move, keyboard,
    luma_set, luma_span, not_taken, number, percent, point_place, range_text, reset_all, stepped,
    switch_refusal, wheel_name, wheel_reset, wheel_steps, wheel_title, CodecNotice, Draft, Entry,
    Knob, Part, Undo, GIVE_BACK_TITLE, GIVE_TEXT, GIVE_TITLE, KNOB_STEP, LUMA_TITLE, RANGE_MS,
    RESET_ALL_TEXT, RESET_ALL_TITLE, RESET_LUMA_TITLE, RESET_TITLE, RESET_WHEEL_TITLE,
    SWITCH_CONFIRM, SWITCH_IN_PGM, SWITCH_NO, SWITCH_RUNS, SWITCH_TEXT, SWITCH_YES, UNDO_TEXT,
    UNDO_TITLE,
};
use crate::store::{color_io, net, Store};

/// The sheet of the camera whose "Farby" was pressed, or nothing.
#[component]
pub fn ColorWheels() -> impl IntoView {
    let store = expect_context::<Store>();
    // A camera that left the config takes its sheet with it.
    let open = Memo::new(move |_| {
        store
            .color_for
            .get()
            .filter(|id| store.camera(id).is_some())
    });
    move || open.get().map(|id| view! { <Sheet id=id /> })
}

#[component]
fn Sheet(id: String) -> impl IntoView {
    let store = expect_context::<Store>();
    let id = StoredValue::new(id);
    let cam = Memo::new(move |_| store.camera(&id.get_value()));
    // `None` while the camera reports no colours (offline): the controls are off, the last values
    // stay on them.
    let now = Memo::new(move |_| cam.with(|c| c.as_ref().and_then(|c| store.shown_color(c))));
    let shown =
        Memo::new(move |last: Option<&ColorState>| now.get().or(last.copied()).unwrap_or_default());
    let off = Signal::derive(move || now.with(Option::is_none));
    let undo = RwSignal::new(None::<Undo>);
    let typing = Typing(StoredValue::new(None));
    provide_context(typing);
    let send = move |set| {
        if now.with_untracked(Option::is_some) {
            store.write_color(&id.get_value(), &set);
        }
    };
    // Any other change ends the step back.
    let write = move |set| {
        undo.set(None);
        send(set);
    };
    let reset = move |_| {
        let before = Undo::after_reset(undo.get_untracked(), &shown.get_untracked());
        send(reset_all());
        undo.set(before);
    };
    let step_back = move |_| {
        if let Some(u) = undo.get_untracked() {
            send(u.look);
            undo.set(Some(Undo { pressed: true, ..u }));
            // The pressed button hides: the focus stays in the sheet.
            focus(SHEET);
        }
    };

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
            "[data-role=\"camera-block\"][data-id=\"{me}\"] [data-role=\"color-open\"]"
        ));
        store.color_for.set(None);
    };
    let label = move || cam.with(|c| c.as_ref().map(|c| c.label.clone()).unwrap_or_default());
    let trouble = Memo::new(move |_| {
        store
            .color_failure(&id.get_value())
            .or_else(|| cam.with(|c| c.as_ref().and_then(not_taken)))
    });
    Effect::new(move |_| {
        let failed = trouble.with(Option::is_some);
        let Some(u) = undo.get() else { return };
        if !shown.with(|c| u.stands(c)) {
            undo.set(None);
        } else if shown.with(|c| u.missed(c, failed)) {
            // The look did not get back to the camera: offer it again.
            undo.set(Some(Undo {
                pressed: false,
                ..u
            }));
        }
    });
    // A tap on a control leaves the field that is being typed in, also where the browser keeps the
    // focus in it (iPhone): a button must not act before the typed value is written.
    let leave = window_event_listener(ev::pointerdown, |e| leave_field(e.target()));
    on_cleanup(move || leave.remove());

    view! {
        <section
            node_ref=sheet
            class="colors"
            role="dialog"
            tabindex="-1"
            data-role="colors"
            data-usage-camera=""
            data-id=move || id.get_value()
            aria-labelledby="colors-title"
            on:keydown=move |e: ev::KeyboardEvent| if e.key() == "Escape" { close() }
        >
            <div class="chead">
                <h2 id="colors-title">
                    "Farby · "<span data-role="colors-camera">{label}</span>
                </h2>
                <span class="ctrouble" data-role="colors-trouble" role="status">{move || trouble.get().unwrap_or_default()}</span>
                <button
                    type="button"
                    class="undo"
                    class:gone=move || undo.get().is_none_or(|u| u.pressed)
                    data-role="color-undo"
                    title=UNDO_TITLE
                    disabled=off
                    // Before the field is left: a number begun after the reset must not be
                    // written now, it would end the step back.
                    on:pointerdown=move |_| typing.discard()
                    on:click=step_back
                >
                    {UNDO_TEXT}
                </button>
                <button
                    type="button"
                    data-role="color-reset-all"
                    title=RESET_ALL_TITLE
                    disabled=off
                    on:click=reset
                >
                    {RESET_ALL_TEXT}
                </button>
                <button type="button" data-role="colors-close" on:click=move |_| close()>"Zavrieť"</button>
            </div>
            <Codec id=id cam=cam now=now />
            <div class="wheels">
                {WheelKind::ALL
                    .map(|kind| {
                        let value = Memo::new(move |_| shown.with(|c| c.wheel(kind)));
                        view! { <WheelControl kind=kind value=value off=off write=Callback::new(write) /> }
                    })
                    .collect_view()}
            </div>
            <div class="knobs">
                {Knob::ALL
                    .map(|k| {
                        let value = Memo::new(move |_| shown.with(|c| k.value(c)));
                        view! {
                            <div class="knob">
                                <span class="klab">{k.label()}</span>
                                <Slider
                                    role=k.role().to_string()
                                    label=k.label().to_string()
                                    span=k.range()
                                    range=k.range()
                                    neutral=k.neutral()
                                    step=KNOB_STEP
                                    value=value
                                    off=off
                                    on_value=Callback::new(move |v| write(k.set(v)))
                                />
                                <button
                                    type="button"
                                    class="back"
                                    data-role=format!("{}-reset", k.role())
                                    title=RESET_TITLE
                                    aria-label=format!("{RESET_TITLE} {}", k.label())
                                    disabled=off
                                    on:click=move |_| write(k.reset())
                                >
                                    "↺"
                                </button>
                            </div>
                        }
                    })
                    .collect_view()}
            </div>
            <Give id=id now=now />
        </section>
    }
}

/// The colours given to another camera, with its own from before for one step back.
#[derive(Clone, PartialEq)]
struct Given {
    to: String,
    before: ColorSet,
    back: bool,
}

/// The line that gives this camera's colours to another one (shading#146).
#[component]
fn Give(id: StoredValue<String>, now: Memo<Option<ColorState>>) -> impl IntoView {
    let store = expect_context::<Store>();
    let given = RwSignal::new(None::<Given>);
    let targets = Memo::new(move |_| {
        store.cameras.with(|cams| {
            cams.iter()
                .filter(|c| c.id != id.get_value() && can_take(c))
                .map(|c| (c.id.clone(), give_button(c)))
                .collect::<Vec<_>>()
        })
    });
    let give = move |to: String| {
        let look = now.get_untracked().as_ref().and_then(ColorSet::of_state);
        let own = store
            .camera(&to)
            .and_then(|c| untrack(|| store.shown_color(&c)))
            .as_ref()
            .and_then(ColorSet::of_state);
        if let (Some(look), Some(own)) = (look, own) {
            store.write_color(&to, &look);
            // A second press on the same camera keeps its colours from before the first one.
            let before = given
                .get_untracked()
                .filter(|g| g.to == to && !g.back)
                .map_or(own, |g| g.before);
            given.set(Some(Given {
                to,
                before,
                back: false,
            }));
        }
    };
    let step_back = move |_| {
        if let Some(g) = given.get_untracked() {
            store.write_color(&g.to, &g.before);
            given.set(Some(Given { back: true, ..g }));
            // The pressed button hides: the focus stays in the sheet.
            focus(SHEET);
        }
    };
    let text = move || {
        given.get().map(|g| {
            let label = store.camera(&g.to).map_or(g.to.clone(), |c| c.label);
            given_text(&label, g.back, store.color_failure(&g.to))
        })
    };
    view! {
        <div class="give" hidden=move || targets.with(Vec::is_empty) title=GIVE_TITLE>
            <span class="klab">{GIVE_TEXT}</span>
            <For each=move || targets.get() key=|t| t.clone() let:t>
                {
                    let (to, text) = t;
                    let role = format!("color-give-{to}");
                    view! {
                        <button
                            type="button"
                            data-role=role
                            disabled=move || now.with(Option::is_none)
                            on:click=move |_| give(to.clone())
                        >
                            {text}
                        </button>
                    }
                }
            </For>
            <span class="gsaid" data-role="color-given" role="status">{text}</span>
            <button
                type="button"
                class:gone=move || given.with(|g| g.as_ref().is_none_or(|g| g.back))
                data-role="color-give-back"
                title=GIVE_BACK_TITLE
                on:click=step_back
            >
                {UNDO_TEXT}
            </button>
        </div>
    }
}

/// Whether `cam` reports colours now, so that it can take others.
fn can_take(cam: &bkshading_proto::wire::CameraView) -> bool {
    bkshading_proto::preset::controllable(cam)
        && cam.state.as_ref().is_some_and(|s| s.color.is_some())
}

/// The field somebody is in, for the one control that must not write it.
#[derive(Clone, Copy)]
struct Typing(StoredValue<Option<RwSignal<Option<Draft>>>>);

impl Typing {
    fn discard(self) {
        if let Some(draft) = self.0.get_value() {
            draft.set(None);
        }
    }
}

const SHEET: &str = "[data-role=\"colors\"]";

/// Takes the focus out of the number field being typed in (which writes it), unless `target` is
/// that field or no control at all.
fn leave_field(target: Option<web_sys::EventTarget>) {
    let Some(field) = document()
        .active_element()
        .filter(|a| a.class_list().contains("num"))
        .and_then(|a| a.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    let pressed = target
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .and_then(|t| t.closest("button, input, .wheel").ok().flatten());
    if pressed.is_some_and(|p| !p.is_same_node(Some(&field))) {
        let _ = field.blur();
    }
}

/// Moves the keyboard focus to the element `selector` finds, without scrolling to it.
pub(super) fn focus(selector: &str) {
    let found = document().query_selector(selector).ok().flatten();
    if let Some(el) = found.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok()) {
        let calm = web_sys::FocusOptions::new();
        calm.set_prevent_scroll(true);
        let _ = el.focus_with_options(&calm);
    }
}

/// The line about the codec, with the switch to Blackmagic RAW and its confirmation. The style
/// reserves the place of its longest text, so nothing under it moves.
#[component]
fn Codec(
    id: StoredValue<String>,
    cam: Memo<Option<bkshading_proto::wire::CameraView>>,
    now: Memo<Option<ColorState>>,
) -> impl IntoView {
    let asking = RwSignal::new(false);
    let running = RwSignal::new(false);
    let answer = RwSignal::new(None::<&'static str>);
    let notice = Memo::new(move |_| now.with(|c| codec_notice(c.as_ref())));
    let pgm = Memo::new(move |_| cam.with(|c| c.as_ref().is_some_and(in_program)));
    // The question and the answer belong to the codec state they were given in.
    Effect::new(move |before: Option<CodecNotice>| {
        let now = notice.get();
        if now != CodecNotice::NotRaw || pgm.get() {
            asking.set(false);
        }
        if before.is_some_and(|b| b != now) {
            answer.set(None);
        }
        now
    });
    let ask = move |on: bool| {
        asking.set(on);
        answer.set(None);
        // The pressed button hides: the focus stays in the sheet, so Escape still closes it.
        focus(SHEET);
    };
    let switch = move |_| {
        ask(false);
        running.set(true);
        spawn_local(async move {
            let got = color_io::switch_to_raw(&id.get_value()).await;
            // The sheet may be closed by now.
            running.try_set(false);
            if !got.as_ref().is_some_and(|a| a.ok) {
                answer.try_set(Some(switch_refusal(got.and_then(|a| a.refusal))));
            }
        });
    };
    let text = move || {
        if running.get() {
            SWITCH_RUNS
        } else if asking.get() {
            SWITCH_CONFIRM
        } else if let Some(why) = answer.get() {
            why
        } else {
            notice.get().text()
        }
    };
    let offer = move || notice.get() == CodecNotice::NotRaw && !running.get();

    view! {
        <div class="codec" class:quiet=move || text().is_empty()>
            <span data-role="codec-notice" role="status">{text}</span>
            <button
                type="button"
                data-role="codec-switch"
                hidden=move || !offer() || asking.get()
                disabled=pgm
                title=move || if pgm.get() { SWITCH_IN_PGM } else { "" }
                on:click=move |_| ask(true)
            >
                {SWITCH_TEXT}
            </button>
            <button
                type="button"
                class="yes"
                data-role="codec-switch-yes"
                hidden=move || !offer() || !asking.get()
                on:click=switch
            >
                {SWITCH_YES}
            </button>
            <button
                type="button"
                data-role="codec-switch-no"
                hidden=move || !offer() || !asking.get()
                on:click=move |_| ask(false)
            >
                {SWITCH_NO}
            </button>
        </div>
    }
}

/// A drag under way: its pointer, where it began, the wheel's radius on screen, and the values it
/// started from.
#[derive(Clone, Copy)]
struct Grab {
    pointer: i32,
    x: f64,
    y: f64,
    radius: f64,
    from: Wheel,
    moved: bool,
}

/// One wheel. A drag moves the point by the hand's own movement (a touch alone changes nothing).
#[component]
fn WheelControl(
    kind: WheelKind,
    value: Memo<Option<Wheel>>,
    off: Signal<bool>,
    write: Callback<ColorSet>,
) -> impl IntoView {
    let grab = StoredValue::new(None::<Grab>);
    let dead = Signal::derive(move || off.get() || value.with(Option::is_none));
    let wheel = move || value.get().unwrap_or(Wheel::all(kind.neutral()));
    let on_down = move |e: ev::PointerEvent| {
        if dead.get_untracked() || !e.is_primary() || e.button() != 0 {
            return;
        }
        // Before the drag's start is read: a typed value belongs to it.
        leave_field(e.target());
        let (Some(from), Some(el)) = (
            value.get_untracked(),
            e.current_target()
                .and_then(|t| t.dyn_into::<web_sys::Element>().ok()),
        ) else {
            return;
        };
        let _ = el.set_pointer_capture(e.pointer_id());
        let radius = (el.get_bounding_client_rect().width() / 2.0).max(1.0);
        grab.set_value(Some(Grab {
            pointer: e.pointer_id(),
            x: f64::from(e.client_x()),
            y: f64::from(e.client_y()),
            radius,
            from,
            moved: false,
        }));
    };
    let on_move = move |e: ev::PointerEvent| {
        let Some(g) = grab.get_value().filter(|g| g.pointer == e.pointer_id()) else {
            return;
        };
        let dx = (f64::from(e.client_x()) - g.x) / g.radius;
        let dy = (f64::from(e.client_y()) - g.y) / g.radius;
        // A touch may send a move of nothing; back at the start of a real drag is a write.
        if !g.moved && dx == 0.0 && dy == 0.0 {
            return;
        }
        grab.set_value(Some(Grab { moved: true, ..g }));
        write.run(ColorSet::of_wheel(kind, drag(kind, &g.from, dx, dy)));
    };
    let on_end = move |_: ev::PointerEvent| grab.set_value(None);
    let on_key = move |e: ev::KeyboardEvent| {
        let Some((dx, dy)) = key_move(&e.key()).filter(|_| !dead.get_untracked()) else {
            return;
        };
        e.prevent_default();
        if let Some(from) = value.get_untracked() {
            write.run(ColorSet::of_wheel(kind, drag(kind, &from, dx, dy)));
        }
    };
    let place = Memo::new(move |_| point_place(kind, &wheel()));
    let key = kind.key();
    let (part_step, luma_step) = wheel_steps(kind);

    view! {
        <div class="wheelbox" class:dead=dead data-wheel=key>
            <div class="whead">
                <span class="wname" title=wheel_title(kind)>{wheel_name(kind)}</span>
                <button
                    type="button"
                    data-role=format!("color-{key}-reset")
                    title=RESET_WHEEL_TITLE
                    aria-label=format!("{RESET_WHEEL_TITLE} {}", wheel_name(kind))
                    disabled=dead
                    on:click=move |_| write.run(wheel_reset(kind))
                >
                    "↺"
                </button>
            </div>
            <div
                class="wheel"
                role="slider"
                tabindex="0"
                data-usage=""
                data-role=format!("color-{key}-wheel")
                aria-label=wheel_title(kind)
                aria-disabled=move || dead.get().to_string()
                aria-valuenow=move || format!("{:.0}", place.get().0)
                aria-valuetext=move || balance_text(&wheel())
                on:pointerdown=on_down
                on:pointermove=on_move
                on:pointerup=on_end
                on:pointercancel=on_end
                on:lostpointercapture=on_end
                on:keydown=on_key
            >
                <span
                    class="point"
                    data-role=format!("color-{key}-point")
                    style:left=move || format!("{:.2}%", place.get().0)
                    style:top=move || format!("{:.2}%", place.get().1)
                ></span>
            </div>
            <div class="wrgb">
                {Part::ALL
                    .map(|p| {
                        view! {
                            <span class="part">
                                <span class="letter" aria-hidden="true">{p.letter()}</span>
                                <Stepped
                                    role=format!("color-{key}-{}", p.key())
                                    label=format!("{} {}", wheel_name(kind), p.name())
                                    range=kind.range()
                                    neutral=kind.neutral()
                                    step=part_step
                                    value=Memo::new(move |_| value.get().map(|w| p.value(&w)))
                                    off=off
                                    on_value=Callback::new(move |v| write.run(p.set(kind, v)))
                                />
                            </span>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="knob" title=LUMA_TITLE>
                <span class="klab">{LUMA_TITLE}</span>
                <Slider
                    role=format!("color-{key}-luma")
                    label=format!("{} {LUMA_TITLE}", wheel_name(kind))
                    span=luma_span(kind)
                    range=kind.range()
                    neutral=kind.neutral()
                    step=luma_step
                    value=Memo::new(move |_| value.get().map(|w| w.luma))
                    off=off
                    on_value=Callback::new(move |v| write.run(luma_set(kind, v)))
                />
                <button
                    type="button"
                    class="back"
                    data-role=format!("color-{key}-luma-reset")
                    title=RESET_LUMA_TITLE
                    aria-label=format!("{RESET_LUMA_TITLE} {}", wheel_name(kind))
                    disabled=dead
                    on:click=move |_| write.run(luma_set(kind, kind.neutral()))
                >
                    "↺"
                </button>
            </div>
        </div>
    }
}

/// A number field between a minus and a plus: one press is one `step` from the shown value, which
/// already holds the presses before it (shading#147).
#[component]
fn Stepped(
    role: String,
    /// The buttons' roles are `<name>-dec` and `<name>-inc`; the field's own role by default.
    #[prop(optional)]
    name: Option<String>,
    label: String,
    range: (f64, f64),
    neutral: f64,
    step: f64,
    value: Memo<Option<f64>>,
    off: Signal<bool>,
    on_value: Callback<f64>,
) -> impl IntoView {
    let name = name.unwrap_or_else(|| role.clone());
    let button = |dir: f64| {
        let (end, sign, word) = if dir < 0.0 {
            ("dec", "−", "o krok nižšie")
        } else {
            ("inc", "+", "o krok vyššie")
        };
        let press = move |_| {
            let to = value.get_untracked();
            if let Some(to) = to.and_then(|v| stepped(v, dir, step, range)) {
                on_value.run(to);
            }
        };
        view! {
            <button
                type="button"
                class="pm"
                data-role=format!("{name}-{end}")
                aria-label=format!("{label} {word}")
                disabled=move || off.get() || value.with(Option::is_none)
                on:click=press
            >
                {sign}
            </button>
        }
    };
    let (minus, plus) = (button(-1.0), button(1.0));
    view! {
        <span class="stepped">
            {minus}
            <NumberField role=role label=label range=range neutral=neutral value=value off=off on_value=on_value />
            {plus}
        </span>
    }
}

/// A slider that writes while it moves, with its value as a field beside it. The field takes the
/// camera's whole `range`, the slider only its `span`.
#[component]
fn Slider(
    role: String,
    label: String,
    span: (f64, f64),
    range: (f64, f64),
    neutral: f64,
    step: f64,
    value: Memo<Option<f64>>,
    off: Signal<bool>,
    on_value: Callback<f64>,
) -> impl IntoView {
    let v = move || value.get().unwrap_or(neutral);
    let value_role = format!("{role}-val");
    let name = role.clone();
    view! {
        <input
            type="range"
            data-role=role
            aria-label=label.clone()
            min=span.0
            max=span.1
            step="0.01"
            disabled=move || off.get() || value.with(Option::is_none)
            prop:value=move || v().to_string()
            style=("--p", move || format!("{:.2}%", percent(v(), span)))
            on:input=move |e| {
                if let Some(el) = input_of(e.target()) {
                    on_value.run(el.value_as_number());
                }
            }
        />
        <Stepped
            role=value_role
            name=name
            label=label
            range=range
            neutral=neutral
            step=step
            value=value
            off=off
            on_value=on_value
        />
    }
}

fn input_of(target: Option<web_sys::EventTarget>) -> Option<web_sys::HtmlInputElement> {
    target?.dyn_into().ok()
}

/// A shown number that can be typed over: Enter or leaving the field writes it, Escape puts the old
/// one back. While somebody is in it the camera's values do not change its text. Text it does not
/// take writes nothing and names the range over the field.
#[component]
fn NumberField(
    role: String,
    label: String,
    range: (f64, f64),
    neutral: f64,
    value: Memo<Option<f64>>,
    off: Signal<bool>,
    on_value: Callback<f64>,
) -> impl IntoView {
    let store = expect_context::<Store>();
    let typing = expect_context::<Typing>();
    let draft = RwSignal::new(None::<Draft>);
    // The first click of a visit selects the old number too: Safari drops the focus's selection.
    let fresh = StoredValue::new(false);
    // Until when the range is named.
    let refused = RwSignal::new(None::<f64>);
    let dead = Signal::derive(move || off.get() || value.with(Option::is_none));
    let shown = move || number(value.get().unwrap_or(neutral));
    let text = move || draft.get().map_or_else(shown, |d| d.text);
    let wrong = Memo::new(move |_| refused.get().is_some_and(|until| store.now.get() < until));
    // A field that is switched off may keep the focus without an event.
    Effect::new(move |_| {
        if dead.get() {
            draft.set(None);
            refused.set(None);
        }
    });
    // Leaving also happens when the sheet is taken away, after its signals are gone.
    let take = move || draft.try_update(Option::take).flatten();
    let on_blur = move |_: ev::FocusEvent| match take().map(|d| d.entry(range)) {
        Some(Entry::Write(v)) => {
            refused.set(None);
            on_value.run(v);
        }
        Some(Entry::Refused) => refused.set(Some(net::now_ms() + RANGE_MS)),
        Some(Entry::Nothing) => refused.set(None),
        // Escape, "Vrátiť" or a camera gone offline took the text away before.
        None => {
            refused.try_set(None);
        }
    };
    let on_key = move |e: ev::KeyboardEvent| match e.key().as_str() {
        "Enter" => {
            let entry = draft.with_untracked(|d| d.as_ref().map(|d| d.entry(range)));
            if entry == Some(Entry::Refused) {
                refused.set(Some(f64::INFINITY));
            } else {
                // Leaving writes it, and a phone's keyboard goes away.
                focus(SHEET);
            }
        }
        "Escape" => {
            // The sheet stays open.
            e.stop_propagation();
            draft.set(None);
            refused.set(None);
            focus(SHEET);
        }
        _ => {}
    };
    let message_role = format!("{role}-range");

    view! {
        <input
            type="text"
            class="num"
            class:wrong=wrong
            inputmode=keyboard(range)
            enterkeyhint="done"
            autocomplete="off"
            data-role=role
            aria-label=label
            aria-describedby=message_role.clone()
            aria-invalid=move || wrong.get().to_string()
            disabled=dead
            prop:value=text
            on:focus=move |e: ev::FocusEvent| {
                refused.set(None);
                typing.0.set_value(Some(draft));
                fresh.set_value(true);
                draft
                    .set(
                        Some(Draft {
                            text: untrack(shown),
                            touched: false,
                        }),
                    );
                if let Some(el) = input_of(e.target()) {
                    el.select();
                }
            }
            on:input=move |e| {
                if let Some(el) = input_of(e.target()) {
                    refused.set(None);
                    fresh.set_value(false);
                    draft
                        .set(
                            Some(Draft {
                                text: el.value(),
                                touched: true,
                            }),
                        );
                }
            }
            on:click=move |e| {
                if fresh.get_value() {
                    fresh.set_value(false);
                    if let Some(el) = input_of(e.target()) {
                        el.select();
                    }
                }
            }
            on:blur=on_blur
            on:keydown=on_key
        />
        <span class="range" role="alert" id=message_role.clone() data-role=message_role hidden=move || !wrong.get()>
            {move || wrong.get().then(|| range_text(range))}
        </span>
    }
}
