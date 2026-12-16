//! shading#43: the per-control usage events, their checks and the summary.

use bkshading_proto::usage::{
    is_expired, parse_batch, valid_day, UsageAggregate, UsageEvent, UsageKind, UsageRefusal,
    MAX_BATCH_EVENTS, MAX_ID_LEN, USAGE_RETENTION_DAYS, USAGE_RETENTION_MS,
};

fn ev(control: &str, cam: Option<&str>, ts: u64, day: &str, automation: bool) -> UsageEvent {
    UsageEvent {
        page: "/".into(),
        control: control.into(),
        cam: cam.map(String::from),
        kind: UsageKind::Click,
        ts,
        day: day.into(),
        automation,
    }
}

#[test]
fn the_wire_shape_is_what_the_panel_sends() {
    let body = r#"{"events":[{"page":"/","control":"iso-inc","cam":"cam2","kind":"click",
        "ts":1765900000000,"day":"2026-12-16","automation":false},
        {"page":"/","control":"theme-pill","kind":"change","ts":1765900000001,"day":"2026-12-16"}]}"#;
    let batch = parse_batch(body).expect("valid batch");
    assert_eq!(batch.events.len(), 2);
    assert_eq!(batch.events[0].cam.as_deref(), Some("cam2"));
    assert_eq!(batch.events[1].cam, None);
    assert_eq!(batch.events[1].kind, UsageKind::Change);
    assert!(!batch.events[1].automation);
}

#[test]
fn a_bad_body_or_event_refuses_the_batch() {
    assert_eq!(parse_batch("nope"), Err(UsageRefusal::Malformed));
    assert_eq!(
        parse_batch(r#"{"events":[{"page":"/"}]}"#),
        Err(UsageRefusal::Malformed)
    );
    let one = |control: &str, cam: &str, ts: u64, day: &str| {
        format!(
            r#"{{"events":[{{"page":"/","control":"{control}","cam":"{cam}","kind":"click","ts":{ts},"day":"{day}"}}]}}"#
        )
    };
    assert!(parse_batch(&one("iso-inc", "cam1", 5, "2026-12-16")).is_ok());
    assert_eq!(
        parse_batch(&one("", "cam1", 5, "2026-12-16")),
        Err(UsageRefusal::Invalid)
    );
    assert_eq!(
        parse_batch(&one("iso-inc", "", 5, "2026-12-16")),
        Err(UsageRefusal::Invalid)
    );
    assert_eq!(
        parse_batch(&one("iso-inc", "cam1", 0, "2026-12-16")),
        Err(UsageRefusal::Invalid)
    );
    assert_eq!(
        parse_batch(&one("iso-inc", "cam1", 5, "16.12.2026")),
        Err(UsageRefusal::Invalid)
    );
    assert_eq!(
        parse_batch(&one("a\\nb", "cam1", 5, "2026-12-16")),
        Err(UsageRefusal::Invalid)
    );
    let long = "x".repeat(MAX_ID_LEN + 1);
    assert_eq!(
        parse_batch(&one(&long, "cam1", 5, "2026-12-16")),
        Err(UsageRefusal::Invalid)
    );
    assert!(parse_batch(&one(&long[1..], "cam1", 5, "2026-12-16")).is_ok());
}

#[test]
fn a_batch_has_a_size_limit() {
    let e = r#"{"page":"/","control":"c","kind":"click","ts":1,"day":"2026-12-16"}"#;
    let body = |n: usize| format!(r#"{{"events":[{}]}}"#, vec![e; n].join(","));
    assert_eq!(
        parse_batch(&body(MAX_BATCH_EVENTS)).unwrap().events.len(),
        MAX_BATCH_EVENTS
    );
    assert_eq!(
        parse_batch(&body(MAX_BATCH_EVENTS + 1)),
        Err(UsageRefusal::TooMany)
    );
}

#[test]
fn days_are_checked() {
    assert!(valid_day("2026-12-16"));
    assert!(valid_day("2027-01-01"));
    for bad in [
        "2026-13-01",
        "2026-00-10",
        "2026-12-00",
        "2026-12-32",
        "2026-1-16",
        "20261216xx",
        "abcd-ef-gh",
    ] {
        assert!(!valid_day(bad), "{bad}");
    }
}

#[test]
fn the_retention_is_400_days() {
    assert_eq!(USAGE_RETENTION_DAYS, 400);
    let now = 1_800_000_000_000;
    assert!(!is_expired(now - USAGE_RETENTION_MS, now));
    assert!(is_expired(now - USAGE_RETENTION_MS - 1, now));
    assert!(!is_expired(now + 1000, now), "a future stamp is kept");
}

#[test]
fn the_summary_counts_per_control_and_camera_with_days_first_and_last() {
    let mut agg = UsageAggregate::new();
    agg.add(&ev("iso-inc", Some("cam1"), 300, "2026-12-15", false));
    agg.add(&ev("iso-inc", Some("cam1"), 100, "2026-12-15", false));
    agg.add(&ev("iso-inc", Some("cam1"), 500, "2026-12-16", false));
    agg.add(&ev("iso-inc", Some("cam2"), 200, "2026-12-16", false));
    agg.add(&ev("theme-pill", None, 50, "2026-12-14", false));
    agg.add(&ev("theme-pill", None, 60, "2026-12-14", false));
    let s = agg.summary(false);
    assert_eq!(s.retention_days, 400);
    assert_eq!(s.automation, None);
    assert_eq!(s.controls.len(), 3);
    let first = &s.controls[0];
    assert_eq!(
        (
            first.control.as_str(),
            first.cam.as_deref(),
            first.count,
            first.days,
            first.first,
            first.last
        ),
        ("iso-inc", Some("cam1"), 3, 2, 100, 500)
    );
    let theme = s
        .controls
        .iter()
        .find(|r| r.control == "theme-pill")
        .unwrap();
    assert_eq!((theme.count, theme.days, theme.cam.clone()), (2, 1, None));
    let cam2 = s
        .controls
        .iter()
        .find(|r| r.cam.as_deref() == Some("cam2"))
        .unwrap();
    assert_eq!((cam2.count, cam2.first, cam2.last), (1, 200, 200));
}

#[test]
fn automation_is_left_out_unless_asked_and_then_kept_apart() {
    let mut agg = UsageAggregate::new();
    agg.add(&ev("iso-inc", Some("cam1"), 100, "2026-12-16", true));
    agg.add(&ev("iso-inc", Some("cam1"), 200, "2026-12-16", false));
    let plain = agg.summary(false);
    assert_eq!(plain.controls.len(), 1);
    assert_eq!(plain.controls[0].count, 1);
    assert_eq!(plain.automation, None);
    let json = serde_json::to_value(&plain).unwrap();
    assert!(json.get("automation").is_none());
    assert_eq!(json["retentionDays"], 400);

    let with = agg.summary(true);
    assert_eq!(
        with.controls[0].count, 1,
        "operators' rows stay operators' only"
    );
    let auto = with.automation.expect("automation rows");
    assert_eq!(auto.len(), 1);
    assert_eq!((auto[0].count, auto[0].first), (1, 100));
}
