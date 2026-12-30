//! The editor over the picture on the page `/view` (shading#82), after vswitcher's mockup
//! `shading-view-v3`: a click on a field opens its settings beside it.

use std::sync::Arc;

use bkshading_proto::view::{ViewCommand, ViewState, DIVISIONS};
use leptos::prelude::*;

use super::layout_io::Editor;
use crate::behave::view_layout::{
    area_of, area_title, caption, cells, false_color_name, field_of, field_title,
    is_without_signal, menu_style, source_name, Place,
};

/// The fields to click on. `bare` = there is no picture, so they show their names themselves.
#[component]
pub fn Fields(editor: Editor, #[prop(into)] bare: Signal<bool>) -> impl IntoView {
    let all = Memo::new(move |_| {
        let state = editor.state.read();
        state.as_ref().map(|s| cells(&s.layout)).unwrap_or_default()
    });
    let words = move |of: fn(&ViewState, Place) -> String, place| {
        let state = editor.state.read();
        state.as_ref().map(|s| of(s, place)).unwrap_or_default()
    };
    view! {
        <For each=move || all.get() key=|cell| cell.clone() let:cell>
            <button
                type="button"
                class="view-field"
                style=cell.style
                data-testid="view-field"
                data-place=format!("{}.{}", cell.place.area, cell.place.field)
                aria-pressed=move || (editor.chosen.get() == Some(cell.place)).to_string()
                aria-label=move || words(field_title, cell.place)
                on:click=move |_| editor.choose(Some(cell.place))
            >
                <Show when=move || bare.get()>
                    <span>{move || words(caption, cell.place)}</span>
                </Show>
            </button>
        </For>
    }
}

/// One choice. `active` = the confirmed layout has it. Both closures own what they need: they can run
/// once more when the settings are gone, and a `StoredValue` of the settings is gone with them (#124).
fn choice(
    editor: Editor,
    label: impl IntoView + 'static,
    command: impl Fn(Place) -> ViewCommand + Clone + Send + Sync + 'static,
    active: impl Fn(&ViewState, Place) -> bool + Clone + Send + Sync + 'static,
) -> impl IntoView {
    let is_active = move || {
        let state = editor.state.read();
        let place = editor.chosen.get();
        state.as_ref().zip(place).is_some_and(|(s, p)| active(s, p))
    };
    let pressed = is_active.clone();
    let asked = command.clone();
    let is_busy = move || {
        let place = editor.chosen.get();
        let busy = editor.busy.read();
        place.is_some_and(|p| busy.as_ref() == Some(&asked(p)))
    };
    view! {
        <button
            type="button"
            aria-pressed=move || pressed().to_string()
            aria-busy=move || is_busy().to_string()
            aria-disabled=move || editor.busy.with(Option::is_some).to_string()
            on:click=move |_| {
                if let Some(place) = editor.chosen.get_untracked().filter(|_| !untrack(&is_active)) {
                    editor.send(place, command(place));
                }
            }
        >
            {label}
        </button>
    }
}

fn divisions(editor: Editor) -> impl IntoView {
    let one = move |side: u32| {
        choice(
            editor,
            format!("{side} × {side}"),
            move |place| ViewCommand::Divide {
                area: place.area,
                cols: side,
                rows: side,
            },
            move |state, place| {
                area_of(state, place).is_some_and(|a| (a.cols, a.rows) == (side, side))
            },
        )
    };
    view! {
        <small>"Rozdelenie"</small>
        <div class="view-choices" role="group" aria-label="Rozdelenie" data-testid="view-divide">
            {DIVISIONS.map(one).collect_view()}
        </div>
    }
}

