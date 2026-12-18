//! The rules + texts of the handheld's connection row and dialog (shading#45, mockup
//! `docs/mockups/ble-connection-v1.html`).

use super::*;

const CAM: &str = "B4:E3:F9:4B:12:08";

fn view(transport: &str, online: bool, bluetooth: serde_json::Value) -> CameraView {
    serde_json::from_value(serde_json::json!({
        "id": "cam3", "label": "Cam 3", "transport": transport, "hasPreview": false,
        "reachable": true, "grabFps": null, "fpsSync": "unknown",
        "state": {
            "online": online, "camera": null, "params": {}, "caps": null,
            "fpsSupported": false, "version": "0.2.25", "bluetooth": bluetooth
        }
    }))
    .unwrap()
}

fn bt(json: serde_json::Value) -> RelayBluetooth {
    serde_json::from_value(json).unwrap()
}

fn pairing(phase: &str, error: Option<&str>, age_ms: u64) -> BlePairing {
    serde_json::from_value(serde_json::json!({
        "phase": phase, "address": CAM, "error": error, "ageMs": age_ms
    }))
    .unwrap()
}

fn cam(custom: Option<&str>, name: &str, paired: bool, in_use: bool) -> BleCamera {
    BleCamera {
        address: CAM.into(),
        name: name.into(),
        paired,
        in_use,
        custom_name: custom.map(str::to_string),
        ..Default::default()
    }
}

#[test]
fn only_an_orange_with_a_bluetooth_relay_offers_the_controls_45() {
    let b = serde_json::json!({"transport": "rest", "supported": true});
    assert!(controls(&view("sbc-relay", true, b.clone())).is_some());
    assert!(controls(&view("cambox-relay", true, b)).is_none());
    assert!(controls(&view("sbc-relay", true, serde_json::Value::Null)).is_none());
    let no = serde_json::json!({"transport": "rest", "supported": false});
    assert!(controls(&view("sbc-relay", true, no)).is_none());
}

#[test]
fn the_dialog_waits_through_the_relays_restart_45() {
    let b = serde_json::json!({"transport": "ble", "address": "A", "supported": true});
    let live = view("sbc-relay", true, b);
    let last = controls(&live).cloned();
    assert!(dialog_state(Some(&live), None).unwrap().1);
    let mut away = live.clone();
    away.state = None;
    let (got, is_live) = dialog_state(Some(&away), last.as_ref()).unwrap();
    assert!(!is_live);
    assert_eq!(got.address.as_deref(), Some("A"));
    assert_eq!(dialog_state(Some(&away), None), None);
    let no_controls = view("sbc-relay", true, serde_json::Value::Null);
    assert_eq!(dialog_state(Some(&no_controls), last.as_ref()), None);
    assert_eq!(dialog_state(None, last.as_ref()), None);
}

/// Mockup frames A, D, D2: the way, the dot, the camera's name on the block.
#[test]
fn the_blocks_connection_row_names_the_way_and_the_camera_45() {
    let usb = link_line(
        &view(
            "sbc-relay",
            true,
            serde_json::json!({"transport": "rest", "supported": true}),
        ),
        None,
        0.0,
    )
    .unwrap();
    assert_eq!(
        (usb.icon(), usb.way(), usb.dot(), usb.sub.as_str()),
        ("⎓", "USB-C kábel", "pripojená", USB_SUB)
    );
    let named = serde_json::json!({
        "transport": "ble", "address": CAM, "supported": true,
        "customName": "cam5", "advertisedName": "Pocket Cinema Camera 6K Pro"
    });
    let ble = link_line(&view("sbc-relay", true, named.clone()), None, 0.0).unwrap();
    assert_eq!(
        (ble.icon(), ble.way(), ble.dot(), ble.sub.as_str()),
        ("ᛒ", "Bluetooth", "pripojená", "cam5")
    );
    // D2: the link dropped (the relay answers, the camera does not).
    let down = link_line(&view("sbc-relay", false, named), None, 0.0).unwrap();
    assert_eq!((down.connected(), down.dot()), (false, "odpojená"));
    let advertised = serde_json::json!({
        "transport": "ble", "address": CAM, "supported": true,
        "advertisedName": "Pocket Cinema Camera 4K"
    });
    assert_eq!(
        link_line(&view("sbc-relay", true, advertised), None, 0.0)
            .unwrap()
            .sub,
        "Pocket Cinema Camera 4K"
    );
    let bare = serde_json::json!({"transport": "ble", "address": CAM, "supported": true});
    assert_eq!(
        link_line(&view("sbc-relay", true, bare), None, 0.0)
            .unwrap()
            .sub,
        CAM
    );
    let none = serde_json::json!({"transport": "ble", "supported": true});
    assert_eq!(
        link_line(&view("sbc-relay", true, none), None, 0.0)
            .unwrap()
            .sub,
        "kamera nevybraná"
    );
    assert_eq!(
        link_line(
            &view(
                "cambox-relay",
                true,
                serde_json::json!({"transport": "rest", "supported": true})
            ),
            None,
            0.0
        ),
        None
    );
}

