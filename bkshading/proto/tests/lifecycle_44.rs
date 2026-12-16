//! shading#44: the panel lifecycle wire types — the kinds' words, serde tolerance for a newer
//! panel's kind, the batch checks and the wall-clock placement of a queued event.

use bkshading_proto::lifecycle::{
    event_wall_ms, parse_batch, valid_panel_id, LifecycleBatch, LifecycleEvent, LifecycleKind,
    LifecycleRefusal, MAX_BATCH_EVENTS,
};

#[test]
fn every_kind_round_trips_as_its_kebab_word() {
    for kind in [
        LifecycleKind::Start,
        LifecycleKind::Visible,
        LifecycleKind::Hidden,
        LifecycleKind::WsOpen,
        LifecycleKind::WsClosed,
        LifecycleKind::Freeze,
        LifecycleKind::Resume,
        LifecycleKind::Pagehide,
        LifecycleKind::Stall,
    ] {
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, format!("\"{}\"", kind.text()));
        assert_eq!(serde_json::from_str::<LifecycleKind>(&json).unwrap(), kind);
    }
    assert_eq!(LifecycleKind::WsClosed.text(), "ws-closed");
}

#[test]
fn a_kind_from_a_newer_panel_is_unknown_never_a_refused_batch() {
    let b = parse_batch(
        r#"{"panel":"ab12","events":[{"kind":"prerender","ageMs":5},{"kind":"hidden","ageMs":9}]}"#,
    )
    .unwrap();
    assert_eq!(b.events[0].kind, LifecycleKind::Unknown);
    assert_eq!(b.events[1].kind, LifecycleKind::Hidden);
    assert_eq!(b.age_ms, None);
}

#[test]
fn the_batch_shape_is_camel_case_and_stalled_ms_only_when_set() {
    let batch = LifecycleBatch {
        panel: "a1".into(),
        age_ms: Some(30_000),
        events: vec![
            LifecycleEvent {
                kind: LifecycleKind::Stall,
                age_ms: 29_000,
                stalled_ms: Some(12_500),
            },
            LifecycleEvent {
                kind: LifecycleKind::WsOpen,
                age_ms: 29_100,
                stalled_ms: None,
            },
        ],
    };
    let json = serde_json::to_string(&batch).unwrap();
    assert_eq!(
        json,
        r#"{"panel":"a1","ageMs":30000,"events":[{"kind":"stall","ageMs":29000,"stalledMs":12500},{"kind":"ws-open","ageMs":29100}]}"#
    );
    assert_eq!(parse_batch(&json).unwrap(), batch);
}

#[test]
fn garbage_too_many_events_and_a_bad_panel_id_are_refused() {
    assert_eq!(parse_batch("not json"), Err(LifecycleRefusal::Malformed));
    assert_eq!(
        parse_batch(r#"{"panel":"a","events":[{"kind":"hidden"}]}"#),
        Err(LifecycleRefusal::Malformed),
        "an event without its age"
    );
    let many: Vec<String> = (0..=MAX_BATCH_EVENTS)
        .map(|i| format!(r#"{{"kind":"hidden","ageMs":{i}}}"#))
        .collect();
    assert_eq!(
        parse_batch(&format!(r#"{{"panel":"a","events":[{}]}}"#, many.join(","))),
        Err(LifecycleRefusal::TooMany)
    );
    let exact = &many[..MAX_BATCH_EVENTS];
    assert!(parse_batch(&format!(
        r#"{{"panel":"a","events":[{}]}}"#,
        exact.join(",")
    ))
    .is_ok());
    for bad in ["", "a b", "a\nevent=forged", &"x".repeat(65)] {
        let body = serde_json::json!({"panel": bad, "events": []}).to_string();
        assert_eq!(
            parse_batch(&body),
            Err(LifecycleRefusal::Invalid),
            "{bad:?}"
        );
    }
    assert!(valid_panel_id("0f3a-9c"));
    assert!(valid_panel_id(&"x".repeat(64)));
    assert_eq!(LifecycleRefusal::TooMany.text(), "too-many");
}

#[test]
fn a_queued_event_is_placed_before_the_receive_time_by_its_age() {
    // Sent at page age 100 s, received at wall 1_000_000: an event at age 40 s was 60 s earlier.
    assert_eq!(event_wall_ms(1_000_000, Some(100_000), 40_000), 940_000);
    assert_eq!(event_wall_ms(1_000_000, Some(100_000), 100_000), 1_000_000);
    // No batch age, or an event "after" the send: the receive time, never later.
    assert_eq!(event_wall_ms(1_000_000, None, 40_000), 1_000_000);
    assert_eq!(event_wall_ms(1_000_000, Some(10), 50), 1_000_000);
    assert_eq!(event_wall_ms(5, Some(100_000), 0), 0);
}
