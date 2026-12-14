//! The Orange's Bluetooth controls (shading#45, owner ROZHODNUTÉ 14.12.2026: "vo webke zadáme heslo
//! a bežíme"): on a handheld block, switch the Orange between the USB-C cable and Bluetooth and
//! pair the camera by typing the 6-digit PIN it shows. The wire carries enums; every Slovak text
//! lives here.

use bkshading_proto::bluetooth::{
    parse_pin, BleActionAnswer, BleCamera, BlePairing, BleRefusal, PairingError, PairingPhase,
    RelayBluetooth, RelayTransport,
};
use bkshading_proto::wire::{CameraView, Transport};

/// How long a finished pairing's result stays on the dialog's status line.
pub const RESULT_SHOW_MS: u64 = 10 * 60 * 1000;

/// The Bluetooth controls of `cam`: only an Orange block (`sbc-relay`) whose relay reports them
/// and can talk Bluetooth. Every other block shows nothing.
pub fn controls(cam: &CameraView) -> Option<&RelayBluetooth> {
    if cam.transport != Transport::SbcRelay {
        return None;
    }
    cam.state
        .as_ref()?
        .bluetooth
        .as_ref()
        .filter(|b| b.supported)
}

/// What the open dialog shows for its camera: the Bluetooth controls and whether the relay is
/// reachable now (`live`). While the Orange restarts after a switch (or drops off the WiFi) the
/// service has no relay state; the dialog then keeps the `last` controls it saw, waits, and lets
/// nothing be sent. `None` = nothing to show (not an Orange, or never seen with the controls).
pub fn dialog_state(
    cam: Option<&CameraView>,
    last: Option<&RelayBluetooth>,
) -> Option<(RelayBluetooth, bool)> {
    let cam = cam?;
    if let Some(b) = controls(cam) {
        return Some((b.clone(), true));
    }
    // Only a relay that does not answer is waited for; one that answers without the controls
    // (an older binary, no Bluetooth) closes the dialog.
    if cam.transport == Transport::SbcRelay && cam.state.is_none() {
        return last.map(|b| (b.clone(), false));
    }
    None
}

/// The status line while the relay does not answer (it restarts after a switch, ~10 s).
pub const AWAY_TEXT: &str = "Orange sa reštartuje alebo neodpovedá, čakám…";

/// The block's small button: what the Orange runs now.
pub fn entry_label(b: &RelayBluetooth) -> &'static str {
    match b.transport {
        RelayTransport::Ble => "Bluetooth",
        _ => "USB-C",
    }
}

/// The button's tooltip.
pub const ENTRY_TITLE: &str = "Spojenie Orange s kamerou: USB-C kábel alebo Bluetooth, párovanie";

/// The dialog's line about the current connection.
pub fn transport_text(b: &RelayBluetooth) -> String {
    match (b.transport, b.address.as_deref()) {
        (RelayTransport::Ble, Some(a)) => format!("Teraz: Bluetooth (kamera {a})"),
        (RelayTransport::Ble, None) => "Teraz: Bluetooth".into(),
        _ => "Teraz: USB-C kábel".into(),
    }
}

/// Whether a pairing can start now: the relay knows the camera's address (switch to Bluetooth
/// first) and no pairing runs.
pub fn can_pair(b: &RelayBluetooth) -> bool {
    b.address.is_some() && !b.pairing.as_ref().is_some_and(BlePairing::running)
}

/// Whether the camera shows its PIN and the relay waits for it.
pub fn pin_wanted(b: &RelayBluetooth) -> bool {
    b.pairing
        .as_ref()
        .is_some_and(|p| p.phase == PairingPhase::WaitingForPin)
}

/// Whether the PIN field holds 6 digits (spaces allowed).
pub fn pin_ready(typed: &str) -> bool {
    parse_pin(typed).is_some()
}

/// The status line's tone (`data-tone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Wait,
    Ok,
    Bad,
}

impl Tone {
    pub fn word(self) -> &'static str {
        match self {
            Tone::Wait => "wait",
            Tone::Ok => "ok",
            Tone::Bad => "bad",
        }
    }
}

