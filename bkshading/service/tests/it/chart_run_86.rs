//! shading#86: the chart in the service, against two fake relays and drawn pictures of what each
//! camera would show with its present values: reading, the reference, applying, taking it back,
//! and that nothing is written without a press and, on air, without a confirmation.

use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use bkshading::aggregator::Aggregator;
use bkshading::chart::fit::Rgb;
use bkshading::chart::run;
use bkshading::chart::store::{chart_path, CameraChart, ChartStore};
use bkshading::chart::watch::{ChartWatch, Now, KEEP_MS, NEEDED, SETTLE_MS, TIMEOUT_MS};
use bkshading::config::{CameraConfig, ServiceConfig};
use bkshading::grade::run::{restore, stop, tick, Grader};
use bkshading::grade::values::{Values, KELVIN, SATURATION, TINT};
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::preview::decimate::Decimator;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::PreviewSource;
use bkshading::preview::store::{wall_clock_ms, Demand, PreviewStore};
use bkshading::preview::worker::{run_source, RepeatGate};
use bkshading::preview::PreviewConfig;
use bkshading::registry::RelayRegistry;
use bkshading::tally::TallyState;
use bkshading_proto::chart::{ChartRead, ChartReport, ChartRole, ChartStatus};
use bkshading_proto::grade::{GradeEvent, GradeMode, GradePress, GradePut, GradeRefusal};
use serde_json::{json, Value};

use crate::chart_pictures::{Behind, Body, Picture, Pose};
use crate::grade_run_90::Relay;

struct Rig {
    state: AppState,
    addr: SocketAddr,
    relays: [Relay; 2],
    bodies: [Body; 2],
    now: u64,
    dir: tempfile::TempDir,
}

fn on_stage() -> Picture {
    Picture {
        behind: Behind::Stage,
        noise: 1.5,
        blur: 1,
        ..Picture::of(Pose::plain((300.0, 170.0), 26.0))
    }
}

/// The light of [`on_stage`], drawn once.
static STAGE: LazyLock<Vec<Rgb>> = LazyLock::new(|| on_stage().lit());

impl Rig {
    /// Camera 1 is the reference's body, camera 2 is another one; both with neutral values.
    async fn new() -> Rig {
        let mut toml =
            String::from("bind = \"127.0.0.1:0\"\n[tally]\nurl = \"http://127.0.0.1:9/state\"\n");
        let mut relays = Vec::new();
        for n in 1..=2 {
            let (relay, address) = Relay::serve(4500, true).await;
            relays.push(relay);
            toml += &format!(
                "[[camera]]\nid = \"cam{n}\"\nlabel = \"Cam {n}\"\ntransport = \"cambox-relay\"\n\
                 address = \"{address}\"\nndi_preview = \"X{n}\"\n"
            );
        }
        toml += "[[camera]]\nid = \"cam3\"\nlabel = \"Cam 3\"\ntransport = \"cambox-relay\"\n\
                 address = \"127.0.0.1:9\"\n";
        let config = Arc::new(ServiceConfig::from_toml_str(&toml).unwrap());
        let registry = RelayRegistry::new();
        let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
        let previews = PreviewStore::on_demand(10_000);
        let first = agg.snapshot(&config, &previews).await;
        let (live_tx, live) = tokio::sync::watch::channel(Arc::new(first));
        let dir = tempfile::tempdir().unwrap();
        let state = AppState {
            config,
            agg,
            previews,
            live,
            live_tx: Arc::new(live_tx),
            registry,
            layout: LayoutStore::with_doc(None, Default::default()),
            usage: bkshading::usage::UsageStore::memory(),
            lifecycle: bkshading::lifecycle::LifecycleLog::new(),
            presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
            skin_reference: Default::default(),
            grade: Grader::default(),
            chart: ChartStore::open(Some(dir.path().join("chart.json"))),
            presence: bkshading::presence::PresenceTable::new(),
            obs: bkshading::obs::ObsWatch::default(),
        };
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let app = router(state.clone());
        tokio::spawn(async move {
            axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .unwrap()
        });
        let rig = Rig {
            state,
            addr,
            relays: relays.try_into().ok().unwrap(),
            bodies: [
                Body::new(0.75, [1.05, 1.0, 0.95], 0.03),
                Body::new(0.68, [0.92, 1.0, 1.10], 0.015),
            ],
            now: wall_clock_ms(),
            dir,
        };
        rig.program(7);
        rig
    }

