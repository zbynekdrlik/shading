//! shading#68: panel presence + the notebook's OBS (pure rules). `live` = a beat younger than
//! 10 s from a visible page; OBS live = an answer younger than 10 s with active fps >= 0.9 x its
//! video fps; only NAMED panels reach `/api/status`.

use std::collections::BTreeMap;

use bkshading_proto::presence::*;

#[test]
fn a_panel_is_live_only_visible_and_within_ten_seconds() {
    assert!(is_live(0, true));
    assert!(is_live(LIVE_WITHIN_MS - 1, true));
    assert!(!is_live(LIVE_WITHIN_MS, true), "10 s old is no longer live");
    assert!(!is_live(0, false), "a hidden page is never live");
    assert_eq!(LIVE_WITHIN_MS, 10_000);
}

#[test]
fn obs_is_live_on_a_fresh_answer_at_ninety_percent_of_its_video_fps() {
    assert!(obs_live(Some(0), Some(60.0), Some(60.0)));
    assert!(
        obs_live(Some(9_999), Some(54.0), Some(60.0)),
        "exactly 0.9 x"
    );
    assert!(!obs_live(Some(0), Some(53.9), Some(60.0)));
    assert!(
        !obs_live(Some(10_000), Some(60.0), Some(60.0)),
        "stale answer"
    );
    assert!(!obs_live(None, Some(60.0), Some(60.0)), "never answered");
    assert!(!obs_live(Some(0), None, Some(60.0)));
    assert!(!obs_live(Some(0), Some(60.0), None));
    assert!(!obs_live(Some(0), Some(60.0), Some(0.0)));
}

#[test]
fn skipped_share_is_a_rounded_percentage() {
    assert_eq!(skipped_pct(Some(3.0), Some(1000.0)), Some(0.3));
    assert_eq!(skipped_pct(Some(1.0), Some(3.0)), Some(33.33));
    assert_eq!(skipped_pct(Some(1.0), Some(0.0)), None);
    assert_eq!(skipped_pct(None, Some(10.0)), None);
}

#[test]
fn panel_names_are_kept_plain() {
    assert_eq!(clean_panel_name(" Grading-PP "), Some("grading-pp".into()));
    assert_eq!(clean_panel_name("a b/c\n"), Some("abc".into()));
    assert_eq!(clean_panel_name("  "), None);
    assert_eq!(clean_panel_name("čšž"), None);
    assert_eq!(
        clean_panel_name(&"x".repeat(40)).map(|n| n.len()),
        Some(MAX_NAME_CHARS)
    );
}

fn presence(panel: &str, name: Option<&str>, live: bool) -> PanelPresence {
    PanelPresence {
        panel: panel.into(),
        name: name.map(str::to_string),
        client: "10.0.0.1".into(),
        age_ms: 0,
        visible: live,
        ws_open: true,
        live,
    }
}

#[test]
fn status_carries_named_panels_only_live_when_any_page_of_the_name_is() {
    let panels = [
        presence("p1", Some("grading-pp"), false),
        presence("p2", Some("grading-pp"), true),
        presence("p3", None, true),
        presence("p4", Some("kiosk"), false),
    ];
    let map = status_map(&panels, &BTreeMap::new());
    assert_eq!(map.len(), 2, "the unnamed page is not in /api/status");
    assert!(map["grading-pp"].live);
    assert!(!map["kiosk"].live);
    let v = serde_json::to_value(&map).unwrap();
    assert_eq!(v["grading-pp"]["live"], true);
    assert!(v["grading-pp"].get("obs").is_none());
}

#[test]
fn a_watched_obs_shows_under_its_name_even_with_no_panel_open() {
    let obs: BTreeMap<_, _> = [(
        "grading-pp".to_string(),
        ObsStatus {
            running: false,
            fps: None,
            render_skipped_pct: None,
            live: false,
            reason: Some("connection refused".into()),
        },
    )]
    .into();
    let map = status_map(&[], &obs);
    assert!(!map["grading-pp"].live);
    let v = serde_json::to_value(&map).unwrap();
    assert_eq!(v["grading-pp"]["obs"]["running"], false);
    assert_eq!(
        v["grading-pp"]["obs"]["renderSkippedPct"],
        serde_json::Value::Null
    );
    assert_eq!(v["grading-pp"]["obs"]["reason"], "connection refused");
}

#[test]
fn a_beat_without_ws_open_still_parses() {
    let b: PanelBeat = serde_json::from_str(r#"{"panel":"x","visible":false}"#).unwrap();
    assert!(!b.visible);
    assert!(!b.ws_open);
    assert_eq!(b.name, None);
}
