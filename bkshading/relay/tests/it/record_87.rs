//! shading#87: the relay reads and changes the recording on the camera's own card. The fake camera
//! answers as cam5's own swagger says (22.12.2026).

use crate::support;

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_proto::color::RawCodecRefusal;
use bkshading_proto::record::{RecordPress, RecordRefusal, RecordWord, RecordingState};
use bkshading_proto::wire::SetRequest;
use bkshading_relay::http::RelayApi;
use bkshading_relay::power::{RelayPower, StateStore};
use bkshading_relay::transport::ble::BleSession;
use bkshading_relay::transport::{CameraAddr, CameraLocator, CameraSession, MonoClock};
use serde_json::{json, Value};
use support::{one_card, pocket_4k_card, Cam, FakeCamera};

const RECORD: &str = "/transports/0/record";
const STOP: &str = "/transports/0/stop";
const CARDS: &str = "/media/workingset";

#[derive(Clone, Default)]
struct Clock(Arc<AtomicU64>);

impl MonoClock for Clock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A session with a read floor of 10 s on a clock the test moves.
fn session(cam: &FakeCamera) -> (Arc<CameraSession>, Clock) {
    let clock = Clock::default();
    let s = CameraSession::new(
        CameraLocator::Fixed(CameraAddr {
            host: "127.0.0.1".into(),
            port: cam.addr.port(),
        }),
        "0.2.48-test",
    )
    .with_clock(Box::new(clock.clone()))
    .with_aperture_readback_delay_ms(0)
    .with_record_settle(Duration::from_millis(900));
    (Arc::new(s), clock)
}

/// The state after the read floor has passed.
fn later(s: &CameraSession, clock: &Clock) -> Option<RecordingState> {
    clock.0.fetch_add(10_000, Ordering::SeqCst);
    s.read_state().recording
}

fn posts(cam: &FakeCamera) -> Vec<(String, Option<Value>)> {
    let seen = cam.seen().into_iter().filter(|s| s.method == "POST");
    seen.map(|s| (s.path, s.body)).collect()
}

fn start(cam: Cam) -> (FakeCamera, Arc<CameraSession>, Clock) {
    let cam = FakeCamera::start(cam);
    let (s, clock) = session(&cam);
    assert!(s.read_state().online);
    (cam, s, clock)
}

#[test]
fn the_state_says_whether_the_camera_records_and_what_is_left() {
    let (cam, s, clock) = start(pocket_4k_card());
    let r = s.read_state().recording.expect("the camera says it");
    assert_eq!(r.state, RecordWord::Idle);
    let card = r.card.unwrap();
    assert_eq!(card.name.as_deref(), Some("CAM5"));
    assert_eq!(card.remaining_seconds, Some(7560));
    cam.cam().recording = Some(true);
    cam.cam().working_set = Some(one_card(600, 40_000_000_000));
    assert_eq!(
        cam.gets_of(RECORD),
        1,
        "at the read floor, not at each poll"
    );
    let r = later(&s, &clock).unwrap();
    assert!(r.is_recording() && r.card.unwrap().is_low());
}

#[test]
fn without_a_card_it_says_so_and_a_start_is_refused_before_anything_is_sent() {
    let mut c = pocket_4k_card();
    c.working_set = Some(json!({ "size": 3, "workingset": [null, null, null] }));
    let (cam, s, _) = start(c);
    let r = s.read_state().recording.unwrap();
    assert!(r.no_card && r.card.is_none());
    let a = s.record(RecordPress::Start);
    assert_eq!((a.ok, a.refusal), (false, Some(RecordRefusal::NoCard)));
    cam.cam().working_set = Some(one_card(0, 0));
    let a = s.record(RecordPress::Start);
    assert_eq!(a.refusal, Some(RecordRefusal::CardFull));
    assert_eq!(posts(&cam), []);
}

#[test]
fn a_start_and_a_stop_count_once_the_camera_says_so() {
    let (cam, s, _) = start(pocket_4k_card());
    let a = s.record(RecordPress::Start);
    assert!(a.ok, "{a:?}");
    assert!(a.state.unwrap().recording.unwrap().is_recording());
    assert!(cam.gets_of(RECORD) >= 3, "it lags, so it is asked again");
    assert!(s.read_state().recording.unwrap().is_recording());
    let again = s.record(RecordPress::Start);
    assert_eq!(again.refusal, Some(RecordRefusal::AlreadyRecording));
    let a = s.record(RecordPress::Stop);
    assert!(a.ok, "{a:?}");
    assert_eq!(a.state.unwrap().recording.unwrap().state, RecordWord::Idle);
    let again = s.record(RecordPress::Stop);
    assert_eq!(again.refusal, Some(RecordRefusal::NotRecording));
    // No clip name: the camera names its clips itself.
    assert_eq!(posts(&cam), [(RECORD.into(), None), (STOP.into(), None)]);
    assert_eq!(cam.puts(), []);
}