    fn cam(&self, n: usize) -> CameraConfig {
        self.state.config.cameras[n - 1].clone()
    }

    fn program(&self, pgm: u64) {
        self.state.agg.set_tally(Some(TallyState {
            pgm,
            pvw: 0,
            obs_connected: true,
        }));
    }

    fn values(&self, n: usize) -> Values {
        Values::of(&self.relays[n - 1].state.lock().unwrap())
    }

    /// The pump's poll of the relays.
    async fn poll(&self) {
        let s = &self.state;
        let next = s.agg.snapshot(&s.config, &s.previews).await;
        s.live_tx.send_replace(Arc::new(next));
    }

    /// Camera `n`'s preview for the time of one reading.
    fn film(&mut self, n: usize, picture: &Picture, light: &[Rgb]) {
        let (body, values) = (self.bodies[n - 1], self.values(n));
        // One picture for all: the noise between them is chart_read_86's business.
        let frame = picture.film(light.to_vec(), |rgb| body.shows(rgb, &values));
        self.now += SETTLE_MS;
        for _ in 0..NEEDED {
            self.now += 333;
            let chart = self.state.previews.chart();
            chart.look(&format!("cam{n}"), &frame, self.now);
        }
    }

    async fn read(&mut self, n: usize) -> ChartReport {
        self.now += 5_000;
        let cam = self.cam(n);
        run::read(&self.state, &cam, ChartRead::default(), self.now)
            .await
            .unwrap();
        self.film(n, &on_stage(), &STAGE);
        self.report(n)
    }

    fn report(&self, n: usize) -> ChartReport {
        run::report(&self.state, &format!("cam{n}"), self.now)
    }

    async fn apply(&self, n: usize, confirm: bool) -> Result<(), GradeRefusal> {
        let press = GradePress {
            confirm,
            proposal: self.report(n).proposal,
        };
        run::apply(&self.state, &self.cam(n), &press, self.now).await
    }

