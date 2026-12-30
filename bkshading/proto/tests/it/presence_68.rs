//! shading#68: panel presence (pure rules). `live` = a beat younger than 10 s from a visible page;
//! only NAMED panels reach `/api/status`.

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
    let map = status_map(&panels);
    assert_eq!(map.len(), 2, "the unnamed page is not in /api/status");
    assert!(map["grading-pp"].live);
    assert!(!map["kiosk"].live);
    let v = serde_json::to_value(&map).unwrap();
    assert_eq!(v["grading-pp"], serde_json::json!({"live": true}));
}

#[test]
fn a_beat_without_ws_open_still_parses() {
    let b: PanelBeat = serde_json::from_str(r#"{"panel":"x","visible":false}"#).unwrap();
    assert!(!b.visible);
    assert!(!b.ws_open);
    assert_eq!(b.name, None);
}
