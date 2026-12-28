//! shading#90: the faces from the camera's autofocus: what its answer means, whose face is read,
//! when the own detector takes over, and the asking over a real HTTP server on loopback.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::RawQuery;
use axum::response::{IntoResponse, Response};
use bkshading::config::ServiceConfig;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::store::{wall_clock_ms, PreviewStore};
use bkshading::skin::autofocus::{self, parse, Heard, MAX_AGE_MS};
use bkshading::skin::detector::{Detector, Face};
use bkshading::skin::watch::{SkinWatch, View, DEMAND_MS, NEEDED};
use bkshading_proto::skin::{cb_cr_of, FaceBox, FaceSource, SkinColor, SkinReading, SkinStatus};
use serde_json::{json, Value};

use crate::skin_pictures::bluford;

const T0: u64 = 1_000_000;
/// Two people's skin.
const ANNA: [u8; 3] = [180, 140, 120];
const BORIS: [u8; 3] = [150, 110, 70];

fn heard(answer: Value) -> Heard {
    parse(answer.to_string().as_bytes())
}

fn faces_on(answer: Value, width: u32, height: u32) -> Vec<Face> {
    let frame = RawFrame::new(
        width,
        height,
        vec![0; RawFrame::expected_len(width, height)],
    );
    match heard(answer) {
        Heard::Faces(found) => found.on(&frame),
        other => panic!("{other:?}"),
    }
}

/// Anna's colour on the left half, Boris's on the right: no face for a detector to find.
fn stage() -> RawFrame {
    let row = [[ANNA; 320], [BORIS; 320]].concat().concat();
    RawFrame::new(640, 360, row.repeat(360))
}

/// In 1920x1080, in the middle of each half.
fn anna() -> Value {
    json!({"x": 360, "y": 400, "width": 240, "height": 300})
}

fn boris() -> Value {
    json!({"x": 1320, "y": 400, "width": 300, "height": 360})
}

fn both(locked: Option<usize>) -> Value {
    json!({"activity": "holding", "faces": [anna(), boris()], "locked": locked})
}

fn nobody() -> Value {
    json!({"activity": "noface", "faces": [], "locked": null})
}

fn with(mut answer: Value, key: &str, value: Value) -> Value {
    answer[key] = value;
    answer
}

fn is(reading: &SkinReading, skin: [u8; 3]) -> bool {
    let (cb, cr) = cb_cr_of(skin.map(f64::from)).unwrap();
    reading.color.distance(&SkinColor::from_cb_cr(cb, cr)) < 0.01
}

/// A watch whose cam1 has an autofocus.
fn listening() -> SkinWatch {
    let watch = SkinWatch::default();
    watch.listen("cam1");
    watch
}

/// One second with `answer` lying ready: what the readings say then.
fn second(watch: &SkinWatch, frame: &RawFrame, answer: &Value, now: u64) -> View {
    watch.ask("cam1", None, now);
    watch.heard("cam1", now, heard(answer.clone()));
    assert!(watch.look("cam1", frame, now));
    watch.ask("cam1", None, now)
}

/// The same `times` times from `from`; the last view and the time after it.
fn seconds(watch: &SkinWatch, answer: &Value, from: u64, times: usize) -> (View, u64) {
    let mut view = View::Not(SkinStatus::Measuring);
    for i in 0..times as u64 {
        view = second(watch, &stage(), answer, from + i * 1000);
    }
    (view, from + times as u64 * 1000)
}

fn steady(view: View) -> SkinReading {
    match view {
        View::Steady(r) => r,
        View::Not(why) => panic!("{why:?}"),
    }
}

#[test]
fn a_box_goes_from_its_corner_in_the_full_picture_to_its_middle_in_the_preview() {
    let one = |answer| faces_on(answer, 640, 360);
    let face = json!({"x": 300, "y": 600, "width": 150, "height": 210});
    let answer = json!({"activity": "holding", "faces": [face], "locked": 0});
    let wanted = Face {
        x: 125.0,
        y: 235.0,
        width: 50.0,
        height: 70.0,
    };
    assert_eq!(one(answer.clone()), [wanted]);
    // The answer names its picture: each side by its own scale.
    let picture = json!({"width": 1280, "height": 1440});
    let wanted = Face {
        x: 187.5,
        y: 176.25,
        width: 75.0,
        height: 52.5,
    };
    assert_eq!(one(with(answer, "picture", picture)), [wanted]);
}