    /// Camera 1 is read and becomes the reference.
    async fn with_reference(&mut self) {
        assert_eq!(self.read(1).await.status, ChartStatus::Read);
        run::reference(&self.state, "cam1", "test", self.now)
            .await
            .unwrap();
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let r = reqwest::Client::new()
            .request(
                method.parse().unwrap(),
                format!("http://{}{path}", self.addr),
            )
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn a_camera_is_matched_to_the_reference_and_taken_back() {
    let mut rig = Rig::new().await;
    let r = rig.report(1);
    assert_eq!((r.status, r.role), (ChartStatus::Idle, ChartRole::First));
    rig.with_reference().await;
    let r = rig.report(1);
    assert_eq!(r.role, ChartRole::Reference);
    assert_eq!(r.reference.as_ref().unwrap().camera, "cam1");
    assert!(r.taken_ms.is_some() && r.corners.is_some() && !r.reference_moved);

    let before = rig.values(2);
    let r = rig.read(2).await;
    assert_eq!((r.status, r.role), (ChartStatus::Read, ChartRole::Other));
    let (error, expected) = (r.error.unwrap(), r.expected.unwrap());
    assert!(
        error.mean > 3.0 && expected.mean < error.mean / 1.5,
        "{r:?}"
    );
    assert!((r.patches.len(), r.goal.len()) == (24, 24));
    // Reading and looking write nothing.
    assert_eq!(rig.relays[1].written(), 0);

    rig.apply(2, false).await.unwrap();
    assert_eq!(rig.relays[1].written(), 1);
    assert_eq!(rig.relays[0].written(), 0, "the reference is left alone");
    let r = rig.report(2);
    assert_eq!(r.status, ChartStatus::Changed, "it has to be read again");
    assert!(r.proposal.is_empty() && r.undo);
    assert_eq!(r.matched.as_ref().unwrap().reference, "cam1");
    let log = rig.state.grade.store.camera("cam2").log;
    assert_eq!(log.last().unwrap().event, GradeEvent::Matched);
    // The second reading says that it worked.
    let second = rig.read(2).await;
    assert!(second.error.unwrap().mean < error.mean / 1.8, "{second:?}");

    // The match is there after a restart, and the way back too.
    let path = rig.dir.path().join("chart.json");
    let again = ChartStore::open(Some(path));
    let (kept, now) = (again.doc(), rig.state.chart.doc());
    let (a, b) = (&kept.cameras["cam2"], &now.cameras["cam2"]);
    assert_eq!(kept.reference.unwrap().camera, "cam1");
    let back = |c: &CameraChart| c.before.as_ref().unwrap().changes.len();
    assert_eq!(back(a), back(b));
    let mired = |c: &CameraChart| c.matched.as_ref().unwrap().offset.mired;
    assert!((mired(a) - mired(b)).abs() < 1e-9);
    assert!(again.offset("cam2").is_some() && again.offset("cam1").is_none());

    run::undo(&rig.state, &rig.cam(2), false, rig.now)
        .await
        .unwrap();
    assert!(rig.values(2).stands(&before), "{:?}", rig.values(2));
    assert_eq!(rig.state.chart.offset("cam2"), None);
    let nothing = run::undo(&rig.state, &rig.cam(2), false, rig.now).await;
    assert_eq!(nothing, Err(GradeRefusal::NothingToDo));
}

#[tokio::test]
async fn on_air_a_press_needs_the_confirmation() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.read(2).await;
    let stored = rig.state.chart.doc();
    rig.program(2);
    assert_eq!(rig.report(2).on_air, Some(true));
    assert_eq!(rig.apply(2, false).await, Err(GradeRefusal::OnAir));
    rig.state.agg.set_tally(None);
    assert_eq!(rig.apply(2, false).await, Err(GradeRefusal::MaybeOnAir));
    assert_eq!(rig.relays[1].written(), 0);
    assert_eq!(rig.state.chart.doc(), stored);
    rig.apply(2, true).await.unwrap();
    rig.program(2);
    let undone = run::undo(&rig.state, &rig.cam(2), false, rig.now).await;
    assert_eq!(undone, Err(GradeRefusal::OnAir));
    assert!(rig.report(2).undo && rig.report(2).matched.is_some());
    run::undo(&rig.state, &rig.cam(2), true, rig.now)
        .await
        .unwrap();
}

#[tokio::test]
async fn only_the_proposal_on_the_screen_is_written() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.read(2).await;
    let press = |proposal| GradePress {
        confirm: true,
        proposal,
    };
    // A press that names nothing, or something else.
    let shown = rig.report(2).proposal;
    let mut other = shown.clone();
    other[0].to += 100.0;
    for proposal in [Vec::new(), other] {
        let done = run::apply(&rig.state, &rig.cam(2), &press(proposal), rig.now).await;
        assert_eq!(done, Err(GradeRefusal::NothingToDo));
    }
    // Somebody turned the camera in the meantime.
    rig.relays[1].turn_kelvin(5600);
    rig.poll().await;
    assert_eq!(rig.report(2).status, ChartStatus::Changed);
    let done = run::apply(&rig.state, &rig.cam(2), &press(shown), rig.now).await;
    assert_eq!(done, Err(GradeRefusal::NothingToDo));
    assert_eq!(rig.relays[1].written(), 0);
    let done = run::reference(&rig.state, "cam2", "test", rig.now).await;
    assert_eq!(done, Err(GradeRefusal::NothingToDo));
}

