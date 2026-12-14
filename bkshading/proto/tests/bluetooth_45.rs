//! shading#45: the Orange's Bluetooth controls on the wire — additive, and never breaking a parse.

use bkshading_proto::bluetooth::{
    ble_address_ok, parse_pin, BleActionAnswer, BlePairing, BleRefusal, PairingError, PairingPhase,
    RelayBluetooth, RelayTransport, TransportRequest,
};
use bkshading_proto::wire::RelayState;

#[test]
fn an_older_relays_state_reads_with_no_bluetooth_45() {
    let mut v = serde_json::to_value(RelayState::offline("0.2.23")).unwrap();
    v.as_object_mut().unwrap().remove("bluetooth");
    let st: RelayState = serde_json::from_value(v).unwrap();
    assert_eq!(st.bluetooth, None);
}

#[test]
fn the_bluetooth_block_is_camel_and_kebab_case_45() {
    let mut st = RelayState::offline("0.2.24");
    st.bluetooth = Some(RelayBluetooth {
        transport: RelayTransport::Ble,
        address: Some("B4:E3:F9:4B:12:08".into()),
        supported: true,
        pairing: Some(BlePairing {
            phase: PairingPhase::WaitingForPin,
            address: "B4:E3:F9:4B:12:08".into(),
            error: Some(PairingError::RootLeftRw),
            age_ms: 1200,
        }),
    });
    let v = serde_json::to_value(&st).unwrap();
    assert_eq!(
        v["bluetooth"],
        serde_json::json!({
            "transport": "ble",
            "address": "B4:E3:F9:4B:12:08",
            "supported": true,
            "pairing": {
                "phase": "waiting-for-pin",
                "address": "B4:E3:F9:4B:12:08",
                "error": "root-left-rw",
                "ageMs": 1200
            }
        })
    );
    let back: RelayState = serde_json::from_value(v).unwrap();
    assert_eq!(back, st);
}

#[test]
fn a_newer_peers_words_never_break_a_parse_45() {
    let b: RelayBluetooth = serde_json::from_value(serde_json::json!({
        "transport": "wifi",
        "pairing": {"phase": "bonding", "address": "x", "error": "battery-low"}
    }))
    .unwrap();
    assert_eq!(b.transport, RelayTransport::Unknown);
    let p = b.pairing.unwrap();
    assert_eq!(p.phase, PairingPhase::Unknown);
    assert_eq!(p.error, Some(PairingError::Other));
    assert!(!b.supported);
    let a: BleActionAnswer =
        serde_json::from_value(serde_json::json!({"ok": false, "refusal": "solar-flare"})).unwrap();
    assert_eq!(a.refusal, Some(BleRefusal::Other));
    assert!(a.cameras.is_empty() && !a.restarting);
}

#[test]
fn the_requests_read_their_wire_names_45() {
    let t: TransportRequest = serde_json::from_value(
        serde_json::json!({"transport": "ble", "bleAddress": "AA:BB:CC:DD:EE:FF"}),
    )
    .unwrap();
    assert_eq!(t.transport, RelayTransport::Ble);
    assert_eq!(t.ble_address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
    let t: TransportRequest =
        serde_json::from_value(serde_json::json!({"transport": "rest"})).unwrap();
    assert_eq!(t.ble_address, None);
    assert_eq!(RelayTransport::Ble.env_word(), "ble");
    assert_eq!(RelayTransport::Rest.env_word(), "rest");
    assert_eq!(
        serde_json::to_value(BleRefusal::SeveralCameras).unwrap(),
        serde_json::json!("several-cameras")
    );
}

#[test]
fn a_pairing_runs_until_paired_or_failed_45() {
    let p = |phase| BlePairing {
        phase,
        address: String::new(),
        error: None,
        age_ms: 0,
    };
    assert!(p(PairingPhase::Starting).running());
    assert!(p(PairingPhase::WaitingForPin).running());
    assert!(p(PairingPhase::Checking).running());
    assert!(!p(PairingPhase::Paired).running());
    assert!(!p(PairingPhase::Failed).running());
    assert!(!p(PairingPhase::Unknown).running());
}

#[test]
fn addresses_and_pins_are_checked_45() {
    assert!(ble_address_ok("B4:E3:F9:4B:12:08"));
    assert!(ble_address_ok("b4:e3:f9:4b:12:08"));
    assert!(!ble_address_ok("B4:E3:F9:4B:12"));
    assert!(!ble_address_ok("B4:E3:F9:4B:12:0G"));
    assert!(!ble_address_ok("B4-E3-F9-4B-12-08"));
    assert!(!ble_address_ok("B4:E3:F9:4B:12:080"));
    assert_eq!(parse_pin("123456"), Some(123_456));
    assert_eq!(parse_pin(" 012 345 "), Some(12_345));
    assert_eq!(parse_pin("12345"), None);
    assert_eq!(parse_pin("1234567"), None);
    assert_eq!(parse_pin("12a456"), None);
    assert_eq!(parse_pin(""), None);
}
