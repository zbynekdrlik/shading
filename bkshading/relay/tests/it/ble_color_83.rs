//! shading#83: the colour corrector over Bluetooth (group 8), through the relay's own entry point
//! ([`Backend::submit`]), against the fake camera behind `BleLink`. The camera unlocks it: what it
//! reported on this link is shown and written, nothing else. The numbers, the order of the values
//! and the ranges are of Blackmagic's "Blackmagic Camera Control" manual, page 102.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_proto::ccp::{params, Command, Param, Value};
use bkshading_proto::color::{ColorState, Contrast, Wheel};
use bkshading_proto::wire::{NotAppliedReason, RelayState, SetRequest};
use bkshading_relay::http::{set_error_reason, set_error_status, Backend};
use bkshading_relay::transport::ble::one_write::OneAtATime;
use bkshading_relay::transport::ble::{BleSession, BleTiming};
use serde_json::{json, Value as Json};

use crate::ble_cam_fake::*;

const LIFT: Param = Param::new(8, 0);
const GAMMA: Param = Param::new(8, 1);
const GAIN: Param = Param::new(8, 2);
const CONTRAST: Param = Param::new(8, 4);
const LUMA_MIX: Param = Param::new(8, 5);
const COLOR: Param = Param::new(8, 6);

fn req(v: Json) -> SetRequest {
    serde_json::from_value(v).unwrap()
}

/// A camera online that reports these parts of group 8.
fn graded(color: impl IntoIterator<Item = (Param, Vec<f64>)>) -> (Arc<BleSession>, Arc<FakeCam>) {
    let (s, cam) = setup();
    cam.body.lock().unwrap().color = color.into_iter().collect();
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    (s, cam)
}

fn whole() -> (Arc<BleSession>, Arc<FakeCam>) {
    graded(color_at_rest())
}

fn set(s: &Arc<BleSession>, v: Json) -> anyhow::Result<(usize, RelayState)> {
    Backend::from(s.clone()).submit(&req(v)).map(applied)
}

fn fixed(p: Param, v: &[f64]) -> Command {
    Command::assign(p, Value::Fixed16(v.to_vec()))
}

/// The colour packets written so far.
fn colours(cam: &FakeCam) -> Vec<Command> {
    let mut all = cam.written();
    all.retain(|c| c.param.category == 8);
    all
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1.0 / 2048.0
}

#[test]
fn a_dump_with_group_8_is_the_corrector() {
    let (s, _cam) = graded([
        (LIFT, vec![0.25, -0.25, 0.5, 0.125]),
        (GAMMA, vec![0.0; 4]),
        (GAIN, vec![1.0, 1.5, 2.0, 16.0 - 1.0 / 2048.0]),
        (Param::new(8, 3), vec![-1.0, 0.0, 0.0, 1.0]),
        (CONTRAST, vec![0.25, 1.5]),
        (LUMA_MIX, vec![0.75]),
        (COLOR, vec![-0.5, 1.25]),
    ]);
    let wheel = |red, green, blue, luma| {
        Some(Wheel {
            red,
            green,
            blue,
            luma,
        })
    };
    assert_eq!(
        s.read_state().color,
        Some(ColorState {
            lift: wheel(0.25, -0.25, 0.5, 0.125),
            gamma: wheel(0.0, 0.0, 0.0, 0.0),
            gain: wheel(1.0, 1.5, 2.0, 16.0 - 1.0 / 2048.0),
            offset: wheel(-1.0, 0.0, 0.0, 1.0),
            // The pivot is the packet's first value.
            contrast: Some(Contrast {
                pivot: 0.25,
                adjust: 1.5
            }),
            hue: Some(-0.5),
            saturation: Some(1.25),
            luma_mix: Some(0.75),
            active: None,
        })
    );
}

#[test]
fn only_a_reported_codec_says_whether_the_colours_act() {
    for (codec, active) in [([3, 5], true), ([2, 3], false)] {
        let (s, cam) = setup();
        {
            let mut b = cam.body.lock().unwrap();
            b.color = color_at_rest();
            b.codec = Some(codec);
        }
        cam.power_up();
        assert_eq!(s.read_state().color.unwrap().active, Some(active));
    }
}

