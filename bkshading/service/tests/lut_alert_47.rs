//! shading#47, the LUT half: an optional expected display LUT state per camera (or venue-wide) in
//! the service config, `expected_display_lut = { HDMI = true }`. A camera whose relay reads
//! another state gets `lutMismatch` (the panel's red alert) and one log line per transition.
//! Absent, nothing changes and nothing is a status problem (opt-in, the main's design).

use std::collections::BTreeMap;

use bkshading::aggregator::camera_view;
use bkshading::config::ServiceConfig;
use bkshading::monitor::{lut_alert_transitions, LutAlerts};
use bkshading_proto::lut::LutState;
use bkshading_proto::wire::RelayState;

fn config(text: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(text).unwrap()
}

const CAMS: &str = r#"
[[camera]]
id = "cam6"
label = "Cam 6"
transport = "cambox-relay"
address = "127.0.0.1:1"
expected_display_lut = { HDMI = true }

[[camera]]
id = "cam7"
label = "Cam 7"
transport = "cambox-relay"
address = "127.0.0.1:2"

[[camera]]
id = "cam3"
label = "Cam 3"
transport = "sbc-relay"
address = "127.0.0.1:3"
expected_display_lut = {}
"#;

fn table(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
    pairs.iter().map(|(d, on)| (d.to_string(), *on)).collect()
}

fn online(lut: Option<&[(&str, bool)]>) -> RelayState {
    let mut st = RelayState::offline("0.2.31");
    st.online = true;
    st.lut = lut.map(|d| LutState {
        displays: table(d),
        preset: Some("default".into()),
        selected: None,
        unread: Vec::new(),
    });
    st
}

#[test]
fn the_expected_display_lut_is_per_camera_and_optional_47() {
    let cfg = config(CAMS);
    assert_eq!(
        cfg.cameras[0].expected_display_lut,
        Some(table(&[("HDMI", true)]))
    );
    assert_eq!(
        cfg.cameras[1].expected_display_lut, None,
        "absent = no check"
    );
    assert!(
        cfg.shutter_check_problems().len() == 3,
        "the shutter problems are the shutter check's only"
    );
    // An unarmed LUT check is a status problem (the 12.12.2026 lesson); an armed one is not.
    let lut = cfg.lut_check_problems();
    assert!(
        !lut.iter()
            .any(|p| p.contains(&format!("for {}:", cfg.cameras[0].id))),
        "{lut:?}"
    );
    assert!(
        lut.iter()
            .any(|p| p.contains(&format!("for {}:", cfg.cameras[1].id))
                && p.contains("expected_display_lut")),
        "{lut:?}"
    );
    assert_eq!(cfg.check_problems().len(), 3 + lut.len());
}

#[test]
fn an_empty_lut_table_is_off_by_choice_not_a_problem_47() {
    let cfg = config(&format!("expected_display_lut = {{}}\n{CAMS}"));
    let unarmed: Vec<_> = cfg
        .cameras
        .iter()
        .filter(|c| c.expected_display_lut.is_none())
        .collect();
    assert_eq!(cfg.lut_check_problems().len(), unarmed.len());
}

#[test]
fn a_venue_wide_table_fills_cameras_without_their_own_47() {
    let cfg = config(&format!(
        "expected_display_lut = {{ HDMI = true, LCD = false }}\n{CAMS}"
    ));
    assert_eq!(
        cfg.cameras[0].expected_display_lut,
        Some(table(&[("HDMI", true)])),
        "the camera's own table wins whole"
    );
    assert_eq!(
        cfg.cameras[1].expected_display_lut,
        Some(table(&[("HDMI", true), ("LCD", false)]))
    );
    assert_eq!(
        cfg.cameras[2].expected_display_lut,
        Some(BTreeMap::new()),
        "an empty table = this camera is not checked"
    );
}

#[test]
fn a_bad_display_name_is_refused_at_load_47() {
    let err =
        ServiceConfig::from_toml_str(&format!("expected_display_lut = {{ \"\" = true }}\n{CAMS}"))
            .unwrap_err();
    assert!(err.to_string().contains("expected_display_lut"), "{err}");
    let err = ServiceConfig::from_toml_str(&CAMS.replace(
        "expected_display_lut = { HDMI = true }",
        "expected_display_lut = { HDMI = true, hdmi = false }",
    ))
    .unwrap_err();
    assert!(err.to_string().contains("cam6"), "{err}");
}

#[test]
fn the_view_flags_a_camera_whose_lut_is_off_47() {
    let cfg = config(CAMS);
    let cam6 = &cfg.cameras[0];
    // 12.12.: the HDMI LUT was not the venue's.
    let v = camera_view(
        cam6,
        Some(online(Some(&[("HDMI", false), ("LCD", true)]))),
        false,
    );
    assert!(v.lut_mismatch);
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(json["expectedDisplayLut"]["HDMI"], true, "{json}");
    assert_eq!(json["lutMismatch"], true, "{json}");
    assert!(!camera_view(cam6, Some(online(Some(&[("HDMI", true)]))), false).lut_mismatch);
    // Unknown (no LUT endpoint, offline, unreachable, a display the camera does not have).
    assert!(!camera_view(cam6, Some(online(None)), false).lut_mismatch);
    assert!(!camera_view(cam6, None, false).lut_mismatch);
    assert!(!camera_view(cam6, Some(online(Some(&[("LCD", false)]))), false).lut_mismatch);
    // No expectation: never an alert.
    let v = camera_view(
        &cfg.cameras[1],
        Some(online(Some(&[("HDMI", false)]))),
        false,
    );
    assert!(!v.lut_mismatch);
    assert!(v.expected_display_lut.is_empty());
}

