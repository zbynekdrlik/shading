//! shading#98: the wire of `/api/settings`.

use bkshading_proto::settings::{SettingSource, SettingsPut, VenueSettings};
use serde_json::json;

#[test]
fn a_put_is_a_positive_denominator_or_null_98() {
    let put = |v| serde_json::from_value::<SettingsPut>(v).map(|p| p.expected_shutter);
    assert_eq!(put(json!({"expectedShutter": 60})).unwrap(), Some(60));
    assert_eq!(put(json!({"expectedShutter": null})).unwrap(), None);
    for bad in [
        json!({}),
        json!({"expectedShutter": 0}),
        json!({"expectedShutter": -60}),
        json!({"expectedShutter": 59.94}),
        json!({"expectedShutter": "60"}),
        json!([]),
    ] {
        assert!(put(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn the_answer_reads_as_the_contract_says_98() {
    let settings = VenueSettings {
        expected_shutter: Some(60),
        source: SettingSource::Panel,
        own_cameras: vec!["cam7".into()],
    };
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        json!({"expectedShutter": 60, "source": "panel", "ownCameras": ["cam7"]})
    );
    // A newer service's source is no reason to show nothing.
    let newer: VenueSettings =
        serde_json::from_value(json!({"expectedShutter": 50, "source": "schedule"})).unwrap();
    assert_eq!(newer.source, SettingSource::Unknown);
}
