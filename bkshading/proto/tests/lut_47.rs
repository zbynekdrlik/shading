//! shading#47: the pure halves of the display LUT read. The Bluetooth 1.15 Display LUT from the
//! camera's state dump (live cam5 14.12.2026: `01 01` = custom LUT, enabled) and the REST path of
//! one display's `displayLUT`.

use bkshading_proto::ble_read::{ble_lut, BleModel};
use bkshading_proto::ccp::{decode_all, params};
use bkshading_proto::lut::{display_enabled, BLE_DISPLAY};
use bkshading_proto::rest::{display_lut_path, DisplayLut, MonitoringDisplays};

/// A 1.15 report packet as the camera sends it in its dump (op 2), padded to 32 bits.
fn display_lut_report(selected: u8, enabled: u8) -> Vec<u8> {
    vec![255, 6, 0, 0, 1, 15, 1, 2, selected, enabled, 0, 0]
}

fn model_of(bytes: &[u8]) -> BleModel {
    let mut m = BleModel::new();
    for c in decode_all(bytes) {
        m.apply(&c.unwrap());
    }
    m
}

#[test]
fn the_cam5_dump_reads_as_a_custom_lut_enabled_47() {
    let m = model_of(&display_lut_report(1, 1));
    assert_eq!(params::DISPLAY_LUT.to_string(), "1.15");
    let lut = ble_lut(&m).unwrap();
    assert_eq!(display_enabled(&lut, BLE_DISPLAY), Some(true));
    assert_eq!(lut.selected, Some(1));
    assert_eq!(lut.preset, None);
}

#[test]
fn a_disabled_or_unselected_lut_reads_off_47() {
    for (sel, en) in [(1, 0), (0, 1)] {
        let lut = ble_lut(&model_of(&display_lut_report(sel, en))).unwrap();
        assert_eq!(
            display_enabled(&lut, BLE_DISPLAY),
            Some(false),
            "[{sel}, {en}]"
        );
    }
}

#[test]
fn no_lut_before_the_camera_reported_it_47() {
    assert_eq!(ble_lut(&BleModel::new()), None);
    // Another parameter (ISO 1.14) is no LUT.
    let iso = [255, 8, 0, 0, 1, 14, 3, 2, 0x90, 0x01, 0, 0];
    assert_eq!(ble_lut(&model_of(&iso)), None);
}

#[test]
fn the_display_lut_path_encodes_the_cameras_name_47() {
    assert_eq!(display_lut_path("HDMI"), "/monitoring/HDMI/displayLUT");
    assert_eq!(
        display_lut_path("Main LCD"),
        "/monitoring/Main%20LCD/displayLUT"
    );
    assert_eq!(display_lut_path("a/b"), "/monitoring/a%2Fb/displayLUT");
}

#[test]
fn the_rest_answers_decode_leniently_47() {
    let d: MonitoringDisplays = serde_json::from_str(r#"{"displays":["LCD","HDMI"]}"#).unwrap();
    assert_eq!(d.displays, vec!["LCD", "HDMI"]);
    let l: DisplayLut = serde_json::from_str(r#"{"enabled":true,"other":1}"#).unwrap();
    assert_eq!(l.enabled, Some(true));
    let l: DisplayLut = serde_json::from_str("{}").unwrap();
    assert_eq!(l.enabled, None);
}