#[test]
fn a_camera_that_reports_no_group_8_is_as_before() {
    let (s, cam) = online();
    assert_eq!(s.read_state().color, None);
    let e = set(&s, json!({"color": {"hue": 0.1}})).unwrap_err();
    assert_eq!(set_error_status(&e), 422);
    assert_eq!(
        set_error_reason(&e),
        Some((NotAppliedReason::NotInChoices, None))
    );
    let e = set(&s, json!({"color": {"reset": true}})).unwrap_err();
    assert_eq!(set_error_status(&e), 422);
    assert!(cam.written().is_empty());

    let (count, st) = set(&s, json!({"iso": 400, "color": {"hue": 0.1}})).unwrap();
    assert_eq!((count, st.params.iso), (1, Some(400)));
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::NotInChoices
    );
    assert_eq!(st.color, None);
    assert_eq!(cam.written().len(), 1);
}

#[test]
fn a_value_out_of_range_refuses_the_whole_request() {
    let (s, cam) = whole();
    let e = set(&s, json!({"iso": 400, "color": {"lift": {"red": 2.5}}})).unwrap_err();
    assert_eq!(set_error_status(&e), 422);
    assert!(cam.written().is_empty());
}

#[test]
fn a_write_of_one_part_of_a_wheel_keeps_the_others() {
    let (s, cam) = graded([
        (LIFT, vec![0.25, -0.25, 0.5, 0.125]),
        (CONTRAST, vec![0.25, 1.5]),
    ]);
    let (count, st) = set(&s, json!({"color": {"lift": {"green": 1.0}}})).unwrap();
    assert_eq!(count, 1);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert_eq!(st.color.unwrap().lift.unwrap().green, 1.0, "answered back");
    // The second write builds on the first: the camera does not echo.
    set(&s, json!({"color": {"lift": {"red": 0.0}}})).unwrap();
    set(&s, json!({"color": {"contrast": {"adjust": 1.0}}})).unwrap();
    assert_eq!(
        colours(&cam),
        [
            fixed(LIFT, &[0.25, 1.0, 0.5, 0.125]),
            fixed(LIFT, &[0.0, 1.0, 0.5, 0.125]),
            fixed(CONTRAST, &[0.25, 1.0]),
        ]
    );
}

#[test]
fn a_reset_writes_neutral_only_for_the_reported_parts() {
    let (s, cam) = graded([
        (GAIN, vec![2.0, 2.0, 2.0, 2.0]),
        (CONTRAST, vec![0.25, 1.5]),
        (COLOR, vec![0.5, 0.0]),
    ]);
    let (count, st) = set(&s, json!({"color": {"reset": true}})).unwrap();
    assert_eq!(count, 3);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert_eq!(
        colours(&cam),
        [
            fixed(GAIN, &[1.0; 4]),
            fixed(CONTRAST, &[0.5, 1.0]),
            fixed(COLOR, &[0.0, 1.0]),
        ]
    );
    let c = st.color.unwrap();
    assert_eq!((c.lift, c.gain), (None, Some(Wheel::all(1.0))));
}

#[test]
fn a_part_the_camera_does_not_report_is_named_and_not_written() {
    let (s, cam) = graded([(GAMMA, vec![0.0; 4])]);
    let both = json!({"color": {"gamma": {"luma": 0.5}, "lift": {"luma": 0.5}}});
    let (count, st) = set(&s, both).unwrap();
    assert_eq!(count, 1);
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::NotInChoices
    );
    assert_eq!(st.color.unwrap().lift, None);
    let e = set(&s, json!({"color": {"lift": {"luma": 0.5}}})).unwrap_err();
    assert_eq!(set_error_status(&e), 422);
    assert_eq!(colours(&cam), [fixed(GAMMA, &[0.0, 0.0, 0.0, 0.5])]);
}

#[test]
fn a_lost_link_forgets_the_colours() {
    let (s, cam) = whole();
    assert!(s.read_state().color.is_some());
    cam.sink.disconnected("test");
    assert_eq!(s.read_state().color, None);
    let e = set(&s, json!({"color": {"hue": 0.1}})).unwrap_err();
    assert_eq!(
        set_error_reason(&e),
        Some((NotAppliedReason::CameraOffline, None))
    );
    // Another camera follows, one without a corrector.
    cam.body.lock().unwrap().color.clear();
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.color, None);
    assert_eq!(
        set_error_status(&set(&s, json!({"color": {"hue": 0.1}})).unwrap_err()),
        422
    );
    assert!(cam.written().is_empty());
}