#[test]
fn a_camera_that_takes_the_start_and_does_nothing_is_no_success() {
    let mut c = pocket_4k_card();
    c.record_ignores = true;
    let (_cam, s, _) = start(c);
    let a = s.record(RecordPress::Start);
    assert_eq!(
        (a.ok, a.refusal),
        (false, Some(RecordRefusal::CameraDidNotFollow))
    );
    assert_eq!(a.state.unwrap().recording.unwrap().state, RecordWord::Idle);
}

#[test]
fn an_error_of_the_camera_is_named_with_its_status() {
    for status in [400, 500] {
        let mut c = pocket_4k_card();
        c.refuse.insert(RECORD.into(), (status, "no".into()));
        let (cam, s, _) = start(c);
        let t = Instant::now();
        let a = s.record(RecordPress::Start);
        assert_eq!(a.refusal, Some(RecordRefusal::CameraRefused));
        assert_eq!(a.camera_status, Some(status));
        assert!(t.elapsed() < Duration::from_millis(900), "not waited for");
        assert_eq!(cam.puts(), [], "the old PUT is only for a missing POST");
    }
}

#[test]
fn a_firmware_without_the_post_gets_the_old_put() {
    let mut c = pocket_4k_card();
    c.no_record_post = true;
    let (cam, s, _) = start(c);
    assert!(s.record(RecordPress::Start).ok);
    assert!(s.record(RecordPress::Stop).ok);
    let put = |on: bool| (RECORD.to_string(), Some(json!({ "recording": on })));
    assert_eq!(cam.puts(), [put(true), put(false)]);
}

#[test]
fn a_firmware_that_lists_no_cards_can_still_record() {
    let mut c = pocket_4k_card();
    c.working_set = None;
    let (cam, s, clock) = start(c);
    let r = s.read_state().recording.unwrap();
    assert!(r.card.is_none() && !r.no_card, "unknown, not missing");
    assert!(s.record(RecordPress::Start).ok);
    later(&s, &clock);
    assert_eq!(cam.gets_of(CARDS), 1, "asked once per link");
}

#[test]
fn a_firmware_that_does_not_say_whether_it_records_is_never_shown_as_idle() {
    let (cam, s, clock) = start(Cam::default());
    assert_eq!(s.read_state().recording, None);
    assert_eq!(later(&s, &clock), None);
    assert_eq!(cam.gets_of(RECORD), 1, "asked once per link");
    let a = s.record(RecordPress::Start);
    assert_eq!(a.refusal, Some(RecordRefusal::NotSupported));
    assert_eq!(posts(&cam), []);
}

#[test]
fn a_value_that_cannot_be_read_any_more_is_dropped() {
    let mut c = pocket_4k_card();
    c.recording = Some(true);
    let (cam, s, clock) = start(c);
    assert!(s.read_state().recording.unwrap().is_recording());
    let broken = (500, "busy".to_string());
    cam.cam().get_override.insert(RECORD.into(), broken.clone());
    let once = later(&s, &clock);
    assert!(once.unwrap().is_recording(), "one lost answer says nothing");
    let soon = || {
        clock.0.fetch_add(2_000, Ordering::SeqCst);
        s.read_state()
    };
    let st = soon();
    assert!(st.online);
    assert_eq!(st.recording, None, "asked again soon, and unknown now");
    cam.cam()
        .get_override
        .insert(RECORD.into(), (200, "{}".into()));
    assert_eq!(soon().recording, None, "an answer without the flag");
    cam.cam().get_override.clear();
    let back = soon().recording;
    assert!(back.unwrap().is_recording(), "not a read floor later");
}

#[test]
fn a_card_that_was_pulled_out_is_seen() {
    let (cam, s, clock) = start(pocket_4k_card());
    assert!(s.record(RecordPress::Start).ok);
    cam.cam().recording = Some(false);
    cam.cam().working_set = Some(json!({ "size": 3, "workingset": [null, null, null] }));
    let r = later(&s, &clock).unwrap();
    assert_eq!((r.state, r.no_card), (RecordWord::Idle, true));
}

#[test]
fn a_camera_that_goes_away_while_it_records_says_nothing() {
    let (cam, s, clock) = start(pocket_4k_card());
    assert!(s.record(RecordPress::Start).ok);
    cam.cam().down = true;
    assert_eq!(later(&s, &clock), None);
    // It restarted: it answers again and does not record. Nothing starts it.
    cam.cam().down = false;
    cam.cam().recording = Some(false);
    cam.clear_seen();
    let r = later(&s, &clock).expect("it is asked at once, a new link");
    assert_eq!(r.state, RecordWord::Idle);
    assert_eq!(posts(&cam), []);
}