#[test]
fn an_answer_that_is_no_help_says_why_and_an_empty_stage_is_an_answer() {
    let useful = |answer: Value| matches!(heard(answer), Heard::Faces(_));
    let one = |activity: &str| json!({"activity": activity, "faces": [anna()], "locked": 0});
    // Before 0.9.4 only the word tells whether somebody looked. "holding" with nobody is a fixed area.
    assert!(useful(nobody()));
    for activity in ["off", "waiting", "holding", "searching", "a-new-word"] {
        let empty = with(nobody(), "activity", json!(activity));
        assert!(!useful(empty.clone()), "{activity}");
        assert!(useful(one(activity)), "{activity}");
        // Since then the age does, also while it is switched off.
        let new = with(empty, "picture", json!({"width": 1920, "height": 1080}));
        assert!(!useful(new.clone()), "{activity}");
        assert!(useful(with(new, "ageMs", json!(80))), "{activity}");
    }
    let stopped = with(nobody(), "picture", json!({"width": 1920, "height": 1080}));
    assert!(!useful(stopped), "its pictures stopped");
    for broken in ["", "{", "[]", "<html>", r#"{"activity": "holding"}"#] {
        assert!(matches!(parse(broken.as_bytes()), Heard::Useless(_)));
    }
    let huge = json!({"x": 1e300, "y": 0, "width": 10, "height": 10});
    for answer in [
        both(Some(2)),
        with(both(None), "picture", json!({"width": 0, "height": 1080})),
        with(both(None), "faces", json!([huge])),
    ] {
        assert!(matches!(heard(answer), Heard::Useless(_)));
    }
}

#[test]
fn the_locked_face_is_read_and_without_a_lock_the_largest() {
    let watch = listening();
    let (view, t) = seconds(&watch, &both(Some(0)), T0, NEEDED);
    assert!(is(&steady(view), ANNA), "locked, though the smaller one");
    assert_eq!(watch.source("cam1", t), Some(FaceSource::Autofocus));
    assert!(!watch.loaded(), "the own network is not even loaded");

    let (view, t) = seconds(&listening(), &both(None), T0, NEEDED);
    assert!(is(&steady(view), BORIS));
    // Without a lock the person read so far stays, as with the own detector.
    let (view, _) = seconds(&watch, &both(None), t, 1);
    assert!(is(&steady(view), ANNA));
}

#[test]
fn another_locked_person_restarts_the_readings() {
    let watch = listening();
    let (view, t) = seconds(&watch, &both(Some(0)), T0, NEEDED + 1);
    steady(view);
    let (view, t) = seconds(&watch, &both(Some(1)), t, 1);
    assert_eq!(view, View::Not(SkinStatus::Measuring));
    let (view, _) = seconds(&watch, &both(Some(1)), t, NEEDED - 1);
    assert!(is(&steady(view), BORIS));
}

#[test]
fn a_locked_place_without_a_face_is_never_read() {
    for word in ["back", "held"] {
        let watch = listening();
        let hidden = with(both(Some(0)), word, json!(true));
        let (view, t) = seconds(&watch, &hidden, T0, NEEDED);
        // Nor is Boris read in her place.
        assert_eq!(view, View::Not(SkinStatus::NoFace), "{word}");
        assert_eq!(watch.source("cam1", t), Some(FaceSource::Autofocus));
        let (view, _) = seconds(&watch, &both(Some(0)), t, NEEDED);
        assert!(is(&steady(view), ANNA));
    }
}

#[test]
fn an_empty_stage_is_no_face_after_a_look_of_its_own() {
    let watch = listening();
    let (view, t) = seconds(&watch, &nobody(), T0, 2);
    assert_eq!(view, View::Not(SkinStatus::NoFace));
    assert!(watch.loaded(), "looked for here too (shading#137)");
    assert_eq!(watch.source("cam1", t), Some(FaceSource::Autofocus));
}

/// shading#137: autofocus lost the speaker for minutes while the face was plain in the picture.
#[test]
fn a_face_autofocus_does_not_see_is_looked_for_here() {
    let watch = listening();
    let mut now = T0;
    for _ in 0..NEEDED {
        second(&watch, &bluford(), &nobody(), now);
        now += 1000;
    }
    assert!(watch.reading("cam1", now).is_some(), "the face is there");
    assert_eq!(watch.source("cam1", now), Some(FaceSource::Own));
    // The one autofocus sees again is the same person.
    let view = second(&watch, &bluford(), &bluford_seen(), now);
    steady(view);
    assert_eq!(watch.source("cam1", now), Some(FaceSource::Autofocus));
}