#[test]
fn the_alert_is_logged_once_per_transition_47() {
    let cfg = config(CAMS);
    let cam6 = &cfg.cameras[0];
    let mut prev = LutAlerts::default();
    let wrong = [camera_view(
        cam6,
        Some(online(Some(&[("HDMI", false)]))),
        false,
    )];
    assert_eq!(
        lut_alert_transitions(&mut prev, &wrong),
        vec![(
            true,
            "camera cam6 display LUT differs from the expected one: HDMI off, expected on (expected_display_lut)"
                .to_string()
        )]
    );
    assert!(
        lut_alert_transitions(&mut prev, &wrong).is_empty(),
        "chronic = once"
    );
    let right = [camera_view(
        cam6,
        Some(online(Some(&[("HDMI", true)]))),
        false,
    )];
    assert_eq!(
        lut_alert_transitions(&mut prev, &right),
        vec![(
            false,
            "camera cam6 display LUT is as expected again".to_string()
        )]
    );
    assert!(lut_alert_transitions(&mut prev, &right).is_empty());
    // Offline ends it (INFO), back wrong raises it again.
    lut_alert_transitions(&mut prev, &wrong);
    let offline = [camera_view(cam6, None, false)];
    assert_eq!(
        lut_alert_transitions(&mut prev, &offline),
        vec![(
            false,
            "camera cam6: LUT alert ended (LUT state no longer known)".to_string()
        )]
    );
    assert_eq!(lut_alert_transitions(&mut prev, &wrong).len(), 1);
    // A camera that left the config is forgotten.
    assert!(lut_alert_transitions(&mut prev, &[]).is_empty());
    assert_eq!(lut_alert_transitions(&mut prev, &wrong).len(), 1);
}

#[test]
fn a_snapshot_older_than_a_write_keeps_the_written_lut_verdict_47() {
    use bkshading::aggregator::merge_fresher;
    use bkshading_proto::wire::Aggregate;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    let cfg = config(CAMS);
    let agg = |on: bool| Aggregate {
        version: "0.2.31".into(),
        tls: None,
        off: false,
        cameras: vec![camera_view(
            &cfg.cameras[0],
            Some(online(Some(&[("HDMI", on)]))),
            false,
        )],
    };
    let polled_from = Instant::now();
    let writes = HashMap::from([("cam6".to_string(), polled_from + Duration::from_millis(300))]);
    let merged = merge_fresher(&agg(true), agg(false), polled_from, &writes);
    assert!(!merged.cameras[0].lut_mismatch);
}

#[test]
fn a_display_that_did_not_read_ends_the_alert_as_unknown_never_as_expected_47() {
    let cfg = config(CAMS);
    let cam6 = &cfg.cameras[0];
    let mut prev = LutAlerts::default();
    let wrong = [camera_view(
        cam6,
        Some(online(Some(&[("HDMI", false)]))),
        false,
    )];
    lut_alert_transitions(&mut prev, &wrong);
    // The HDMI displayLUT GET failed this cycle: listed, unread.
    let mut st = online(Some(&[("LCD", true)]));
    st.lut.as_mut().unwrap().unread = vec!["HDMI".into()];
    let unread = [camera_view(cam6, Some(st), false)];
    assert_eq!(
        lut_alert_transitions(&mut prev, &unread),
        vec![(
            false,
            "camera cam6: LUT alert ended (LUT state no longer known)".to_string()
        )]
    );
}

#[test]
fn an_expected_display_the_camera_does_not_have_is_logged_once_47() {
    let cfg = config(&CAMS.replace("{ HDMI = true }", "{ HMDI = true }"));
    let cam6 = &cfg.cameras[0];
    let mut prev = LutAlerts::default();
    let views = [camera_view(
        cam6,
        Some(online(Some(&[("HDMI", false), ("LCD", true)]))),
        false,
    )];
    assert!(
        !views[0].lut_mismatch,
        "a name the camera lacks is never checked"
    );
    assert_eq!(
        lut_alert_transitions(&mut prev, &views),
        vec![(
            true,
            "camera cam6: expected display HMDI is not one the camera reports (it reports: HDMI, LCD); not checked (expected_display_lut)"
                .to_string()
        )]
    );
    assert!(lut_alert_transitions(&mut prev, &views).is_empty(), "once");
    // Unknown state (offline) logs nothing and keeps the finding.
    assert!(lut_alert_transitions(&mut prev, &[camera_view(cam6, None, false)]).is_empty());
    assert!(lut_alert_transitions(&mut prev, &views).is_empty());
    // A display only unread this cycle is no missing display.
    let cfg = config(CAMS);
    let mut st = online(Some(&[("LCD", true)]));
    st.lut.as_mut().unwrap().unread = vec!["HDMI".into()];
    let mut prev = LutAlerts::default();
    assert!(
        lut_alert_transitions(&mut prev, &[camera_view(&cfg.cameras[0], Some(st), false)])
            .is_empty()
    );
}

#[test]
fn a_display_name_with_spaces_around_it_is_refused_47() {
    let err =
        ServiceConfig::from_toml_str(&CAMS.replace("{ HDMI = true }", "{ \" HDMI \" = true }"))
            .unwrap_err();
    assert!(err.to_string().contains("spaces"), "{err}");
}