#[test]
fn steady_writes_do_not_hold_up_the_look_at_the_recording() {
    let mut c = pocket_4k_card();
    c.recording = Some(true);
    let (cam, s, clock) = start(c);
    cam.cam().recording = Some(false);
    // A write every second: each one's read-back renews the exposure cache.
    for i in 0..11 {
        clock.0.fetch_add(1000, Ordering::SeqCst);
        let set = SetRequest {
            iso: Some([400, 800][i % 2]),
            ..SetRequest::default()
        };
        s.submit(&set).unwrap();
        s.read_state();
    }
    assert_eq!(s.read_state().recording.unwrap().state, RecordWord::Idle);
}

#[test]
fn a_start_whose_answer_is_lost_is_judged_by_what_the_camera_does() {
    let mut c = pocket_4k_card();
    c.record_latency = Duration::ZERO;
    let (cam, s, _) = start(c);
    // Longer than the patience of a press: no answer, and nothing happens in the camera.
    cam.cam()
        .put_delay
        .insert(RECORD.into(), Duration::from_secs(20));
    let a = s.record(RecordPress::Start);
    assert_eq!(a.refusal, Some(RecordRefusal::CameraNotAnswering));
    // The same silence, but the camera did start.
    let shared = cam.shared.clone();
    let started = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        shared.cam.lock().unwrap().recording = Some(true);
    });
    assert!(s.record(RecordPress::Start).ok);
    started.join().unwrap();
}

#[test]
fn the_codec_stays_while_a_start_is_under_way() {
    let mut c = support::pocket_4k_color();
    c.working_set = Some(one_card(7560, 500_000_000_000));
    c.record_latency = Duration::from_millis(300);
    let (cam, s, _) = start(c);
    let other = s.clone();
    let recording = std::thread::spawn(move || other.record(RecordPress::Start));
    while posts(&cam).is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let switch = s.switch_to_raw();
    assert_eq!(switch.refusal, Some(RawCodecRefusal::Recording));
    assert!(recording.join().unwrap().ok);
    assert_eq!(cam.puts(), []);
}

/// One POST through the relay's router over a real socket.
fn post(api: RelayApi, path: &str) -> (u16, Value) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let bind = tokio::net::TcpListener::bind("127.0.0.1:0");
    let l = rt.block_on(bind).unwrap();
    let port = l.local_addr().unwrap().port();
    rt.spawn(async move { axum::serve(l, api.router()).await.unwrap() });
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let head = "Host: x\r\nContent-Length: 0\r\nConnection: close";
    c.write_all(format!("POST {path} HTTP/1.1\r\n{head}\r\n\r\n").as_bytes())
        .unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let body = out.split_once("\r\n\r\n").unwrap().1;
    (
        out[9..12].parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[test]
fn the_routes_answer_200_with_a_word() {
    let (cam, s, _) = start(pocket_4k_card());
    let (code, a) = post(RelayApi::new(s.clone()), "/api/record/start");
    assert_eq!((code, &a["ok"]), (200, &json!(true)));
    assert_eq!(a["state"]["recording"]["state"], "recording");
    let (_, a) = post(RelayApi::new(s.clone()), "/api/record/start");
    assert_eq!(a["refusal"], "already-recording");
    let (_, a) = post(RelayApi::new(s), "/api/record/stop");
    assert_eq!(a["state"]["recording"]["state"], "idle");
    assert_eq!(posts(&cam).len(), 2);
}

#[test]
fn a_bluetooth_camera_and_a_relay_that_is_off_start_nothing() {
    let ble = Arc::new(BleSession::new("0.2.48-test"));
    let (code, a) = post(RelayApi::new(ble), "/api/record/start");
    let word = |w: &str| json!({ "ok": false, "refusal": w });
    assert_eq!((code, a), (200, word("bluetooth")));

    let (cam, s, _) = start(pocket_4k_card());
    let dir = tempdir();
    std::fs::write(dir.join("state.json"), r#"{"state":"off"}"#).unwrap();
    let power = RelayPower::open(StateStore {
        path: dir.join("state.json"),
        root: crate::ble_fakes::FakeRoot::ro(),
        ro_retry: Duration::from_millis(1),
    });
    let api = RelayApi::new(s).with_power(Arc::new(power));
    assert_eq!(post(api, "/api/record/stop").1, word("relay-off"));
    assert_eq!(posts(&cam), []);
    std::fs::remove_dir_all(dir).unwrap();
}

fn tempdir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("bkshading-87-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_camera_that_says_it_after_all_is_read_from_then_on() {
    let mut c = pocket_4k_card();
    c.recording = None;
    let (cam, s, clock) = start(c);
    assert_eq!(s.read_state().recording, None);
    cam.cam().recording = Some(false);
    assert!(s.record(RecordPress::Start).ok);
    // It stops on its own: the value from the press must not stand.
    cam.cam().recording = Some(false);
    assert_eq!(later(&s, &clock).unwrap().state, RecordWord::Idle);
}
