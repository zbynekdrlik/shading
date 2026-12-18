//! shading#45's dialog "Spojenie kamery …" (the owner-approved mockup
//! `docs/mockups/ble-connection-v1.html`, frames B, C, C2): ONE `<dialog id="ble">` for every
//! Orange block, opened from the block's connection row. A USB-C kábel | Bluetooth choice; on
//! Bluetooth the cameras in range from the relay's scan (signal, spárovaná / nespárovaná,
//! "používa sa"), "Pripojiť" for a paired camera, the inline 6-digit code step for an unpaired one
//! ("Spárovať a pripojiť", the relay pairs and connects in one go), and the operator's own name per
//! camera (pencil, Uložiť / Zrušiť). The progress comes from the relay (`RelayState.bluetooth`) on
//! every push; the rules and texts are in `behave::bluetooth`.

use bkshading_proto::bluetooth::{BleCamera, PairingPhase, RelayBluetooth, RelayTransport};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::behave::block::is_online;
use crate::behave::bluetooth::{
    answer_note, badge, camera_sub, camera_title, code_digits, code_still_out, configured_name,
    connect_text, controls, dialog_state, dialog_title, link_state, own_pairing, pair_request_seen,
    pair_send_once, paired_now, pairing_of, pairing_tone, pairing_wait_text, row_action,
    signal_bars, signal_title, starts_connecting, usb_note, wrong_code, Action, Link, PairRequests,
    PairSend, RowAction, Tone, AWAY_TEXT, CANCEL, CODE_CHANGES, CONNECT, DIALOG_SUB,
    PAIR_AND_CONNECT, PAIR_STEPS, RANGE_HINT, RENAME_TITLE, SAVE, SCANNING, SCANNING_ROW,
    SCAN_AGAIN, TO_USB, WRONG_CODE,
};
use crate::store::{net, Store};

/// The dialog's working state, shared by its rows.
#[derive(Clone, Copy)]
struct Ui {
    store: Store,
    /// (camera id, its Bluetooth controls, the relay answers now).
    shown: Memo<Option<(String, String, RelayBluetooth, bool)>>,
    /// The Bluetooth side is chosen (else USB-C kábel).
    on_ble: RwSignal<bool>,
    cameras: RwSignal<Vec<BleCamera>>,
    /// A scan is on its way.
    scanning: RwSignal<bool>,
    /// The scan ran at least once since the dialog opened.
    scanned: RwSignal<bool>,
    /// The camera row that is open (its action strip shows).
    selected: RwSignal<Option<String>>,
    /// The camera this dialog started a pairing for.
    pairing_for: RwSignal<Option<String>>,
    /// A pairing was asked for and the relay has not reported it yet.
    pair_requested: RwSignal<bool>,
    /// When (`performance.now()`) the pairing was asked for.
    pair_asked_at: RwSignal<f64>,
    /// The pair requests on their way and the cancels they owe ([`PairRequests`]).
    pair_reqs: StoredValue<PairRequests>,
    /// The operator's code went to the running pairing (a `rejected` is then a wrong code).
    pin_sent: RwSignal<bool>,
    /// A code went to the relay's current wait and was not refused: the button waits until the
    /// pairing restarts or the row closes (`pair_send_once`, one code per wait, shading#45).
    code_out: RwSignal<bool>,
    code: RwSignal<String>,
    /// The code shown is the one the camera refused (red until the operator edits it).
    code_bad: RwSignal<bool>,
    /// The camera row whose name is being edited, and the field's text.
    renaming: RwSignal<Option<String>>,
    name_text: RwSignal<String>,
    note: RwSignal<Option<String>>,
    /// An action's request is on its way (its buttons wait).
    sending: RwSignal<bool>,
}

impl Ui {
    fn id(&self) -> Option<String> {
        self.shown
            .with_untracked(|s| s.as_ref().map(|s| s.0.clone()))
    }
    fn live(&self) -> bool {
        self.shown.with(|s| s.as_ref().is_some_and(|s| s.3))
    }
    fn b<T>(&self, f: impl FnOnce(&RelayBluetooth) -> T) -> Option<T> {
        self.shown.with(|s| s.as_ref().map(|s| f(&s.2)))
    }
    /// The block's camera link (the relay's `online`, its pairing, the operator's last step).
    fn link(&self) -> Link {
        let Some(id) = self.store.ble_for.get() else {
            return Link::Down;
        };
        let cam = self.store.camera(&id);
        let online = cam.as_ref().is_some_and(is_online);
        let since = self.store.connecting_since(&id);
        let now = self.store.now.get();
        link_state(online, cam.as_ref().and_then(controls), since, now)
    }