#[tokio::test]
async fn a_reference_that_changed_has_to_be_read_again() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.relays[0].turn_kelvin(5600);
    rig.poll().await;
    let r = rig.read(2).await;
    assert!(r.reference_moved && r.proposal.is_empty() && r.error.is_none());
    assert_eq!(rig.apply(2, true).await, Err(GradeRefusal::NothingToDo));
    // Read again it counts, and the matches of the others stay; another camera makes them void.
    rig.with_reference().await;
    rig.read(2).await;
    rig.apply(2, false).await.unwrap();
    rig.with_reference().await;
    assert!(rig.state.chart.offset("cam2").is_some());
    rig.read(2).await;
    run::reference(&rig.state, "cam2", "test", rig.now)
        .await
        .unwrap();
    assert_eq!(rig.state.chart.offset("cam2"), None);
    assert_eq!(rig.report(1).role, ChartRole::Other);
    // On the reference camera everything is forgotten.
    run::forget(&rig.state, "cam2", "test").await.unwrap();
    assert_eq!(rig.report(1).role, ChartRole::First);
}

/// Somebody else chooses another reference while the write is under way.
#[tokio::test]
async fn a_match_to_a_reference_that_is_gone_is_not_stored() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.read(2).await;
    let store = rig.state.chart.clone();
    *rig.relays[1].during.lock().unwrap() = Some(Box::new(move || {
        store.change(|doc| doc.forget("cam1")).unwrap();
    }));
    rig.apply(2, false).await.unwrap();
    assert_eq!(rig.relays[1].written(), 1);
    let r = rig.report(2);
    assert!(r.matched.is_none() && r.undo && r.role == ChartRole::First);
}

#[tokio::test]
async fn a_camera_the_relay_does_not_reach_is_not_matched() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.read(2).await;
    *rig.relays[1].broken.lock().unwrap() = true;
    assert_eq!(rig.apply(2, false).await, Err(GradeRefusal::NotWritten));
    let r = rig.report(2);
    // It may have reached the camera all the same, so the way back is kept.
    assert!(r.matched.is_none() && r.undo);
}

#[tokio::test]
async fn a_camera_that_is_right_already_is_kept_as_matched_without_a_write() {
    let mut rig = Rig::new().await;
    rig.bodies[1] = Body::new(0.755, [1.055, 1.0, 0.95], 0.03);
    rig.with_reference().await;
    let r = rig.read(2).await;
    assert!(r.proposal.is_empty() && r.keeps, "{r:?}");
    // Nothing goes to the camera, so nothing has to be confirmed.
    rig.program(2);
    rig.apply(2, false).await.unwrap();
    assert_eq!(rig.relays[1].written(), 0);
    let r = rig.report(2);
    assert!(r.matched.is_some() && r.fits && !r.keeps, "it is stored");
    // Somebody finds a better setting by hand: the match can be renewed.
    rig.program(7);
    rig.relays[1].turn_kelvin(4400);
    rig.poll().await;
    let r = rig.read(2).await;
    assert!(r.proposal.is_empty() && r.fits && r.keeps, "{r:?}");
    let old = rig.state.chart.offset("cam2").unwrap().mired;
    rig.apply(2, false).await.unwrap();
    assert!((rig.state.chart.offset("cam2").unwrap().mired - old).abs() > 3.0);
    // The way back leads one press back.
    run::undo(&rig.state, &rig.cam(2), false, rig.now)
        .await
        .unwrap();
    assert_eq!(rig.state.chart.offset("cam2").unwrap().mired, old);
    run::forget(&rig.state, "cam2", "test").await.unwrap();
    rig.apply(2, false).await.unwrap();
    // Stored without a write and forgotten: nothing is left to take back.
    assert!(rig.report(2).undo);
    run::forget(&rig.state, "cam2", "test").await.unwrap();
    assert!(!rig.report(2).undo);
    rig.apply(2, false).await.unwrap();
    run::undo(&rig.state, &rig.cam(2), false, rig.now)
        .await
        .unwrap();
    assert!(rig.report(2).matched.is_none());
    assert_eq!(rig.relays[1].written(), 0);
}