/// shading#137
#[test]
fn a_person_only_kept_in_mind_is_read_at_their_place_and_nobody_else_is() {
    for word in ["back", "held"] {
        let here = with(bluford_seen(), word, json!(true));
        let mut elsewhere = here.clone();
        elsewhere["faces"][0]["x"] = json!(0);
        elsewhere["faces"][0]["y"] = json!(0);
        elsewhere["faces"][0]["width"] = json!(60);
        elsewhere["faces"][0]["height"] = json!(60);
        for (answer, there) in [(here, true), (elsewhere, false)] {
            let watch = listening();
            let mut now = T0;
            for _ in 0..NEEDED {
                second(&watch, &bluford(), &answer, now);
                now += 1000;
            }
            let read = watch.reading("cam1", now).is_some();
            assert_eq!(read, there, "{word}");
        }
    }
}

/// Bluford as autofocus would give him: the own detector's box, larger scale, by its corner.
fn bluford_seen() -> Value {
    let face = Detector::new().unwrap().find(&bluford()).unwrap()[0];
    let scaled = json!({
        "x": (face.x - face.width / 2.0) * 6.0, "y": (face.y - face.height / 2.0) * 6.0,
        "width": face.width * 6.0, "height": face.height * 6.0,
    });
    json!({"activity": "holding", "faces": [scaled], "locked": 0})
}

#[test]
fn the_own_detector_takes_over_and_gives_way_again_without_losing_the_readings() {
    let (frame, seen) = (bluford(), bluford_seen());
    let off = with(nobody(), "activity", json!("off"));
    let old = with(seen.clone(), "ageMs", json!(MAX_AGE_MS + 1));
    let watch = listening();
    let mut now = T0;
    for _ in 0..NEEDED {
        second(&watch, &frame, &seen, now);
        now += 1000;
    }
    let first = watch.reading("cam1", now).expect("a steady reading");
    assert!(!watch.loaded());
    for (answer, source) in [
        (&off, FaceSource::Own),
        (&seen, FaceSource::Autofocus),
        (&old, FaceSource::Own),
        (&seen, FaceSource::Autofocus),
    ] {
        let view = second(&watch, &frame, answer, now);
        assert_eq!(watch.source("cam1", now), Some(source));
        let reading = steady(view);
        assert!(reading.color.distance(&first.color) < 0.01, "same person");
        now += 1000;
    }
}

#[test]
fn the_last_answer_bridges_one_lost_question_and_not_a_silence() {
    let watch = listening();
    let look = |now: u64| {
        watch.ask("cam1", None, now);
        assert!(watch.look("cam1", &stage(), now));
        watch.source("cam1", now).unwrap()
    };
    watch.ask("cam1", None, T0);
    watch.heard("cam1", T0, heard(both(Some(0))));
    assert_eq!(look(T0), FaceSource::Autofocus);
    watch.heard("cam1", T0 + 1000, Heard::Silent("timeout".into()));
    assert_eq!(look(T0 + MAX_AGE_MS), FaceSource::Autofocus);
    assert_eq!(look(T0 + 2 * MAX_AGE_MS), FaceSource::Own);
    // Its own age counts as well.
    let now = T0 + 5000;
    let aged = with(both(Some(0)), "ageMs", json!(1000));
    watch.heard("cam1", now, heard(aged));
    assert_eq!(look(now + 500), FaceSource::Autofocus);
    assert_eq!(look(now + 1400), FaceSource::Own);
}

#[test]
fn the_first_measurement_waits_for_the_first_answer_but_not_for_long() {
    let watch = listening();
    watch.ask("cam1", None, T0);
    assert!(!watch.look("cam1", &stage(), T0));
    assert_eq!(watch.source("cam1", T0), None);
    watch.heard("cam1", T0 + 100, heard(both(Some(0))));
    assert!(watch.look("cam1", &stage(), T0 + 200));
    assert!(!watch.loaded());
    // The helper is opened again much later, and nothing comes.
    let later = T0 + 600_000;
    watch.ask("cam1", None, later);
    assert!(!watch.look("cam1", &stage(), later + MAX_AGE_MS));
    assert!(watch.look("cam1", &stage(), later + MAX_AGE_MS + 1));
    // An answer that says no, or a refused question, ends the waiting at once.
    for no in [Heard::Silent("refused".into()), parse(b"{")] {
        let watch = listening();
        watch.ask("cam1", None, T0);
        watch.heard("cam1", T0, no);
        assert!(watch.look("cam1", &stage(), T0 + 10));
        assert_eq!(watch.source("cam1", T0 + 10), Some(FaceSource::Own));
    }
}

