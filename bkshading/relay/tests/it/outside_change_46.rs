//! shading#46: a camera value that changes with NO relay write in between (12.12.2026, SNV cam6:
//! iris f/4.0 -> f/3.7 and ISO 1250 -> 1000 with zero PUTs) is reported in
//! `RelayState.outsideChanges`; a value the relay itself wrote never is. Against the fake camera of
//! `rest_camera_6.rs` (the only replaced part).

use crate::support;

use std::sync::Arc;
use std::time::Duration;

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
            "0.2.19-test",
        )
        .with_min_read_interval_ms(1)
        .with_aperture_readback_delay_ms(0)
        .with_iris_probe_wait_ms(30),
    )
}

fn read(s: &CameraSession) -> RelayState {
    std::thread::sleep(Duration::from_millis(5));
    s.read_state()
}

fn submit(s: &Arc<CameraSession>, req: SetRequest) -> RelayState {
    match s.submit(&req).unwrap() {
        ApplyOutcome::Applied { state, .. } => *state,
        ApplyOutcome::Queued => panic!("expected Applied"),
    }
}

fn keys(st: &RelayState) -> Vec<(String, f64, f64)> {
    st.outside_changes
        .iter()
        .map(|c| (c.key.clone(), c.from, c.to))
        .collect()
}

#[test]
fn iris_and_iso_changed_on_the_camera_are_reported_46() {
    let cam = FakeCamera::start(Cam {
        iso: 1250,
        isos: vec![400, 800, 1000, 1250, 1600],
        aperture: 4.0,
        lens_stops: vec![3.5, 3.7, 4.0, 4.4],
        ..Cam::default()
    });
    let s = session(&cam);
    let first = read(&s);
    assert!(first.online);
    assert!(first.outside_changes.is_empty());
    {
        let mut c = cam.cam();
        c.aperture = 3.7;
        c.iso = 1000;
    }
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let st = read(&s);
    assert!(cam.puts().is_empty(), "the relay wrote nothing");
    assert_eq!(
        keys(&st),
        vec![
            ("aperture".to_string(), 4.0, 3.7),
            ("iso".to_string(), 1250.0, 1000.0)
        ]
    );
    assert!(st.outside_changes.iter().all(|c| c.at_ms >= before));
    // It stays in the state (the panel shows the last one); the same values again add nothing.
    assert_eq!(keys(&read(&s)).len(), 2);
}

/// A zoom lens moves its f-number by itself (cam5, 23.12.2026: f/4.43 to f/4.8 by zooming).
#[test]
fn an_f_number_that_moved_with_the_zoom_is_no_outside_change_97() {
    let cam = FakeCamera::start(Cam {
        aperture: 4.0,
        lens_stops: vec![4.0, 4.4, 4.8, 5.6],
        focal_length: Some(70.0),
        ..Cam::default()
    });
    let s = session(&cam);
    read(&s);
    let to = |focal: f64, stop: f64| {
        let mut c = cam.cam();
        c.focal_length = Some(focal);
        c.aperture = stop;
    };
    to(177.0, 4.4);
    assert_eq!(keys(&read(&s)), vec![], "zoomed in");
    // The iris is read before the zoom: its last part shows up one read later.
    to(177.0, 4.8);
    assert_eq!(keys(&read(&s)), vec![], "the end of the zoom");
    read(&s);
    // An iris turned at a still zoom is reported, and so is another value during a zoom.
    to(177.0, 5.6);
    let iris = ("aperture".to_string(), 4.8, 5.6);
    assert_eq!(keys(&read(&s)), vec![iris.clone()]);
    to(70.0, 4.0);
    cam.cam().iso = 1600;
    let iso = ("iso".to_string(), 400.0, 1600.0);
    assert_eq!(keys(&read(&s)), vec![iris, iso]);
}

#[test]
fn a_value_the_relay_wrote_is_no_outside_change_46() {
    let cam = FakeCamera::start(Cam::default());
    let s = session(&cam);
    read(&s);
    let st = submit(
        &s,
        SetRequest {
            iso: Some(800),
            kelvin: Some(4800),
            shutter: Some(100),
            ..Default::default()
        },
    );
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty());
    let after = read(&s);
    assert_eq!(after.params.iso, Some(800));
    assert!(
        after.outside_changes.is_empty(),
        "{:?}",
        after.outside_changes
    );
    // An aperture step the relay walks is its own write too.
    let st = submit(
        &s,
        SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        },
    );
    assert!(st.outside_changes.is_empty());
    assert!(read(&s).outside_changes.is_empty());
    // A change on the body after that is reported, from the value the relay wrote.
    cam.cam().iso = 1600;
    assert_eq!(keys(&read(&s)), vec![("iso".to_string(), 800.0, 1600.0)]);
}