    /// Sends one action and handles its answer with `then` (on the dialog, which may be gone).
    fn act(
        self,
        action: Action,
        method: &'static str,
        tail: &'static str,
        body: serde_json::Value,
        then: impl FnOnce(Option<bkshading_proto::bluetooth::BleActionAnswer>) + 'static,
    ) {
        let Some(id) = self.id() else {
            return;
        };
        self.sending.set(true);
        self.note.set(None);
        spawn_local(async move {
            let answer = net::ble_action(&id, method, tail, body).await;
            if starts_connecting(action, answer.as_ref()) {
                let _ = self
                    .store
                    .ble_connecting
                    .try_set(Some((id.clone(), net::now_ms())));
            }
            let _ = self.note.try_set(answer_note(action, answer.as_ref()));
            let _ = self.sending.try_set(false);
            then(answer);
        });
    }

    fn scan(self) {
        if self.scanning.get_untracked() || !self.live_untracked() {
            return;
        }
        self.scanning.set(true);
        self.act(
            Action::Scan,
            "POST",
            "ble/scan",
            serde_json::json!({}),
            move |a| {
                let _ = self.scanning.try_set(false);
                let _ = self.scanned.try_set(true);
                if let Some(a) = a.filter(|a| a.ok) {
                    let _ = self.cameras.try_set(a.cameras);
                }
            },
        );
    }

    fn live_untracked(&self) -> bool {
        self.shown
            .with_untracked(|s| s.as_ref().is_some_and(|s| s.3))
    }

    fn switch(self, t: RelayTransport, address: Option<String>) {
        self.act(
            Action::Switch(t),
            "PUT",
            "transport",
            serde_json::json!({ "transport": t, "bleAddress": address }),
            |_| {},
        );
    }

    fn pair(self, address: String) {
        self.pairing_for.set(Some(address.clone()));
        self.pair_requested.set(true);
        self.pair_asked_at.set(net::perf_now());
        self.pin_sent.set(false);
        self.code_out.set(false);
        let Some(id) = self.id() else {
            return;
        };
        let n = self.pair_reqs.try_update_value(|r| r.start()).unwrap_or(0);
        self.act(
            Action::Pair,
            "POST",
            "ble/pair",
            serde_json::json!({ "address": address, "connect": true }),
            move |a| {
                let taken = a.as_ref().map(|a| a.ok);
                let latest = self.pair_reqs.try_with_value(|r| r.latest(n)) == Some(true);
                if latest && !a.is_some_and(|a| a.ok) {
                    let _ = self.pair_requested.try_set(false);
                }
                let owed = self
                    .pair_reqs
                    .try_update_value(|r| r.answered(n, taken))
                    .unwrap_or(false);
                if owed {
                    // To the camera the request went to (the dialog may be closed or show
                    // another camera by now), never through `act`.
                    leptos::logging::log!("[bluetooth] {id}: pairing canceled after its answer");
                    spawn_local(async move {
                        if net::ble_action(&id, "POST", "ble/cancel", serde_json::json!({}))
                            .await
                            .is_none()
                        {
                            leptos::logging::log!("[bluetooth] {id}: the cancel got no answer");
                        }
                    });
                }
            },
        );
    }

    fn send_cancel(self) {
        self.act(
            Action::Cancel,
            "POST",
            "ble/cancel",
            serde_json::json!({}),
            |_| {},
        );
    }

    /// Ends a pairing this dialog started that still runs (Zrušiť, closing the dialog).
    fn cancel_pairing(self) {
        let Some(address) = self.pairing_for.get_untracked() else {
            return;
        };
        self.pairing_for.set(None);
        let requested = self.pair_requested.get_untracked();
        self.pair_requested.set(false);
        self.pin_sent.set(false);
        self.code_out.set(false);
        // Also right after the request, before the relay's state reached the panel (~2 s):
        // the relay set `starting` before it answered, and a cancel is idempotent.
        let running = requested
            || self
                .shown
                .with_untracked(|s| {
                    s.as_ref()
                        .and_then(|s| pairing_of(&s.2, &address).map(|p| p.running()))
                })
                .unwrap_or(false);
        if self.pair_reqs.try_update_value(|r| r.cancel_all()) == Some(true) {
            leptos::logging::log!("[bluetooth] {address}: cancel waits for the pair answer");
        } else if running {
            leptos::logging::log!("[bluetooth] {address}: cancel now");
            self.send_cancel();
        } else {
            leptos::logging::log!(
                "[bluetooth] {address}: no cancel (requested {requested}, nothing running)"
            );
        }
    }