#[test]
fn a_clock_read_just_before_the_answer_came_is_no_step_of_the_clock() {
    let watch = listening();
    watch.ask("cam1", None, T0);
    watch.heard("cam1", T0 + 5, heard(both(Some(0))));
    assert!(watch.look("cam1", &stage(), T0));
    assert_eq!(watch.source("cam1", T0 - 5), Some(FaceSource::Autofocus));
    assert_eq!(watch.source("cam1", T0 - 5000), None, "that is a step");
    // Nor is an answer from before a step back used.
    let back = T0 - 60_000;
    watch.ask("cam1", None, back);
    assert!(watch.look("cam1", &stage(), back));
    assert_eq!(watch.source("cam1", back), Some(FaceSource::Own));
}

fn square(x: f64, y: f64, width: f64, height: f64) -> Option<FaceBox> {
    let k = |v: f64, whole: f64| v / whole;
    Some(FaceBox {
        x: k(x, 1920.0),
        y: k(y, 1080.0),
        width: k(width, 1920.0),
        height: k(height, 1080.0),
    })
}

fn near(a: Option<FaceBox>, b: Option<FaceBox>) -> bool {
    let parts = |f: FaceBox| [f.x, f.y, f.width, f.height];
    let (Some(a), Some(b)) = (a.map(parts), b.map(parts)) else {
        return a == b;
    };
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
}

#[test]
fn the_square_is_the_face_that_is_measured_and_goes_with_it() {
    let watch = listening();
    // Known from the first measurement on, long before there is a reading.
    let (view, t) = seconds(&watch, &both(Some(0)), T0, 1);
    assert_eq!(view, View::Not(SkinStatus::Measuring));
    assert!(near(
        watch.square("cam1", t),
        square(360.0, 400.0, 240.0, 300.0)
    ));
    let (_, t) = seconds(&watch, &both(Some(1)), t, 1);
    assert!(near(
        watch.square("cam1", t),
        square(1320.0, 400.0, 300.0, 360.0)
    ));
    // A place without a face, or nobody: no square.
    let (_, t) = seconds(&watch, &with(both(Some(1)), "back", json!(true)), t, 1);
    assert_eq!(watch.square("cam1", t), None);
    // A face too small to read is shown, and one half out of the picture is cut at its edge.
    let small = json!({"x": -20, "y": 1060, "width": 60, "height": 40});
    let answer = json!({"activity": "holding", "faces": [small], "locked": 0});
    let (view, t) = seconds(&watch, &answer, t, 2);
    assert_eq!(view, View::Not(SkinStatus::FaceTooSmall));
    assert!(near(
        watch.square("cam1", t),
        square(0.0, 1060.0, 40.0, 20.0)
    ));
    // Through the pause after a new white balance it stays; without new pictures it goes.
    watch.restart("cam1", t);
    assert!(watch.square("cam1", t + 1500).is_some());
    assert_eq!(watch.square("cam1", t + 5000), None);
    let (_, t) = seconds(&watch, &nobody(), t + 5000, 1);
    assert_eq!(watch.square("cam1", t), None);
}

/// An autofocus on loopback: `None` = it takes the question and never answers.
#[derive(Clone, Default)]
struct Autofocus {
    answer: Arc<Mutex<Option<(u16, String)>>>,
    asked: Arc<AtomicUsize>,
}