#[test]
fn the_signal_has_four_bars_and_none_when_unknown_45() {
    assert_eq!(signal_bars(Some(-50)), 4);
    assert_eq!(signal_bars(Some(-60)), 4);
    assert_eq!(signal_bars(Some(-61)), 3);
    assert_eq!(signal_bars(Some(-75)), 2);
    assert_eq!(signal_bars(Some(-86)), 1);
    assert_eq!(signal_bars(None), 0);
    assert_eq!(signal_title(Some(-61)), "signál -61 dBm");
}

/// The owner's rename (15.12.2026): the custom name replaces the advertised one, which stays as
/// the small second line; no name at all = the address.
#[test]
fn a_camera_row_shows_the_custom_name_then_the_advertised_one_45() {
    let c = cam(Some("cam5"), "Pocket Cinema Camera 4K", true, true);
    assert_eq!(camera_title(&c), "cam5");
    assert_eq!(
        camera_sub(&c, Link::Up),
        "Pocket Cinema Camera 4K · pripojená"
    );
    assert_eq!(
        camera_sub(&c, Link::Down),
        "Pocket Cinema Camera 4K · odpojená"
    );
    assert_eq!(badge(&c), ("používa sa", "used"));
    assert_eq!(row_action(&c, true), RowAction::None);
    let c = cam(None, "Pocket Cinema Camera 4K", true, false);
    assert_eq!(camera_title(&c), "Pocket Cinema Camera 4K");
    assert_eq!(camera_sub(&c, Link::Up), "spárovaná s týmto Orange");
    assert_eq!(badge(&c), ("spárovaná", "paired"));
    assert_eq!(row_action(&c, true), RowAction::Connect);
    let c = cam(None, "", false, false);
    assert_eq!(camera_title(&c), CAM);
    assert_eq!(camera_sub(&c, Link::Up), "ešte nepoužitá");
    assert_eq!(badge(&c), ("nespárovaná", "unpaired"));
    assert_eq!(row_action(&c, true), RowAction::Pair);
    let c = cam(Some("cam6"), "", false, false);
    assert_eq!(
        camera_sub(&c, Link::Up),
        "ešte nepoužitá",
        "no empty advertised name"
    );
    assert_eq!(
        connect_text(Some("cam3")),
        "Prepnúť ručný Orange Pi na túto kameru. Spojenie s cam3 sa ukončí."
    );
}