#[tokio::test]
async fn the_first_camera_gets_neutral_greys_only() {
    let mut rig = Rig::new().await;
    rig.bodies[0] = Body::new(0.75, [1.2, 1.0, 0.8], 0.0);
    let r = rig.read(1).await;
    assert!(!r.proposal.is_empty() && r.error.is_none());
    assert!(r
        .proposal
        .iter()
        .all(|c| [KELVIN, TINT].contains(&c.key.as_str())));
    rig.apply(1, false).await.unwrap();
    let r = rig.report(1);
    assert!(r.matched.is_none() && r.undo && r.role == ChartRole::First);
    // It becomes the reference, and what it had before can still be taken back, also after that is
    // cancelled.
    rig.read(1).await;
    run::reference(&rig.state, "cam1", "test", rig.now)
        .await
        .unwrap();
    assert!(rig.report(1).undo);
    run::forget(&rig.state, "cam1", "test").await.unwrap();
    assert_eq!(rig.report(1).role, ChartRole::First);
    // Not while the automatic mode writes there.
    let mode = |mode| rig.state.grade.store.update("cam1", |c| c.mode = mode);
    mode(GradeMode::Auto);
    assert!(!rig.report(1).undo);
    let done = run::undo(&rig.state, &rig.cam(1), false, rig.now).await;
    assert_eq!(done, Err(GradeRefusal::NothingToDo));
    mode(GradeMode::Off);
    run::undo(&rig.state, &rig.cam(1), false, rig.now)
        .await
        .unwrap();
    assert_eq!(rig.values(1).get(KELVIN), Some(4500.0));
}

#[tokio::test]
async fn the_grader_puts_the_offset_under_the_look() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    rig.read(2).await;
    rig.apply(2, false).await.unwrap();
    let offset = rig.state.chart.offset("cam2").unwrap();
    let look = rig.state.grade.store.doc().look("film-warm");
    let look = look.or_else(|| {
        let name = rig.state.grade.store.camera("cam2").look;
        rig.state.grade.store.doc().look(&name)
    });
    let look = look.unwrap();
    // "Stop" leaves the look's values, on this camera with its own part.
    stop(&rig.state, &rig.cam(2), false, "test", rig.now)
        .await
        .unwrap();
    let has = rig.values(2);
    let on = look.on_camera(100, Some(&offset));
    assert_eq!(has.get(KELVIN), Some(on.balance.kelvin as f64));
    let near = |key: &str, v: f64| (has.get(key).unwrap() - v).abs() < 0.002;
    for (key, v) in on
        .corrector
        .iter()
        .filter(|(k, _)| !k.starts_with("offset"))
    {
        assert!(near(key, v), "{key}: {:?} for {v}", has.get(key));
    }
    assert_ne!(on.corrector, look.at(100).corrector);
    let plain = restore(&look, 100, None, &has);
    assert!(
        plain.iter().any(|c| c.from != c.to),
        "the look alone is another"
    );
    // A match that is forgotten counts no more, without a write.
    let written = rig.relays[1].written();
    run::forget(&rig.state, "cam2", "test").await.unwrap();
    assert_eq!(rig.relays[1].written(), written);
    stop(&rig.state, &rig.cam(2), false, "test", rig.now)
        .await
        .unwrap();
    let saturation = look.at(100).corrector.get(SATURATION).unwrap();
    assert!((rig.values(2).get(SATURATION).unwrap() - saturation).abs() < 0.002);
}

