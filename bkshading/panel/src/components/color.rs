//! The colour wheels of one camera (shading#83): a sheet docked at the bottom, so the cards and
//! their pictures stay visible above it. Four wheels (balance) each with a luma slider and a reset,
//! contrast, saturation and hue, and the line that says when the codec keeps the colours out of the
//! picture. The rules are `behave::color`, the writes `store::color_io`.

use bkshading_proto::color::{ColorState, Wheel, WheelKind};
use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::behave::color::{
    balance_text, codec_notice, drag, in_program, key_move, luma_set, luma_span, not_taken, number,
    percent, point_place, reset_all, switch_refusal, wheel_name, wheel_reset, wheel_title,
    CodecNotice, Knob, LUMA_TITLE, RESET_ALL_TEXT, RESET_TITLE, SWITCH_CONFIRM, SWITCH_IN_PGM,
    SWITCH_NO, SWITCH_RUNS, SWITCH_TEXT, SWITCH_YES,
};
use crate::store::{color_io, Store};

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
    let write = move |set| {
        if now.with_untracked(Option::is_some) {
            store.write_color(&id.get_value(), &set);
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
    let trouble = move || {
        store
            .color_failure(&id.get_value())
            .or_else(|| cam.with(|c| c.as_ref().and_then(not_taken)))
    };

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
                <span class="ctrouble" data-role="colors-trouble" role="status">{move || trouble().unwrap_or_default()}</span>
                <button
                    type="button"
                    data-role="color-reset-all"
                    disabled=off
                    on:click=move |_| write(reset_all())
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
                            <label class="knob">
                                <span class="klab">{k.label()}</span>
                                <Slider
                                    role=k.role().to_string()
                                    label=k.label().to_string()
                                    range=k.range()
                                    neutral=k.neutral()
                                    value=value
                                    off=off
                                    on_value=Callback::new(move |v| write(k.set(v)))
                                />
                            </label>
                        }
                    })
                    .collect_view()}
            </div>
        </section>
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
        focus("[data-role=\"colors\"]");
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
    write: Callback<bkshading_proto::color::ColorSet>,
) -> impl IntoView {
    use bkshading_proto::color::ColorSet;
    let grab = StoredValue::new(None::<Grab>);
    let dead = Signal::derive(move || off.get() || value.with(Option::is_none));
    let wheel = move || value.get().unwrap_or(Wheel::all(kind.neutral()));
    let on_down = move |e: ev::PointerEvent| {
        if dead.get_untracked() || !e.is_primary() || e.button() != 0 {
            return;
        }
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

    view! {
        <div class="wheelbox" class:dead=dead data-wheel=key>
            <div class="whead">
                <span class="wname" title=wheel_title(kind)>{wheel_name(kind)}</span>
                <button
                    type="button"
                    data-role=format!("color-{key}-reset")
                    title=RESET_TITLE
                    aria-label=format!("{RESET_TITLE} {}", wheel_name(kind))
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
            <span class="wrgb" data-role=format!("color-{key}-rgb")>{move || balance_text(&wheel())}</span>
            <label class="knob" title=LUMA_TITLE>
                <span class="klab">{LUMA_TITLE}</span>
                <Slider
                    role=format!("color-{key}-luma")
                    label=format!("{} {LUMA_TITLE}", wheel_name(kind))
                    range=luma_span(kind)
                    neutral=kind.neutral()
                    value=Memo::new(move |_| value.get().map(|w| w.luma))
                    off=off
                    on_value=Callback::new(move |v| write.run(luma_set(kind, v)))
                />
            </label>
        </div>
    }
}

/// A slider that writes while it moves, with its value beside it.
#[component]
fn Slider(
    role: String,
    label: String,
    range: (f64, f64),
    neutral: f64,
    value: Memo<Option<f64>>,
    off: Signal<bool>,
    on_value: Callback<f64>,
) -> impl IntoView {
    let v = move || value.get().unwrap_or(neutral);
    let value_role = format!("{role}-val");
    view! {
        <input
            type="range"
            data-role=role
            aria-label=label
            min=range.0
            max=range.1
            step="0.01"
            disabled=move || off.get() || value.with(Option::is_none)
            prop:value=move || v().to_string()
            style=("--p", move || format!("{:.2}%", percent(v(), range)))
            on:input=move |e| {
                if let Some(el) = e
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok())
                {
                    on_value.run(el.value_as_number());
                }
            }
        />
        <span class="kval" data-role=value_role>{move || number(v())}</span>
    }
}
