//! shading#85: when the skin helper measures (only while a panel asks, at most once a second),
//! which readings count and whose face it follows; the stored reference; the routes.

use crate::skin_pictures;

use std::net::SocketAddr;
use std::sync::Arc;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::preview::decimate::Decimator;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::PreviewSource;
use bkshading::preview::store::{wall_clock_ms, PreviewStore};
use bkshading::preview::worker::{run_source, RepeatGate};
use bkshading::preview::PreviewConfig;
use bkshading::registry::RelayRegistry;
use bkshading::skin::detector::Detector;
use bkshading::skin::reference::{skin_path, ReferenceStore};
use bkshading::skin::watch::{SkinWatch, View, DEMAND_MS, EVERY_MS, NEEDED, SETTLE_MS};
use bkshading_proto::skin::{
    FaceSource, SkinColor, SkinReading, SkinReference, SkinReport, SkinStatus,
};
use serde_json::{json, Value};
use skin_pictures::{bluford, collage, collins, lit, resized, shot, wb};

const T0: u64 = 1_000_000;

fn steady(view: View) -> SkinReading {
    match view {
        View::Steady(r) => r,
        View::Not(why) => panic!("{why:?}"),
    }
}

/// Asks and shows `frame` once a second, `times` times from `from`; the last view and the time
/// after it.
fn run(
    watch: &SkinWatch,
    frame: &RawFrame,
    balance: (i64, i64),
    from: u64,
    times: u64,
) -> (View, u64) {
    let mut view = View::Not(SkinStatus::Measuring);
    for i in 0..times {
        let now = from + i * 1000;
        watch.ask("cam1", Some(wb(balance.0, balance.1)), now);
        watch.look("cam1", frame, now);
        view = watch.ask("cam1", Some(wb(balance.0, balance.1)), now);
    }
    (view, from + times * 1000)
}

#[test]
fn nothing_is_measured_until_a_panel_asks_and_after_it_stops() {
    let watch = SkinWatch::default();
    let frame = bluford();
    assert!(!watch.look("cam1", &frame, T0));
    assert!(!watch.loaded(), "the network is not even loaded");
    watch.ask("cam1", None, T0);
    assert!(!watch.look("cam2", &frame, T0), "another camera");
    assert!(watch.look("cam1", &frame, T0));
    assert!(watch.loaded());
    // At most once in a second, whatever the preview's rate.
    assert!(!watch.look("cam1", &frame, T0 + EVERY_MS - 1));
    assert!(watch.look("cam1", &frame, T0 + EVERY_MS));
    // The panel closed.
    assert!(watch.look("cam1", &frame, T0 + DEMAND_MS));
    assert!(!watch.look("cam1", &frame, T0 + DEMAND_MS + EVERY_MS));
    // Opened again much later: the old readings do not count.
    let view = watch.ask("cam1", None, T0 + 600_000);
    assert_eq!(view, View::Not(SkinStatus::Measuring));
}

#[test]
fn a_clock_set_back_does_not_stop_the_measuring() {
    let watch = SkinWatch::default();
    let frame = bluford();
    run(&watch, &frame, (4500, 0), T0, 3);
    run(&watch, &frame, (5600, 0), T0 + 3000, 1);
    let (view, t) = run(&watch, &frame, (5600, 0), T0 - 500_000, NEEDED as u64);
    steady(view);
    // Nor does it keep the measuring on once the helper is closed.
    assert!(watch.look("cam1", &frame, t - 300_000));
    assert!(!watch.look("cam1", &frame, t - 300_000 + DEMAND_MS + 1));
}

#[test]
fn a_verdict_needs_several_readings_and_one_turned_head_does_not_take_it_away() {
    let watch = SkinWatch::default();
    let frame = bluford();
    let empty = RawFrame::new(320, 180, vec![40; 320 * 180 * 3]);
    let (view, t) = run(&watch, &frame, (4500, 0), T0, NEEDED as u64 - 1);
    assert_eq!(view, View::Not(SkinStatus::Measuring));
    let (view, t) = run(&watch, &frame, (4500, 0), t, 1);
    let first = steady(view);
    let (view, t) = run(&watch, &empty, (4500, 0), t, 1);
    assert_eq!(steady(view), first);
    let (view, _) = run(&watch, &empty, (4500, 0), t, 1);
    assert_eq!(view, View::Not(SkinStatus::NoFace));
    assert_eq!(watch.reading("cam1", t), None);
}

