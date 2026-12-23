//! shading#87: the camera's own answers about recording and its cards, and the words of the calls.

use bkshading_proto::record::*;
use bkshading_proto::rest::{Record, WorkingSet};
use bkshading_proto::wire::RelayState;
use serde_json::{json, Value};

fn read(v: Value) -> Cards {
    cards(&serde_json::from_value::<WorkingSet>(v).unwrap())
}

fn slot(active: bool, seconds: i64, bytes: i64) -> Value {
    json!({
        "index": 0, "activeDisk": active, "volume": "CAM5", "deviceName": "sd1",
        "remainingRecordTime": seconds, "totalSpace": 512_000_000_000_i64,
        "remainingSpace": bytes, "clipCount": 3
    })
}

#[test]
fn a_camera_without_a_card_answers_only_empty_slots() {
    // Read on cam5, 22.12.2026.
    let v = json!({ "size": 3, "workingset": [null, null, null] });
    assert_eq!(read(v), Cards::NoCard);
}

#[test]
fn a_6k_without_a_card_fills_its_slots_with_zeros() {
    // Read on cam3's 6K, 23.12.2026.
    let empty = |index: i64| {
        json!({
            "activeDisk": false, "clipCount": 0, "deviceName": "", "index": index,
            "remainingRecordTime": 0, "remainingSpace": 0, "totalSpace": 0
        })
    };
    let v = json!({ "size": 3, "workingset": [empty(0), empty(1), empty(2)] });
    assert_eq!(read(v), Cards::NoCard);

    // Beside a card they are no card either.
    let v = json!({ "size": 2, "workingset": [empty(0), slot(false, 900, 9)] });
    let Cards::In { card, all_full } = read(v) else {
        panic!("a card is in")
    };
    assert_eq!(card.name.as_deref(), Some("CAM5"));
    assert!(!all_full);
}

#[test]
fn an_answer_without_a_slot_list_is_no_missing_card() {
    assert_eq!(read(json!({})), Cards::Unknown);
    assert_eq!(read(json!({ "size": 0, "workingset": [] })), Cards::Unknown);
}

#[test]
fn the_active_card_is_the_one_shown() {
    let mut second = slot(true, 7000, 460_000_000_000);
    second["volume"] = json!("");
    let v = json!({ "size": 3, "workingset": [slot(false, 5, 100), null, second] });
    let Cards::In { card, all_full } = read(v) else {
        panic!("a card is in")
    };
    assert_eq!(card.name.as_deref(), Some("sd1"), "no volume name");
    assert_eq!(card.remaining_seconds, Some(7000));
    assert_eq!(card.remaining_bytes, Some(460_000_000_000));
    assert_eq!(card.total_bytes, Some(512_000_000_000));
    assert!(!all_full && !card.is_low());
}

#[test]
fn full_means_that_no_card_has_room() {
    let full = |a: Value, b: Value| match read(json!({ "workingset": [a, b] })) {
        Cards::In { card, all_full } => (card.is_full(), all_full),
        other => panic!("{other:?}"),
    };
    assert_eq!(full(slot(true, 0, 0), Value::Null), (true, true));
    assert_eq!(full(slot(true, 0, 0), slot(false, 900, 9)), (true, false));
}

#[test]
fn a_card_without_numbers_is_neither_full_nor_low() {
    let Cards::In { card, .. } = read(json!({ "workingset": [{ "index": 0 }] })) else {
        panic!("a card is in")
    };
    assert_eq!(card, Card::default());
    assert!(!card.is_full() && !card.is_low());
}

#[test]
fn low_starts_under_a_quarter_of_an_hour() {
    let low = |s| {
        let card = Card {
            remaining_seconds: Some(s),
            ..Card::default()
        };
        card.is_low()
    };
    assert_eq!((low(900), low(899)), (false, true));
}

#[test]
fn an_answer_without_the_flag_is_not_an_idle_camera() {
    let r: Record = serde_json::from_value(json!({})).unwrap();
    assert_eq!(r.recording, None);
}

#[test]
fn an_older_relay_says_nothing_about_recording() {
    let mut old = serde_json::to_value(RelayState::offline("0.2.47")).unwrap();
    old.as_object_mut().unwrap().remove("recording");
    let st: RelayState = serde_json::from_value(old).unwrap();
    assert_eq!(st.recording, None);
}

#[test]
fn a_misspelt_request_never_means_every_camera() {
    let ask = |v: Value| serde_json::from_value::<RecordAsk>(v);
    assert_eq!(ask(json!({})).unwrap(), RecordAsk::default());
    assert!(ask(json!({ "camera": "cam1" })).is_err());
    assert!(ask(json!({ "cameras": "cam1" })).is_err());
}

#[test]
fn a_press_is_ok_only_when_nothing_failed() {
    let good = |id: &str| RecordOutcome {
        id: id.into(),
        ok: true,
        refusal: None,
        camera_status: None,
    };
    let bad = |id: &str, why| RecordOutcome::refused(id, why);
    let start = |c| RecordResult::of(RecordPress::Start, c).ok;
    assert!(start(vec![
        good("cam1"),
        bad("cam4", RecordRefusal::Bluetooth)
    ]));
    assert!(!start(vec![
        good("cam1"),
        bad("cam2", RecordRefusal::NoCard)
    ]));
    assert!(!start(vec![bad("cam4", RecordRefusal::Bluetooth)]));
    assert!(!start(vec![]));
    assert!(RecordResult::of(RecordPress::Stop, vec![]).ok);
}

#[test]
fn a_newer_word_does_not_break_the_reader() {
    let r: RecordOutcome =
        serde_json::from_value(json!({ "id": "cam1", "ok": false, "refusal": "too-hot" })).unwrap();
    assert_eq!(r.refusal, Some(RecordRefusal::Unknown));
    let a: RecordView = serde_json::from_value(json!({ "alarm": "on-fire" })).unwrap();
    assert_eq!(a.alarm, Some(RecordAlarm::Unknown));
}
