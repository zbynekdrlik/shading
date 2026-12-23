//! shading#87: recording on the cameras' cards from the service. The relays are stubs; what the
//! real relay does with a camera is `relay/tests/it/record_87.rs`.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::monitor::record_transitions;
use bkshading::power::ServicePower;
use bkshading::presets::PresetStore;
use bkshading::preview::store::PreviewStore;
use bkshading::record::{record_path, Learn, Moment, RecordBook, SILENCE_GRACE};
use bkshading::registry::RelayRegistry;
use bkshading_proto::bluetooth::{RelayBluetooth, RelayTransport};
use bkshading_proto::layout::LayoutDoc;
use bkshading_proto::preset::PresetList;
use bkshading_proto::record::*;
use bkshading_proto::wire::{Aggregate, CameraView, RelayState};
use serde_json::{json, Value};

fn state(recording: Option<RecordingState>) -> RelayState {
    RelayState {
        online: true,
        recording,
        ..RelayState::offline("0.2.48")
    }
}

fn says(on: bool, seconds: i64) -> Option<RecordingState> {
    Some(RecordingState {
        state: [RecordWord::Idle, RecordWord::Recording][usize::from(on)],
        card: Some(Card {
            remaining_seconds: Some(seconds),
            ..Card::default()
        }),
        no_card: false,
    })
}

/// A relay with a camera: it records when told to, after `lag`.
#[derive(Clone)]
struct Relay(Arc<Mutex<Stub>>);

struct Stub {
    recording: Option<bool>,
    lag: Duration,
    refuse: Option<&'static str>,
    too_old: bool,
    hangs: bool,
    presses: Vec<&'static str>,
}

impl Relay {
    async fn start(recording: Option<bool>) -> (Self, String) {
        let relay = Relay(Arc::new(Mutex::new(Stub {
            recording,
            lag: Duration::ZERO,
            refuse: None,
            too_old: false,
            hangs: false,
            presses: vec![],
        })));
        use axum::routing::{get, post};
        let (a, b, c) = (relay.clone(), relay.clone(), relay.clone());
        let app = axum::Router::new()
            .route("/api/state", get(move || a.clone().state()))
            .route(START_URL, post(move || b.clone().press("start")))
            .route(STOP_URL, post(move || c.clone().press("stop")));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (relay, addr)
    }

    fn set(&self, f: impl FnOnce(&mut Stub)) {
        f(&mut self.0.lock().unwrap());
    }

    fn presses(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().presses.clone()
    }

    fn now(&self) -> RelayState {
        state(
            self.0
                .lock()
                .unwrap()
                .recording
                .and_then(|on| says(on, 7000)),
        )
    }

    async fn state(self) -> axum::Json<RelayState> {
        axum::Json(self.now())
    }

