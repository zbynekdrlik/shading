//! shading#72: the rig-service `GET /api/status` `cameras` map copies each view's `control`
//! (never re-derives it), keyed by camera id; additive on `RigStatus` (absent on the relay).

use bkshading_proto::control::{status_cameras, CameraControl};
use bkshading_proto::rig::RigStatus;
use bkshading_proto::wire::{CameraView, ControlStatus};
use serde_json::json;

fn view(id: &str, control: ControlStatus) -> CameraView {
    let older = json!({"id": id, "label": id, "transport": "cambox-relay", "hasPreview": false,
        "reachable": false, "grabFps": null, "fpsSync": "unknown", "state": null});
    CameraView {
        control,
        ..serde_json::from_value(older).unwrap()
    }
}

#[test]
fn each_camera_keeps_its_views_control_word_72() {
    let views = [
        view("cam6", ControlStatus::Ok),
        view("cam1", ControlStatus::RelayUnreachable),
        view("cam3", ControlStatus::NoCameraLink),
    ];
    let map = status_cameras(&views);
    assert_eq!(map.len(), 3);
    assert_eq!(map["cam1"].control, ControlStatus::RelayUnreachable);
    assert_eq!(
        serde_json::to_value(&map).unwrap(),
        json!({
            "cam1": {"control": "relay-unreachable"},
            "cam3": {"control": "no-camera-link"},
            "cam6": {"control": "ok"},
        })
    );
    assert!(status_cameras(&[]).is_empty());
}

#[test]
fn rig_status_cameras_is_additive_72() {
    let relay = json!({"app": "bkshading-relay", "version": "0.2.38", "run_id": "1-2",
        "contract": 2, "health": "ok", "problems": [], "state": "on", "switchable": true});
    // An older (or relay) status without the key still parses, and writes no `cameras` back.
    let st: RigStatus = serde_json::from_value(relay.clone()).unwrap();
    assert_eq!(st.cameras, None);
    assert_eq!(serde_json::to_value(&st).unwrap(), relay);

    let with = RigStatus {
        cameras: Some(status_cameras(&[view(
            "cam2",
            ControlStatus::CameraOffline,
        )])),
        ..st
    };
    let json = serde_json::to_value(&with).unwrap();
    assert_eq!(
        json["cameras"],
        json!({"cam2": {"control": "camera-offline"}})
    );
    let back: RigStatus = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.cameras.unwrap()["cam2"],
        CameraControl {
            control: ControlStatus::CameraOffline
        }
    );
}