#[test]
fn the_dump_corrects_a_colour_the_camera_did_not_take() {
    let (s, cam) = whole();
    cam.body.lock().unwrap().keeps.insert(GAMMA);
    set(&s, json!({"color": {"gamma": {"luma": 0.5}, "hue": 0.25}})).unwrap();
    let c = s.read_state().color.unwrap();
    assert_eq!((c.gamma.unwrap().luma, c.hue), (0.5, Some(0.25)));
    cam.dump_now(&s);
    let st = s.read_state();
    let c = st.color.unwrap();
    assert_eq!((c.gamma.unwrap().luma, c.hue), (0.0, Some(0.25)));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_colour_from_elsewhere_is_shown_and_is_no_outside_change() {
    let (s, cam) = whole();
    s.read_state(); // the baseline
    let push = report(LIFT, Value::Fixed16(vec![0.5, 0.0, 0.0, 0.0]));
    cam.sink.incoming(&push.encode().unwrap());
    let st = s.read_state();
    assert_eq!(st.color.unwrap().lift.unwrap().red, 0.5);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    // A colour write does not hide a real one either.
    set(&s, json!({"color": {"hue": 0.1}})).unwrap();
    let push = report(params::ISO, Value::I32(vec![3200]));
    cam.sink.incoming(&push.encode().unwrap());
    let st = s.read_state();
    let keys: Vec<_> = st.outside_changes.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["iso"]);
}

#[test]
fn a_colour_write_asks_for_no_reconnect_of_its_own() {
    // The reconnect holds the next exposure press for seconds; the periodic one confirms a colour.
    let (s, cam) = whole();
    set(&s, json!({"color": {"hue": 0.25}})).unwrap();
    pump(&s, Duration::from_millis(300)); // after_write is 60 ms here
    assert_eq!((colours(&cam).len(), cam.dumps()), (1, 0));
    set(&s, json!({"iso": 800, "color": {"hue": 0.5}})).unwrap();
    confirm(&s, &cam);
    assert_eq!(cam.dumps(), 1, "an exposure value is confirmed as before");
}

