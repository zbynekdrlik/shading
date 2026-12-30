//! The preset dialog (shading#69): save the cameras' current values under a name, list the
//! venue's presets, recall one onto the selected cameras, all cameras or one camera, delete one;
//! under it one line per camera of the last recall, with a confirm button for a camera whose iris
//! was left out because it is in PGM. Opened from the header's `Presety`.

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use bkshading_proto::preset::Preset;

use crate::behave::presets::{
    confirm_pgm_button, confirm_request, look_option, look_sources, preset_cameras, request,
    result_line, selected_button, Target, LOOK_OWN,
};
use crate::store::{presets_io, Store};

fn label_of(store: Store, id: &str) -> String {
    store
        .camera(id)
        .map(|c| c.label)
        .unwrap_or_else(|| id.to_string())
}

/// One preset's row.
#[component]
fn PresetRow(preset: Preset) -> impl IntoView {
    let store = expect_context::<Store>();
    let name = StoredValue::new(preset.name.clone());
    let armed = RwSignal::new(false);
    let one = RwSignal::new(String::new());
    // Whose colours the three buttons give; empty = each camera its own values.
    let look = RwSignal::new(String::new());
    let sources = look_sources(&preset);
    let no_sources = sources.is_empty();
    let send = move |target: Target| {
        let from = Some(look.get_untracked()).filter(|id| !id.is_empty());
        let req = request(&target, from);
        spawn_local(presets_io::recall(store, name.get_value(), req, false));
    };
    let n_selected = move || store.selected.with(Vec::len);
    let options = move || {
        store
            .camera_ids()
            .into_iter()
            .map(|id| {
                let label = label_of(store, &id);
                view! { <option value=id.clone()>{label}</option> }
            })
            .collect_view()
    };
    view! {
        <li class="preset" data-role="preset-row" data-name=preset.name.clone()>
            <div class="pname">
                <b data-role="preset-label">{preset.name.clone()}</b>
                <span class="pcams">{preset_cameras(&preset)}</span>
            </div>
            <div class="pacts">
                <select
                    class="look"
                    data-role="preset-look"
                    aria-label="Čo preset kamerám dá"
                    hidden=no_sources
                    on:change=move |ev| look.set(event_target_value(&ev))
                    prop:value=move || look.get()
                >
                    <option value="">{LOOK_OWN}</option>
                    {sources
                        .into_iter()
                        .map(|id| {
                            let text = look_option(&label_of(store, &id));
                            view! { <option value=id>{text}</option> }
                        })
                        .collect_view()}
                </select>
                <button
                    type="button"
                    data-role="preset-recall-selected"
                    disabled=move || n_selected() == 0
                    on:click=move |_| {
                        let ids = store.selected.get_untracked();
                        send(Target::Selected(ids));
                    }
                >
                    {move || selected_button(n_selected())}
                </button>
                <button
                    type="button"
                    data-role="preset-recall-all"
                    on:click=move |_| send(Target::All)
                >
                    "Na všetky"
                </button>
                <select
                    data-role="preset-camera"
                    aria-label="Kamera"
                    on:change=move |ev| one.set(event_target_value(&ev))
                    prop:value=move || one.get()
                >
                    <option value="">"kamera…"</option>
                    {options}
                </select>
                <button
                    type="button"
                    data-role="preset-recall-one"
                    disabled=move || one.with(String::is_empty)
                    on:click=move |_| {
                        let id = one.get_untracked();
                        if !id.is_empty() {
                            send(Target::One(id));
                        }
                    }
                >
                    "Na kameru"
                </button>
                <button
                    type="button"
                    class="del"
                    class:armed=move || armed.get()
                    data-role="preset-delete"
                    on:click=move |_| {
                        if armed.get_untracked() {
                            spawn_local(presets_io::delete(store, name.get_value()));
                        } else {
                            armed.set(true);
                        }
                    }
                >
                    {move || if armed.get() { "Naozaj zmazať?" } else { "Zmazať" }}
                </button>
            </div>
        </li>
    }
}