    fn close_row(self) {
        self.cancel_pairing();
        self.selected.set(None);
        self.code.set(String::new());
        self.code_bad.set(false);
    }
}

/// The dialog.
#[component]
pub fn BluetoothDialog() -> impl IntoView {
    let store = expect_context::<Store>();
    let dialog = NodeRef::<html::Dialog>::new();
    // The last controls the open camera's relay reported: the dialog keeps them while the relay
    // restarts after a switch (no state then), instead of closing.
    let last = RwSignal::new(None::<(String, RelayBluetooth)>);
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
    let ui = Ui {
        store,
        shown,
        on_ble: RwSignal::new(false),
        cameras: RwSignal::new(Vec::new()),
        scanning: RwSignal::new(false),
        scanned: RwSignal::new(false),
        selected: RwSignal::new(None),
        pairing_for: RwSignal::new(None),
        pair_requested: RwSignal::new(false),
        pair_asked_at: RwSignal::new(0.0),
        pair_reqs: StoredValue::new(PairRequests::default()),
        pin_sent: RwSignal::new(false),
        code_out: RwSignal::new(false),
        code: RwSignal::new(String::new()),
        code_bad: RwSignal::new(false),
        renaming: RwSignal::new(None),
        name_text: RwSignal::new(String::new()),
        note: RwSignal::new(None),
        sending: RwSignal::new(false),
    };
    Effect::new(move |_| {
        if let Some((id, _, b, true)) = shown.get() {
            if last.with_untracked(|l| l.as_ref() != Some(&(id.clone(), b.clone()))) {
                last.set(Some((id, b)));
            }
        }
    });
    // Open / close the modal with the store; on open, the side the Orange runs is chosen and a
    // Bluetooth Orange scans at once.
    Effect::new(move |was_open: Option<bool>| {
        let open = shown.with(Option::is_some);
        if let Some(d) = dialog.get() {
            if open && !d.open() {
                if let Err(e) = d.show_modal() {
                    leptos::logging::warn!("[bluetooth] cannot open the dialog: {e:?}");
                }
            } else if !open && d.open() {
                d.close();
            }
        }
        if open && was_open != Some(true) {
            let ble = shown.with_untracked(|s| {
                s.as_ref()
                    .is_some_and(|s| s.2.transport == RelayTransport::Ble)
            });
            ui.on_ble.set(ble);
            if ble {
                ui.scan();
            }
        }
        open
    });
    // The relay came back (after a switch or a pair-and-connect restart): a fresh list, so the
    // camera now in use moves to the top.
    Effect::new(move |was_live: Option<bool>| {
        let live = ui.live();
        if live && was_live == Some(false) && ui.on_ble.get_untracked() {
            ui.selected.set(None);
            ui.code.set(String::new());
            ui.scan();
        }
        live
    });
    // A wrong code: the row turns red and the pairing starts again at once, so the camera shows a
    // fresh code; a paired camera's row closes (the relay restarts into it).
    Effect::new(move |prev: Option<Option<PairingPhase>>| {
        let address = ui.pairing_for.get()?;
        let p = ui.b(|b| pairing_of(b, &address).cloned()).flatten();
        let phase = p.as_ref().map(|p| p.phase);
        let elapsed = net::perf_now() - ui.pair_asked_at.get_untracked();
        if ui.pair_requested.get_untracked()
            && p.as_ref().is_some_and(|p| pair_request_seen(p, elapsed))
        {
            ui.pair_requested.set(false);
        }
        if phase != prev.flatten() {
            if wrong_code(p.as_ref(), ui.pin_sent.get_untracked()) {
                ui.code_bad.set(true);
                ui.pair(address);
            } else if paired_now(p.as_ref(), elapsed) {
                ui.pairing_for.set(None);
            }
        }
        phase
    });

    let status = move || {
        shown.with(|s| match s {
            Some(s) if !s.3 => Some((AWAY_TEXT.to_string(), Tone::Wait)),
            _ => None,
        })
    };
    let running_ble = move || {
        ui.b(|b| b.transport == RelayTransport::Ble)
            .unwrap_or(false)
    };

    view! {
        <dialog
            node_ref=dialog
            id="ble"
            class="info ble"
            data-role="ble-dialog"
            aria-labelledby="ble-title"
            on:close=move |_| {
                ui.cancel_pairing();
                store.ble_for.set(None);
                last.set(None);
                ui.note.set(None);
                ui.cameras.set(Vec::new());
                ui.scanned.set(false);
                ui.selected.set(None);
                ui.renaming.set(None);
                ui.code.set(String::new());
                ui.code_bad.set(false);
            }
        >
            <h2 id="ble-title" data-role="ble-title">
                {move || shown.with(|s| s.as_ref().map(|s| dialog_title(&s.1)).unwrap_or_default())}
            </h2>
            <p class="sub">{DIALOG_SUB}</p>
            <div class="way seg" role="radiogroup" aria-label="Spôsob spojenia">
                <button
                    type="button"
                    role="radio"
                    data-role="ble-way-usb"
                    aria-checked=move || (!ui.on_ble.get()).to_string()
                    on:click=move |_| ui.on_ble.set(false)
                >
                    "⎓ USB-C kábel"
                </button>
                <button
                    type="button"
                    role="radio"
                    data-role="ble-way-ble"
                    aria-checked=move || ui.on_ble.get().to_string()
                    on:click=move |_| {
                        ui.on_ble.set(true);
                        if !ui.scanned.get_untracked() {
                            ui.scan();
                        }
                    }
                >
                    "ᛒ Bluetooth"
                </button>
            </div>
            <div class="usb-side" data-role="ble-usb-side" hidden=move || ui.on_ble.get()>
                <p class="usb-note" data-role="ble-usb-note">
                    {move || ui.b(usb_note).unwrap_or_default()}
                </p>
                <button
                    type="button"
                    class="primary"
                    data-role="ble-to-usb"
                    hidden=move || !running_ble()
                    disabled=move || ui.sending.get() || !ui.live()
                    on:click=move |_| ui.switch(RelayTransport::Rest, None)
                >
                    {TO_USB}
                </button>
            </div>
            <div class="ble-side" data-role="ble-ble-side" hidden=move || !ui.on_ble.get()>
                <div class="list-head">
                    <h3>"Kamery v dosahu"</h3>
                    <button
                        type="button"
                        class="small"
                        data-role="ble-scan"
                        disabled=move || ui.scanning.get() || ui.sending.get() || !ui.live()
                        on:click=move |_| ui.scan()
                    >
                        {move || {
                            if ui.scanning.get() {
                                view! { <span class="spin" aria-hidden="true"></span>{SCANNING} }
                                    .into_any()
                            } else {
                                view! { {SCAN_AGAIN} }.into_any()
                            }
                        }}
                    </button>
                </div>
                <div class="cams" data-role="ble-cameras">
                    {move || {
                        ui.cameras
                            .get()
                            .into_iter()
                            .map(|c| view! { <CameraRow ui=ui cam=c /> })
                            .collect_view()
                    }}
                    <div class="camrow scan" data-role="ble-scanning" hidden=move || !ui.scanning.get()>
                        <div class="top"><span class="spin" aria-hidden="true"></span>{SCANNING_ROW}</div>
                    </div>
                </div>
            </div>
            <p
                class="ble-status"
                data-role="ble-status"
                data-tone=move || status().map(|s| s.1.word()).unwrap_or("")
                hidden=move || status().is_none()
            >
                {move || status().map(|s| s.0).unwrap_or_default()}
            </p>
            <p class="ble-note" data-role="ble-note" hidden=move || ui.note.with(Option::is_none)>
                {move || ui.note.get().unwrap_or_default()}
            </p>
            <form method="dialog" class="dfoot">
                <span class="st" hidden=move || !ui.on_ble.get()>{RANGE_HINT}</span>
                <button type="submit" data-role="ble-close">"Zavrieť"</button>
            </form>
        </dialog>
    }
}