/// Mockup C / C2: the code step.
#[test]
fn the_code_step_sends_six_digits_only_while_the_camera_waits_45() {
    assert_eq!(code_digits("48 20a17x9"), "482017");
    assert_eq!(code_digits("12"), "12");
    let waiting = pairing("waiting-for-pin", None, 30_000);
    assert!(code_sendable(Some(&waiting), "482017"));
    assert!(!code_sendable(Some(&waiting), "48201"));
    assert!(!code_sendable(
        Some(&pairing("starting", None, 0)),
        "482017"
    ));
    assert!(!code_sendable(None, "482017"));
    assert_eq!(
        pairing_wait_text(Some(&waiting), false).unwrap(),
        format!("Kamera čaká na kód ešte {} s.", PIN_TIMEOUT_S - 30)
    );
    let rejected = pairing("failed", Some("rejected"), 0);
    assert!(wrong_code(Some(&rejected), true));
    assert_eq!(
        pairing_wait_text(Some(&rejected), true),
        None,
        "the red banner says it"
    );
    // No code sent (the camera's menu closed, or an old record): no red code, no automatic
    // re-pair, the reason in words.
    assert!(!wrong_code(Some(&rejected), false));
    assert!(pairing_wait_text(Some(&rejected), false)
        .unwrap()
        .contains("menu Bluetooth"));
    assert!(pairing_restartable(Some(&rejected)));
    assert!(!pairing_restartable(Some(&waiting)));
    assert!(!pairing_restartable(Some(&pairing("paired", None, 0))));
    assert!(pairing_restartable(None));
    let timeout = pairing("failed", Some("pin-timeout"), 0);
    assert!(!wrong_code(Some(&timeout), true));
    assert_eq!(
        pairing_wait_text(Some(&timeout), true).unwrap(),
        "Chyba: kód nebol zadaný včas. Skús znova."
    );
    assert_eq!(pairing_tone(&timeout), Tone::Bad);
    assert_eq!(pairing_tone(&waiting), Tone::Wait);
    assert_eq!(pairing_tone(&pairing("paired", None, 0)), Tone::Ok);
    assert!(pairing_wait_text(Some(&pairing("paired", None, 0)), true)
        .unwrap()
        .contains("reštart"));
    // Paired without the switch: never the restart promise.
    for (e, want) in [
        ("canceled", "ostal na doterajšom spojení (zrušené)"),
        ("not-switched", "nevie zapísať prepnutie"),
        ("root-left-rw", "zostal v režime zápisu"),
    ] {
        let p = pairing("paired", Some(e), 0);
        let t = pairing_wait_text(Some(&p), true).unwrap();
        assert!(t.contains(want) && !t.contains("reštart"), "{e}: {t}");
        assert_eq!(pairing_tone(&p), Tone::Bad);
    }
    let b = bt(serde_json::json!({
        "transport": "rest", "supported": true,
        "pairing": {"phase": "waiting-for-pin", "address": CAM.to_ascii_lowercase(), "ageMs": 0}
    }));
    assert!(pairing_of(&b, CAM).is_some());
    assert!(pairing_of(&b, "7C:9E:BD:00:11:22").is_none());
}

#[test]
fn answers_become_notes_45() {
    let ok = |restarting| BleActionAnswer {
        ok: true,
        restarting,
        ..Default::default()
    };
    assert_eq!(
        answer_note(Action::Switch(RelayTransport::Ble), Some(&ok(true))).unwrap(),
        "Orange sa reštartuje a prejde na Bluetooth (asi 10 sekúnd)."
    );
    assert_eq!(
        answer_note(Action::Switch(RelayTransport::Rest), Some(&ok(false))).unwrap(),
        "Orange už je takto nastavený."
    );
    assert_eq!(
        answer_note(Action::Scan, Some(&ok(false))).unwrap(),
        NONE_IN_RANGE
    );
    let found = BleActionAnswer {
        ok: true,
        cameras: vec![cam(None, "x", false, false)],
        ..Default::default()
    };
    assert_eq!(answer_note(Action::Scan, Some(&found)), None);
    assert_eq!(answer_note(Action::Pair, Some(&ok(false))), None);
    assert_eq!(answer_note(Action::Name, Some(&ok(false))), None);
    assert!(answer_note(Action::Cancel, None)
        .unwrap()
        .contains("nespojil"));
    let busy = BleActionAnswer::refused(BleRefusal::Busy);
    assert!(answer_note(Action::Scan, Some(&busy))
        .unwrap()
        .contains("Počkaj"));
    let bad = BleActionAnswer::refused(BleRefusal::BadName);
    assert_eq!(
        answer_note(Action::Name, Some(&bad)).unwrap(),
        "Meno môže mať najviac 32 znakov."
    );
    let left = BleActionAnswer {
        ok: true,
        refusal: Some(BleRefusal::RootLeftRw),
        restarting: true,
        ..Default::default()
    };
    assert!(
        answer_note(Action::Switch(RelayTransport::Ble), Some(&left))
            .unwrap()
            .contains("Povedz technikovi")
    );
    let name_left = BleActionAnswer {
        ok: true,
        refusal: Some(BleRefusal::RootLeftRw),
        ..Default::default()
    };
    assert!(answer_note(Action::Name, Some(&name_left))
        .unwrap()
        .contains("Povedz technikovi"));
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
        E::Canceled,
        E::NotSwitched,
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
        BadName,
        NamesNotWritten,
        ScanFailed,
        Other,
    ];
    let fixed = [
        AWAY_TEXT,
        LINK_TITLE,
        USB_SUB,
        DIALOG_SUB,
        RANGE_HINT,
        SCAN_AGAIN,
        SCANNING,
        SCANNING_ROW,
        NONE_IN_RANGE,
        TO_USB,
        CONNECT,
        PAIR_AND_CONNECT,
        PAIR_STEPS[0],
        PAIR_STEPS[1],
        WRONG_CODE,
        CODE_CHANGES,
        RENAME_TITLE,
        SAVE,
        CANCEL,
    ];
    for t in errors
        .map(error_text)
        .into_iter()
        .chain(refusals.map(refusal_text))
        .chain(fixed)
    {
        assert!(!t.contains("Web media manager"), "{t}");
        assert!(!t.is_empty());
    }
}