/// The dialog.
#[component]
pub fn Presets() -> impl IntoView {
    let store = expect_context::<Store>();
    let dialog = NodeRef::<html::Dialog>::new();
    let name = RwSignal::new(String::new());

    Effect::new(move |_| {
        let Some(d) = dialog.get() else {
            return;
        };
        match store.presets_open.get() {
            true if !d.open() => {
                if let Err(e) = d.show_modal() {
                    leptos::logging::warn!("[presets] cannot open: {e:?}");
                }
                spawn_local(presets_io::load(store));
            }
            false if d.open() => d.close(),
            _ => {}
        }
    });

    let on_save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        spawn_local(presets_io::save(store, name.get_untracked()));
    };
    let rows = move || store.presets.get();
    let results = move || {
        store.recall.get().map(|ans| {
            let preset = ans.preset.clone();
            ans.results
                .into_iter()
                .map(|r| {
                    let label = label_of(store, &r.id);
                    let line = result_line(&r, &label);
                    let confirm = r.awaits_pgm_confirm().then(|| {
                        let text = confirm_pgm_button(&r, &label);
                        let (id, preset) = (r.id.clone(), preset.clone());
                        view! {
                            <button
                                type="button"
                                class="confirm"
                                data-role="preset-confirm-pgm"
                                on:click=move |_| spawn_local(presets_io::recall(
                                    store,
                                    preset.clone(),
                                    confirm_request(&id),
                                    true,
                                ))
                            >
                                {text}
                            </button>
                        }
                    });
                    view! {
                        <li
                            data-role="preset-result"
                            data-id=r.id.clone()
                            data-outcome=format!("{:?}", r.outcome).to_lowercase()
                        >
                            <span>{line}</span>
                            {confirm}
                        </li>
                    }
                })
                .collect_view()
        })
    };

    view! {
        <dialog
            node_ref=dialog
            id="presets"
            class="info presets"
            data-role="presets"
            aria-labelledby="presets-title"
            on:close=move |_| store.presets_open.set(false)
        >
            <h2 id="presets-title">"Presety"</h2>
            <p class="hint">
                "Preset uloží clonu, ISO, uzávierku, biely bod a farby všetkých kamier. Pri vyvolaní dostane každá kamera svoje vlastné uložené hodnoty, alebo iba farby jednej z nich."
            </p>
            <form class="psave" on:submit=on_save>
                <input
                    type="text"
                    maxlength="40"
                    placeholder="Názov presetu"
                    data-role="preset-name"
                    aria-label="Názov presetu"
                    prop:value=move || name.get()
                    on:input=move |ev| name.set(event_target_value(&ev))
                />
                <button type="submit" data-role="preset-save">"Uložiť aktuálne hodnoty"</button>
            </form>
            <p
                class="pnote"
                class:bad=move || store.preset_note.with(|n| n.as_ref().is_some_and(|n| n.1))
                data-role="preset-note"
                role="status"
            >
                {move || store.preset_note.get().map(|n| n.0).unwrap_or_default()}
            </p>
            <p class="psel" data-role="preset-selection">
                {move || {
                    let sel = store.selected.get();
                    if sel.is_empty() {
                        "Vybrané kamery: žiadne (vyber ich tlačidlom ○ na karte)".to_string()
                    } else {
                        format!(
                            "Vybrané kamery: {}",
                            sel.iter().map(|id| label_of(store, id)).collect::<Vec<_>>().join(", ")
                        )
                    }
                }}
                <button
                    type="button"
                    data-role="preset-clear-selection"
                    hidden=move || store.selected.with(Vec::is_empty)
                    on:click=move |_| store.selected.set(Vec::new())
                >
                    "Zrušiť výber"
                </button>
            </p>
            <ul class="plist" data-role="preset-list">
                <For each=rows key=|p: &Preset| (p.name.clone(), p.saved_at_ms) let:p>
                    <PresetRow preset=p />
                </For>
            </ul>
            <p class="pempty" hidden=move || !store.presets.with(Vec::is_empty)>
                "Zatiaľ žiadny preset."
            </p>
            <ul class="presults" data-role="preset-results">{results}</ul>
            <form method="dialog">
                <button type="submit" data-role="presets-close">"Zavrieť"</button>
            </form>
        </dialog>
    }
}
