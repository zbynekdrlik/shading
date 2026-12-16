//! shading#47: the relay reads the camera's display LUT state over REST (`monitoring/display`,
//! `monitoring/{display}/displayLUT`, `presets/active`) on its plain reads and reports it in
//! `RelayState.lut`. 12.12.2026: the program had wrong colours because a camera's LUT was not the
//! venue's; nothing could tell. Against the fake camera of `rest_camera_6.rs` (the only replaced
//! part).

mod support;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use bkshading_proto::lut::LutState;
use bkshading_proto::wire::{RelayState, SetRequest};
use bkshading_relay::transport::{ApplyOutcome, CameraAddr, CameraLocator, CameraSession};
use support::{Cam, FakeCamera};

/// A session whose every `/api/state` is a real read (a 1 ms floor).
fn session(cam: &FakeCamera) -> Arc<CameraSession> {
    Arc::new(
        CameraSession::new(
            CameraLocator::Fixed(CameraAddr {
                host: "127.0.0.1".into(),
                port: cam.addr.port(),
            }),
            "0.2.31-test",
        )
        .with_min_read_interval_ms(1)
        .with_aperture_readback_delay_ms(0),
    )
}

fn read(s: &CameraSession) -> RelayState {
    std::thread::sleep(Duration::from_millis(5));
    s.read_state()
}

/// The PP cam6 shape: HDMI + LCD, the LUT off on HDMI, the default preset.
fn cam6() -> Cam {
    Cam {
        displays: Some(vec!["HDMI".into(), "LCD".into()]),
        display_lut: HashMap::from([("HDMI".into(), false), ("LCD".into(), true)]),
        preset: Some("default".into()),
        ..Cam::default()
    }
}

fn displays(pairs: &[(&str, bool)]) -> BTreeMap<String, bool> {
    pairs.iter().map(|(d, on)| (d.to_string(), *on)).collect()
}

#[test]
fn a_camera_reports_its_display_lut_per_display_and_its_preset_47() {
    let cam = FakeCamera::start(cam6());
    let s = session(&cam);
    let st = read(&s);
    assert!(st.online);
    assert_eq!(
        st.lut,
        Some(LutState {
            displays: displays(&[("HDMI", false), ("LCD", true)]),
            preset: Some("default".into()),
            selected: None,
        })
    );
    let json = serde_json::to_value(&st).unwrap();
    assert_eq!(json["lut"]["displays"]["HDMI"], false, "{json}");
}

#[test]
fn a_lut_switched_on_the_camera_shows_at_the_next_read_47() {
    let cam = FakeCamera::start(cam6());
    let s = session(&cam);
    assert!(!read(&s).lut.unwrap().displays["HDMI"]);
    cam.cam().display_lut.insert("HDMI".into(), true);
    assert!(read(&s).lut.unwrap().displays["HDMI"]);
}

#[test]
fn the_display_list_is_read_once_per_link_the_lut_every_read_47() {
    let cam = FakeCamera::start(cam6());
    let s = session(&cam);
    for _ in 0..3 {
        read(&s);
    }
    assert_eq!(cam.gets_of("/monitoring/display"), 1);
    assert_eq!(cam.gets_of("/monitoring/HDMI/displayLUT"), 3);
    assert_eq!(cam.gets_of("/presets/active"), 3);
}

#[test]
fn a_firmware_without_lut_endpoints_reports_no_lut_and_stays_online_47() {
    let cam = FakeCamera::start(Cam::default());
    let s = session(&cam);
    let first = read(&s);
    assert!(first.online);
    assert_eq!(first.lut, None);
    read(&s);
    // A not-served display list is remembered for the link: no GET per read.
    assert_eq!(cam.gets_of("/monitoring/display"), 1);
}

#[test]
fn a_display_list_that_failed_is_read_again_47() {
    let mut c = cam6();
    c.get_override
        .insert("/monitoring/display".into(), (500, "busy".into()));
    let cam = FakeCamera::start(c);
    let s = session(&cam);
    let st = read(&s);
    // The preset still read; no display is known.
    assert_eq!(st.lut.as_ref().unwrap().displays, BTreeMap::new());
    cam.cam().get_override.clear();
    let st = read(&s);
    assert_eq!(
        st.lut.unwrap().displays,
        displays(&[("HDMI", false), ("LCD", true)])
    );
    assert_eq!(cam.gets_of("/monitoring/display"), 2);
}

#[test]
fn a_display_name_with_a_space_is_percent_encoded_47() {
    let cam = FakeCamera::start(Cam {
        displays: Some(vec!["Main LCD".into()]),
        display_lut: HashMap::from([("Main LCD".into(), true)]),
        ..Cam::default()
    });
    let s = session(&cam);
    let st = read(&s);
    assert_eq!(st.lut.unwrap().displays, displays(&[("Main LCD", true)]));
    assert_eq!(cam.gets_of("/monitoring/Main%20LCD/displayLUT"), 1);
}

#[test]
fn a_write_reads_no_lut_but_keeps_the_last_one_47() {
    let cam = FakeCamera::start(cam6());
    let s = session(&cam);
    let before = read(&s).lut;
    assert!(before.is_some());
    let gets = cam.gets_of("/monitoring/HDMI/displayLUT");
    std::thread::sleep(Duration::from_millis(5));
    let state = match s
        .submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap()
    {
        ApplyOutcome::Applied { state, .. } => *state,
        ApplyOutcome::Queued => panic!("expected Applied"),
    };
    assert_eq!(state.params.iso, Some(800));
    assert_eq!(
        state.lut, before,
        "the write's answer carries the last LUT read"
    );
    assert_eq!(
        cam.gets_of("/monitoring/HDMI/displayLUT"),
        gets,
        "no LUT GET on the write path"
    );
}

#[test]
fn an_offline_camera_reports_no_lut_47() {
    let cam = FakeCamera::start(cam6());
    let s = session(&cam);
    assert!(read(&s).lut.is_some());
    let s2 = Arc::new(
        CameraSession::new(
            CameraLocator::Fixed(CameraAddr {
                host: "127.0.0.1".into(),
                port: 1,
            }),
            "0.2.31-test",
        )
        .with_min_read_interval_ms(1),
    );
    let st = read(&s2);
    assert!(!st.online);
    assert_eq!(st.lut, None);
}