#[test]
fn the_pair_button_waits_for_a_requested_pairing_to_show_45() {
    let waiting = BlePairing {
        phase: PairingPhase::WaitingForPin,
        address: CAM.into(),
        error: None,
        age_ms: 0,
    };
    let failed = BlePairing {
        phase: PairingPhase::Failed,
        error: Some(PairingError::Rejected),
        ..waiting.clone()
    };
    // Asked, the relay's state not here yet: the button waits, never a second pairing ("busy").
    assert_eq!(pair_send(None, "123456", true), PairSend::Wait);
    assert_eq!(pair_send(Some(&failed), "123456", true), PairSend::Wait);
    // The relay waits for the code: 6 digits send it, fewer wait.
    assert_eq!(pair_send(Some(&waiting), "123456", true), PairSend::Pin);
    assert_eq!(pair_send(Some(&waiting), "1234", false), PairSend::Wait);
    // An ended pairing nobody re-asked for starts again.
    assert_eq!(pair_send(Some(&failed), "", false), PairSend::Restart);
    assert_eq!(pair_send(None, "", false), PairSend::Restart);
}

#[test]
fn a_pairing_record_is_ours_only_when_it_began_after_the_request_45() {
    let failed = |age| BlePairing {
        phase: PairingPhase::Failed,
        address: CAM.into(),
        error: Some(PairingError::Rejected),
        age_ms: age,
    };
    // Asked 2.5 s ago: a failure 0.4 s old is this request's (the relay failed it between pushes).
    assert!(pairing_is_ours(&failed(400), 2_500.0));
    // A failure 40 s old is an earlier attempt's.
    assert!(!pairing_is_ours(&failed(40_000), 2_500.0));
    // A running pairing is always ours.
    let waiting = BlePairing {
        phase: PairingPhase::WaitingForPin,
        error: None,
        ..failed(40_000)
    };
    assert!(pairing_is_ours(&waiting, 0.0));
}

#[test]
fn a_pairing_row_ignores_the_record_of_an_earlier_pairing_45() {
    let old = pairing("paired", None, 60_000);
    let fresh = pairing("waiting-for-pin", None, 300);
    // This dialog pairs the row's camera: an older record reads as none.
    assert_eq!(own_pairing(Some(&old), true, 1_000.0), None);
    assert_eq!(own_pairing(Some(&fresh), true, 1_000.0), Some(&fresh));
    // Nothing reads as Paired then, so a refused request can be started again.
    assert_eq!(
        pair_send(own_pairing(Some(&old), true, 1_000.0), "", false),
        PairSend::Restart
    );
    assert_eq!(pair_send(Some(&old), "", false), PairSend::Wait);
    // A row this dialog is not pairing shows the relay's record as it is.
    assert_eq!(own_pairing(Some(&old), false, 1_000.0), Some(&old));
    assert_eq!(own_pairing(None, true, 1_000.0), None);
}

#[test]
fn only_a_paired_record_younger_than_the_request_closes_the_row_45() {
    // Asked 2.5 s ago: a `paired` 0.4 s old is this request's outcome.
    assert!(paired_now(Some(&pairing("paired", None, 400)), 2_500.0));
    // A `paired` a minute old is an earlier pairing's (CI run 49530575682): the new one runs on.
    assert!(!paired_now(Some(&pairing("paired", None, 60_000)), 2_500.0));
    // Right at the tap, before any push: the record the panel holds is never this tap's.
    assert!(!paired_now(Some(&pairing("paired", None, 1)), 0.0));
    // Any other phase, or no record, closes nothing.
    assert!(!paired_now(
        Some(&pairing("waiting-for-pin", None, 100)),
        2_500.0
    ));
    assert!(!paired_now(
        Some(&pairing("failed", Some("canceled"), 100)),
        2_500.0
    ));
    assert!(!paired_now(None, 2_500.0));
}