/// The pairing's status line, or none (no pairing yet, or a result older than
/// [`RESULT_SHOW_MS`]).
pub fn pairing_line(p: Option<&BlePairing>) -> Option<(String, Tone)> {
    let p = p?;
    if !p.running() && p.age_ms > RESULT_SHOW_MS {
        return None;
    }
    Some(match (p.phase, p.error) {
        (PairingPhase::Starting, _) => (
            "Hľadám kameru… (Bluetooth na kamere zapnutý, Orange do 30 cm od kamery)".into(),
            Tone::Wait,
        ),
        (PairingPhase::WaitingForPin, _) => (
            "Čakám na kód z kamery: zadaj 6 číslic, ktoré teraz ukazuje kamera".into(),
            Tone::Wait,
        ),
        (PairingPhase::Checking, _) => ("Overujem kód…".into(), Tone::Wait),
        (PairingPhase::Paired, None) => ("Spárované".into(), Tone::Ok),
        (PairingPhase::Paired, Some(e)) => {
            (format!("Spárované, ale: {}", error_text(e)), Tone::Bad)
        }
        (PairingPhase::Failed, e) => (
            format!("Chyba: {}", error_text(e.unwrap_or(PairingError::Other))),
            Tone::Bad,
        ),
        (PairingPhase::Unknown, _) => ("Neznámy stav párovania".into(), Tone::Wait),
    })
}

/// Why a pairing failed, in Slovak.
pub fn error_text(e: PairingError) -> &'static str {
    match e {
        PairingError::NoBluetooth => "Orange nemá zapnutý Bluetooth. Povedz technikovi.",
        PairingError::CameraNotFound => {
            "kamera sa nenašla. Zapni na kamere Bluetooth (menu Setup) a daj Orange do 30 cm od kamery."
        }
        PairingError::PinTimeout => "kód nebol zadaný včas. Skús znova.",
        PairingError::Rejected => {
            "kamera kód neprijala (zlý kód, alebo sa na kamere zavrelo menu Bluetooth). Skús znova."
        }
        PairingError::RootNotWritable => {
            "Orange nevie uložiť spárovanie na kartu. Povedz technikovi."
        }
        PairingError::RootLeftRw => "Orange zostal v režime zápisu na kartu. Povedz technikovi.",
        PairingError::BondNotStored => {
            "spárovanie sa neuložilo, po vypnutí Orange by sa stratilo. Skús znova."
        }
        PairingError::Other => "nečakaná chyba. Skús znova; ak to nepomôže, povedz technikovi.",
    }
}

/// Why an action was not done, in Slovak.
pub fn refusal_text(r: BleRefusal) -> &'static str {
    match r {
        BleRefusal::Busy => "Orange práve páruje alebo prepína. Počkaj chvíľu.",
        BleRefusal::NoAddress => "Najprv zapni Bluetooth, aby Orange vedel, s ktorou kamerou sa spojiť.",
        BleRefusal::BadAddress => "Neplatná adresa kamery.",
        BleRefusal::BadPin => "Kód má 6 číslic.",
        BleRefusal::NotWaitingForPin => "Kamera teraz kód nečaká. Spusti párovanie znova.",
        BleRefusal::NoCameraFound => {
            "Nablízku nie je žiadna kamera s Bluetooth. Zapni na kamere Bluetooth (menu Setup) a daj Orange bližšie."
        }
        BleRefusal::SeveralCameras => "Nablízku je viac kamier. Vyber, s ktorou sa má Orange spojiť.",
        BleRefusal::NotSupported => "Tento Orange nevie Bluetooth.",
        BleRefusal::RootNotWritable => "Orange nevie zapísať nastavenie na kartu. Povedz technikovi.",
        BleRefusal::RootLeftRw => "Orange zostal v režime zápisu na kartu. Povedz technikovi.",
        BleRefusal::NotHandheld => "Bluetooth je len pre Orange na kamere s gimbalom.",
        BleRefusal::RelayUnreachable => "Orange neodpovedá.",
        BleRefusal::Other => "Nepodarilo sa. Skús znova.",
    }
}

/// Which action an answer belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Switch(RelayTransport),
    Pair,
    Pin,
}

/// What the dialog shows after an action's answer: its note (none = the status line says it) and
/// the cameras to choose from (a scan that found several). `None` answer = it never arrived.
pub fn answer_note(
    action: Action,
    answer: Option<&BleActionAnswer>,
) -> (Option<String>, Vec<BleCamera>) {
    let Some(a) = answer else {
        return (
            Some("Panel sa nespojil s Orange. Skús znova.".into()),
            Vec::new(),
        );
    };
    if !a.ok {
        let text = refusal_text(a.refusal.unwrap_or(BleRefusal::Other)).to_string();
        let cameras = if a.refusal == Some(BleRefusal::SeveralCameras) {
            a.cameras.clone()
        } else {
            Vec::new()
        };
        return (Some(text), cameras);
    }
    let note = match action {
        Action::Switch(t) if a.restarting => {
            let to = if t == RelayTransport::Ble {
                "Bluetooth"
            } else {
                "USB-C kábel"
            };
            let mut s = format!("Orange sa reštartuje a prejde na {to} (asi 10 sekúnd).");
            if a.refusal == Some(BleRefusal::RootLeftRw) {
                s.push(' ');
                s.push_str(refusal_text(BleRefusal::RootLeftRw));
            }
            Some(s)
        }
        Action::Switch(_) => Some("Orange už je takto nastavený.".into()),
        Action::Pair | Action::Pin => None,
    };
    (note, Vec::new())
}