#[test]
fn a_changed_white_balance_drops_the_old_readings_and_waits_for_the_new_picture() {
    let watch = SkinWatch::default();
    let old = bluford();
    let new = shot(&old, wb(4500, 0), wb(5600, 0));
    let (view, t) = run(&watch, &old, (4500, 0), T0, 4);
    let before = steady(view);
    assert_eq!(
        watch.ask("cam1", Some(wb(5600, 0)), t),
        View::Not(SkinStatus::Measuring)
    );
    // Pictures under way still show the old balance.
    assert!(!watch.look("cam1", &old, t + SETTLE_MS - 1));
    let (view, t) = run(&watch, &new, (5600, 0), t + SETTLE_MS, NEEDED as u64);
    let after = steady(view);
    assert!(
        after.color.saturation > before.color.saturation + 0.03,
        "{after:?}"
    );
    // A camera that stops reporting its balance for a moment has not changed it.
    assert_eq!(watch.ask("cam1", None, t), View::Steady(after));
}

#[test]
fn a_colour_that_keeps_changing_is_no_reading() {
    let watch = SkinWatch::default();
    let scene = bluford();
    let mut view = View::Not(SkinStatus::Measuring);
    for i in 0..6 {
        let light = [[1.0, 0.9, 0.5], [0.7, 0.9, 1.0], [0.6, 1.0, 0.7]][i as usize % 3];
        (view, _) = run(&watch, &lit(&scene, light), (4500, 0), T0 + i * 1000, 1);
    }
    assert_eq!(view, View::Not(SkinStatus::Measuring));
}

/// The columns `left..left + width`: whole pictures side by side would cover each other.
fn crop(f: &RawFrame, left: u32, width: u32) -> RawFrame {
    let mut out = RawFrame::new(width, f.height, Vec::new());
    for y in 0..f.height {
        let at = ((y * f.width + left) * 3) as usize;
        out.rgb
            .extend_from_slice(&f.rgb[at..at + (width * 3) as usize]);
    }
    out
}

/// Bluford large and Collins half as large, each at its own place.
fn two(big_left: u32, small_left: u32) -> RawFrame {
    let big = crop(&resized(&bluford(), 640, 360), 280, 240);
    let small = crop(&collins(), 80, 130);
    collage(640, 360, &[(&big, big_left, 0), (&small, small_left, 100)])
}

#[test]
fn the_largest_face_is_read_and_stays_the_one_while_it_overlaps() {
    let alone = steady(run(&SkinWatch::default(), &bluford(), (4500, 0), T0, 4).0);
    let small = steady(run(&SkinWatch::default(), &collins(), (4500, 0), T0, 4).0);
    assert!(alone.color.distance(&small.color) > 0.06);

    let watch = SkinWatch::default();
    let (view, t) = run(&watch, &two(10, 450), (4500, 0), T0, 4);
    assert!(
        steady(view).color.distance(&alone.color) < 0.02,
        "the larger one"
    );
    // He moves a little: still him, and his readings stay.
    let (view, t) = run(&watch, &two(30, 450), (4500, 0), t, 1);
    assert!(steady(view).color.distance(&alone.color) < 0.02);
    // She comes closer and is the larger one now: still him.
    let both = |him: u32| {
        let big = crop(&resized(&bluford(), 640, 360), 280, 240);
        let bigger = crop(&resized(&collins(), 720, 405), 180, 290);
        collage(640, 405, &[(&big, him, 0), (&bigger, 340, 0)])
    };
    let fresh = steady(run(&SkinWatch::default(), &both(30), (4500, 0), T0, 4).0);
    assert!(
        fresh.color.distance(&small.color) < 0.03,
        "she is the larger"
    );
    let (view, t) = run(&watch, &both(30), (4500, 0), t, 4);
    assert!(steady(view).color.distance(&alone.color) < 0.02);
    // The same picture in another size, as when the camera comes from the switcher instead of over
    // NDI (shading#109): still him.
    let large = resized(&both(30), 1280, 810);
    let (view, t) = run(&watch, &large, (4500, 0), t, 4);
    assert!(steady(view).color.distance(&alone.color) < 0.03);
    // Both are elsewhere: nobody overlaps, so it starts again with the largest.
    let (view, _) = run(&watch, &two(390, 200), (4500, 0), t, 1);
    assert_eq!(view, View::Not(SkinStatus::Measuring));
}