#[test]
fn a_cancel_owed_to_a_pair_request_on_its_way_goes_with_its_own_answer_45() {
    let mut r = PairRequests::default();
    // Nothing on its way: the cancel goes now.
    assert!(!r.cancel_all());
    let first = r.start();
    // Zrušiť while the first is on its way, then a second row is tapped.
    assert!(r.cancel_all());
    let second = r.start();
    assert!(r.latest(second) && !r.latest(first));
    // The second's answer sends no cancel (none owed), and never consumes the first's debt.
    assert!(!r.answered(second, Some(true)));
    // The first's answer sends its cancel; a refused one (nothing started) does not.
    assert!(
        !r.answered(first, None),
        "the newer request was taken: its pairing runs"
    );
    let third = r.start();
    assert!(r.cancel_all());
    assert!(!r.answered(third, Some(false)));
    assert!(!r.cancel_all(), "every request settled");
}

#[test]
fn an_unanswered_request_still_cancels_unless_a_newer_one_was_taken_45() {
    let mut r = PairRequests::default();
    let a = r.start();
    assert!(r.cancel_all());
    // No answer and nothing newer: the request may have started the pairing.
    assert!(r.answered(a, None));
    let b = r.start();
    assert!(r.cancel_all());
    // A taken request owes its cancel.
    assert!(r.answered(b, Some(true)));
}

/// Owner 15.12.2026: the camera the relay is set up for showed "používa sa" + "odpojená" after
/// its bond was lost, and tapping it did nothing. A camera in use whose link is down must offer
/// its way back: pair an unpaired one, reconnect a paired one. Only a live link needs nothing.
#[test]
fn a_camera_in_use_without_a_link_can_be_paired_again_45() {
    let unpaired = cam(None, "Pocket Cinema Camera 4K", false, true);
    assert_eq!(row_action(&unpaired, false), RowAction::Pair);
    assert_eq!(row_action(&unpaired, true), RowAction::None);
    let paired = cam(None, "Pocket Cinema Camera 4K", true, true);
    assert_eq!(row_action(&paired, false), RowAction::Connect);
    assert_eq!(row_action(&paired, true), RowAction::None);
}

/// Owner 15.12.2026: after "Pripojiť" the block said "odpojená", then "pripojená"; meanwhile it
/// must say the Orange connects. A running or paired pairing, or the operator's own pairing or
/// switch within the grace, reads "pripája sa"; a failed pairing or an old step reads "odpojená".
#[test]
fn the_link_reads_connecting_while_the_orange_gets_to_the_camera_45() {
    let mut b = RelayBluetooth {
        transport: RelayTransport::Ble,
        address: Some(CAM.into()),
        supported: true,
        ..Default::default()
    };
    assert_eq!(link_state(true, Some(&b), None, 0.0), Link::Up);
    assert_eq!(link_state(false, Some(&b), None, 0.0), Link::Down);
    assert_eq!(
        link_state(false, Some(&b), Some(1_000.0), 20_000.0),
        Link::Connecting
    );
    assert_eq!(
        link_state(false, Some(&b), Some(1_000.0), 1_000.0 + CONNECT_GRACE_MS),
        Link::Down
    );
    for (phase, want) in [
        (PairingPhase::WaitingForPin, Link::Connecting),
        (PairingPhase::Paired, Link::Connecting),
        (PairingPhase::Failed, Link::Down),
    ] {
        b.pairing = Some(BlePairing {
            phase,
            address: CAM.into(),
            error: None,
            age_ms: 0,
        });
        assert_eq!(
            link_state(false, Some(&b), Some(1_000.0), 2_000.0),
            want,
            "{phase:?}"
        );
    }
    assert_eq!(link_word(Link::Connecting), "pripája sa");
    let c = cam(None, "Pocket Cinema Camera 4K", true, true);
    assert_eq!(camera_sub(&c, Link::Connecting), "pripája sa");
}

#[test]
fn only_a_taken_code_or_a_restarting_switch_to_bluetooth_starts_connecting_45() {
    let ok = |restarting| BleActionAnswer {
        ok: true,
        restarting,
        ..Default::default()
    };
    assert!(starts_connecting(Action::Pin, Some(&ok(false))));
    assert!(starts_connecting(
        Action::Switch(RelayTransport::Ble),
        Some(&ok(true))
    ));
    assert!(!starts_connecting(
        Action::Switch(RelayTransport::Ble),
        Some(&ok(false))
    ));
    assert!(!starts_connecting(
        Action::Switch(RelayTransport::Rest),
        Some(&ok(true))
    ));
    assert!(!starts_connecting(Action::Pair, Some(&ok(false))));
    let refused = BleActionAnswer {
        ok: false,
        ..Default::default()
    };
    assert!(!starts_connecting(Action::Pin, Some(&refused)));
    assert!(!starts_connecting(Action::Pin, None));
}

