//! shading#45 line (e), live cam4-shading 18.12.2026 (owner: "na cam4 clona min nefunguje na
//! bluetooth mode"):
//! - over Bluetooth the relay never told the panel the iris was at the lens's end: three "-" at
//!   f/4.0 wide open were accepted and changed nothing, `irisRangePos` stayed null, so the panel
//!   kept the button live and never showed "min". The relay now learns the end the way the REST
//!   relay does (`LensMemory`): a step whose confirming dump shows the same f-number is that end;
//! - every SET waited 7.3-8.0 s ("a SET waited for the Bluetooth reconnect and its state dump
//!   waited_ms=8000"): the write waited for the dump to go quiet. It now writes as soon as the
//!   link is up; a dump packet of a parameter written after that dump started is not applied.
//!
//! The fake camera (`ble_cam_fake`) is the only replaced part.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bkshading_proto::wire::{NotAppliedReason, SetRequest};
use bkshading_relay::transport::ble::BleLink;

mod ble_cam_fake;
use ble_cam_fake::*;

fn step(dir: i64) -> SetRequest {
    SetRequest {
        aperture_step: Some(dir),
        ..Default::default()
    }
}

fn f_of(st: &bkshading_proto::wire::RelayState) -> f64 {
    2f64.powf(st.params.aperture_av.unwrap() / 2.0)
}