impl Autofocus {
    fn says(&self, status: u16, body: impl ToString) {
        *self.answer.lock().unwrap() = Some((status, body.to_string()));
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    async fn answer(self, query: Option<String>) -> Response {
        assert_eq!(query.as_deref(), Some("always=true"));
        self.asked.fetch_add(1, Ordering::SeqCst);
        let answer = self.answer.lock().unwrap().clone();
        match answer {
            Some((status, body)) => {
                let status = axum::http::StatusCode::from_u16(status).unwrap();
                (status, body).into_response()
            }
            None => std::future::pending().await,
        }
    }

    async fn serve(&self) -> String {
        let this = self.clone();
        let app = axum::Router::new().route(
            "/api/faces",
            axum::routing::get(move |RawQuery(q): RawQuery| this.clone().answer(q)),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }
}

/// The service's config with one camera per autofocus address, cam1 first.
fn config(autofocus: &[&str]) -> anyhow::Result<ServiceConfig> {
    let camera = |(i, url): (usize, &&str)| {
        let n = i + 1;
        format!(
            "[[camera]]\nid = \"cam{n}\"\nlabel = \"Cam {n}\"\ntransport = \"cambox-relay\"\n\
             address = \"127.0.0.1:9\"\nndi_preview = \"X\"\nautofocus = \"{url}\"\n"
        )
    };
    let text: String = autofocus.iter().enumerate().map(camera).collect();
    ServiceConfig::from_toml_str(&text)
}

/// Shows `cam` the stage until its faces come from `source`.
async fn until(previews: &PreviewStore, cam: &str, source: FaceSource) {
    let skin = previews.skin();
    for _ in 0..600 {
        let now = wall_clock_ms();
        skin.ask(cam, None, now);
        if skin.look(cam, &stage(), now) && skin.source(cam, now) == Some(source) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{cam}: no faces from {source:?} within 30 s");
}

#[tokio::test]
async fn it_is_asked_only_while_the_camera_is_measured() {
    let af = Autofocus::default();
    af.says(200, both(Some(0)));
    let config = config(&[&af.serve().await]).unwrap();
    // Frames only while somebody watches, as in the real service.
    let previews = PreviewStore::on_demand(60_000);
    autofocus::start(&config.cameras, &previews).unwrap();
    let idle = Duration::from_millis(1300);
    tokio::time::sleep(idle).await;
    assert_eq!(af.asked(), 0, "nobody asks");
    previews.skin().ask("cam1", None, wall_clock_ms());
    tokio::time::sleep(idle).await;
    assert_eq!(af.asked(), 0, "no frames come");
    previews.viewer_seen(wall_clock_ms());
    until(&previews, "cam1", FaceSource::Autofocus).await;
    // About twice a second, not as fast as it can.
    let (before, started) = (af.asked(), std::time::Instant::now());
    for _ in 0..40 {
        previews.skin().ask("cam1", None, wall_clock_ms());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let most = started.elapsed().as_millis() / autofocus::ASK_EVERY.as_millis() + 2;
    assert!((1..=most as usize).contains(&(af.asked() - before)));
    // The helper is closed.
    tokio::time::sleep(Duration::from_millis(DEMAND_MS + 1000)).await;
    let before = af.asked();
    tokio::time::sleep(idle).await;
    assert_eq!(af.asked(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_failure_goes_to_the_own_detector_and_a_good_answer_back() {
    let af = Autofocus::default();
    let config = config(&[&af.serve().await]).unwrap();
    let previews = PreviewStore::new();
    autofocus::start(&config.cameras, &previews).unwrap();
    until(&previews, "cam1", FaceSource::Own).await;
    for (status, body) in [
        (200, "{broken".to_string()),
        (500, both(Some(0)).to_string()),
        (200, with(nobody(), "activity", json!("off")).to_string()),
    ] {
        af.says(200, both(Some(0)));
        until(&previews, "cam1", FaceSource::Autofocus).await;
        af.says(status, body);
        until(&previews, "cam1", FaceSource::Own).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_autofocus_holds_up_neither_its_own_camera_nor_another() {
    let (silent, good) = (Autofocus::default(), Autofocus::default());
    good.says(200, both(Some(0)));
    let config = config(&[&silent.serve().await, &good.serve().await]).unwrap();
    let previews = PreviewStore::new();
    autofocus::start(&config.cameras, &previews).unwrap();
    until(&previews, "cam2", FaceSource::Autofocus).await;
    until(&previews, "cam1", FaceSource::Own).await;
    // While a question to cam1's hangs, its picture is measured from what is known.
    let asked = silent.asked();
    for _ in 0..6000 {
        if silent.asked() > asked + 1 {
            break;
        }
        previews.skin().ask("cam1", None, wall_clock_ms());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(silent.asked() > asked + 1, "asked again and again");
    // A second on, when the next measurement is due.
    let next = wall_clock_ms() + 1000;
    previews.skin().ask("cam1", None, next);
    assert!(previews.skin().look("cam1", &stage(), next));
}

#[test]
fn the_address_is_a_host_and_a_port_and_nothing_more() {
    for good in ["http://cam5.lan:8797", "http://10.0.0.5:8797/"] {
        let config = config(&[good]).unwrap();
        assert_eq!(config.cameras[0].autofocus.as_deref(), Some(good));
    }
    for bad in [
        "",
        "cam5.lan:8797",
        "http://cam5.lan",
        "http://cam5.lan:8797 ",
        "https://cam5.lan:8797",
        "http://cam5.lan:8797/api/faces",
        "http://cam5.lan:8797/?a=1",
        "http://me:pw@cam5.lan:8797",
    ] {
        let why = config(&[bad]).unwrap_err().to_string();
        assert!(why.contains("cam1") && why.contains("autofocus"), "{why}");
    }
}