#[test]
fn one_person_walking_stays_the_same_person() {
    let watch = SkinWatch::default();
    let mut view = View::Not(SkinStatus::Measuring);
    for i in 0..NEEDED as u32 {
        let walked = collage(640, 360, &[(&bluford(), i * 150, 90)]);
        (view, _) = run(&watch, &walked, (4500, 0), T0 + u64::from(i) * 1000, 1);
    }
    steady(view);
}

/// A feed of one picture, `left` frames long.
struct Feed(RawFrame, u32);

impl PreviewSource for Feed {
    fn name(&self) -> &str {
        "feed"
    }

    fn next_frame(
        &mut self,
        _timeout: std::time::Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        if self.1 == 0 {
            anyhow::bail!("ended");
        }
        self.1 -= 1;
        Ok(keep().then(|| self.0.clone()))
    }
}

fn play(store: &PreviewStore) {
    let end = run_source(
        "cam1",
        &mut Feed(bluford(), 1),
        &PreviewConfig::default(),
        store,
        &mut Decimator::new(3.0),
        &mut RepeatGate::default(),
    );
    assert!(end.stored);
}

#[test]
fn the_preview_worker_feeds_the_helper_only_while_it_is_open() {
    let store = PreviewStore::new();
    play(&store);
    assert!(!store.skin().loaded());
    store.skin().ask("cam1", None, wall_clock_ms());
    play(&store);
    assert!(store.skin().loaded());
}

fn reference() -> SkinReference {
    SkinReference {
        camera: "cam1".into(),
        color: SkinColor {
            hue: 120.0,
            saturation: 0.2,
        },
        saved_at_ms: 5,
    }
}

#[test]
fn the_reference_survives_a_restart_and_a_broken_file_is_moved_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = skin_path(None, Some(&dir.path().join("layout.json")), None).unwrap();
    assert_eq!(path, dir.path().join("bkshading-skin.json"));
    let store = ReferenceStore::open(Some(path.clone()));
    assert_eq!(store.get(), None);
    store.set(Some(reference()), "test").unwrap();
    let again = ReferenceStore::open(Some(path.clone()));
    assert_eq!(again.get(), Some(reference()));
    again.set(None, "test").unwrap();
    assert_eq!(ReferenceStore::open(Some(path.clone())).get(), None);
    std::fs::write(&path, "{broken").unwrap();
    assert_eq!(ReferenceStore::open(Some(path.clone())).get(), None);
    assert!(dir.path().join("bkshading-skin.json.bad").exists());
}

#[test]
fn a_reference_that_cannot_be_written_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    std::fs::create_dir(&gone).unwrap();
    let store = ReferenceStore::open(Some(gone.join("skin.json")));
    std::fs::remove_dir(&gone).unwrap();
    assert!(store.set(Some(reference()), "test").is_err());
    assert_eq!(store.get(), None);
}

struct Rig {
    addr: SocketAddr,
    previews: PreviewStore,
}