/// A camera's choice button text.
pub fn camera_text(c: &BleCamera) -> String {
    if c.name.trim().is_empty() {
        c.address.clone()
    } else {
        format!("{} ({})", c.name.trim(), c.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(transport: &str, bluetooth: serde_json::Value) -> CameraView {
        serde_json::from_value(serde_json::json!({
            "id": "cam3", "label": "Cam 3", "transport": transport, "hasPreview": false,
            "reachable": true, "grabFps": null, "fpsSync": "unknown",
            "state": {
                "online": false, "camera": null, "params": {}, "caps": null,
                "fpsSupported": false, "version": "0.2.24", "bluetooth": bluetooth
            }
        }))
        .unwrap()
    }

    fn bt(transport: &str, address: Option<&str>, pairing: serde_json::Value) -> RelayBluetooth {
        serde_json::from_value(serde_json::json!({
            "transport": transport, "address": address, "supported": true, "pairing": pairing
        }))
        .unwrap()
    }

    fn pairing(phase: &str, error: Option<&str>, age_ms: u64) -> BlePairing {
        serde_json::from_value(serde_json::json!({
            "phase": phase, "address": "B4:E3:F9:4B:12:08", "error": error, "ageMs": age_ms
        }))
        .unwrap()
    }

    #[test]
    fn only_an_orange_with_a_bluetooth_relay_offers_the_controls_45() {
        let b = serde_json::json!({"transport": "rest", "supported": true});
        assert!(controls(&view("sbc-relay", b.clone())).is_some());
        assert!(controls(&view("cambox-relay", b)).is_none());
        assert!(
            controls(&view("sbc-relay", serde_json::Value::Null)).is_none(),
            "older relay"
        );
        let no = serde_json::json!({"transport": "rest", "supported": false});
        assert!(
            controls(&view("sbc-relay", no)).is_none(),
            "built without Bluetooth"
        );
    }

    #[test]
    fn the_dialog_waits_through_the_relays_restart_45() {
        let b = serde_json::json!({"transport": "ble", "address": "A", "supported": true});
        let live = view("sbc-relay", b);
        let last = controls(&live).cloned();
        let (got, is_live) = dialog_state(Some(&live), None).unwrap();
        assert!(is_live);
        assert_eq!(got.address.as_deref(), Some("A"));
        // The relay restarts: the service has no state for it.
        let mut away = live.clone();
        away.state = None;
        let (got, is_live) = dialog_state(Some(&away), last.as_ref()).unwrap();
        assert!(!is_live);
        assert_eq!(got.address.as_deref(), Some("A"));
        assert_eq!(
            dialog_state(Some(&away), None),
            None,
            "never seen with the controls"
        );
        let no_controls = view("sbc-relay", serde_json::Value::Null);
        assert_eq!(
            dialog_state(Some(&no_controls), last.as_ref()),
            None,
            "a relay that answers without the controls closes the dialog"
        );
        let cambox = view("cambox-relay", serde_json::Value::Null);
        assert_eq!(dialog_state(Some(&cambox), last.as_ref()), None);
        assert_eq!(
            dialog_state(None, last.as_ref()),
            None,
            "the camera left the config"
        );
    }

    #[test]
    fn the_entry_and_the_transport_line_name_the_connection_45() {
        let usb = bt("rest", None, serde_json::Value::Null);
        let ble = bt("ble", Some("B4:E3:F9:4B:12:08"), serde_json::Value::Null);
        assert_eq!(entry_label(&usb), "USB-C");
        assert_eq!(entry_label(&ble), "Bluetooth");
        assert_eq!(transport_text(&usb), "Teraz: USB-C kábel");
        assert_eq!(
            transport_text(&ble),
            "Teraz: Bluetooth (kamera B4:E3:F9:4B:12:08)"
        );
    }

    #[test]
    fn pairing_needs_an_address_and_no_pairing_running_45() {
        assert!(!can_pair(&bt("rest", None, serde_json::Value::Null)));
        assert!(can_pair(&bt("ble", Some("A"), serde_json::Value::Null)));
        let running = serde_json::to_value(pairing("waiting-for-pin", None, 0)).unwrap();
        let b = bt("ble", Some("A"), running);
        assert!(!can_pair(&b));
        assert!(pin_wanted(&b));
        let done = serde_json::to_value(pairing("failed", Some("rejected"), 0)).unwrap();
        let b = bt("ble", Some("A"), done);
        assert!(can_pair(&b));
        assert!(!pin_wanted(&b));
        assert!(pin_ready("123 456"));
        assert!(!pin_ready("12345"));
    }

    #[test]
    fn the_status_line_tells_each_phase_in_slovak_45() {
        let line = |phase, err, age| pairing_line(Some(&pairing(phase, err, age)));
        assert_eq!(line("waiting-for-pin", None, 0).unwrap().1, Tone::Wait);
        assert!(line("waiting-for-pin", None, 0)
            .unwrap()
            .0
            .starts_with("Čakám na kód z kamery"));
        assert_eq!(
            line("paired", None, 0),
            Some(("Spárované".into(), Tone::Ok))
        );
        let (t, tone) = line("failed", Some("rejected"), 0).unwrap();
        assert!(t.starts_with("Chyba: kamera kód neprijala"), "{t}");
        assert_eq!(tone, Tone::Bad);
        let (t, tone) = line("paired", Some("root-left-rw"), 0).unwrap();
        assert!(t.starts_with("Spárované, ale"), "{t}");
        assert_eq!(tone, Tone::Bad);
        // An old result goes; a running pairing never does.
        assert_eq!(line("paired", None, RESULT_SHOW_MS + 1), None);
        assert!(line("checking", None, RESULT_SHOW_MS + 1).is_some());
        assert_eq!(pairing_line(None), None);
        // A newer relay's unknown error still says "Chyba".
        assert!(line("failed", Some("solar-flare"), 0)
            .unwrap()
            .0
            .starts_with("Chyba:"));
    }

    #[test]
    fn answers_become_notes_and_the_camera_choice_45() {
        let ok = |restarting| BleActionAnswer {
            ok: true,
            restarting,
            ..Default::default()
        };
        assert_eq!(
            answer_note(Action::Switch(RelayTransport::Ble), Some(&ok(true)))
                .0
                .unwrap(),
            "Orange sa reštartuje a prejde na Bluetooth (asi 10 sekúnd)."
        );
        assert_eq!(
            answer_note(Action::Switch(RelayTransport::Rest), Some(&ok(false)))
                .0
                .unwrap(),
            "Orange už je takto nastavený."
        );
        assert_eq!(
            answer_note(Action::Pair, Some(&ok(false))),
            (None, Vec::new())
        );
        let two = vec![
            BleCamera {
                address: "A".into(),
                name: "Pocket 4K".into(),
            },
            BleCamera {
                address: "B".into(),
                name: String::new(),
            },
        ];
        let several = BleActionAnswer {
            ok: false,
            refusal: Some(BleRefusal::SeveralCameras),
            cameras: two.clone(),
            restarting: false,
        };
        let (note, cams) = answer_note(Action::Switch(RelayTransport::Ble), Some(&several));
        assert!(note.unwrap().contains("viac kamier"));
        assert_eq!(cams, two);
        assert_eq!(camera_text(&two[0]), "Pocket 4K (A)");
        assert_eq!(camera_text(&two[1]), "B");
        let (note, cams) = answer_note(Action::Pin, None);
        assert!(note.unwrap().contains("nespojil"));
        assert!(cams.is_empty());
        let left = BleActionAnswer {
            ok: true,
            refusal: Some(BleRefusal::RootLeftRw),
            restarting: true,
            ..Default::default()
        };
        assert!(
            answer_note(Action::Switch(RelayTransport::Ble), Some(&left))
                .0
                .unwrap()
                .contains("Povedz technikovi")
        );
    }

    /// The owner's rule (shading#14): never "Web media manager" in a panel text.
    #[test]
    fn no_text_names_the_web_media_manager_45() {
        use BleRefusal::*;
        use PairingError as E;
        let errors = [
            E::NoBluetooth,
            E::CameraNotFound,
            E::PinTimeout,
            E::Rejected,
            E::RootNotWritable,
            E::RootLeftRw,
            E::BondNotStored,
            E::Other,
        ];
        let refusals = [
            Busy,
            NoAddress,
            BadAddress,
            BadPin,
            NotWaitingForPin,
            NoCameraFound,
            SeveralCameras,
            NotSupported,
            RootNotWritable,
            RootLeftRw,
            NotHandheld,
            RelayUnreachable,
            Other,
        ];
        for t in errors
            .map(error_text)
            .into_iter()
            .chain(refusals.map(refusal_text))
            .chain([AWAY_TEXT])
        {
            assert!(!t.contains("Web media manager"), "{t}");
            assert!(!t.is_empty());
        }
    }
}