#[test]
fn a_change_made_while_a_value_was_unreadable_is_reported_when_it_is_back_46() {
    let cam = FakeCamera::start(Cam::default());
    let s = session(&cam);
    read(&s);
    {
        let mut c = cam.cam();
        c.get_override
            .insert("/video/iso".into(), (503, "busy".into()));
        c.iso = 1600;
    }
    let mid = read(&s);
    assert_eq!(mid.params.iso, None, "the override hides the ISO");
    assert!(mid.outside_changes.is_empty());
    cam.cam().get_override.clear();
    let st = read(&s);
    assert_eq!(keys(&st), vec![("iso".to_string(), 400.0, 1600.0)]);
}

#[test]
fn a_read_while_a_write_is_in_flight_is_not_compared_46() {
    // The ISO PUT lands at once, the kelvin PUT answers 400 ms later: a read in between sees the
    // relay's own new ISO while its write is still in flight.
    let cam = FakeCamera::start(Cam::default());
    cam.cam()
        .put_delay
        .insert("/video/whiteBalance".into(), Duration::from_millis(400));
    let s = session(&cam);
    read(&s);
    let writer = {
        let s = s.clone();
        std::thread::spawn(move || {
            submit(
                &s,
                SetRequest {
                    iso: Some(800),
                    kelvin: Some(4800),
                    ..Default::default()
                },
            )
        })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while cam.cam().iso != 800 {
        assert!(
            std::time::Instant::now() < deadline,
            "the ISO PUT never landed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let mid = read(&s);
    assert_eq!(
        mid.params.iso,
        Some(800),
        "the read sees the half-done write"
    );
    assert!(mid.outside_changes.is_empty(), "{:?}", mid.outside_changes);
    let done = writer.join().unwrap();
    assert_eq!(done.params.kelvin, Some(4800));
    assert!(read(&s).outside_changes.is_empty());
}

#[test]
fn a_failed_write_leaves_no_baseline_46() {
    // The ISO PUT lands, the kelvin PUT is refused: the write fails with the camera holding the
    // relay's new ISO. That is no outside change.
    let cam = FakeCamera::start(Cam::default());
    cam.cam()
        .refuse
        .insert("/video/whiteBalance".into(), (500, "busy".into()));
    let s = session(&cam);
    read(&s);
    assert!(s
        .submit(&SetRequest {
            iso: Some(800),
            kelvin: Some(4800),
            ..Default::default()
        })
        .is_err());
    assert_eq!(cam.cam().iso, 800);
    let after = read(&s);
    assert!(
        after.outside_changes.is_empty(),
        "{:?}",
        after.outside_changes
    );
    // The next read is the baseline again: a body change after it is reported.
    cam.cam().iso = 1600;
    assert_eq!(keys(&read(&s)), vec![("iso".to_string(), 800.0, 1600.0)]);
}

#[test]
fn an_iris_still_travelling_at_the_read_back_is_no_outside_change_46() {
    // The read-back reads at once (no iris wait), the iris lands 300 ms later.
    let cam = FakeCamera::start(Cam {
        aperture: 4.0,
        lens_stops: vec![2.8, 4.0, 5.6, 8.0],
        iris_latency: Duration::from_millis(300),
        ..Cam::default()
    });
    let s = session(&cam);
    read(&s);
    let st = submit(
        &s,
        SetRequest {
            aperture_norm: Some(1.0),
            ..Default::default()
        },
    );
    assert!(st.outside_changes.is_empty());
    std::thread::sleep(Duration::from_millis(400));
    let landed = read(&s);
    assert_ne!(
        landed.params.aperture_av, st.params.aperture_av,
        "the iris landed after the read-back"
    );
    assert!(
        landed.outside_changes.is_empty(),
        "{:?}",
        landed.outside_changes
    );
    // Watched again from the landing.
    cam.cam().aperture = 2.8;
    assert_eq!(keys(&read(&s)).len(), 1);
}

#[test]
fn each_change_carries_its_age_on_the_relay_clock_46() {
    let cam = FakeCamera::start(Cam::default());
    let s = session(&cam);
    read(&s);
    cam.cam().iso = 1600;
    let first = read(&s);
    assert!(first.outside_changes[0].age_ms.unwrap() < 1_000);
    std::thread::sleep(Duration::from_millis(250));
    let later = read(&s);
    assert!(later.outside_changes[0].age_ms.unwrap() >= 250);
}