/// One camera of the list: its top line (signal, name, second line, badge, pencil), the rename
/// field, and the open row's action strip.
#[component]
fn CameraRow(ui: Ui, cam: BleCamera) -> impl IntoView {
    let address = StoredValue::new(cam.address.clone());
    let title = camera_title(&cam).to_string();
    let (badge_text, badge_class) = badge(&cam);
    let bars = signal_bars(cam.rssi);
    let cam = StoredValue::new(cam);
    // Read live: the link of the camera in use can drop while the dialog is open.
    let action = move || cam.with_value(|c| row_action(c, ui.link() == Link::Up));
    let open = move || {
        ui.selected
            .with(|s| s.as_deref() == Some(address.get_value().as_str()))
    };
    let renaming = move || {
        ui.renaming
            .with(|s| s.as_deref() == Some(address.get_value().as_str()))
    };
    let pairing = move || {
        let here = address.get_value();
        let asked = ui
            .pairing_for
            .with(|p| p.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&here)));
        let elapsed = net::perf_now() - ui.pair_asked_at.get_untracked();
        ui.b(|b| own_pairing(pairing_of(b, &here), asked, elapsed).cloned())
            .flatten()
    };
    let current = move || {
        ui.b(configured_name).flatten().filter(|_| {
            ui.b(|b| b.transport == RelayTransport::Ble)
                .unwrap_or(false)
        })
    };
    let toggle = move |_| {
        if renaming() {
            return;
        }
        if open() {
            ui.close_row();
            return;
        }
        ui.close_row();
        ui.selected.set(Some(address.get_value()));
        if untrack(action) == RowAction::Pair && ui.live_untracked() {
            ui.pair(address.get_value());
        }
    };
    let send_code = move |_| {
        let digits = ui.code.get_untracked();
        match pair_send_once(
            pairing().as_ref(),
            &digits,
            ui.pair_requested.get_untracked(),
            ui.code_out.get_untracked(),
        ) {
            PairSend::Pin => {
                // Out from this moment: a second tap or Enter before the answer sends nothing.
                ui.code_out.set(true);
                ui.code_bad.set(false);
                leptos::logging::log!("[bluetooth] {}: code sent", address.get_value());
                ui.act(
                    Action::Pin,
                    "POST",
                    "ble/pin",
                    serde_json::json!({ "pin": digits }),
                    // Only a code the relay took counts (a late one is refused 409).
                    move |a| {
                        if a.as_ref().is_some_and(|a| a.ok) {
                            let _ = ui.pin_sent.try_set(true);
                        }
                        if !code_still_out(a.as_ref()) {
                            let _ = ui.code_out.try_set(false);
                        }
                    },
                );
            }
            PairSend::Restart => ui.pair(address.get_value()),
            PairSend::Wait => {}
        }
    };
    let save_name = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let name = ui.name_text.get_untracked();
        let a = address.get_value();
        ui.act(
            Action::Name,
            "PUT",
            "ble/name",
            serde_json::json!({ "address": a, "name": name }),
            move |answer| {
                if answer.is_some_and(|x| x.ok) {
                    let trimmed = name.trim().to_string();
                    let _ = ui.cameras.try_update(|cams| {
                        for c in cams.iter_mut().filter(|c| c.address == a) {
                            c.custom_name = (!trimmed.is_empty()).then(|| trimmed.clone());
                        }
                    });
                    let _ = ui.renaming.try_set(None);
                }
            },
        );
    };
    let code_box = move |i: usize| {
        view! {
            <span
                data-role="ble-code-box"
                class:cur=move || ui.code.with(|c| c.len() == i)
            >
                {move || ui.code.with(|c| c.chars().nth(i).map(String::from).unwrap_or_default())}
            </span>
        }
    };
    let bad = move || ui.code_bad.get() && wrong_code_shown(ui, address.get_value());
    let wait = move || pairing_wait_text(pairing().as_ref(), ui.pin_sent.get());
    let wait_tone = move || pairing().map(|p| pairing_tone(&p).word()).unwrap_or("");

    view! {
        <div
            class="camrow"
            class:used=cam.with_value(|c| c.in_use)
            class:sel=open
            data-role="ble-camera-row"
            data-address=address.get_value()
        >
            <div class="top">
                <button type="button" class="pick" data-role="ble-camera-pick" on:click=toggle>
                    <span class="sig" data-role="ble-signal" data-n=bars.to_string() title=signal_title(cam.with_value(|c| c.rssi))>
                        <i></i><i></i><i></i><i></i>
                    </span>
                    <span class="nm">
                        <b data-role="ble-camera-name">{title}</b>
                        <span data-role="ble-camera-sub">
                            {move || cam.with_value(|c| camera_sub(c, ui.link()))}
                        </span>
                    </span>
                    <span class=format!("badge {badge_class}") data-role="ble-badge">{badge_text}</span>
                </button>
                <button
                    type="button"
                    class="pencil"
                    data-role="ble-rename"
                    title=RENAME_TITLE
                    aria-label=RENAME_TITLE
                    on:click=move |_| {
                        ui.name_text.set(cam.with_value(|c| c.custom_name.clone().unwrap_or_default()));
                        ui.renaming.set(Some(address.get_value()));
                    }
                >
                    "✎"
                </button>
            </div>
            {move || renaming().then(|| view! {
                <form class="act rename" data-role="ble-rename-form" on:submit=save_name>
                    <input
                        type="text"
                        data-role="ble-name-input"
                        maxlength="32"
                        placeholder=cam.with_value(|c| camera_title(c).to_string())
                        aria-label=RENAME_TITLE
                        prop:value=move || ui.name_text.get()
                        on:input=move |ev| ui.name_text.set(event_target_value(&ev))
                    />
                    <div class="go">
                        <button type="button" data-role="ble-name-cancel" on:click=move |_| ui.renaming.set(None)>
                            {CANCEL}
                        </button>
                        <button type="submit" class="primary" data-role="ble-name-save" disabled=move || ui.sending.get() || !ui.live()>
                            {SAVE}
                        </button>
                    </div>
                </form>
            })}
            {move || (open() && !renaming() && action() == RowAction::Connect).then(|| view! {
                <div class="act" data-role="ble-connect-strip">
                    <p>{move || connect_text(current().as_deref())}</p>
                    <div class="go">
                        <button
                            type="button"
                            class="primary"
                            data-role="ble-connect"
                            disabled=move || ui.sending.get() || !ui.live()
                            on:click=move |_| ui.switch(RelayTransport::Ble, Some(address.get_value()))
                        >
                            {CONNECT}
                        </button>
                    </div>
                </div>
            })}
            {move || (open() && !renaming() && action() == RowAction::Pair).then(|| view! {
                <div class="act" data-role="ble-pair-strip">
                    <div class="err" data-role="ble-code-error" hidden=move || !bad()>{WRONG_CODE}</div>
                    <ol class="steps" hidden=bad>
                        <li>{PAIR_STEPS[0]}</li>
                        <li>{PAIR_STEPS[1]}</li>
                    </ol>
                    <label class="code" class:bad=bad aria-label="Kód z kamery">
                        {(0..6).map(code_box).collect_view()}
                        <input
                            type="text"
                            data-role="ble-code"
                            inputmode="numeric"
                            autocomplete="one-time-code"
                            maxlength="6"
                            aria-label="Kód z kamery"
                            prop:value=move || ui.code.get()
                            on:input=move |ev| {
                                ui.code_bad.set(false);
                                ui.code.set(code_digits(&event_target_value(&ev)));
                            }
                        />
                    </label>
                    <p class="dimp" hidden=move || !bad()>{CODE_CHANGES}</p>
                    <p class="wait" data-role="ble-pair-wait" data-tone=wait_tone hidden=move || wait().is_none()>
                        {move || wait().unwrap_or_default()}
                    </p>
                    <div class="go">
                        <button type="button" data-role="ble-pair-cancel" on:click=move |_| ui.close_row()>
                            {CANCEL}
                        </button>
                        <button
                            type="button"
                            class="primary"
                            data-role="ble-pair-send"
                            disabled=move || {
                                ui.sending.get()
                                    || !ui.live()
                                    || ui.code.with(|c| {
                                        pair_send_once(
                                            pairing().as_ref(),
                                            c,
                                            ui.pair_requested.get(),
                                            ui.code_out.get(),
                                        )
                                    }) == PairSend::Wait
                            }
                            on:click=send_code
                        >
                            {PAIR_AND_CONNECT}
                        </button>
                    </div>
                </div>
            })}
        </div>
    }
}

/// Whether the wrong-code state belongs to this row (the dialog's pairing is this camera's).
fn wrong_code_shown(ui: Ui, address: String) -> bool {
    ui.pairing_for.with(|p| {
        p.as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(&address))
    })
}