/// Review of PR #57: only a fresh pairing record of the CONFIGURED camera counts (the relay keeps
/// its last record), and a USB-C relay never reads "pripája sa".
#[test]
fn only_a_fresh_pairing_of_the_configured_camera_reads_connecting_45() {
    let rec = |address: &str, phase, age_ms| BlePairing {
        phase,
        address: address.into(),
        error: None,
        age_ms,
    };
    let mut b = RelayBluetooth {
        transport: RelayTransport::Ble,
        address: Some(CAM.into()),
        supported: true,
        ..Default::default()
    };
    // A paired record from long ago (the bond was lost since): odpojená, not pripája sa forever.
    b.pairing = Some(rec(CAM, PairingPhase::Paired, 600_000));
    assert_eq!(link_state(false, Some(&b), None, 0.0), Link::Down);
    // Another camera's pairing says nothing about the configured one.
    b.pairing = Some(rec("7C:9E:BD:00:11:22", PairingPhase::Starting, 0));
    assert_eq!(link_state(false, Some(&b), None, 0.0), Link::Down);
    b.pairing = Some(rec("7C:9E:BD:00:11:22", PairingPhase::Failed, 0));
    assert_eq!(
        link_state(false, Some(&b), Some(1_000.0), 2_000.0),
        Link::Connecting
    );
    // The configured camera's fresh failure wins over the grace.
    b.pairing = Some(rec(CAM, PairingPhase::Failed, 0));
    assert_eq!(
        link_state(false, Some(&b), Some(1_000.0), 2_000.0),
        Link::Down
    );
    // On the USB-C cable there is no Bluetooth link to wait for.
    b.pairing = None;
    b.transport = RelayTransport::Rest;
    assert_eq!(
        link_state(false, Some(&b), Some(1_000.0), 2_000.0),
        Link::Down
    );
    assert_eq!(link_state(true, Some(&b), None, 0.0), Link::Up);
    assert_eq!(link_state(false, None, Some(1_000.0), 2_000.0), Link::Down);
}

#[test]
fn an_older_running_record_does_not_prove_the_pair_request_arrived_45() {
    // Asked 50 ms ago; the service still shows an earlier pairing waiting for its PIN (40 s old).
    let earlier = pairing("waiting-for-pin", None, 40_000);
    assert!(!pair_request_seen(&earlier, 50.0));
    // The relay's own record of this request (started 20 ms ago) does.
    let ours = pairing("starting", None, 20);
    assert!(pair_request_seen(&ours, 50.0));
    // So does a failure that began after the request.
    let failed = pairing("failed", Some("rejected"), 10);
    assert!(pair_request_seen(&failed, 50.0));
}

/// shading#45 (live cam4-shading 16.12.2026: two PIN posts 1.7 s apart for one code): once a
/// code is out for the relay's wait, neither a second tap nor Enter sends again; a restart of an
/// ended pairing is still offered, and so is a code the relay refused.
#[test]
fn a_code_goes_once_per_wait_45() {
    let waiting = pairing("waiting-for-pin", None, 0);
    let failed = pairing("failed", Some("other"), 0);
    assert_eq!(
        pair_send_once(Some(&waiting), "123456", false, false),
        PairSend::Pin
    );
    // Sent: the panel's state still reads waiting-for-pin until the next push, the button waits.
    assert_eq!(
        pair_send_once(Some(&waiting), "123456", false, true),
        PairSend::Wait
    );
    assert_eq!(
        pair_send_once(Some(&waiting), "654321", false, true),
        PairSend::Wait,
        "another code for the same wait waits too"
    );
    // The pairing ended: starting it again is the operator's way on.
    assert_eq!(
        pair_send_once(Some(&failed), "123456", false, true),
        PairSend::Restart
    );
    // Fewer digits and a request on its way are unchanged.
    assert_eq!(
        pair_send_once(Some(&waiting), "1234", false, false),
        PairSend::Wait
    );
    assert_eq!(pair_send_once(None, "123456", true, false), PairSend::Wait);
}

#[test]
fn only_a_code_the_relay_took_stays_out_45() {
    assert!(code_still_out(Some(&BleActionAnswer::ok())));
    assert!(!code_still_out(Some(&BleActionAnswer::refused(
        BleRefusal::NotWaitingForPin
    ))));
    assert!(!code_still_out(Some(&BleActionAnswer::refused(
        BleRefusal::BadPin
    ))));
    assert!(
        !code_still_out(None),
        "no answer: the operator may send again"
    );
}
