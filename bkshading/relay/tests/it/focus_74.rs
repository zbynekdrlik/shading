//! shading#74: `PUT` / `GET /api/focus`, the one path to the camera that waits on no shading write
//! and no state read. Through the real router over a real socket and the real camera session; only
//! the camera is the fake one (`support/`).
//!
//! A slow camera is the fake's `hold` (it answers when the test says so) and "the value waits now"
//! is a first poll of its future, so nothing here guesses how long a loaded runner needs.

use crate::ble_fakes;
use crate::support;

use std::future::Future;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::connect_info::MockConnectInfo;
use bkshading_relay::http::RelayApi;
use bkshading_relay::power::{RelayPower, StateStore};
use bkshading_relay::transport::ble::BleSession;
use bkshading_relay::transport::focus::{FocusError, FocusPut, FocusRead};
use bkshading_relay::transport::{CameraAddr, CameraLocator, CameraSession, RestError};
use serde_json::{json, Value};
use support::{Cam, FakeCamera};

const VERSION: &str = "0.2.40-test";
/// Long enough for any runner: these tests never wait it out.
const LONG: Duration = Duration::from_secs(60);

/// A session whose deadlines no loaded runner reaches.
pub(crate) fn session(cam: &FakeCamera) -> CameraSession {
    CameraSession::new(
        CameraLocator::Fixed(CameraAddr {
            host: "127.0.0.1".into(),
            port: cam.addr.port(),
        }),
        VERSION,
    )
    .with_aperture_readback_delay_ms(0)
    .with_rest_timeout(LONG)
    .with_focus_limits(LONG, LONG)
}

/// The same session with its camera already found, as after the relay's start.
pub(crate) fn found(cam: &FakeCamera, s: CameraSession) -> Arc<CameraSession> {
    let s = Arc::new(s);
    assert!(s.detect().is_some());
    cam.clear_seen();
    s
}