    async fn press(self, what: &'static str) -> axum::response::Response {
        use axum::response::IntoResponse;
        let (lag, refuse, too_old, hangs) = {
            let mut s = self.0.lock().unwrap();
            s.presses.push(what);
            (s.lag, s.refuse, s.too_old, s.hangs)
        };
        if too_old {
            return axum::http::StatusCode::NOT_FOUND.into_response();
        }
        if hangs {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(lag).await;
        let on = what == "start";
        let refuse = refuse.or_else(|| {
            let there = self.0.lock().unwrap().recording == Some(on);
            there.then_some(["not-recording", "already-recording"][usize::from(on)])
        });
        if refuse.is_none() {
            self.set(|s| s.recording = Some(on));
        }
        let mut answer = json!({ "ok": refuse.is_none(), "state": self.now() });
        if let Some(word) = refuse {
            answer["refusal"] = json!(word);
        }
        axum::Json(answer).into_response()
    }
}

struct Rig {
    addr: SocketAddr,
    agg: Arc<Aggregator>,
    config: Arc<ServiceConfig>,
    live_tx: Arc<tokio::sync::watch::Sender<Arc<Aggregate>>>,
    _live: tokio::sync::watch::Receiver<Arc<Aggregate>>,
}

async fn serve(cams: &[(&str, &str)], file: Option<&Path>, hidden: &[&str], off: bool) -> Rig {
    let mut toml = String::from("bind = \"127.0.0.1:0\"\n");
    for (id, address) in cams {
        toml += &format!(
            "\n[[camera]]\nid = \"{id}\"\nlabel = \"{id}\"\ntransport = \"cambox-relay\"\n\
             address = \"{address}\"\n"
        );
    }
    let config = Arc::new(ServiceConfig::from_toml_str(&toml).unwrap());
    let registry = RelayRegistry::new();
    let dir = tempfile::tempdir().unwrap();
    let state_file = dir.path().join("state.json");
    std::fs::write(
        &state_file,
        json!({ "state": if off { "off" } else { "on" } }).to_string(),
    )
    .unwrap();
    let agg = Arc::new(
        Aggregator::with_registry("test", registry.clone())
            .unwrap()
            .with_power(Arc::new(ServicePower::open(Some(state_file))))
            .with_record(Arc::new(RecordBook::open(file.map(Path::to_path_buf)))),
    );
    let previews = PreviewStore::new();
    let first = agg.snapshot(&config, &previews).await;
    let (live_tx, live) = tokio::sync::watch::channel(Arc::new(first));
    let live_tx = Arc::new(live_tx);
    let layout = LayoutDoc {
        order: cams.iter().map(|c| c.0.to_string()).collect(),
        hidden: hidden.iter().map(|h| h.to_string()).collect(),
        ..LayoutDoc::default()
    };
    let state = AppState {
        config: config.clone(),
        agg: agg.clone(),
        previews,
        live: live.clone(),
        live_tx: live_tx.clone(),
        registry,
        layout: LayoutStore::with_doc(None, layout),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: PresetStore::with_list(None, PresetList::default()),
        skin_reference: Default::default(),
        grade: Default::default(),
        chart: Default::default(),
        presence: bkshading::presence::PresenceTable::new(),
        obs: bkshading::obs::ObsWatch::default(),
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            l,
            router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Rig {
        addr,
        agg,
        config,
        live_tx,
        _live: live,
    }
}

impl Rig {
    async fn post(&self, what: &str, body: &str) -> Value {
        post(self.addr, what, body).await
    }

    /// One turn of the pump.
    async fn pump(&self) {
        let previews = PreviewStore::new();
        let (fresh, from) = self.agg.snapshot_timed(&self.config, &previews).await;
        self.agg.publish_snapshot(&self.live_tx, fresh, from);
        self.agg.record().save_soon().await;
    }

    fn view(&self, id: &str) -> RecordView {
        let live = self.live_tx.borrow().clone();
        let cam = live.cameras.iter().find(|c| c.id == id).unwrap();
        cam.record.clone().unwrap()
    }
}

async fn post(addr: SocketAddr, what: &str, body: &str) -> Value {
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/api/record/{what}"))
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

/// The camera's line of an answer without `id`.
fn line(answer: &Value, id: &str) -> Value {
    let all = answer["cameras"].as_array().unwrap();
    let mut one = all.iter().find(|c| c["id"] == id).unwrap().clone();
    one.as_object_mut().unwrap().remove("id");
    one
}

const DEAD: &str = "127.0.0.1:9";

#[tokio::test]
async fn one_press_starts_every_camera_and_a_confirmed_one_stops_them() {
    let (a, at) = Relay::start(Some(false)).await;
    let (b, bt) = Relay::start(Some(true)).await;
    let rig = serve(&[("cam1", &at), ("cam2", &bt)], None, &[], false).await;
    let r = rig.post("start", "").await;
    let done = json!({ "id": "cam1", "ok": true });
    let too = json!({ "id": "cam2", "ok": true });
    assert_eq!(
        r,
        json!({ "press": "start", "ok": true, "cameras": [done, too] })
    );
    let v = rig.view("cam1");
    assert!(v.wanted && v.alarm.is_none() && v.working.is_none());
    assert!(v.elapsed_seconds.unwrap() < 2 && !v.at_least);

    // The first press of a stop does nothing.
    assert_eq!(rig.post("stop", "{}").await, json!({ "error": "confirm" }));
    assert_eq!((a.presses(), b.presses()), (vec!["start"], vec!["start"]));
    let r = rig.post("stop", r#"{"confirm":true}"#).await;
    assert_eq!(r["ok"], true);
    assert_eq!(b.presses(), ["start", "stop"]);
    assert_eq!(rig.view("cam1"), RecordView::default());
}

#[tokio::test]
async fn a_list_names_the_cameras_and_a_bad_one_is_never_everyone() {
    let (a, at) = Relay::start(Some(false)).await;
    let (b, bt) = Relay::start(Some(false)).await;
    let rig = serve(&[("cam1", &at), ("cam2", &bt)], None, &[], false).await;
    for bad in [
        r#"{"cameras":[]}"#,
        r#"{"camera":"cam1"}"#,
        r#"{"cameras":"cam1"}"#,
        "cam1",
    ] {
        let r = rig.post("start", bad).await;
        assert_eq!(r, json!({ "error": "malformed" }), "{bad}");
    }
    assert!(a.presses().is_empty() && b.presses().is_empty());
    let r = rig
        .post("start", r#"{"cameras":["cam2","cam2","cam9"]}"#)
        .await;
    assert_eq!(line(&r, "cam2"), json!({ "ok": true }));
    let unknown = json!({ "ok": false, "refusal": "unknown-camera" });
    assert_eq!((line(&r, "cam9"), &r["ok"]), (unknown, &json!(false)));
    assert!(a.presses().is_empty());
    assert_eq!(b.presses(), ["start"]);
}

#[tokio::test]
async fn a_camera_that_fails_or_hangs_holds_up_no_other_and_is_an_alarm() {
    let (_good, gt) = Relay::start(Some(false)).await;
    let (bad, bt) = Relay::start(Some(false)).await;
    bad.set(|s| s.refuse = Some("no-card"));
    let (stuck, st) = Relay::start(Some(false)).await;
    stuck.set(|s| s.hangs = true);
    let cams = [
        ("cam1", gt.as_str()),
        ("cam2", &bt),
        ("cam3", &st),
        ("cam4", DEAD),
    ];
    let rig = serve(&cams, None, &[], false).await;
    let addr = rig.addr;
    let pressed = tokio::spawn(async move { post(addr, "start", "").await });
    let t = std::time::Instant::now();
    while rig.view("cam1").elapsed_seconds.is_none() || rig.view("cam2").alarm.is_none() {
        assert!(t.elapsed() < Duration::from_secs(8), "held up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!pressed.is_finished(), "cam3 still hangs");
    assert_eq!(rig.view("cam2").alarm, Some(RecordAlarm::NotRecording));
    let hanging = rig.view("cam3");
    assert_eq!(hanging.working, Some(RecordPress::Start));
    assert_eq!(hanging.alarm, None, "not judged while the press runs");
    // The same press from somewhere else shares its outcome, and nothing is sent twice.
    let again = rig.post("start", r#"{"cameras":["cam3"]}"#).await;
    assert_eq!(line(&again, "cam3")["refusal"], "relay-unreachable");
    assert_eq!(stuck.presses(), ["start"]);
    let r = pressed.await.unwrap();
    assert_eq!(r["ok"], false);
    assert_eq!(line(&r, "cam1"), json!({ "ok": true }));
    assert_eq!(line(&r, "cam2")["refusal"], "no-card");
    assert_eq!(line(&r, "cam3")["refusal"], "relay-unreachable");
    assert_eq!(line(&r, "cam4")["refusal"], "relay-unreachable");
    assert_eq!(rig.view("cam3").alarm, Some(RecordAlarm::NotRecording));
}

#[tokio::test]
async fn a_caller_that_hangs_up_does_not_stop_the_press() {
    let (a, at) = Relay::start(Some(false)).await;
    a.set(|s| s.lag = Duration::from_millis(400));
    let rig = serve(&[("cam1", &at)], None, &[], false).await;
    let addr = rig.addr;
    let call = tokio::spawn(async move { post(addr, "start", "").await });
    while a.presses().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    call.abort();
    tokio::time::sleep(Duration::from_millis(900)).await;
    let v = rig.view("cam1");
    assert!(v.working.is_none() && v.elapsed_seconds.is_some(), "{v:?}");
}

#[tokio::test]
async fn a_restart_starts_and_stops_nothing_and_still_knows() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bkshading-record.json");
    let (a, at) = Relay::start(Some(false)).await;
    let (b, bt) = Relay::start(Some(false)).await;
    let cams = [("cam1", at.as_str()), ("cam2", bt.as_str())];
    {
        let rig = serve(&cams, Some(&file), &[], false).await;
        assert_eq!(rig.post("start", "").await["ok"], true);
        rig.pump().await;
    }
    let stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored["cameras"]["cam1"]["wanted"], true);
    let since = stored["cameras"]["cam1"]["sinceMs"].as_u64().unwrap();
    assert!(since > 0);
    // It stopped while the service was away.
    b.set(|s| s.recording = Some(false));
    let rig = serve(&cams, Some(&file), &[], false).await;
    rig.pump().await;
    assert_eq!(a.presses(), ["start"]);
    assert_eq!(b.presses(), ["start"]);
    assert_eq!(rig.agg.record().kept("cam1").since_ms, Some(since));
    let v = rig.view("cam1");
    assert!(v.wanted && !v.at_least && v.alarm.is_none());
    assert_eq!(rig.view("cam2").alarm, Some(RecordAlarm::NotRecording));
    // A stop takes the wish back, also where nothing records.
    rig.post("stop", r#"{"cameras":["cam2"],"confirm":true}"#)
        .await;
    assert_eq!(rig.view("cam2").alarm, None);
    let stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored["cameras"]["cam2"]["wanted"], false);
}

#[tokio::test]
async fn hidden_and_bluetooth_cameras_are_left_out_and_named() {
    let (a, at) = Relay::start(Some(false)).await;
    let (h, ht) = Relay::start(Some(false)).await;
    let (ble, blt) = Relay::start(None).await;
    ble.set(|s| s.refuse = Some("bluetooth"));
    let cams = [("cam1", at.as_str()), ("cam2", &ht), ("cam3", &blt)];
    let rig = serve(&cams, None, &["cam2"], false).await;
    let r = rig.post("start", "").await;
    assert_eq!(r["ok"], true);
    assert_eq!(line(&r, "cam2")["refusal"], "hidden");
    assert_eq!(line(&r, "cam3")["refusal"], "bluetooth");
    assert!(
        !rig.view("cam3").wanted,
        "no alarm for a camera that cannot"
    );
    assert_eq!((a.presses().len(), h.presses().len()), (1, 0));
    // A stop reaches a hidden one that records.
    h.set(|s| s.recording = Some(true));
    rig.pump().await;
    let r = rig.post("stop", r#"{"confirm":true}"#).await;
    assert_eq!(line(&r, "cam2"), json!({ "ok": true }));
    assert_eq!(h.presses(), ["stop"]);
}

#[tokio::test]
async fn an_older_relay_and_a_service_that_is_off_are_named() {
    let (a, at) = Relay::start(None).await;
    a.set(|s| s.too_old = true);
    let rig = serve(&[("cam1", &at)], None, &[], false).await;
    let r = rig.post("start", "").await;
    assert_eq!(line(&r, "cam1")["refusal"], "relay-too-old");
    assert!(rig.view("cam1").wanted);

    let rig = serve(&[("cam1", &at)], None, &[], true).await;
    let r = rig.post("start", "").await;
    assert_eq!(line(&r, "cam1")["refusal"], "service-off");
    assert!(!rig.view("cam1").wanted);
    assert_eq!(a.presses(), ["start"]);
}

#[tokio::test]
async fn a_stop_the_camera_does_not_follow_keeps_its_time() {
    let (a, at) = Relay::start(Some(true)).await;
    let rig = serve(&[("cam1", &at), ("cam2", DEAD)], None, &[], false).await;
    rig.pump().await;
    let before = rig.agg.record().kept("cam1").since_ms;
    a.set(|s| s.refuse = Some("camera-did-not-follow"));
    let r = rig.post("stop", r#"{"confirm":true}"#).await;
    let refused = json!({ "ok": false, "refusal": "camera-did-not-follow" });
    assert_eq!(line(&r, "cam1"), refused);
    assert_eq!(
        r["cameras"].as_array().unwrap().len(),
        1,
        "cam2 never recorded"
    );
    assert!(rig.view("cam1").elapsed_seconds.is_some(), "it still does");
    assert_eq!(rig.agg.record().kept("cam1").since_ms, before);
}

#[tokio::test]
async fn a_stop_that_does_not_reach_the_camera_lets_it_go() {
    let (a, at) = Relay::start(Some(false)).await;
    let rig = serve(&[("cam1", &at)], None, &[], false).await;
    rig.post("start", "").await;
    assert!(!rig.view("cam1").at_least, "begun here");
    // Its relay takes the stop and never answers.
    a.set(|s| s.hangs = true);
    let r = rig.post("stop", r#"{"confirm":true}"#).await;
    assert_eq!(line(&r, "cam1")["refusal"], "relay-unreachable");
    assert!(!rig.agg.record().expects("cam1"), "nobody waits for it");
    // It records on after all. How long is not known any more, and that is said.
    rig.pump().await;
    let v = rig.view("cam1");
    assert!(
        v.at_least && v.elapsed_seconds.is_some() && !v.wanted,
        "{v:?}"
    );
}

#[tokio::test]
async fn a_camera_found_recording_at_the_press_may_have_run_longer() {
    let (_a, at) = Relay::start(Some(true)).await;
    let rig = serve(&[("cam1", &at)], None, &[], false).await;
    assert_eq!(rig.post("start", "").await["ok"], true);
    let v = rig.view("cam1");
    assert!(v.wanted && v.at_least, "{v:?}");
}

#[tokio::test]
async fn a_new_recording_never_takes_over_the_time_of_the_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("r.json");
    let old = r#"{"cameras":{"cam1":{"wanted":true,"sinceMs":1000}}}"#;
    std::fs::write(&file, old).unwrap();
    // It stopped on its own and no poll has seen that yet.
    let (_a, at) = Relay::start(Some(false)).await;
    let rig = serve(&[("cam1", &at)], Some(&file), &[], false).await;
    assert_eq!(rig.post("start", "").await["ok"], true);
    let v = rig.view("cam1");
    assert!(v.elapsed_seconds.unwrap() < 5 && !v.at_least, "{v:?}");
}

#[test]
fn a_file_that_cannot_be_written_is_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("away").join("r.json");
    let book = RecordBook::open(Some(file.clone()));
    judge(&book, Some(state(says(true, 7000))), 1000);
    book.save();
    assert!(!file.exists());
    std::fs::create_dir(dir.path().join("away")).unwrap();
    book.save();
    assert!(RecordBook::open(Some(file)).expects("cam1"));
}

#[test]
fn a_camera_that_is_on_bluetooth_now_is_missed_by_nobody() {
    let book = wanted();
    assert!(judge(&book, None, 0).wanted, "its relay is off");
    let mut ble = state(None);
    ble.bluetooth = Some(RelayBluetooth {
        transport: RelayTransport::Ble,
        ..RelayBluetooth::default()
    });
    judge(&book, Some(ble.clone()), 1000);
    assert_eq!(judge(&book, Some(ble), 60_000), RecordView::default());
}

/// One view, judged at `now_ms`.
fn judge(book: &RecordBook, state: Option<RelayState>, now_ms: u64) -> RecordView {
    judge_with(book, state, now_ms, false)
}

/// `off` = the service is switched off.
fn judge_with(book: &RecordBook, state: Option<RelayState>, now_ms: u64, off: bool) -> RecordView {
    let toml = "bind = \"127.0.0.1:0\"\n[[camera]]\nid = \"cam1\"\nlabel = \"cam1\"\n\
                transport = \"cambox-relay\"\naddress = \"127.0.0.1:9\"\n";
    let config = ServiceConfig::from_toml_str(toml).unwrap();
    let cam = bkshading::aggregator::camera_view(&config.cameras[0], state, false);
    let mut agg = Aggregate {
        version: "test".into(),
        cameras: vec![cam],
        tls: None,
        off,
        view: None,
    };
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    let now = Moment {
        wall_ms: now_ms,
        mono: start + Duration::from_millis(now_ms),
    };
    book.apply(&mut agg, now, Learn::All);
    agg.cameras[0].record.clone().unwrap()
}

/// A book whose file says cam1 was asked to record.
fn wanted() -> RecordBook {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("r.json");
    std::fs::write(&file, r#"{"cameras":{"cam1":{"wanted":true}}}"#).unwrap();
    RecordBook::open(Some(file))
}

#[test]
fn what_was_heard_before_the_service_was_switched_off_is_old() {
    let book = RecordBook::open(None);
    judge(&book, Some(state(says(false, 7000))), 1000);
    judge_with(&book, None, 2000, true);
    // Started by hand meanwhile: nobody saw it begin.
    let v = judge(&book, Some(state(says(true, 7000))), 3_600_000);
    assert!(v.at_least, "{v:?}");
    // And a silence starts to count when it is on again.
    let book = wanted();
    judge(&book, None, 1000);
    assert_eq!(judge_with(&book, None, 2000, true).alarm, None);
    assert_eq!(judge(&book, None, 3_600_000).alarm, None);
    assert!(judge(&book, None, 3_610_000).alarm.is_some());
}

#[test]
fn a_camera_that_should_record_and_does_not_is_an_alarm_with_its_cause() {
    let book = wanted();
    let idle = |card: Option<Card>, no_card| {
        let r = RecordingState {
            state: RecordWord::Idle,
            card,
            no_card,
        };
        judge(&book, Some(state(Some(r))), 1000).alarm
    };
    assert_eq!(idle(None, false), Some(RecordAlarm::NotRecording));
    assert_eq!(idle(None, true), Some(RecordAlarm::NoCard));
    let full = Card {
        remaining_seconds: Some(0),
        ..Card::default()
    };
    assert_eq!(idle(Some(full), false), Some(RecordAlarm::CardFull));
    assert_eq!(
        judge(&book, Some(state(says(true, 7000))), 1000).alarm,
        None
    );
}

#[test]
fn a_camera_that_goes_silent_while_it_records_is_an_alarm_after_the_grace() {
    let book = RecordBook::default();
    let v = judge(&book, Some(state(says(true, 7000))), 1000);
    assert!(v.at_least && !v.wanted, "started by hand before we looked");
    assert!(v.expected);
    // Its relay is gone; then the relay answers and the camera does not say.
    let v = judge(&book, None, 2000);
    assert_eq!((v.alarm, v.elapsed_seconds), (None, None));
    let last = 2000 + SILENCE_GRACE.as_millis() as u64;
    assert_eq!(judge(&book, Some(state(None)), last - 1).alarm, None);
    let v = judge(&book, Some(state(None)), last);
    assert_eq!(v.alarm, Some(RecordAlarm::Silent));
    // It records on: the time runs from the beginning.
    let v = judge(&book, Some(state(says(true, 7000))), 61_000);
    assert_eq!((v.alarm, v.elapsed_seconds), (None, Some(60)));
}

#[test]
fn a_camera_nobody_asked_and_that_never_recorded_may_be_silent() {
    let book = RecordBook::default();
    judge(&book, Some(state(says(false, 7000))), 0);
    assert_eq!(judge(&book, None, 1).alarm, None);
    assert_eq!(judge(&book, None, 100_000).alarm, None);
}

#[test]
fn the_time_runs_from_the_moment_it_starts_and_a_low_card_is_an_alarm() {
    let book = RecordBook::default();
    judge(&book, Some(state(says(false, 100))), 1000);
    let v = judge(&book, Some(state(says(true, 901))), 5000);
    assert!(!v.at_least && v.alarm.is_none());
    let v = judge(&book, Some(state(says(true, 899))), 65_000);
    assert_eq!(v.elapsed_seconds, Some(60));
    assert_eq!(v.alarm, Some(RecordAlarm::CardLow));
    // Stopped by hand: nobody asked for it, so nothing is missing.
    let v = judge(&book, Some(state(says(false, 899))), 66_000);
    assert_eq!(v, RecordView::default());
}

#[test]
fn an_alarm_is_logged_once() {
    let at = |alarm| -> Vec<CameraView> {
        let config = "bind = \"127.0.0.1:0\"\n[[camera]]\nid = \"cam1\"\nlabel = \"cam1\"\n\
                      transport = \"cambox-relay\"\naddress = \"127.0.0.1:9\"\n";
        let cam = &ServiceConfig::from_toml_str(config).unwrap().cameras[0];
        let mut view = bkshading::aggregator::camera_view(cam, None, false);
        view.record = Some(RecordView {
            alarm,
            ..RecordView::default()
        });
        vec![view]
    };
    let mut prev = Default::default();
    let mut lines = |alarm| -> Vec<bool> {
        let lines = record_transitions(&mut prev, &at(alarm));
        lines.into_iter().map(|l| l.0).collect()
    };
    assert!(lines(None).is_empty());
    assert_eq!(lines(Some(RecordAlarm::Silent)), [true]);
    assert!(lines(Some(RecordAlarm::Silent)).is_empty());
    assert_eq!(lines(Some(RecordAlarm::NoCard)), [true]);
    assert_eq!(lines(None), [false]);
}

#[test]
fn the_file_lies_beside_the_layout_and_a_broken_one_starts_nothing() {
    let layout = Path::new("/var/lib/bkshading/layout.json");
    assert_eq!(
        record_path(None, Some(layout), None).unwrap(),
        Path::new("/var/lib/bkshading/bkshading-record.json")
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("r.json");
    std::fs::write(&file, "{").unwrap();
    assert!(!RecordBook::open(Some(file.clone())).expects("cam1"));
    assert!(dir.path().join("r.json.bad").exists());
}