#[tokio::test]
async fn the_automatic_mode_never_reads_or_applies_a_chart() {
    let mut rig = Rig::new().await;
    rig.with_reference().await;
    let auto: GradePut = serde_json::from_value(json!({ "mode": "auto" })).unwrap();
    bkshading::grade::run::set(&rig.state, &rig.cam(2), auto, "test", rig.now)
        .await
        .unwrap();
    // The chart is in the picture all the time and nobody presses anything.
    let frame = on_stage().draw();
    for _ in 0..20 {
        rig.now += 1_000;
        rig.state.previews.put("cam2", vec![1], rig.now);
        rig.state.previews.chart().look("cam2", &frame, rig.now);
        tick(&rig.state, &rig.cam(2), rig.now).await;
    }
    assert_eq!(rig.report(2).status, ChartStatus::Idle);
    assert!(rig.report(2).automatic);
    assert_eq!(rig.relays[1].written(), 0);
}

#[tokio::test]
async fn corners_a_person_points_at_are_read_in_the_same_pictures() {
    let mut rig = Rig::new().await;
    // So warm and crooked a chart that nothing but its corners helps would be hard to draw; one
    // seen twice is as good.
    let picture = Picture {
        screen: Some(Pose::plain((560.0, 90.0), 14.0)),
        ..on_stage()
    };
    rig.now += 5_000;
    let cam = rig.cam(1);
    run::read(&rig.state, &cam, ChartRead::default(), rig.now)
        .await
        .unwrap();
    rig.film(1, &picture, &picture.lit());
    let r = rig.report(1);
    assert_eq!(r.status, ChartStatus::Several);
    assert!(r.taken_ms.is_some() && r.corners.is_none());
    let pose = picture.chart.unwrap();
    let at = |c| {
        let (x, y) = pose.shows(c);
        [x / 640.0, y / 360.0]
    };
    let point = |corners| ChartRead {
        corners: Some(corners),
    };
    // First beside it: the pictures stay for another try.
    let beside = [[0.02, 0.5], [0.1, 0.5], [0.1, 0.6], [0.02, 0.6]];
    run::read(&rig.state, &cam, point(beside), rig.now)
        .await
        .unwrap();
    assert_eq!(rig.report(1).status, ChartStatus::NotAChart);
    let right = [(5.0, 0.0), (0.0, 0.0), (0.0, 3.0), (5.0, 3.0)].map(at);
    run::read(&rig.state, &cam, point(right), rig.now)
        .await
        .unwrap();
    let r = rig.report(1);
    assert_eq!(r.status, ChartStatus::Read);
    for (a, b) in r
        .corners
        .unwrap()
        .iter()
        .zip([(0.0, 0.0), (5.0, 0.0), (5.0, 3.0), (0.0, 3.0)])
    {
        let b = at(b);
        assert!((a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.015);
    }
    let outside = [[0.0, 0.0], [1.2, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let done = run::read(&rig.state, &cam, point(outside), rig.now).await;
    assert_eq!(done, Err(GradeRefusal::Malformed));
}

#[test]
fn a_reading_takes_a_few_pictures_and_ends() {
    let watch = ChartWatch::default();
    let small = on_stage().draw();
    let large = Picture {
        size: (960, 540),
        chart: Some(Pose::plain((450.0, 255.0), 39.0)),
        ..on_stage()
    }
    .draw();
    let t = 1_800_000_000_000;
    let running = |w: &ChartWatch, now| match w.now("cam1", now) {
        Now::Running(n) => Some(n),
        _ => None,
    };
    watch.look("cam1", &small, t);
    assert!(matches!(watch.now("cam1", t), Now::Idle), "nobody pressed");
    watch.start("cam1", Values::default(), None, t);
    assert!(watch.reading("cam1", t) && !watch.reading("cam2", t));
    watch.look("cam1", &small, t + SETTLE_MS - 1);
    assert_eq!(running(&watch, t + SETTLE_MS), Some(0), "still settling");
    let mut now = t + SETTLE_MS;
    watch.look("cam1", &small, now);
    watch.look("cam1", &small, now + 300);
    // The full picture comes: the small ones do not count.
    watch.look("cam1", &large, now + 600);
    assert_eq!(running(&watch, now + 600), Some(1));
    for _ in 1..NEEDED {
        now += 1_000;
        watch.look("cam1", &large, now);
    }
    let Now::Done(taken) = watch.now("cam1", now) else {
        panic!("not done")
    };
    assert!(taken.result.is_ok() && taken.jpeg.is_some());
    assert!(!watch.reading("cam1", now), "the full stream is let go");
    assert!(!watch.has_shots("cam1", now), "nothing to point at");

    // No picture at all.
    watch.start("cam1", Values::default(), None, now);
    assert!(running(&watch, now + TIMEOUT_MS - 1).is_some());
    let end = now + TIMEOUT_MS;
    let Now::Done(taken) = watch.now("cam1", end) else {
        panic!("it never ends")
    };
    assert_eq!(taken.result, Err(ChartStatus::NoPicture));
    assert!(taken.jpeg.is_none());

    // Pictures without a chart wait a while for somebody's corners.
    watch.start("cam1", Values::default(), None, end);
    let empty = Picture {
        chart: None,
        ..on_stage()
    }
    .draw();
    for i in 0..NEEDED as u64 {
        watch.look("cam1", &empty, end + SETTLE_MS + i * 300);
    }
    let Now::Done(taken) = watch.now("cam1", end + 4_000) else {
        panic!("not done")
    };
    assert_eq!(taken.result, Err(ChartStatus::NotFound));
    assert!(watch.has_shots("cam1", end + 4_000));
    assert!(!watch.has_shots("cam1", end + 5_000 + KEEP_MS));

    // The pictures stop and nobody asks any more: the clean-up ends the reading as well.
    let last = end + 10_000 + KEEP_MS;
    watch.start("cam1", Values::default(), None, last);
    for i in 0..3 {
        watch.look("cam1", &empty, last + SETTLE_MS + i * 300);
    }
    let over = last + TIMEOUT_MS + KEEP_MS;
    watch.expire(over);
    // Asked with an earlier time, so only what the clean-up did counts.
    assert!(!watch.has_shots("cam1", over - KEEP_MS));
}

/// A source that says which size it was asked for. Once the full one is given back nobody watches.
struct Sized {
    store: PreviewStore,
    full: bool,
    asked: Vec<bool>,
    frames: [RawFrame; 2],
    left: usize,
}

impl PreviewSource for Sized {
    fn name(&self) -> &str {
        "sized"
    }

    fn next_frame(
        &mut self,
        _timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        std::thread::sleep(Duration::from_millis(20));
        anyhow::ensure!(self.left > 0, "over");
        self.left -= 1;
        if self.asked == [true, false] {
            self.store.set_suspended(true);
        }
        Ok(keep().then(|| self.frames[usize::from(self.full)].clone()))
    }

    fn full(&mut self, on: bool) {
        if self.asked.last() != Some(&on) {
            self.asked.push(on);
        }
        self.full = on;
    }
}

#[test]
fn the_full_picture_is_asked_for_only_while_a_chart_is_read() {
    let large = Picture {
        size: (960, 540),
        chart: Some(Pose::plain((450.0, 255.0), 39.0)),
        ..on_stage()
    };
    let frames = [on_stage().draw(), large.draw()];
    let store = PreviewStore::on_demand(600_000);
    let now = wall_clock_ms();
    assert_eq!(store.demand("cam1", now), Demand::Nobody);
    store.chart().start("cam1", Values::default(), None, now);
    assert_eq!(store.demand("cam1", now), Demand::Viewer);
    assert_eq!(store.demand("cam2", now), Demand::Nobody);
    store.set_suspended(true);
    assert_eq!(store.demand("cam1", now), Demand::Nobody);
    store.set_suspended(false);
    store.viewer_seen(now);
    let mut source = Sized {
        store: store.clone(),
        full: false,
        asked: Vec::new(),
        frames,
        left: 1_000,
    };
    let cfg = PreviewConfig {
        fps: 5.0,
        ..PreviewConfig::default()
    };
    let (mut decim, mut trouble) = (Decimator::new(cfg.fps), RepeatGate::default());
    let session = run_source("cam1", &mut source, &cfg, &store, &mut decim, &mut trouble);
    assert!(session.parked, "{}", session.error);
    assert_eq!(
        source.asked,
        [true, false],
        "on for the reading, then off again"
    );
    let Now::Done(taken) = store.chart().now("cam1", wall_clock_ms()) else {
        panic!("not read")
    };
    assert!(taken.result.is_ok(), "{:?}", taken.result);
}

#[tokio::test]
async fn the_routes_answer_with_a_report_or_a_word() {
    let mut rig = Rig::new().await;
    let path = |n: usize, what: &str| format!("/api/cameras/cam{n}/chart{what}");
    let (status, v) = rig.call("GET", &path(1, ""), Value::Null).await;
    assert_eq!(
        (status, &v["status"], &v["role"]),
        (200, &json!("idle"), &json!("first"))
    );
    assert_eq!(rig.call("GET", &path(9, ""), Value::Null).await.0, 404);
    assert_eq!(rig.call("GET", &path(9, ".jpg"), Value::Null).await.0, 404);
    assert_eq!(rig.call("GET", &path(1, ".jpg"), Value::Null).await.0, 204);
    assert_eq!(rig.call("POST", &path(1, "/dance"), json!({})).await.0, 404);
    let word = |w: &str| (200, json!({ "error": w }));
    assert_eq!(
        rig.call("POST", &path(3, "/read"), json!({})).await,
        word("no-preview")
    );
    assert_eq!(
        rig.call("POST", &path(1, "/read"), json!([1])).await,
        word("malformed")
    );
    for what in ["/apply", "/undo", "/reference"] {
        assert_eq!(
            rig.call("POST", &path(1, what), json!({})).await,
            word("nothing-to-do")
        );
    }
    let (_, v) = rig.call("POST", &path(1, "/read"), json!({})).await;
    assert_eq!(
        (&v["status"], &v["needed"]),
        (&json!("reading"), &json!(NEEDED))
    );
    rig.now = wall_clock_ms();
    rig.film(1, &on_stage(), &STAGE);
    let (_, v) = rig.call("GET", &path(1, ""), Value::Null).await;
    assert_eq!(v["status"], "read", "{v}");
    assert_eq!(rig.call("GET", &path(1, ".jpg"), Value::Null).await.0, 200);
    let (_, v) = rig.call("POST", &path(1, "/reference"), json!({})).await;
    assert_eq!(
        (&v["role"], &v["reference"]["camera"]),
        (&json!("reference"), &json!("cam1"))
    );
    let (_, v) = rig.call("POST", &path(1, "/forget"), json!({})).await;
    assert_eq!(v["role"], "first");
    // A camera that does not answer cannot be read: nobody knows what it is set to.
    let s = &rig.state;
    let mut next = s.agg.snapshot(&s.config, &s.previews).await;
    next.cameras[1].state = None;
    s.live_tx.send_replace(Arc::new(next));
    assert_eq!(
        rig.call("POST", &path(2, "/read"), json!({})).await,
        word("not-written")
    );
}

#[test]
fn the_file_lies_beside_the_presets() {
    use std::path::Path;
    let at = |a, b, c| chart_path(a, b, c).map(|p| p.display().to_string());
    let (own, layout, config) = (
        Path::new("/a/x"),
        Path::new("/l/l.json"),
        Path::new("/c/c.toml"),
    );
    assert_eq!(at(Some(own), Some(layout), Some(config)).unwrap(), "/a/x");
    assert_eq!(
        at(None, Some(layout), Some(config)).unwrap(),
        "/l/bkshading-chart.json"
    );
    assert_eq!(
        at(None, None, Some(config)).unwrap(),
        "/c/bkshading-chart.json"
    );
    assert_eq!(at(None, None, None), None);
}