fn eventually(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !ok() {
        assert!(Instant::now() < deadline, "{what}: not within {LONG:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

async fn received(cam: &FakeCamera, method: &str, path: &str) {
    let deadline = Instant::now() + LONG;
    while !saw(cam, method, path) {
        assert!(Instant::now() < deadline, "no {method} {path}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn saw(cam: &FakeCamera, method: &str, path: &str) -> bool {
    cam.seen()
        .iter()
        .any(|s| s.method == method && s.path == path)
}

fn hold(cam: &FakeCamera, what: &str) {
    cam.cam().hold.insert(what.into());
}

fn release(cam: &FakeCamera, what: &str) {
    cam.cam().hold.remove(what);
}

/// The focus values the camera received, in order.
fn focus_puts(cam: &FakeCamera) -> Vec<f64> {
    cam.puts()
        .into_iter()
        .filter(|(p, _)| p == "/lens/focus")
        .map(|(_, b)| b.unwrap()["normalised"].as_f64().unwrap())
        .collect()
}

/// A served router. `peer` = the address its clients seem to come from; `None` = the real one,
/// served as `main.rs` does.
pub(crate) struct Served {
    port: u16,
    _rt: tokio::runtime::Runtime,
}

impl Served {
    pub(crate) fn start(api: RelayApi, peer: Option<SocketAddr>) -> Served {
        let app = match peer {
            Some(p) => api.router().layer(MockConnectInfo(p)),
            None => api.router(),
        };
        Served::serve(move |l| async move {
            match peer {
                Some(_) => axum::serve(l, app).await,
                None => {
                    axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>()).await
                }
            }
        })
    }

    /// Without any peer address (a router served without `ConnectInfo`).
    fn start_without_peer(api: RelayApi) -> Served {
        let app = api.router();
        Served::serve(move |l| async move { axum::serve(l, app).await })
    }

    fn serve<F>(run: impl FnOnce(tokio::net::TcpListener) -> F) -> Served
    where
        F: Future<Output = std::io::Result<()>> + Send + 'static,
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let l = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = l.local_addr().unwrap().port();
        rt.spawn(run(l));
        Served { port, _rt: rt }
    }

    pub(crate) fn json(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        call(self.port, method, path, body)
    }
}

pub(crate) fn call(port: u16, method: &str, path: &str, body: &str) -> (u16, Value) {
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.write_all(
        format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let status = out[9..12].parse().unwrap();
    let body = out.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// A request in the background, for a call the test expects to stay open.
fn in_background(
    s: &Served,
    method: &'static str,
    path: &'static str,
    body: &'static str,
) -> std::thread::JoinHandle<(u16, Value)> {
    let port = s.port;
    std::thread::spawn(move || call(port, method, path, body))
}

#[test]
fn a_focus_command_and_read_answer_the_agreed_shape_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    let (code, v) = s.json("PUT", "/api/focus", r#"{"normalised": 0.25}"#);
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["superseded"], false);
    assert_eq!(v["normalised"], 0.25);
    assert!(v["waitedMs"].is_u64() && v["cameraMs"].is_u64(), "{v}");
    assert_eq!(v.as_object().unwrap().len(), 4, "{v}");
    assert_eq!(cam.cam().focus, 0.25);
    // One PUT and nothing else: no read-back.
    assert_eq!(cam.seen().len(), 1, "{:?}", cam.seen());

    let (code, v) = s.json("GET", "/api/focus", "");
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["normalised"], 0.25);
    assert!(v["cameraMs"].is_u64(), "{v}");
    assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
    // No read floor: the next read asks the camera again.
    cam.cam().focus = 0.75;
    assert_eq!(s.json("GET", "/api/focus", "").1["normalised"], 0.75);
    assert_eq!(cam.gets_of("/lens/focus"), 2);
}

#[test]
fn focus_is_answered_while_an_iris_press_is_running_74() {
    let cam = FakeCamera::start(Cam {
        iris_ignores_writes: true,
        ..support::zoom_third_stop_lens()
    });
    // The press waits for an iris that does not move: it runs until the test moves the iris.
    let s = Served::start(
        RelayApi::new(found(
            &cam,
            session(&cam).with_iris_probe_wait_ms(LONG.as_millis() as u64),
        )),
        None,
    );
    let press = in_background(&s, "PUT", "/api/params", r#"{"apertureStep": 1}"#);
    eventually("the iris PUT", || saw(&cam, "PUT", "/lens/iris"));

    for (i, v) in [0.1, 0.2, 0.3].into_iter().enumerate() {
        let (code, answer) = s.json("PUT", "/api/focus", &json!({ "normalised": v }).to_string());
        assert_eq!(
            (code, &answer["superseded"]),
            (200, &json!(false)),
            "{answer}"
        );
        assert_eq!(focus_puts(&cam).len(), i + 1);
        let (code, answer) = s.json("GET", "/api/focus", "");
        assert_eq!((code, &answer["normalised"]), (200, &json!(v)), "{answer}");
    }
    assert!(
        !press.is_finished(),
        "the press still ran through all of it"
    );

    cam.cam().aperture = 4.8;
    let (code, st) = press.join().unwrap();
    assert_eq!(code, 200, "{st}");
    assert_eq!(st["state"]["notApplied"], json!([]), "{st}");
}

#[test]
fn focus_is_answered_while_a_state_read_is_running_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    hold(&cam, "GET /video/iso");
    let read = in_background(&s, "GET", "/api/state", "");
    eventually("the state read", || saw(&cam, "GET", "/video/iso"));

    let (code, v) = s.json("PUT", "/api/focus", r#"{"normalised": 0.6}"#);
    assert_eq!((code, &v["normalised"]), (200, &json!(0.6)), "{v}");
    assert_eq!(s.json("GET", "/api/focus", "").1["normalised"], 0.6);
    assert!(!read.is_finished(), "the state read still ran");

    release(&cam, "GET /video/iso");
    let (_, st) = read.join().unwrap();
    assert_eq!(st["online"], true, "{st}");
    assert_eq!(st["params"]["focusNorm"], 0.6);
}

#[test]
fn an_unknown_camera_is_503_at_once_also_while_the_relay_looks_for_it_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(Arc::new(session(&cam))), None);
    hold(&cam, "GET /system/product");
    // The relay probes for its camera: the session's link lock is held.
    let read = in_background(&s, "GET", "/api/state", "");
    eventually("the probe", || saw(&cam, "GET", "/system/product"));
    for (method, body) in [("PUT", r#"{"normalised": 0.6}"#), ("GET", "")] {
        let (code, v) = s.json(method, "/api/focus", body);
        assert_eq!(code, 503, "{method} {v}");
        assert!(v["error"].as_str().unwrap().contains("no camera"), "{v}");
    }
    assert!(!read.is_finished(), "the relay was still looking");
    assert_eq!(cam.seen().len(), 1, "focus asked the camera nothing");

    release(&cam, "GET /system/product");
    read.join().unwrap();
    let (code, v) = s.json("PUT", "/api/focus", r#"{"normalised": 0.6}"#);
    assert_eq!(code, 200, "{v}");
}

#[test]
fn a_dropped_camera_link_is_503_until_the_camera_is_found_again_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = found(&cam, session(&cam).with_min_read_interval_ms(0));
    let s = Served::start(RelayApi::new(session.clone()), None);
    cam.cam().down = true;
    assert!(!session.read_state().online);
    assert_eq!(s.json("GET", "/api/focus", "").0, 503);
    cam.cam().down = false;
    assert!(session.read_state().online);
    assert_eq!(s.json("GET", "/api/focus", "").0, 200);
}

/// Polls `f` once: after it, a focus command has taken its place in the lane.
async fn start<F: Future>(f: &mut Pin<Box<F>>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(f.as_mut().poll(cx).is_pending())).await
}

#[tokio::test(flavor = "multi_thread")]
async fn under_a_burst_only_the_newest_waiting_value_is_sent_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = blocking_found(&cam, session(&cam)).await;
    let lane = session.focus();
    hold(&cam, "PUT /lens/focus");
    let mut first = Box::pin(lane.put(0.1));
    assert!(start(&mut first).await);
    received(&cam, "PUT", "/lens/focus").await;
    let mut second = Box::pin(lane.put(0.2));
    assert!(start(&mut second).await);
    let mut third = Box::pin(lane.put(0.3));
    assert!(start(&mut third).await);
    // Answered while the camera still holds the first.
    assert_eq!(second.await, Ok(FocusPut::Superseded));
    let mut newest = Box::pin(lane.put(0.4));
    assert!(start(&mut newest).await);
    assert_eq!(third.await, Ok(FocusPut::Superseded));
    assert_eq!(focus_puts(&cam), [0.1]);

    release(&cam, "PUT /lens/focus");
    assert!(matches!(first.await, Ok(FocusPut::Sent { normalised, .. }) if normalised == 0.1));
    assert!(matches!(newest.await, Ok(FocusPut::Sent { normalised, .. }) if normalised == 0.4));
    assert_eq!(focus_puts(&cam), [0.1, 0.4]);
}

#[test]
fn a_replaced_caller_is_answered_superseded_over_http_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    hold(&cam, "PUT /lens/focus");
    let first = in_background(&s, "PUT", "/api/focus", r#"{"normalised": 0.1}"#);
    eventually("the first PUT", || saw(&cam, "PUT", "/lens/focus"));
    // Whichever of the two arrives first is replaced by the other.
    let a = in_background(&s, "PUT", "/api/focus", r#"{"normalised": 0.2}"#);
    let b = in_background(&s, "PUT", "/api/focus", r#"{"normalised": 0.3}"#);
    eventually("one is replaced", || a.is_finished() || b.is_finished());
    assert!(!first.is_finished());
    let (replaced, kept, kept_value) = if a.is_finished() {
        (a, b, 0.3)
    } else {
        (b, a, 0.2)
    };
    assert_eq!(
        replaced.join().unwrap(),
        (200, json!({ "superseded": true }))
    );
    release(&cam, "PUT /lens/focus");
    assert_eq!(first.join().unwrap().1["normalised"], 0.1);
    assert_eq!(kept.join().unwrap().1["normalised"], kept_value);
    assert_eq!(focus_puts(&cam), [0.1, kept_value]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_waited_too_long_never_reaches_the_camera_74() {
    let limit = Duration::from_secs(1);
    let cam = FakeCamera::start(Cam::default());
    let session = blocking_found(&cam, session(&cam).with_focus_limits(LONG, limit)).await;
    let lane = session.focus();
    hold(&cam, "PUT /lens/focus");
    let mut first = Box::pin(lane.put(0.1));
    assert!(start(&mut first).await);
    received(&cam, "PUT", "/lens/focus").await;
    let mut late = Box::pin(lane.put(0.2));
    assert!(start(&mut late).await);
    tokio::time::sleep(limit + Duration::from_millis(50)).await;
    release(&cam, "PUT /lens/focus");
    assert!(first.await.is_ok());
    match late.await {
        Err(FocusError::Stale { waited_ms }) => assert!(waited_ms >= 1000, "{waited_ms}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(focus_puts(&cam), [0.1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_hangs_up_does_not_stop_the_lane_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = blocking_found(&cam, session(&cam)).await;
    let lane = session.focus();
    hold(&cam, "PUT /lens/focus");
    let mut gone = Box::pin(lane.put(0.1));
    assert!(start(&mut gone).await);
    received(&cam, "PUT", "/lens/focus").await;
    drop(gone);
    let mut next = Box::pin(lane.put(0.2));
    assert!(start(&mut next).await);
    release(&cam, "PUT /lens/focus");
    assert!(matches!(next.await, Ok(FocusPut::Sent { .. })));
    assert_eq!(focus_puts(&cam), [0.1, 0.2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn callers_at_the_same_time_share_one_camera_read_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = blocking_found(&cam, session(&cam)).await;
    let lane = session.focus();
    hold(&cam, "GET /lens/focus");
    let mut reads = Vec::new();
    for _ in 0..4 {
        let mut r = Box::pin(lane.read());
        assert!(start(&mut r).await);
        reads.push(r);
    }
    received(&cam, "GET", "/lens/focus").await;
    release(&cam, "GET /lens/focus");
    let mut answers: Vec<FocusRead> = Vec::new();
    for r in reads {
        answers.push(r.await.unwrap());
    }
    assert_eq!(answers[0].normalised, 0.42);
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
    assert_eq!(cam.gets_of("/lens/focus"), 1);
    // The next one reads again.
    assert!(lane.read().await.is_ok());
    assert_eq!(cam.gets_of("/lens/focus"), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_focus_timeout_keeps_the_camera_link_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = blocking_found(
        &cam,
        session(&cam).with_focus_limits(Duration::from_millis(200), LONG),
    )
    .await;
    let lane = session.focus();
    hold(&cam, "PUT /lens/focus");
    hold(&cam, "GET /lens/focus");
    let put = lane.put(0.2).await;
    assert!(
        matches!(put, Err(FocusError::Camera(RestError::Transport(_)))),
        "{put:?}"
    );
    let read = lane.read().await;
    assert!(
        matches!(read, Err(FocusError::Camera(RestError::Transport(_)))),
        "{read:?}"
    );
    let s = session.clone();
    let model = tokio::task::spawn_blocking(move || s.detect())
        .await
        .unwrap();
    assert!(model.is_some());
    assert_eq!(
        cam.gets_of("/system/product"),
        0,
        "the camera was not looked up again"
    );
    // The lane still works once the camera answers (a loaded runner may time out meanwhile).
    release(&cam, "PUT /lens/focus");
    let deadline = Instant::now() + LONG;
    loop {
        match lane.put(0.3).await {
            Ok(_) => break,
            Err(FocusError::Camera(_)) => assert!(Instant::now() < deadline),
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(focus_puts(&cam).last(), Some(&0.3));
}

/// [`found`] off the async runtime (it talks to the camera).
async fn blocking_found(cam: &FakeCamera, s: CameraSession) -> Arc<CameraSession> {
    let (s, model) = tokio::task::spawn_blocking(move || {
        let model = s.detect();
        (Arc::new(s), model)
    })
    .await
    .unwrap();
    assert!(model.is_some());
    cam.clear_seen();
    s
}

#[test]
fn a_bad_value_is_422_and_never_reaches_the_camera_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    for bad in [
        r#"{"normalised": 1.01}"#,
        r#"{"normalised": -0.1}"#,
        r#"{"normalised": "0.5"}"#,
        r#"{"normalised": 1e999}"#,
        "{}",
        "",
    ] {
        let (code, v) = s.json("PUT", "/api/focus", bad);
        assert_eq!(code, 422, "{bad} {v}");
        assert!(v["error"].is_string(), "{v}");
    }
    let big = format!(r#"{{"normalised": 0.5, "pad": "{}"}}"#, "x".repeat(2000));
    assert_eq!(s.json("PUT", "/api/focus", &big).0, 422);
    assert!(cam.seen().is_empty(), "{:?}", cam.seen());
}

#[test]
fn a_camera_that_refuses_or_does_not_answer_is_502_74() {
    let cam = FakeCamera::start(Cam::default());
    let session = found(
        &cam,
        session(&cam).with_focus_limits(Duration::from_millis(200), LONG),
    );
    let s = Served::start(RelayApi::new(session), None);
    let put = r#"{"normalised": 0.5}"#;
    cam.cam()
        .refuse
        .insert("/lens/focus".into(), (400, "out of range".into()));
    let (code, v) = s.json("PUT", "/api/focus", put);
    assert_eq!(code, 502, "{v}");
    cam.cam()
        .get_override
        .insert("/lens/focus".into(), (200, "{}".into()));
    let (code, v) = s.json("GET", "/api/focus", "");
    assert_eq!(code, 502, "an answer without a position: {v}");
    cam.cam().not_implemented.push("/lens/focus".into());
    assert_eq!(s.json("GET", "/api/focus", "").0, 502);
    hold(&cam, "PUT /lens/focus");
    hold(&cam, "GET /lens/focus");
    assert_eq!(s.json("PUT", "/api/focus", put).0, 502);
    assert_eq!(s.json("GET", "/api/focus", "").0, 502);
}

#[test]
fn only_the_box_itself_may_use_focus_74() {
    let cam = FakeCamera::start(Cam::default());
    let camera = found(&cam, session(&cam));
    let api = || RelayApi::new(camera.clone());
    let lan: SocketAddr = "10.77.9.5:40000".parse().unwrap();
    let mapped: SocketAddr = "[::ffff:127.0.0.1]:40000".parse().unwrap();
    for (s, who) in [
        (Served::start(api(), Some(lan)), "another machine"),
        (Served::start_without_peer(api()), "no peer address"),
    ] {
        for (method, body) in [
            ("PUT", r#"{"normalised": 0.5}"#),
            // Refused as a stranger before its body is looked at.
            ("PUT", "nonsense"),
            ("GET", ""),
        ] {
            let (code, v) = s.json(method, "/api/focus", body);
            assert_eq!(code, 403, "{who} {method} {body}: {v}");
        }
        assert_eq!(s.json("GET", "/api/focus-assist", "").0, 403, "{who}");
    }
    assert!(cam.seen().is_empty(), "{:?}", cam.seen());
    let s = Served::start(api(), Some(mapped));
    assert_eq!(s.json("GET", "/api/focus", "").0, 200);
}

#[test]
fn a_bluetooth_relay_answers_501_74() {
    let s = Served::start(RelayApi::new(Arc::new(BleSession::new(VERSION))), None);
    assert_eq!(s.json("PUT", "/api/focus", r#"{"normalised": 0.5}"#).0, 501);
    assert_eq!(s.json("GET", "/api/focus", "").0, 501);
    assert_eq!(s.json("GET", "/api/focus-assist", "").0, 501);
}

#[test]
fn a_switched_off_relay_is_503_and_asks_the_camera_nothing_74() {
    let dir = std::env::temp_dir().join(format!("bkshading-74-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let power = Arc::new(RelayPower::open(StateStore {
        path: dir.join("relay-state.json"),
        root: ble_fakes::FakeRoot::ro(),
        ro_retry: Duration::from_millis(1),
    }));
    let cam = FakeCamera::start(Cam::default());
    let api = RelayApi::new(found(&cam, session(&cam))).with_power(power);
    let s = Served::start(api, None);
    assert_eq!(s.json("PUT", "/api/state", r#"{"state": "off"}"#).0, 202);
    for (method, body) in [("PUT", r#"{"normalised": 0.5}"#), ("GET", "")] {
        let (code, v) = s.json(method, "/api/focus", body);
        assert_eq!(code, 503, "{v}");
    }
    assert_eq!(s.json("GET", "/api/focus-assist", "").0, 503);
    assert!(cam.seen().is_empty(), "{:?}", cam.seen());
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- GET /api/focus-assist ----

pub(crate) const LIST: &str = "/monitoring/display";
const LCD: &str = "/monitoring/Main%20LCD/focusAssist";
const HDMI: &str = "/monitoring/HDMI/focusAssist";
pub(crate) const ZOOM: &str = "/lens/zoom";
pub(crate) const FORMAT: &str = "/system/format";

/// A camera with peaking on on its own screen and off on HDMI. One name needs encoding.
pub(crate) fn peaking() -> Cam {
    Cam {
        displays: Some(vec!["Main LCD".into(), "HDMI".into()]),
        focus_assist: [("Main LCD".to_string(), true), ("HDMI".to_string(), false)].into(),
        ..Cam::default()
    }
}

pub(crate) fn assist(s: &Served) -> (u16, Value) {
    s.json("GET", "/api/focus-assist", "")
}

#[test]
fn focus_assist_answers_every_display_and_lists_them_once_74() {
    let cam = FakeCamera::start(peaking());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    assert_eq!(
        assist(&s),
        (
            200,
            json!({ "displays": { "Main LCD": true, "HDMI": false }, "unread": [], "focalLength": null, "offSpeed": false })
        )
    );
    // The button: no read floor, so the next call shows it.
    cam.cam().focus_assist.insert("Main LCD".into(), false);
    assert_eq!(assist(&s).1["displays"]["Main LCD"], false);
    assert_eq!((cam.gets_of(LIST), cam.gets_of(LCD)), (1, 2));
    assert!(cam.puts().is_empty(), "only a read");
}

#[test]
fn focus_assist_carries_the_focal_length_and_null_when_it_is_not_known_74() {
    let cam = FakeCamera::start(Cam {
        focal_length: Some(161.6),
        ..peaking()
    });
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    assert_eq!(assist(&s).1["focalLength"], 162, "whole mm");
    // A zoom shows on the next call: no read floor.
    cam.cam().focal_length = Some(70.0);
    assert_eq!(assist(&s).1["focalLength"], 70);
    // Not read, or no usable number: not known. The peaking answer stays whole.
    let whole = json!({ "displays": { "Main LCD": true, "HDMI": false }, "unread": [], "focalLength": null, "offSpeed": false });
    for answer in [
        (500, "busy"),
        (404, "no such endpoint"),
        (200, "{}"),
        (200, r#"{"focalLength":0}"#),
        (200, r#"{"focalLength":0.3}"#),
        (200, "not json"),
    ] {
        cam.cam()
            .get_override
            .insert(ZOOM.into(), (answer.0, answer.1.into()));
        assert_eq!(assist(&s), (200, whole.clone()), "{answer:?}");
    }
}

#[test]
fn focus_assist_carries_the_off_speed_button_and_null_when_it_is_not_known_77() {
    let cam = FakeCamera::start(Cam {
        focal_length: Some(108.0),
        ..peaking()
    });
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    let format = |status: u16, body: &str| {
        cam.cam()
            .get_override
            .insert(FORMAT.into(), (status, body.into()));
    };
    let answer = |off_speed: Value| json!({ "displays": { "Main LCD": true, "HDMI": false }, "unread": [], "focalLength": 108, "offSpeed": off_speed });
    assert_eq!(assist(&s), (200, answer(json!(false))));
    // A press shows on the next call: no read floor.
    format(200, r#"{"frameRate":60,"offSpeedEnabled":true}"#);
    assert_eq!(assist(&s), (200, answer(json!(true))));
    // Not read, or without the field: not known, and the rest of the answer stays.
    for (status, body) in [
        (500, "busy"),
        (404, "no such endpoint"),
        (200, r#"{"frameRate":"60"}"#),
        (200, "not json"),
    ] {
        format(status, body);
        assert_eq!(assist(&s), (200, answer(Value::Null)), "{status} {body}");
    }
    assert!(cam.puts().is_empty(), "only a read");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_help_read_leaves_the_rest_of_the_answer_74_77() {
    let cam = FakeCamera::start(Cam {
        focal_length: Some(108.0),
        ..peaking()
    });
    let session = session(&cam).with_focus_limits(Duration::from_secs(2), LONG);
    let session = blocking_found(&cam, session).await;
    for (path, focal_mm, off_speed) in [(ZOOM, None, Some(false)), (FORMAT, Some(108), None)] {
        let asked = cam.gets_of(path);
        hold(&cam, &format!("GET {path}"));
        let read = session.focus().read_assist().await.unwrap();
        release(&cam, &format!("GET {path}"));
        assert_eq!((read.displays.len(), read.unread.len()), (2, 0), "{path}");
        assert_eq!((read.focal_mm, read.off_speed), (focal_mm, off_speed));
        assert_eq!(cam.gets_of(path), asked + 1);
        let again = session.focus().read_assist().await.unwrap();
        assert_eq!(
            (again.focal_mm, again.off_speed),
            (Some(108), Some(false)),
            "the link stayed"
        );
    }
}

#[test]
fn a_display_that_is_not_read_is_named_unread_never_off_74() {
    let cam = FakeCamera::start(peaking());
    let session = found(&cam, session(&cam));
    let s = Served::start(RelayApi::new(session.clone()), None);
    // The first one fails; the second is still asked.
    let fail = |path: &str| {
        cam.cam()
            .get_override
            .insert(path.into(), (500, "busy".into()));
    };
    fail(LCD);
    assert_eq!(
        assist(&s),
        (
            200,
            json!({ "displays": { "HDMI": false }, "unread": ["Main LCD"], "focalLength": null, "offSpeed": false })
        )
    );
    // Nothing read at all: an error, never an empty answer.
    fail(HDMI);
    let (code, v) = assist(&s);
    assert_eq!(code, 502, "{v}");
    // The link was kept: the next read works and nothing looked for the camera again.
    cam.cam().get_override.clear();
    assert_eq!(assist(&s).0, 200);
    assert!(session.detect().is_some());
    assert_eq!(cam.gets_of("/system/product"), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_focus_assist_timeout_keeps_the_camera_link_74() {
    let cam = FakeCamera::start(peaking());
    let session = session(&cam).with_focus_limits(Duration::from_millis(100), LONG);
    let session = blocking_found(&cam, session).await;
    let lane = session.focus();
    hold(&cam, &format!("GET {LIST}"));
    let read = lane.read_assist().await;
    assert!(
        matches!(read, Err(FocusError::Camera(RestError::Transport(_)))),
        "{read:?}"
    );
    release(&cam, &format!("GET {LIST}"));
    // Never "no camera"; a loaded runner may time out again meanwhile.
    let deadline = Instant::now() + LONG;
    loop {
        match lane.read_assist().await {
            Ok(a) if a.unread.is_empty() => break,
            Ok(_) | Err(FocusError::Camera(_)) => assert!(Instant::now() < deadline),
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(cam.gets_of("/system/product"), 0);
}

#[test]
fn a_camera_without_focus_assist_is_501_and_a_failed_list_is_read_again_74() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    cam.cam()
        .get_override
        .insert(LIST.into(), (500, "busy".into()));
    assert_eq!(assist(&s).0, 502, "a list that failed");
    cam.cam().get_override.remove(LIST);
    cam.cam().displays = Some(vec![]);
    assert_eq!(assist(&s).0, 502, "a list without a display is not kept");
    cam.cam().displays = Some(vec!["Main LCD".into(), "HDMI".into()]);
    assert_eq!(assist(&s).0, 501, "no display serves it");
    cam.cam().focus_assist = peaking().focus_assist;
    assert_eq!(assist(&s).0, 200);
}

#[test]
fn a_camera_found_again_has_its_displays_read_again_74() {
    let cam = FakeCamera::start(peaking());
    let session = found(&cam, session(&cam).with_min_read_interval_ms(0));
    let s = Served::start(RelayApi::new(session.clone()), None);
    assert_eq!(assist(&s).0, 200);
    cam.cam().down = true;
    assert!(!session.read_state().online);
    assert_eq!(assist(&s).0, 503);
    {
        let mut c = cam.cam();
        c.down = false;
        c.displays = Some(vec!["HDMI".into()]);
    }
    assert!(session.read_state().online);
    assert_eq!(
        assist(&s).1,
        json!({ "displays": { "HDMI": false }, "unread": [], "focalLength": null, "offSpeed": false })
    );
}

#[test]
fn a_slow_focus_assist_read_delays_no_focus_request_74() {
    let cam = FakeCamera::start(peaking());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    hold(&cam, &format!("GET {LCD}"));
    let read = in_background(&s, "GET", "/api/focus-assist", "");
    eventually("the focus assist read", || saw(&cam, "GET", LCD));
    let (code, v) = s.json("PUT", "/api/focus", r#"{"normalised": 0.6}"#);
    assert_eq!((code, &v["superseded"]), (200, &json!(false)), "{v}");
    assert_eq!(s.json("GET", "/api/focus", "").1["normalised"], 0.6);
    assert!(!read.is_finished(), "the focus assist read still ran");
    release(&cam, &format!("GET {LCD}"));
    assert_eq!(read.join().unwrap().0, 200);
}

#[test]
fn focus_assist_waits_for_no_iris_press_and_no_state_read_74() {
    let cam = FakeCamera::start(Cam {
        iris_ignores_writes: true,
        displays: peaking().displays,
        focus_assist: peaking().focus_assist,
        ..support::zoom_third_stop_lens()
    });
    let session = session(&cam)
        .with_iris_probe_wait_ms(LONG.as_millis() as u64)
        .with_min_read_interval_ms(0);
    let s = Served::start(RelayApi::new(found(&cam, session)), None);
    let press = in_background(&s, "PUT", "/api/params", r#"{"apertureStep": 1}"#);
    eventually("the iris PUT", || saw(&cam, "PUT", "/lens/iris"));
    assert_eq!(assist(&s).0, 200);
    assert!(!press.is_finished(), "the press still ran");
    cam.cam().aperture = 4.8;
    assert_eq!(press.join().unwrap().0, 200);

    cam.clear_seen();
    hold(&cam, "GET /video/iso");
    let read = in_background(&s, "GET", "/api/state", "");
    eventually("the state read", || saw(&cam, "GET", "/video/iso"));
    assert_eq!(assist(&s).0, 200);
    assert!(!read.is_finished(), "the state read still ran");
    release(&cam, "GET /video/iso");
    assert_eq!(read.join().unwrap().0, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn focus_assist_callers_at_the_same_time_share_one_read_74() {
    let cam = FakeCamera::start(peaking());
    let session = blocking_found(&cam, session(&cam)).await;
    let lane = session.focus();
    hold(&cam, &format!("GET {LIST}"));
    let mut reads = Vec::new();
    for _ in 0..3 {
        let mut r = Box::pin(lane.read_assist());
        assert!(start(&mut r).await);
        reads.push(r);
    }
    received(&cam, "GET", LIST).await;
    release(&cam, &format!("GET {LIST}"));
    for r in reads {
        assert_eq!(r.await.unwrap().displays.len(), 2);
    }
    assert_eq!((cam.gets_of(LIST), cam.gets_of(LCD)), (1, 1));
}
