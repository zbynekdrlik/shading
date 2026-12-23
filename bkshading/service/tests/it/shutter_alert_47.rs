//! shading#47: an optional expected shutter per camera (or venue-wide) in the service config; a
//! camera that reads another shutter gets `shutterMismatch` (the panel's red alert) and one log
//! line per transition. Absent, nothing changes. No value is built in: the owner is still finding
//! the correct one (13.12.2026).

use std::collections::HashSet;

use bkshading::aggregator::camera_view;
use bkshading::config::ServiceConfig;
use bkshading::monitor::shutter_alert_transitions;
use bkshading::settings::SettingsStore;
use bkshading_proto::wire::{shutter_mismatch, RelayState};

fn config(text: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(text).unwrap()
}

const TWO_CAMS: &str = r#"
[[camera]]
id = "cam6"
label = "Cam 6"
transport = "cambox-relay"
address = "127.0.0.1:1"
expected_shutter = 100

[[camera]]
id = "cam7"
label = "Cam 7"
transport = "cambox-relay"
address = "127.0.0.1:2"
"#;

fn online(shutter: Option<i64>) -> RelayState {
    let mut st = RelayState::offline("0.2.19");
    st.online = true;
    st.params.shutter = shutter;
    st
}

#[test]
fn the_expected_shutter_is_per_camera_and_optional_47() {
    let cfg = config(TWO_CAMS);
    assert_eq!(cfg.cameras[0].expected_shutter, Some(100));
    assert_eq!(cfg.cameras[1].expected_shutter, None, "absent = no check");
}

#[test]
fn a_venue_wide_expected_shutter_applies_to_cameras_without_their_own_47() {
    let cfg = config(&format!("expected_shutter = 50\n{TWO_CAMS}"));
    assert_eq!(
        cfg.cameras[0].expected_shutter,
        Some(100),
        "the camera's own wins"
    );
    // shading#98: the loader keeps the two apart, the settings put them together.
    assert_eq!(cfg.cameras[1].expected_shutter, None);
    assert_eq!(
        SettingsStore::open(None, &cfg).expected_shutters(),
        [("cam6".into(), Some(100)), ("cam7".into(), Some(50))]
    );
}

#[test]
fn a_non_positive_expected_shutter_is_refused_at_load_47() {
    let err = ServiceConfig::from_toml_str(&TWO_CAMS.replace("= 100", "= 0")).unwrap_err();
    assert!(err.to_string().contains("cam6"), "{err}");
    let err =
        ServiceConfig::from_toml_str(&format!("expected_shutter = -50\n{TWO_CAMS}")).unwrap_err();
    assert!(err.to_string().contains("expected_shutter"), "{err}");
}

#[test]
fn the_view_flags_a_camera_on_another_shutter_47() {
    let cfg = config(TWO_CAMS);
    let cam6 = &cfg.cameras[0];
    // 13.12. 07:xx: cam6 read 100, cam7 60.
    let v = camera_view(cam6, Some(online(Some(60))), false);
    assert!(v.shutter_mismatch);
    assert_eq!(v.expected_shutter, Some(100));
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(json["expectedShutter"], 100, "{json}");
    assert_eq!(json["shutterMismatch"], true, "{json}");
    assert!(!camera_view(cam6, Some(online(Some(100))), false).shutter_mismatch);
    // Unknown shutter (offline, unreachable) is no alert.
    assert!(!camera_view(cam6, Some(online(None)), false).shutter_mismatch);
    assert!(!camera_view(cam6, None, false).shutter_mismatch);
    // No expectation: never an alert, whatever the camera reads.
    let cam7 = &cfg.cameras[1];
    let v = camera_view(cam7, Some(online(Some(60))), false);
    assert!(!v.shutter_mismatch);
    assert_eq!(v.expected_shutter, None);
}

#[test]
fn shutter_mismatch_needs_both_values_47() {
    assert!(shutter_mismatch(Some(100), Some(50)));
    assert!(!shutter_mismatch(Some(100), Some(100)));
    assert!(!shutter_mismatch(None, Some(50)));
    assert!(!shutter_mismatch(Some(100), None));
}

#[test]
fn the_alert_is_logged_once_per_transition_47() {
    let cfg = config(TWO_CAMS);
    let cam6 = &cfg.cameras[0];
    let mut prev = HashSet::new();
    let wrong = [camera_view(cam6, Some(online(Some(60))), false)];
    let lines = shutter_alert_transitions(&mut prev, &wrong);
    assert_eq!(
        lines,
        vec![(
            true,
            "camera cam6 shutter 1/60 differs from the expected 1/100 (expected_shutter)"
                .to_string()
        )]
    );
    assert!(
        shutter_alert_transitions(&mut prev, &wrong).is_empty(),
        "chronic = once"
    );
    let right = [camera_view(cam6, Some(online(Some(100))), false)];
    assert_eq!(
        shutter_alert_transitions(&mut prev, &right),
        vec![(
            false,
            "camera cam6 shutter is the expected 1/100 again".to_string()
        )]
    );
    assert!(shutter_alert_transitions(&mut prev, &right).is_empty());
    // A mismatching camera that goes offline ends the alert (its shutter is no longer known) and
    // raises it again when it is back with the wrong shutter.
    shutter_alert_transitions(&mut prev, &wrong);
    let offline = [camera_view(cam6, None, false)];
    let gone = shutter_alert_transitions(&mut prev, &offline);
    assert_eq!(gone.len(), 1);
    assert!(!gone[0].0, "INFO, not WARN: {gone:?}");
    assert!(shutter_alert_transitions(&mut prev, &offline).is_empty());
    assert_eq!(shutter_alert_transitions(&mut prev, &wrong).len(), 1);
    shutter_alert_transitions(&mut prev, &right);
    // A camera that left the config is forgotten: back later, it logs afresh.
    shutter_alert_transitions(&mut prev, &wrong);
    assert!(shutter_alert_transitions(&mut prev, &[]).is_empty());
    assert_eq!(shutter_alert_transitions(&mut prev, &wrong).len(), 1);
}

#[test]
fn a_snapshot_older_than_a_write_keeps_the_written_shutter_verdict_47() {
    use bkshading::aggregator::merge_fresher;
    use bkshading_proto::wire::Aggregate;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    let cfg = config(TWO_CAMS);
    let agg = |shutter| Aggregate {
        version: "0.2.19".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![camera_view(
            &cfg.cameras[0],
            Some(online(Some(shutter))),
            false,
        )],
    };
    let polled_from = Instant::now();
    let writes = HashMap::from([("cam6".to_string(), polled_from + Duration::from_millis(300))]);
    // The operator wrote 1/100; a snapshot polled before it still read 1/60.
    let merged = merge_fresher(&agg(100), agg(60), polled_from, &writes);
    assert!(!merged.cameras[0].shutter_mismatch);
    assert_eq!(
        merged.cameras[0].state.as_ref().unwrap().params.shutter,
        Some(100)
    );
}