/// The service with cam1 (with a preview, no relay behind it).
async fn serve() -> Rig {
    let toml = "bind = \"127.0.0.1:0\"\n[[camera]]\nid = \"cam1\"\nlabel = \"Cam 1\"\n\
                transport = \"cambox-relay\"\naddress = \"127.0.0.1:9\"\nndi_preview = \"X\"\n";
    let config = Arc::new(ServiceConfig::from_toml_str(toml).unwrap());
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let previews = PreviewStore::new();
    let first = agg.snapshot(&config, &previews).await;
    let (live_tx, live) = tokio::sync::watch::channel(Arc::new(first));
    let state = AppState {
        config,
        agg,
        previews: previews.clone(),
        live,
        live_tx: Arc::new(live_tx),
        registry,
        layout: LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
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
    Rig { addr, previews }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
        let mut r = reqwest::Client::new().request(
            method.parse().unwrap(),
            format!("http://{}{path}", self.addr),
        );
        if let Some(b) = body {
            r = r.body(b.to_string());
        }
        let r = r.send().await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// Shows `frame` on cam1 until its skin is read. In real time, since the routes read the clock.
    fn show(&self, frame: &RawFrame) {
        let started = wall_clock_ms();
        self.previews.put("cam1", vec![1], started + 60_000);
        let skin = self.previews.skin();
        while skin.reading("cam1", wall_clock_ms()).is_none() {
            assert!(wall_clock_ms() < started + 50_000, "no steady reading");
            skin.ask("cam1", None, wall_clock_ms());
            skin.look("cam1", frame, wall_clock_ms());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    async fn skin(&self) -> SkinReport {
        let (status, v) = self.call("GET", "/api/cameras/cam1/skin", None).await;
        assert_eq!(status, 200);
        serde_json::from_value(v).unwrap()
    }
}

#[tokio::test]
async fn the_routes_report_and_keep_the_reference_the_service_measured() {
    let rig = serve().await;
    let put = |cam: &str| json!({ "camera": cam }).to_string();
    assert_eq!(rig.call("GET", "/api/cameras/x/skin", None).await.0, 404);
    assert_eq!(rig.skin().await, SkinReport::only(SkinStatus::NoPicture));
    let url = "/api/skin/reference";
    for (body, word) in [
        (put("cam1"), "no-reading"),
        (put("x"), "unknown-camera"),
        ("{".into(), "malformed"),
    ] {
        let answer = rig.call("PUT", url, Some(&body)).await;
        assert_eq!(answer, (200, json!({ "error": word })));
    }

    // before the reading: the search takes seconds in a debug build, and a reading gets old
    let found = Detector::new().unwrap().find(&bluford()).unwrap()[0];
    rig.show(&shot(&bluford(), wb(4500, 0), wb(4500, -45)));
    // cam1's relay is not there: the skin is judged, nothing is proposed.
    let report = rig.skin().await;
    assert_eq!(report.status, SkinStatus::NoWhiteBalance);
    assert_eq!(report.faces, Some(FaceSource::Own));
    let face = report.face.expect("a square");
    let (x, y) = (face.x + face.width / 2.0, face.y + face.height / 2.0);
    assert!((x - found.x / 320.0).abs() < 0.02 && (y - found.y / 180.0).abs() < 0.02);
    assert!(report.proposal.is_none() && report.reading.unwrap().color.past_line() > 10.0);

    let (status, stored) = rig.call("PUT", url, Some(&put("cam1"))).await;
    assert_eq!(
        (status, &stored["reference"]["camera"]),
        (200, &json!("cam1"))
    );
    let report = rig.skin().await;
    assert_eq!(report.status, SkinStatus::Good, "it is its own reference");
    assert_eq!(report.target, report.reference.map(|r| r.color));
    let (status, gone) = rig.call("DELETE", url, None).await;
    assert_eq!((status, gone), (200, json!({ "reference": null })));
    assert!(rig.skin().await.reference.is_none());
}

#[tokio::test]
async fn a_face_in_a_coloured_light_never_becomes_the_reference() {
    let rig = serve().await;
    rig.show(&lit(&bluford(), [0.25, 0.35, 1.1]));
    assert_eq!(rig.skin().await.status, SkinStatus::ColouredLight);
    let body = json!({ "camera": "cam1" }).to_string();
    let answer = rig.call("PUT", "/api/skin/reference", Some(&body)).await;
    assert_eq!(answer, (200, json!({ "error": "coloured-light" })));
    assert!(rig.skin().await.reference.is_none());
}
