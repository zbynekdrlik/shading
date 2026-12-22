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

use crate::ble_cam_fake;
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

#[test]
fn a_dump_whose_camera_never_goes_quiet_still_ends_and_the_writes_get_confirmed_45() {
    // Live: the camera keeps sending packets after its dump, so "quiet" may never come. The
    // confirming reconnect after a write must still happen (it learns a lens end, confirms writes).
    let (s, cam) = online();
    s.read_state();
    {
        let mut b = cam.body.lock().unwrap();
        b.delay = Duration::from_millis(5);
        b.gap = Duration::from_millis(20);
        b.chatter = 500; // ~10 s of packets, never 40 ms of quiet
    }
    cam.request_state().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    s.submit(&SetRequest {
        iso: Some(800),
        ..Default::default()
    })
    .unwrap();
    let asked = cam.dumps();
    let end = Instant::now() + Duration::from_secs(6);
    while cam.dumps() == asked && Instant::now() < end {
        s.maintain();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        cam.dumps() > asked,
        "no confirming reconnect while the camera chatters"
    );
    // Let the chattering threads run down quickly.
    cam.body.lock().unwrap().reconnect_hangs = true;
}

#[test]
fn a_set_on_a_new_link_waits_for_the_values_it_plans_on_45() {
    // A new link (after a lost one) starts with no values; a tint-only SET must not plan on a
    // half-arrived first dump (the white balance comes 3rd): it writes with the camera's Kelvin.
    let (s, cam) = online();
    cam.sink.disconnected("camera off");
    {
        let mut b = cam.body.lock().unwrap();
        b.delay = Duration::from_millis(5);
        b.gap = Duration::from_millis(30);
    }
    cam.request_state().unwrap();
    // Link up, ISO only. Waited for, not a fixed sleep: a loaded machine starts the camera's
    // thread late, and a SET before the link is up is refused as offline.
    let end = Instant::now() + Duration::from_secs(2);
    while !s.read_state().online && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
    let (_, st) = applied(
        s.submit(&SetRequest {
            tint: Some(5),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert_eq!(st.params.tint, Some(5));
    assert_eq!(st.params.kelvin, Some(5600));
}

// shading#45 line (e2), live cam4-shading 18.12.2026 (relay v0.2.35): ~2 s after each write the
// relay dropped the link to "confirm the relay's writes" (a reconnect of ~7.5 s), and a press in
// that window waited for the link (`waited_ms=5513`), although the camera had already reported
// the aperture's result over the open link within 46-225 ms. And a first report can still carry
// the f-number from before the move: two "+" at the wide end must not learn a CLOSED end there.

fn move_to(s: &bkshading_relay::transport::ble::BleSession, cam: &FakeCam, i: usize) {
    {
        let mut b = cam.body.lock().unwrap();
        b.iris = i;
        b.av = av(b.ladder[i]);
    }
    cam.dump_now(s);
}

#[test]
fn a_step_the_camera_reported_over_the_link_needs_no_reconnect_e2_45() {
    let (s, cam) = online(); // f/5.6
    s.read_state();
    let dumps = cam.dumps();
    s.submit(&step(-1)).unwrap();
    cam.report_fnumber(5.6); // the early report, from before the move
    cam.report_fnumber(5.2); // the landed one
    pump(&s, Duration::from_millis(400)); // far past after_write (60 ms)
    assert_eq!(
        cam.dumps(),
        dumps,
        "a confirm-reconnect for a reported step"
    );
    let st = s.read_state();
    assert!((f_of(&st) - 5.2).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(st.params.iris_range_pos, None);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn the_wide_end_is_learned_from_the_cameras_own_reports_without_a_reconnect_e2_45() {
    let (s, cam) = online();
    move_to(&s, &cam, 0); // f/4.4, the wide end
    s.read_state();
    let dumps = cam.dumps();
    for _ in 0..2 {
        s.submit(&step(-1)).unwrap();
        cam.report_fnumber(4.4); // the camera reports where the iris stays
        pump(&s, Duration::from_millis(1300)); // past the iris settle, no other stop
    }
    let st = s.read_state();
    assert_eq!(st.params.iris_range_pos, Some(0.0), "the wide end, learned");
    assert_eq!(cam.dumps(), dumps, "no reconnect was needed for it");
    let written = cam.written().len();
    let (_, st) = applied(s.submit(&step(-1)).unwrap());
    assert_eq!(cam.written().len(), written, "refused at the learned end");
    assert_eq!(
        st.not_applied_reason.get("apertureStep"),
        Some(&NotAppliedReason::LensEnd)
    );
}

#[test]
fn two_steps_whose_first_reports_are_stale_learn_no_closed_end_e2_45() {
    let (s, cam) = online();
    move_to(&s, &cam, 0); // f/4.4, the wide end
    s.read_state();
    s.submit(&step(1)).unwrap(); // the iris goes to 5.2
    cam.report_fnumber(4.4); // live: "did not move" from a report at age_ms=46
    s.submit(&step(1)).unwrap(); // to 5.6
    cam.report_fnumber(4.4); // stale again, the landing not reported yet
    let st = s.read_state();
    assert_eq!(
        st.params.iris_range_pos, None,
        "a stale first report taught an end"
    );
    let written = cam.written().len();
    let (_, st) = applied(s.submit(&step(1)).unwrap()); // to 6.2
    assert_eq!(cam.written().len(), written + 1, "the + press was refused");
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    cam.report_fnumber(6.2); // the landing
    pump(&s, Duration::from_millis(1300));
    let st = s.read_state();
    assert!((f_of(&st) - 6.2).abs() < 0.01, "{}", f_of(&st));
    assert_eq!(st.params.iris_range_pos, None);
}

#[test]
fn no_reconnect_starts_inside_a_burst_of_presses_e2_45() {
    use bkshading_relay::transport::ble::{BleSession, BleTiming};
    use std::sync::Arc;
    let s = Arc::new(BleSession::new("0.2.36-test").with_timing(BleTiming {
        periodic: Duration::from_millis(100),
        after_write: Duration::from_millis(300),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    // An operator pressing ISO every 50 ms for 0.7 s: the camera does not report these writes.
    for iso in [
        400, 500, 640, 800, 1000, 1250, 1600, 2000, 2500, 3200, 4000, 5000, 6400, 800,
    ] {
        s.submit(&SetRequest {
            iso: Some(iso),
            ..Default::default()
        })
        .unwrap();
        pump(&s, Duration::from_millis(50));
    }
    assert_eq!(cam.dumps(), 0, "a reconnect started inside the burst");
    confirm(&s, &cam); // after the burst: its confirm-reconnect
    assert!(cam.dumps() >= 1);
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

// Review of line (e2): the same stale first report after an ABSOLUTE aperture write (the slider)
// must not end the write's pending state: the landing would read as an outside change.
#[test]
fn an_absolute_aperture_write_waits_past_a_stale_first_report_e2_45() {
    let (s, cam) = online(); // f/5.6
    s.read_state(); // the baseline
    s.submit(&SetRequest {
        aperture_norm: Some(1.0), // f/22: the lens stops at its 8.0
        ..Default::default()
    })
    .unwrap();
    cam.report_fnumber(5.6); // the early report, from before the move
    s.read_state(); // the service reads every ~2 s
    cam.report_fnumber(8.0); // the landing
    let st = s.read_state();
    assert!((f_of(&st) - 8.0).abs() < 0.01, "{}", f_of(&st));
    assert!(
        st.outside_changes.is_empty(),
        "the landing read as an outside change: {:?}",
        st.outside_changes
    );
}

// Review of line (e2): a write the camera never reports must still get its confirming dump when
// the operator keeps pressing other keys past `pending_max` (no request covered it before).
#[test]
fn an_unreported_write_inside_a_long_burst_still_gets_its_confirm_dump_e2_45() {
    use bkshading_relay::transport::ble::{BleSession, BleTiming};
    use std::sync::Arc;
    let s = Arc::new(BleSession::new("0.2.36-test").with_timing(BleTiming {
        after_write: Duration::from_millis(300),
        pending_max: Duration::from_millis(200),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    s.submit(&SetRequest {
        iso: Some(800), // never reported over the open link
        ..Default::default()
    })
    .unwrap();
    // Aperture presses the camera reports at once, for longer than pending_max.
    for i in 0..14 {
        s.submit(&step(if i % 2 == 0 { -1 } else { 1 })).unwrap();
        let f = 2f64.powf(cam.body.lock().unwrap().av / 2.0);
        cam.report_fnumber(f);
        pump(&s, Duration::from_millis(50));
    }
    assert_eq!(cam.dumps(), 0, "a reconnect inside the burst");
    pump_until(&s, || cam.dumps() > 0);
    assert!(cam.dumps() >= 1, "the ISO write was never confirmed");
}

// Review of line (e2): a dump that began after the write is trusted at once, even inside the
// iris settle (the iris has long landed by the reconnect).
#[test]
fn a_dump_after_the_write_judges_the_step_at_once_e2_45() {
    use bkshading_relay::transport::ble::{BleSession, BleTiming};
    use std::sync::Arc;
    let s = Arc::new(BleSession::new("0.2.36-test").with_timing(BleTiming {
        iris_settle: Duration::from_secs(30),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    move_to(&s, &cam, 0); // f/4.4
    for _ in 0..2 {
        s.submit(&step(-1)).unwrap();
        confirm(&s, &cam); // no open-link report: the confirm-reconnect's dump
    }
    assert_eq!(s.read_state().params.iris_range_pos, Some(0.0));
}

// Review of line (e2): the periodic dump is only held while writes go on, never starved.
#[test]
fn the_periodic_dump_comes_back_once_the_writes_go_quiet_e2_45() {
    use bkshading_relay::transport::ble::{BleSession, BleTiming};
    use std::sync::Arc;
    let s = Arc::new(BleSession::new("0.2.36-test").with_timing(BleTiming {
        periodic: Duration::from_millis(100),
        after_write: Duration::from_millis(200),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    s.submit(&step(-1)).unwrap();
    cam.report_fnumber(5.2); // reported: no confirm-reconnect needed
    pump(&s, Duration::from_millis(100));
    assert_eq!(cam.dumps(), 0, "the periodic dump inside the write quiet");
    pump_until(&s, || cam.dumps() > 0);
    assert!(cam.dumps() >= 1, "the periodic dump never came back");
}

// Review round 2 of line (e2): `pending_max` counts from the request that covers a write, so a
// write the burst kept from its dump is not expired while that dump's reconnect is still running
// (an auto WB would then compare its stale Kelvin and read the dump's value as an outside change).
#[test]
fn a_write_is_not_expired_while_its_covering_reconnect_runs_e2_45() {
    use bkshading_relay::transport::ble::{BleSession, BleTiming};
    use std::sync::Arc;
    let s = Arc::new(BleSession::new("0.2.36-test").with_timing(BleTiming {
        after_write: Duration::from_millis(300),
        // Longer than the reconnect (live: 90 s vs ~7.5 s), shorter than the burst before it.
        pending_max: Duration::from_millis(500),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    s.read_state(); // the baseline
    cam.body.lock().unwrap().delay = Duration::from_millis(400); // the covering reconnect's time
    s.submit(&SetRequest {
        auto_wb: Some(true),
        ..Default::default()
    })
    .unwrap();
    for i in 0..14 {
        s.submit(&step(if i % 2 == 0 { -1 } else { 1 })).unwrap();
        let f = 2f64.powf(cam.body.lock().unwrap().av / 2.0);
        cam.report_fnumber(f);
        pump(&s, Duration::from_millis(50));
        s.read_state();
    }
    let before = cam.done.load(Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(3);
    while cam.done.load(Ordering::SeqCst) == before && Instant::now() < end {
        s.maintain();
        s.read_state(); // the service reads every ~2 s
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(&s, Duration::from_millis(60));
    let st = s.read_state();
    assert_eq!(st.params.kelvin, Some(4800), "the auto WB result");
    assert!(
        st.outside_changes.is_empty(),
        "the auto WB result read as an outside change: {:?}",
        st.outside_changes
    );
}