fn sources(editor: Editor) -> impl IntoView {
    // what a button of a source shows: its id, name, and whether nothing comes from it
    let offered = Memo::new(move |_| {
        let state = editor.state.read();
        let Some(state) = state.as_ref() else {
            return Vec::new();
        };
        let button = |id: &str| {
            let name = source_name(state, id);
            (id.to_owned(), name, is_without_signal(state, id))
        };
        state.choices().into_iter().map(button).collect()
    });
    // the field can show what this page does not offer, because something else has set it
    let foreign = Memo::new(move |_| {
        let state = editor.state.read();
        let state = state.as_ref()?;
        let source = field_of(state, editor.chosen.get()?)?.source.as_deref()?;
        (!state.choices().contains(&source)).then(|| source_name(state, source))
    });
    view! {
        <small>"Čo ukazuje"</small>
        <div class="view-choices" role="group" aria-label="Čo ukazuje" data-testid="view-source">
            <For each=move || offered.get() key=|button| button.clone() let:button>
                {
                    let (id, name, dark) = button;
                    let id: Arc<str> = id.into();
                    let own = id.clone();
                    let label = view! {
                        <span class:view-dark=dark title=dark.then_some("bez signálu")>{name}</span>
                    };
                    choice(
                        editor,
                        label,
                        move |place| ViewCommand::Field {
                            area: place.area,
                            field: place.field,
                            source: own.to_string(),
                        },
                        move |state, place| {
                            let source = field_of(state, place).and_then(|f| f.source.as_ref());
                            source.is_some_and(|s| **s == *id)
                        },
                    )
                }
            </For>
            {move || foreign.get().map(|name| view! { <span class="view-foreign">{name}</span> })}
        </div>
    }
}

fn false_colors(editor: Editor, is_whole: bool) -> impl IntoView {
    // the own LUTs of vswitcher come and go while the settings are open
    let offered = Memo::new(move |_| {
        let state = editor.state.read();
        let Some(state) = state.as_ref() else {
            return Vec::new();
        };
        let named = |which| (false_color_name(state, &which), which);
        state.false_colors().into_iter().map(named).collect()
    });
    // the field can have what this page does not offer
    let foreign = Memo::new(move |_| {
        let state = editor.state.read();
        let state = state.as_ref()?;
        let which = &field_of(state, editor.chosen.get()?)?.false_color;
        (!state.false_colors().contains(which)).then(|| false_color_name(state, which))
    });
    view! {
        <small>{if is_whole { "False color" } else { "False color v tomto políčku" }}</small>
        <div class="view-choices" role="group" aria-label="False color" data-testid="view-false-color">
            <For each=move || offered.get() key=|button| button.clone().0 + button.1.word() let:button>
                {
                    let (name, which) = button;
                    let own = which.clone();
                    choice(
                        editor,
                        name,
                        move |place| ViewCommand::FalseColor {
                            area: place.area,
                            field: place.field,
                            false_color: own.clone(),
                        },
                        move |state, place| {
                            field_of(state, place).is_some_and(|f| f.false_color == which)
                        },
                    )
                }
            </For>
            {move || foreign.get().map(|name| view! { <span class="view-foreign">{name}</span> })}
        </div>
    }
}

/// Why the last change was not done.
pub fn failure(editor: Editor) -> impl IntoView {
    move || {
        editor.failure.get().map(|(text, detail)| {
            view! { <p class="view-failure" role="alert" title=detail data-testid="view-failure">{text}</p> }
        })
    }
}

/// What the settings are open for: they are made anew only when this changes.
#[derive(Clone, PartialEq)]
struct Open {
    area: usize,
    is_upper: bool,
    is_whole: bool,
    title: String,
    style: String,
}

/// The settings of the chosen field.
#[component]
pub fn Settings(editor: Editor) -> impl IntoView {
    let open = Memo::new(move |_| {
        let state = editor.state.read();
        let state = state.as_ref()?;
        let place = editor.chosen.get()?;
        let area = area_of(state, place)?;
        Some(Open {
            area: place.area,
            is_upper: state.layout.is_upper(area),
            is_whole: state.layout.is_whole(area),
            title: area_title(&state.layout, area),
            style: menu_style(&state.layout, area),
        })
    });
    let settings = move |open: Open| {
        let picture = if open.is_upper {
            view! { <small>"Obraz sa prepína na Stream Decku."</small> }.into_any()
        } else {
            view! {
                {(!open.is_whole).then(|| divisions(editor))}
                {sources(editor)}
            }
            .into_any()
        };
        view! {
            <div class="view-beside" style=open.style>
                <section class="view-menu" role="dialog" aria-label=open.title.clone() data-testid="view-menu">
                    <button
                        type="button"
                        class="view-close"
                        aria-label="Zavrieť"
                        title="Zavrieť (Esc)"
                        data-testid="view-close"
                        on:click=move |_| editor.choose(None)
                    >
                        "×"
                    </button>
                    <b>{open.title.clone()}</b>
                    {picture}
                    {false_colors(editor, open.is_whole)}
                    {failure(editor)}
                </section>
            </div>
        }
    };
    move || open.get().map(settings)
}