#[test]
fn writes_that_wait_for_a_link_do_not_wait_one_after_the_other() {
    // write_wait is 800 ms here: the second batch must not start another one.
    let s = Arc::new(BleSession::new("t").with_timing(BleTiming {
        periodic: Duration::from_millis(1),
        refresh_stale: Duration::from_secs(60),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    {
        let mut b = cam.body.lock().unwrap();
        (b.color, b.reconnect_hangs) = (color_at_rest(), true);
    }
    cam.power_up();
    pump_until(&s, || cam.dumps() == 1); // the reconnect that hangs
    let asked = Instant::now();
    let write = |v: Json| {
        let s = s.clone();
        std::thread::spawn(move || set(&s, v).map(|a| a.0))
    };
    let first = write(json!({"color": {"hue": 0.1}}));
    std::thread::sleep(Duration::from_millis(100));
    let second = write(json!({"color": {"hue": 0.2}}));
    assert!(first.join().unwrap().is_err() && second.join().unwrap().is_err());
    let waited = asked.elapsed();
    assert!(waited < Duration::from_millis(1_500), "{waited:?}");
}

#[test]
fn colour_writes_without_a_pause_do_not_hold_the_dump_off_for_ever() {
    let s = Arc::new(BleSession::new("t").with_timing(BleTiming {
        after_write: Duration::from_secs(30),
        periodic: Duration::from_millis(400),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.body.lock().unwrap().color = color_at_rest();
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    set(&s, json!({"color": {"hue": 0.1}})).unwrap();
    pump(&s, Duration::from_millis(150));
    assert_eq!(cam.dumps(), 0, "a drag is not interrupted at once");
    // Due 1.6 s after the link came up; one `pump_until` ends after 2 s.
    for _ in 0..3 {
        pump_until(&s, || cam.dumps() > 0);
    }
    assert!(cam.dumps() > 0);
}

#[test]
fn a_failed_colour_next_to_exposure_values_is_named_not_failed() {
    let (s, cam) = whole();
    cam.body.lock().unwrap().fail_after = Some(1);
    let (count, st) = set(&s, json!({"iso": 800, "color": {"hue": 0.5}})).unwrap();
    assert_eq!((count, st.params.iso), (1, Some(800)));
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::CameraNotAnswering
    );
    assert_eq!(st.color.unwrap().hue, Some(0.0), "nothing assumed");
    let e = set(&s, json!({"color": {"hue": 0.5}})).unwrap_err();
    assert_eq!(set_error_status(&e), 502);
}

/// Waits for `done`, bounded.
fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_exposure_press_goes_out_between_the_packets_of_a_colour_write() {
    let (s, cam) = whole();
    {
        let mut b = cam.body.lock().unwrap();
        b.hold = vec![LIFT];
    }
    let release = ReleaseOnDrop(cam.clone());
    let reset = {
        let s = s.clone();
        std::thread::spawn(move || set(&s, json!({"color": {"reset": true}})).map(|a| a.0))
    };
    until("the first colour packet is on its way", || {
        cam.busy.load(std::sync::atomic::Ordering::SeqCst)
    });
    let press = {
        let s = s.clone();
        std::thread::spawn(move || set(&s, json!({"iso": 800})).map(|a| a.1.params.iso))
    };
    until("the press waits for the radio", || s.waiting().0 == 1);
    drop(release);
    assert_eq!(press.join().unwrap().unwrap(), Some(800));
    assert_eq!(reset.join().unwrap().unwrap(), 7, "nothing of it is lost");
    let written = cam.written();
    assert_eq!(written.len(), 8);
    let at = written.iter().position(|c| c.param == params::ISO);
    assert_eq!(at, Some(1), "behind the one packet on its way");
}

#[test]
fn a_fast_drag_does_not_pile_up_and_its_last_value_wins() {
    let (s, cam) = whole();
    cam.body.lock().unwrap().hold = vec![GAMMA];
    let release = ReleaseOnDrop(cam.clone());
    let drag = |v: Json| {
        let s = s.clone();
        std::thread::spawn(move || set(&s, v))
    };
    let mut writes = vec![drag(json!({"color": {"gamma": {"luma": 0.001}}}))];
    until("the first step is on its way", || {
        cam.busy.load(std::sync::atomic::Ordering::SeqCst)
    });
    for i in 2..30 {
        writes.push(drag(
            json!({"color": {"gamma": {"luma": f64::from(i) * 0.01}}}),
        ));
    }
    writes.push(drag(json!({"color": {"gamma": {"red": 0.5}}})));
    until("they all wait", || s.waiting().1 == 29);
    writes.push(drag(json!({"color": {"gamma": {"luma": 0.75}}})));
    until("the last one too", || s.waiting().1 == 30);
    drop(release);
    for w in writes {
        let (count, st) = w.join().unwrap().unwrap();
        assert_eq!(count, 1);
        assert!(st.not_applied.is_empty());
    }
    let written = colours(&cam);
    assert_eq!(written.len(), 2, "one for all that waited: {written:?}");
    let last = cam.body.lock().unwrap().color[&GAMMA].clone();
    assert!(last[0] == 0.5 && last[3] == 0.75, "{last:?}");
    assert!(close(
        s.read_state().color.unwrap().gamma.unwrap().luma,
        0.75
    ));
}

#[tokio::test]
async fn a_packet_behind_one_that_was_given_up_waits_for_its_end() {
    let writes = OneAtATime::default();
    let limit = Duration::from_millis(100);
    let (answer, camera) = tokio::sync::oneshot::channel::<()>();
    let slow = async move { camera.await.map_err(|e| e.to_string()) };
    assert!(writes.run(slow, limit).await.is_err(), "given up");
    // It still runs, so the next one does not even start.
    let e = writes.run(async { panic!("In Progress") }, limit).await;
    assert!(e.unwrap_err().contains("before it"));
    answer.send(()).unwrap();
    assert_eq!(writes.run(async { Ok(()) }, limit).await, Ok(()));
    let refused = async { Err("refused".to_string()) };
    assert_eq!(writes.run(refused, limit).await, Err("refused".into()));
}

/// Releases the fake's held writes when dropped (a panicking test included).
struct ReleaseOnDrop(Arc<FakeCam>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_writes();
    }
}