#[test]
fn a_minus_step_that_does_not_move_the_iris_marks_the_wide_end_45() {
    let (s, cam) = online(); // f/5.6 on a 4.4 5.2 5.6 6.2 .. 8.0 ladder
    s.read_state(); // the baseline
    for _ in 0..2 {
        s.submit(&step(-1)).unwrap();
        confirm(&s, &cam);
    }
    let st = s.read_state();
    assert!((f_of(&st) - 4.4).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(
        st.params.iris_range_pos, None,
        "not known yet: no step failed"
    );
    // The live case: "-" at the wide end is accepted and changes nothing. One such step is not
    // proof yet (the camera may have ignored that write for another reason): a second one is.
    s.submit(&step(-1)).unwrap();
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((f_of(&st) - 4.4).abs() < 0.01);
    assert_eq!(st.params.iris_range_pos, None, "one dead step is no proof");
    s.submit(&step(-1)).unwrap();
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((f_of(&st) - 4.4).abs() < 0.01);
    assert_eq!(st.params.iris_range_pos, Some(0.0), "the wide end, learned");
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_step_toward_a_learned_end_writes_nothing_and_says_lens_end_45() {
    let (s, cam) = online();
    s.read_state();
    for _ in 0..4 {
        s.submit(&step(-1)).unwrap();
        confirm(&s, &cam);
    }
    let written = cam.written().len();
    let (_, st) = applied(s.submit(&step(-1)).unwrap());
    assert_eq!(
        cam.written().len(),
        written,
        "no packet toward a learned end"
    );
    assert_eq!(st.not_applied, vec!["apertureStep".to_string()]);
    assert_eq!(
        st.not_applied_reason.get("apertureStep"),
        Some(&NotAppliedReason::LensEnd)
    );
    // The other way still moves, and the end is no longer where the iris is.
    s.submit(&step(1)).unwrap();
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((f_of(&st) - 5.2).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(st.params.iris_range_pos, None);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
}

#[test]
fn the_closed_end_is_learned_the_same_way_45() {
    let (s, cam) = online(); // 5.6, index 2 of 7
    s.read_state();
    for _ in 0..6 {
        s.submit(&step(1)).unwrap();
        confirm(&s, &cam);
    }
    let st = s.read_state();
    assert!((f_of(&st) - 8.0).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(st.params.iris_range_pos, Some(1.0));
}

#[test]
fn a_stop_past_a_learned_end_drops_it_45() {
    let (s, cam) = online();
    s.read_state();
    for _ in 0..4 {
        s.submit(&step(-1)).unwrap();
        confirm(&s, &cam);
    }
    assert_eq!(s.read_state().params.iris_range_pos, Some(0.0));
    // A zoom (or another controller) opens the lens further: 4.4 is no end any more.
    {
        let mut b = cam.body.lock().unwrap();
        b.ladder.insert(0, 4.0);
        b.iris = 0;
        b.av = av(4.0);
    }
    cam.dump_now(&s);
    let st = s.read_state();
    assert!((f_of(&st) - 4.0).abs() < 0.01);
    assert_eq!(st.params.iris_range_pos, None);
    let written = cam.written().len();
    let (_, st) = applied(s.submit(&step(-1)).unwrap());
    assert_eq!(cam.written().len(), written + 1, "4.0 is not a learned end");
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
}

#[test]
fn a_lost_link_forgets_the_learned_end_45() {
    let (s, cam) = online();
    s.read_state();
    for _ in 0..4 {
        s.submit(&step(-1)).unwrap();
        confirm(&s, &cam);
    }
    assert_eq!(s.read_state().params.iris_range_pos, Some(0.0));
    cam.sink.disconnected("camera off");
    cam.power_up(); // another lens may be on now
    pump(&s, Duration::from_millis(60));
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.params.iris_range_pos, None);
}

#[test]
fn a_set_during_a_long_state_dump_writes_at_once_and_keeps_its_value_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    {
        // A dump that never goes quiet for ~1 s: packets 25 ms apart (under the 40 ms dump
        // quiet of the test timing), then the camera keeps chattering.
        let mut b = cam.body.lock().unwrap();
        b.delay = Duration::from_millis(5);
        b.gap = Duration::from_millis(25);
        b.chatter = 40;
    }
    let before = cam.done.load(Ordering::SeqCst);
    cam.request_state().unwrap(); // a reconnect + dump, the clock not pumped
    std::thread::sleep(Duration::from_millis(20)); // link up, the first dump packet in
    let t0 = Instant::now();
    let (_, st) = applied(
        s.submit(&SetRequest {
            shutter: Some(50), // the dump's 4th packet, still to come with the old 100
            ..Default::default()
        })
        .unwrap(),
    );
    let waited = t0.elapsed();
    assert!(
        waited < Duration::from_millis(250),
        "the SET waited {waited:?} for the dump"
    );
    assert_eq!(st.params.shutter, Some(50));
    pump_until(&s, || cam.done.load(Ordering::SeqCst) > before);
    let st = s.read_state();
    assert_eq!(
        st.params.shutter,
        Some(50),
        "a dump packet from before the write"
    );
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    // The confirming dump after the burst reads the camera's own 50.
    confirm(&s, &cam);
    let st = s.read_state();
    assert_eq!(st.params.shutter, Some(50));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn one_step_the_camera_ignored_learns_no_end_45() {
    let (s, cam) = online(); // f/5.6, far from both ends
    s.read_state();
    // The camera drops one ordinal write (busy body, an iris still travelling, ...).
    cam.body
        .lock()
        .unwrap()
        .keeps
        .insert(bkshading_proto::ccp::params::APERTURE_ORDINAL);
    s.submit(&step(-1)).unwrap();
    confirm(&s, &cam);
    cam.body
        .lock()
        .unwrap()
        .keeps
        .remove(&bkshading_proto::ccp::params::APERTURE_ORDINAL);
    let st = s.read_state();
    assert!((f_of(&st) - 5.6).abs() < 0.01);
    assert_eq!(st.params.iris_range_pos, None, "one ignored step is no end");
    // The next press goes out and moves.
    let written = cam.written().len();
    let (_, st) = applied(s.submit(&step(-1)).unwrap());
    assert_eq!(cam.written().len(), written + 1);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((f_of(&st) - 5.2).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(st.params.iris_range_pos, None);
}

#[test]
fn a_push_from_another_controller_during_the_dump_is_applied_45() {
    let (s, cam) = online();
    s.read_state();
    {
        let mut b = cam.body.lock().unwrap();
        b.delay = Duration::from_millis(5);
        b.gap = Duration::from_millis(25);
        b.chatter = 40; // the dump watch stays open ~1 s
    }
    let before = cam.done.load(Ordering::SeqCst);
    cam.request_state().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    s.submit(&SetRequest {
        shutter: Some(50),
        ..Default::default()
    })
    .unwrap();
    // The dump's own (pre-write) shutter packet goes by, then the camera's menu sets 1/60 and the
    // camera pushes it, all while the dump watch is still open.
    std::thread::sleep(Duration::from_millis(150));
    cam.body.lock().unwrap().shutter = 60;
    cam.sink.incoming(
        &report(
            bkshading_proto::ccp::params::SHUTTER_SPEED,
            bkshading_proto::ccp::Value::I32(vec![60]),
        )
        .encode()
        .unwrap(),
    );
    assert_eq!(
        s.read_state().params.shutter,
        Some(60),
        "the push is applied"
    );
    pump_until(&s, || cam.done.load(Ordering::SeqCst) > before);
    assert_eq!(s.read_state().params.shutter, Some(60));
}
