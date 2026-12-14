//! shading#45's dialog: ONE `<dialog id="ble">` for every Orange block, opened from the block's
//! small connection button. Switch the Orange between the USB-C cable and Bluetooth, pick the
//! camera when several are in range, and pair by typing the 6-digit PIN the camera shows. The
//! progress comes from the relay (`RelayState.bluetooth`) on every push; the texts are in
//! `behave::bluetooth`.

use bkshading_proto::bluetooth::{BleCamera, RelayBluetooth, RelayTransport};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::bluetooth::{
    answer_note, camera_text, can_pair, dialog_state, pairing_line, pin_ready, pin_wanted,
    transport_text, Action, Tone, AWAY_TEXT,
};
use crate::store::{net, Store};

/// The dialog.
#[component]
pub fn BluetoothDialog() -> impl IntoView {
    let store = expect_context::<Store>();
    let dialog = NodeRef::<html::Dialog>::new();
    // The last controls the open camera's relay reported: the dialog keeps them while the relay
    // restarts after a switch (no state then), instead of closing.
    let last = RwSignal::new(None::<(String, RelayBluetooth)>);
    // The open camera's id, label, Bluetooth controls and whether its relay answers now (none
    // closes the dialog).
    let shown = Memo::new(move |_| {
        let id = store.ble_for.get()?;
        let cam = store.camera(&id);
        let label = cam.as_ref().map(|c| c.label.clone()).unwrap_or_default();
        let (b, live) = last.with(|l| {
            let prev = l.as_ref().filter(|l| l.0 == id).map(|l| &l.1);
            dialog_state(cam.as_ref(), prev)
        })?;
        Some((id, label, b, live))
    });
    Effect::new(move |_| {
        if let Some((id, _, b, true)) = shown.get() {
            if last.with_untracked(|l| l.as_ref() != Some(&(id.clone(), b.clone()))) {
                last.set(Some((id, b)));
            }
        }
    });
    let live = move || shown.with(|s| s.as_ref().is_some_and(|s| s.3));
    let note = RwSignal::new(None::<String>);
    let cameras = RwSignal::new(Vec::<BleCamera>::new());
    let pin = RwSignal::new(String::new());
    // An action's request is on its way (its buttons wait).
    let sending = RwSignal::new(false);

    Effect::new(move |_| {
        let Some(d) = dialog.get() else {
            return;
        };
        let open = shown.with(Option::is_some);
        if open && !d.open() {
            if let Err(e) = d.show_modal() {
                leptos::logging::warn!("[bluetooth] cannot open the dialog: {e:?}");
            }
        } else if !open && d.open() {
            d.close();
        }
    });

    let with_b =
        move |f: fn(&RelayBluetooth) -> bool| shown.with(|s| s.as_ref().is_some_and(|s| f(&s.2)));

    let act =
        move |action: Action, method: &'static str, tail: &'static str, body: serde_json::Value| {
            let Some(id) = shown.with_untracked(|s| s.as_ref().map(|s| s.0.clone())) else {
                return;
            };
            sending.set(true);
            note.set(None);
            spawn_local(async move {
                let answer = net::ble_action(&id, method, tail, body).await;
                let (text, cams) = answer_note(action, answer.as_ref());
                // The dialog may be gone meanwhile: every write is fallible.
                let _ = note.try_set(text);
                let _ = cameras.try_set(cams);
                let _ = sending.try_set(false);
                if action == Action::Pin {
                    let _ = pin.try_set(String::new());
                }
            });
        };

    let switch = move |t: RelayTransport, address: Option<String>| {
        act(
            Action::Switch(t),
            "PUT",
            "transport",
            serde_json::json!({ "transport": t, "bleAddress": address }),
        );
    };

    let status = move || {
        shown.with(|s| match s {
            Some(s) if !s.3 => Some((AWAY_TEXT.to_string(), Tone::Wait)),
            Some(s) => pairing_line(s.2.pairing.as_ref()),
            None => None,
        })
    };
    let on_ble = move || {
        shown.with(|s| {
            s.as_ref()
                .is_some_and(|s| s.2.transport == RelayTransport::Ble)
        })
    };

    let choices = move || {
        cameras
            .get()
            .into_iter()
            .map(|c| {
                let address = c.address.clone();
                view! {
                    <button
                        type="button"
                        data-role="ble-camera"
                        data-address=c.address.clone()
                        disabled=move || sending.get() || !live()
                        on:click=move |_| switch(RelayTransport::Ble, Some(address.clone()))
                    >
                        {camera_text(&c)}
                    </button>
                }
            })
            .collect_view()
    };

    view! {
        <dialog
            node_ref=dialog
            id="ble"
            class="info ble"
            data-role="ble-dialog"
            aria-labelledby="ble-title"
            on:close=move |_| {
                store.ble_for.set(None);
                last.set(None);
                note.set(None);
                cameras.set(Vec::new());
                pin.set(String::new());
            }
        >
            <h2 id="ble-title">"Spojenie s kamerou"</h2>
            <p class="cam-n" data-role="ble-camera-label">
                {move || shown.with(|s| s.as_ref().map(|s| s.1.clone()).unwrap_or_default())}
            </p>
            <p data-role="ble-transport">
                {move || shown.with(|s| s.as_ref().map(|s| transport_text(&s.2)).unwrap_or_default())}
            </p>
            <div class="ble-actions">
                <button
                    type="button"
                    data-role="ble-on"
                    hidden=on_ble
                    disabled=move || sending.get() || !live()
                    on:click=move |_| switch(RelayTransport::Ble, None)
                >
                    "Zapnúť Bluetooth"
                </button>
                <button
                    type="button"
                    data-role="ble-off"
                    hidden=move || !on_ble()
                    disabled=move || sending.get() || !live()
                    on:click=move |_| switch(RelayTransport::Rest, None)
                >
                    "Vypnúť Bluetooth (USB-C kábel)"
                </button>
                <button
                    type="button"
                    data-role="ble-pair"
                    disabled=move || sending.get() || !live() || !with_b(can_pair)
                    on:click=move |_| act(Action::Pair, "POST", "ble/pair", serde_json::json!({}))
                >
                    "Spárovať"
                </button>
            </div>
            <div class="ble-cameras" data-role="ble-cameras" hidden=move || cameras.with(Vec::is_empty)>
                {choices}
            </div>
            <form
                class="ble-pin"
                data-role="ble-pin-form"
                hidden=move || !live() || !with_b(pin_wanted)
                on:submit=move |ev| {
                    ev.prevent_default();
                    let typed = pin.get_untracked();
                    if pin_ready(&typed) {
                        act(Action::Pin, "POST", "ble/pin", serde_json::json!({ "pin": typed }));
                    }
                }
            >
                <label for="ble-pin-input">"Kód z kamery"</label>
                <input
                    id="ble-pin-input"
                    data-role="ble-pin"
                    type="text"
                    inputmode="numeric"
                    autocomplete="one-time-code"
                    maxlength="7"
                    placeholder="123456"
                    prop:value=move || pin.get()
                    on:input=move |ev| pin.set(event_target_value(&ev))
                />
                <button
                    type="submit"
                    data-role="ble-pin-send"
                    disabled=move || sending.get() || !live() || !pin_ready(&pin.get())
                >
                    "Odoslať kód"
                </button>
            </form>
            <p
                class="ble-status"
                data-role="ble-status"
                data-tone=move || status().map(|s| s.1.word()).unwrap_or("")
                hidden=move || status().is_none()
            >
                {move || status().map(|s| s.0).unwrap_or_default()}
            </p>
            <p class="ble-note" data-role="ble-note" hidden=move || note.with(Option::is_none)>
                {move || note.get().unwrap_or_default()}
            </p>
            <form method="dialog">
                <button type="submit" data-role="ble-close">"Zavrieť"</button>
            </form>
        </dialog>
    }
}
