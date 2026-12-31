//! shading#72: the rig-service `GET /api/status` `cameras` map copies each view's `control`
//! (never re-derives it), keyed by camera id; additive on `RigStatus` (absent on the relay).

use bkshading_proto::control::{status_cameras, CameraControl, SERVICE_OFF};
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
    let map = status_cameras(&views, true);
    assert_eq!(map.len(), 3);
    assert_eq!(map["cam1"].control, ControlStatus::RelayUnreachable);
    assert_eq!(
        serde_json::to_value(&map).unwrap(),
        json!({
            "cam1": {"control": "relay-unreachable", "problems": ["cambox pri kamere je vypnutý alebo nie je v sieti"]},
            "cam3": {"control": "no-camera-link", "problems": ["kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu"]},
            "cam6": {"control": "ok", "problems": []},
        })
    );
    assert!(status_cameras(&[], true).is_empty());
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
        cameras: Some(status_cameras(
            &[view("cam2", ControlStatus::CameraOffline)],
            true,
        )),
        ..st
    };
    let json = serde_json::to_value(&with).unwrap();
    assert_eq!(
        json["cameras"],
        json!({"cam2": {"control": "camera-offline", "problems": ["kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu"]}})
    );
    let back: RigStatus = serde_json::from_value(json).unwrap();
    assert_eq!(
        back.cameras.unwrap()["cam2"],
        CameraControl {
            control: ControlStatus::CameraOffline,
            problems: vec!["kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu".into()],
        }
    );
}

/// shading#155: the sentence names the device that stands at THAT camera and what is wrong with it.
#[test]
fn the_problem_names_the_device_at_the_camera_155() {
    let problems = |transport: &str, control: &str, refused: bool, state: serde_json::Value| {
        let v: CameraView = serde_json::from_value(json!({"id": "cam3", "label": "Cam 3",
            "transport": transport, "hasPreview": false, "reachable": false, "grabFps": null,
            "fpsSync": "unknown", "control": control, "relayRefused": refused, "state": state}))
        .unwrap();
        status_cameras(&[v], true)["cam3"].problems.clone()
    };
    let state = |bt: &str, reason: &str, version: &str| {
        json!({"online": false, "camera": null, "params": {}, "caps": null, "fpsSupported": false,
            "version": version, "offlineReason": reason,
            "bluetooth": {"transport": bt, "supported": true}})
    };
    let none = || serde_json::Value::Null;
    let (cambox, orange) = ("cambox-relay", "sbc-relay");
    let cases = [
        (
            cambox,
            "relay-unreachable",
            false,
            none(),
            "cambox pri kamere je vypnutý alebo nie je v sieti",
        ),
        (
            orange,
            "relay-unreachable",
            false,
            none(),
            "Orange (malý počítač pri kamere) je vypnutý alebo nie je na Wi-Fi",
        ),
        (
            cambox,
            "relay-unreachable",
            true,
            none(),
            "cambox beží, ale nebeží v ňom relay (program na ovládanie kamery)",
        ),
        (
            orange,
            "relay-unreachable",
            true,
            none(),
            "Orange beží, ale nebeží na ňom relay (program na ovládanie kamery)",
        ),
        (
            cambox,
            "no-camera-link",
            false,
            state("rest", "no-camera-link", "1.9.3"),
            "kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu",
        ),
        (
            orange,
            "no-camera-link",
            false,
            state("rest", "no-camera-link", "1.9.3"),
            "kamera je vypnutá alebo nemá zapojený USB-C kábel do Orange",
        ),
        (
            orange,
            "no-camera-link",
            false,
            state("ble", "no-camera-link", "1.9.3"),
            "kamera je vypnutá, má vypnutý Bluetooth alebo je od Orange ďaleko",
        ),
        (
            orange,
            "camera-offline",
            false,
            state("rest", "relay-off", "1.9.3"),
            "relay na Orange (program na ovládanie kamery) je vypnutý v dcontrolleri",
        ),
        (
            cambox,
            "relay-too-old",
            false,
            state("rest", "unknown", "0.1.2"),
            "relay pri kamere má starú verziu 0.1.2, treba naň nasadiť novú",
        ),
        (
            cambox,
            "camera-not-answering",
            false,
            state("rest", "camera-not-answering", "1.9.3"),
            "kamera je zapojená, ale neodpovedá: ešte sa zapína, alebo ju treba vypnúť a zapnúť",
        ),
        (
            cambox,
            "rest-off",
            false,
            state("rest", "rest-off", "1.9.3"),
            "kamera nemá povolené riadenie, zapína sa raz cez notebook pripojený USB-C káblom",
        ),
    ];
    for (transport, control, refused, st, says) in cases {
        assert_eq!(
            problems(transport, control, refused, st),
            [says],
            "{transport} {control}"
        );
    }
    assert!(problems(orange, "ok", false, none()).is_empty());
}

/// A service that is switched off asks no relay, so it blames no cambox and no camera.
#[test]
fn a_switched_off_service_blames_no_device_155() {
    let map = status_cameras(&[view("cam1", ControlStatus::RelayUnreachable)], false);
    assert_eq!(map["cam1"].problems, [SERVICE_OFF]);
}

/// The status of a service before shading#155 has no `problems` key and still reads.
#[test]
fn an_older_status_without_problems_reads_155() {
    let c: CameraControl = serde_json::from_value(json!({"control": "rest-off"})).unwrap();
    assert!(c.problems.is_empty());
}
