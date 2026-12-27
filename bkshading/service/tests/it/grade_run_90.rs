//! shading#90: the grader in the service, against a fake relay that keeps what is written: what
//! automatic writes, that a hand does not stop it and that the cameras keep one white, that every press on a camera that may be on air needs a
//! confirmation, the routes, and that the pictures are asked for only as long as they are needed.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use bkshading::aggregator::Aggregator;
use bkshading::chart::store::{CameraChart, Match};
use bkshading::config::{CameraConfig, ServiceConfig};
use bkshading::grade::look::{live, Offset};
use bkshading::grade::run::{apply, tick, Grader, RETRY_MS};
use bkshading::grade::store::{CameraGrade, GradeStore};
use bkshading::grade::values::{Values, GAMMA_LUMA, KELVIN, LIFT_LUMA, TINT};
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::power::ServicePower;
use bkshading::preview::decimate::Decimator;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::PreviewSource;
use bkshading::preview::store::{wall_clock_ms, Demand, PreviewStore, GRADE_DEMAND_MS};
use bkshading::preview::worker::{run_source, RepeatGate};
use bkshading::preview::PreviewConfig;
use bkshading::registry::RelayRegistry;
use bkshading::skin::detector::Face;
use bkshading::skin::watch::Seen;
use bkshading::tally::TallyState;
use bkshading_proto::chart::ChartError;
use bkshading_proto::color::{ColorSet, ColorState, Contrast, Wheel};
use bkshading_proto::grade::{
    GradeEvent, GradeLogLine, GradeMode, GradeRefusal, GradeReport, GradeStatus, Picture,
};
use bkshading_proto::rig::PowerState;
use bkshading_proto::skin::{FaceSource, SkinColor, SkinReading};
use bkshading_proto::wire::{RelayState, SetRequest};
use serde_json::{json, Value};

type During = Box<dyn FnOnce() + Send>;

/// The camera behind the relay, and every write that reached it.
#[derive(Clone)]
pub struct Relay {
    pub state: Arc<Mutex<RelayState>>,
    pub writes: Arc<Mutex<Vec<Value>>>,
    /// The next writes fail.
    pub broken: Arc<Mutex<bool>>,
    /// The camera takes no colour (`Some(false)`), or only the gamma of it (`Some(true)`); the relay
    /// names the colour then.
    pub gamma_only: Arc<Mutex<Option<bool>>>,
    /// The relay only queues the next writes: no state in the answer.
    pub queues: Arc<Mutex<bool>>,
    /// So many of the next writes leave the kelvin as it is; the relay reads that back and names it.
    stuck: Arc<Mutex<u32>>,
    /// Somebody else's kelvin, written right behind the next write and in its answer already.
    newer: Arc<Mutex<Option<i64>>>,
    /// Runs at the next write.
    pub during: Arc<Mutex<Option<During>>>,
}

fn camera(kelvin: i64, raw: bool) -> RelayState {
    let mut s = RelayState::offline("0.2.46");
    s.online = true;
    s.params.kelvin = Some(kelvin);
    s.params.tint = Some(0);
    s.params.iso = Some(800);
    s.params.shutter = Some(50);
    s.params.aperture_av = Some(4.0);
    s.color = Some(ColorState {
        lift: Some(Wheel::all(0.0)),
        gamma: Some(Wheel::all(0.0)),
        gain: Some(Wheel::all(1.0)),
        offset: Some(Wheel::all(0.0)),
        contrast: Some(Contrast {
            pivot: 0.5,
            adjust: 1.0,
        }),
        hue: Some(0.0),
        saturation: Some(1.0),
        luma_mix: Some(1.0),
        active: Some(raw),
    });
    s
}

impl Relay {
    fn take(&self, body: Value) -> Option<Value> {
        self.writes.lock().unwrap().push(body.clone());
        if let Some(during) = self.during.lock().unwrap().take() {
            during();
        }
        if *self.broken.lock().unwrap() {
            return None;
        }
        let mut req: SetRequest = serde_json::from_value(body).unwrap();
        let mut s = self.state.lock().unwrap();
        let mut stuck = self.stuck.lock().unwrap();
        s.not_applied.clear();
        if *stuck > 0 && req.kelvin.is_some() {
            *stuck -= 1;
            s.not_applied.push("kelvin".into());
        } else {
            s.params.kelvin = req.kelvin.or(s.params.kelvin);
        }
        s.params.kelvin = self.newer.lock().unwrap().take().or(s.params.kelvin);
        s.params.tint = req.tint.or(s.params.tint);
        s.params.iso = req.iso.or(s.params.iso);
        if let (Some(gamma), Some(set)) = (*self.gamma_only.lock().unwrap(), &mut req.color) {
            s.not_applied.push("color".into());
            **set = ColorSet {
                gamma: set.gamma.filter(|_| gamma),
                ..ColorSet::default()
            };
        }
        if let (Some(set), Some(c)) = (req.color, s.color.as_mut()) {
            c.saturation = set.saturation.or(c.saturation);
            if let (Some(k), Some(to)) = (c.contrast.as_mut(), set.contrast) {
                k.adjust = to.adjust.unwrap_or(k.adjust);
                k.pivot = to.pivot.unwrap_or(k.pivot);
            }
            for (wheel, to) in [
                (&mut c.lift, set.lift),
                (&mut c.gamma, set.gamma),
                (&mut c.gain, set.gain),
            ] {
                if let (Some(w), Some(to)) = (wheel.as_mut(), to) {
                    w.red = to.red.unwrap_or(w.red);
                    w.green = to.green.unwrap_or(w.green);
                    w.blue = to.blue.unwrap_or(w.blue);
                    w.luma = to.luma.unwrap_or(w.luma);
                }
            }
        }
        if *self.queues.lock().unwrap() {
            return Some(json!({ "applied": 0 }));
        }
        Some(json!({ "applied": 1, "state": *s }))
    }

    pub async fn serve(kelvin: i64, raw: bool) -> (Self, String) {
        use axum::routing::{get, put};
        let relay = Relay {
            state: Arc::new(Mutex::new(camera(kelvin, raw))),
            writes: Arc::default(),
            broken: Arc::default(),
            gamma_only: Arc::default(),
            queues: Arc::default(),
            stuck: Arc::default(),
            newer: Arc::default(),
            during: Arc::default(),
        };
        let (read, write) = (relay.clone(), relay.clone());
        let app = axum::Router::new()
            .route(
                "/api/state",
                get(move || async move { axum::Json(read.state.lock().unwrap().clone()) }),
            )
            .route(
                "/api/params",
                put(move |axum::Json(body): axum::Json<Value>| async move {
                    write
                        .take(body)
                        .map(axum::Json)
                        .ok_or(axum::http::StatusCode::BAD_GATEWAY)
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (relay, addr)
    }

    /// Somebody turns the kelvin at the camera; the service hears of it with its next poll.
    pub fn turn_kelvin(&self, kelvin: i64) {
        self.state.lock().unwrap().params.kelvin = Some(kelvin);
    }

    fn kelvin(&self) -> Option<i64> {
        self.state.lock().unwrap().params.kelvin
    }

    pub fn written(&self) -> usize {
        self.writes.lock().unwrap().len()
    }
}

struct Rig {
    addr: SocketAddr,
    state: AppState,
    cam: CameraConfig,
    relay: Relay,
    /// The time the grader is told; the previews' and the watch's too.
    now: u64,
    skin: SkinReading,
    /// The service's on/off file.
    _dir: tempfile::TempDir,
}

const TALLY: &str = "[tally]\nurl = \"http://127.0.0.1:9/state\"\n";

impl Rig {
    async fn new(kelvin: i64, raw: bool, extra: &str, grader: Grader) -> Rig {
        Rig::build("127.0.0.1:9", kelvin, raw, extra, grader).await
    }

    /// With a second camera that has a relay, at `address`, and a preview.
    async fn beside(address: &str, kelvin: i64) -> Rig {
        let second = format!("{address}\"\nndi_preview = \"Y");
        Rig::build(&second, kelvin, true, TALLY, Grader::default()).await
    }

    async fn build(second: &str, kelvin: i64, raw: bool, extra: &str, grader: Grader) -> Rig {
        let (relay, address) = Relay::serve(kelvin, raw).await;
        let toml = format!(
            "bind = \"127.0.0.1:0\"\n{extra}[[camera]]\nid = \"cam1\"\nlabel = \"Cam 1\"\n\
             transport = \"cambox-relay\"\naddress = \"{address}\"\nndi_preview = \"X\"\n\
             [[camera]]\nid = \"cam2\"\nlabel = \"Cam 2\"\ntransport = \"cambox-relay\"\n\
             address = \"{second}\"\n"
        );
        let config = Arc::new(ServiceConfig::from_toml_str(&toml).unwrap());
        let registry = RelayRegistry::new();
        let dir = tempfile::tempdir().unwrap();
        let power = ServicePower::open(Some(dir.path().join("state.json")));
        let agg = Aggregator::with_registry("test", registry.clone()).unwrap();
        let agg = Arc::new(agg.with_power(Arc::new(power)));
        let previews = PreviewStore::on_demand(10_000);
        let first = agg.snapshot(&config, &previews).await;
        let (live_tx, live) = tokio::sync::watch::channel(Arc::new(first));
        let state = AppState {
            config: config.clone(),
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
            grade: grader,
            chart: Default::default(),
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
            addr,
            state,
            cam: config.cameras[0].clone(),
            relay,
            now: wall_clock_ms(),
            // Paler and bluer than the look: it wants a higher kelvin.
            skin: SkinReading {
                color: SkinColor {
                    hue: 112.0,
                    saturation: 0.10,
                },
                brightness: 0.58,
            },
            _dir: dir,
        };
        // Another camera is on air.
        rig.in_program(3);
        rig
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

    async fn set(&self, body: Value) {
        let (status, v) = self.call("PUT", "/api/cameras/cam1/grade", body).await;
        assert!(status == 200 && v.get("error").is_none(), "{v}");
    }

    async fn report(&self) -> GradeReport {
        let (_, v) = self
            .call("GET", "/api/cameras/cam1/grade", Value::Null)
            .await;
        serde_json::from_value(v).unwrap()
    }

    /// How many changes by hand its log has.
    async fn hands(&self) -> usize {
        let log = self.report().await.log;
        log.iter().filter(|l| l.event == GradeEvent::Hand).count()
    }

    async fn press(&self, what: &str, confirm: bool) -> Value {
        let path = format!("/api/cameras/cam1/grade/{what}");
        self.call("POST", &path, json!({ "confirm": confirm }))
            .await
            .1
    }

    /// Runs `work` and cuts to camera 1 while it waits for its first file write. For a runtime with
    /// one blocking thread: it is held until the cut.
    async fn cut_during<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let held = tokio::task::spawn_blocking(move || wait.recv());
        let cut = async move {
            self.in_program(1);
            go.send(()).unwrap();
        };
        let (done, ()) = tokio::join!(work, cut);
        held.await.unwrap().unwrap();
        done
    }

    /// The pump's poll of the relay.
    async fn poll(&self) {
        let s = &self.state;
        let next = s.agg.snapshot(&s.config, &s.previews).await;
        s.live_tx.send_replace(Arc::new(next));
    }

    /// This rig's face in the picture of `now`.
    fn see(&self) {
        self.see_on("cam1", self.skin);
    }

    fn see_on(&self, id: &str, skin: SkinReading) {
        self.state.previews.put(id, vec![1], self.now);
        let face = Face {
            x: 100.0,
            y: 100.0,
            width: 60.0,
            height: 80.0,
        };
        let picture = Picture {
            black: 0.02,
            middle: 0.3,
            white: 0.9,
            clipped_black: 0.0,
            clipped_white: 0.0,
            saturation: 0.1,
            shadows: None,
            midtones: None,
            highlights: None,
        };
        let watch = self.state.previews.skin();
        watch.look_with(id, self.now, |_| Seen {
            faces: Ok(vec![face]),
            skin: Ok(skin),
            face: Some((face, true)),
            picture: Some(picture),
        });
    }

    /// `seconds` of the service with that face.
    async fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.now += 1_000;
            self.see();
            tick(&self.state, &self.cam, self.now).await;
        }
    }

    /// The same while a panel shows the grader.
    async fn watched(&mut self, seconds: u64) {
        for _ in 0..seconds {
            bkshading::grade::run::report(&self.state, "cam1", self.now);
            self.run(1).await;
        }
    }

    async fn auto_on_both(&self) {
        for id in ["cam1", "cam2"] {
            let path = format!("/api/cameras/{id}/grade");
            let (status, v) = self.call("PUT", &path, json!({ "mode": "auto" })).await;
            assert!(status == 200 && v.get("error").is_none(), "{v}");
        }
    }

    /// `seconds` in which camera 2 sees `other`.
    async fn run_both(&mut self, seconds: u64, other: SkinReading) {
        let second = self.state.config.cameras[1].clone();
        for _ in 0..seconds {
            self.run(1).await;
            self.see_on("cam2", other);
            tick(&self.state, &second, self.now).await;
        }
    }

    fn in_program(&self, pgm: u64) {
        self.state.agg.set_tally(Some(TallyState {
            pgm,
            pvw: 0,
            obs_connected: true,
        }));
    }
}

fn skin(hue: f64, saturation: f64) -> SkinReading {
    SkinReading {
        color: SkinColor { hue, saturation },
        brightness: 0.58,
    }
}

fn camera_values(kelvin: i64) -> Values {
    let mut v = Values::default();
    v.set(KELVIN, kelvin as f64);
    v.set(TINT, 0.0);
    v
}

fn error(word: &str) -> Value {
    json!({ "error": word })
}

#[tokio::test]
async fn automatic_writes_small_steps_of_white_balance_and_the_corrector_and_logs_them() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    let writes = rig.relay.writes.lock().unwrap().clone();
    assert!((2..=6).contains(&writes.len()), "{writes:?}");
    for w in &writes {
        let set = w.as_object().unwrap().iter().filter(|(_, v)| !v.is_null());
        let mut keys = set.map(|(k, _)| k.as_str());
        assert!(
            keys.all(|k| ["kelvin", "tint", "color"].contains(&k)),
            "{w}"
        );
    }
    let first = writes[0]["kelvin"].as_i64().unwrap();
    assert!((4550..=4600).contains(&first), "{first}");
    let report = rig.report().await;
    assert!(report.on_air == Some(false) && report.corrector == Some(true));
    let faces = bkshading::grade::run::report(&rig.state, "cam1", rig.now).faces;
    assert_eq!(faces, Some(FaceSource::Own));
    assert_eq!(report.status, GradeStatus::Correcting);
    let steps: Vec<_> = report
        .log
        .iter()
        .filter(|l| l.event == GradeEvent::Step)
        .collect();
    assert_eq!(steps.len(), writes.len());
    assert!(steps
        .iter()
        .all(|l| l.on_air == Some(false) && !l.changes.is_empty()));
    let badges = rig.call("GET", "/api/grade", Value::Null).await.1;
    assert_eq!(
        badges["cameras"],
        json!({ "cam1": { "mode": "auto", "status": "correcting" } })
    );
}

#[tokio::test]
async fn off_air_it_goes_there_in_small_steps() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(14).await;
    let writes = rig.relay.writes.lock().unwrap().clone();
    assert!(!writes.is_empty());
    assert_eq!(writes[0]["kelvin"], 4600);
    assert_eq!(writes[0]["color"]["saturation"], 1.015);
}

/// shading#100: the camera was switched off and on. Its neutral corrector is no change by hand.
#[tokio::test]
async fn a_power_cycle_is_no_hand() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(14).await;
    rig.poll().await;
    let tuned = rig.relay.state.lock().unwrap().color;
    let keep = |rig: &Rig| {
        let (agg, live) = (rig.state.agg.clone(), rig.state.live_tx.clone());
        let (cam, now) = (rig.cam.clone(), rig.now);
        async move { bkshading::keep::tick(&agg, &live, &cam, now).await }
    };
    rig.now += bkshading::keep::QUIET_MS + 1_000;
    keep(&rig).await;
    rig.relay.state.lock().unwrap().color = camera(4500, true).color;
    rig.poll().await;
    for _ in 0..6 {
        rig.run(1).await;
        assert_eq!(rig.hands().await, 0);
        keep(&rig).await;
    }
    let now = rig.relay.state.lock().unwrap().color;
    assert_eq!(now.unwrap().saturation, tuned.unwrap().saturation);
    rig.run(3).await;
    assert_eq!(rig.hands().await, 0);
}

/// Up to 1.2 a hand paused it: the files of that time are still read.
#[test]
fn the_log_of_an_older_version_is_read() {
    let line = |word| json!({ "atMs": 1, "event": word, "onAir": null });
    let read = |word| serde_json::from_value::<GradeLogLine>(line(word)).unwrap();
    assert_eq!(read("paused").event, GradeEvent::Hand);
    assert_eq!(read("resumed").event, GradeEvent::Set);
    let camera = json!({ "mode": "auto", "look": "live", "strength": 90 });
    let camera: CameraGrade = serde_json::from_value(camera).unwrap();
    assert_eq!((camera.strength, camera.saturation), (90, None));
}

/// The owner, 26.12.2026: "when I have it on auto, I want it on auto".
#[tokio::test]
async fn a_hand_change_from_anywhere_does_not_stop_it() {
    // At the camera itself, on the panel or a Stream Deck, and the codec switch.
    for way in ["body", "iris", "panel", "codec"] {
        let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
        rig.set(json!({ "mode": "auto" })).await;
        rig.run(30).await;
        assert!(rig.relay.written() > 0);
        match way {
            "body" => {
                rig.relay.turn_kelvin(6000);
                rig.poll().await;
            }
            "iris" => {
                rig.relay.state.lock().unwrap().params.aperture_av = Some(5.0);
                rig.poll().await;
            }
            "panel" => {
                let path = "/api/cameras/cam1/params";
                rig.call("PUT", path, json!({ "kelvin": 4300 })).await;
            }
            _ => {
                rig.relay.state.lock().unwrap().color = camera(4500, false).color;
                rig.poll().await;
            }
        };
        let count = rig.relay.written();
        rig.run(60).await;
        assert!(rig.relay.written() > count, "{way}: it goes on by itself");
        assert_eq!(rig.report().await.mode, GradeMode::Auto);
        // The exposure is a person's, so it is not even a change to speak of.
        assert_eq!(rig.hands().await, usize::from(way != "iris"), "{way}");
    }
}

/// The owner, 26.12.2026: "every camera has another white balance". On one man at one white the
/// skin read differently on each camera, and each walked to its own kelvin.
#[tokio::test]
async fn cameras_on_automatic_keep_one_white_when_their_skins_disagree() {
    let (second, address) = Relay::serve(4800, true).await;
    let mut rig = Rig::beside(&address, 4800).await;
    // Camera 1 sees a pale skin and wants a warmer picture, camera 2 a strong one.
    let strong = skin(124.3, 0.30);
    rig.skin = skin(124.3, 0.14);
    rig.auto_on_both().await;
    rig.run_both(240, strong).await;
    assert_eq!(
        (rig.relay.kelvin(), second.kelvin()),
        (Some(4800), Some(4800))
    );
}

/// The light of the hall changed: every camera sees it, and all go together.
#[tokio::test]
async fn cameras_on_automatic_follow_a_light_they_all_see() {
    let (second, address) = Relay::serve(4800, true).await;
    let mut rig = Rig::beside(&address, 4800).await;
    rig.skin = skin(124.3, 0.14);
    rig.auto_on_both().await;
    rig.run_both(240, skin(124.3, 0.16)).await;
    let kelvin = rig.relay.kelvin().unwrap();
    assert!(kelvin > 5000, "{kelvin}");
    assert_eq!(second.kelvin(), Some(kelvin));
}

/// A camera that sees nobody, or somebody it alone sees, keeps the white of the others.
#[tokio::test]
async fn one_camera_alone_does_not_move_the_white_of_all() {
    let (second, address) = Relay::serve(5200, true).await;
    let mut rig = Rig::beside(&address, 4800).await;
    rig.skin = skin(124.3, 0.14);
    rig.auto_on_both().await;
    for _ in 0..240 {
        rig.run(1).await;
        rig.state.previews.put("cam2", vec![1], rig.now);
        tick(&rig.state, &rig.state.config.cameras[1], rig.now).await;
    }
    assert_eq!(
        (rig.relay.kelvin(), second.kelvin()),
        (Some(4800), Some(4800))
    );
}

/// The rig test's shading load writes every camera's current kelvin, over and over.
#[tokio::test]
async fn a_write_of_the_values_the_camera_has_is_no_hand() {
    let path = "/api/cameras/cam1/params";
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    let has = rig.relay.state.lock().unwrap().params.clone();
    assert_ne!(has.kelvin, Some(4500), "the grader has stepped");
    let same = json!({
        "kelvin": has.kelvin, "tint": has.tint, "iso": has.iso, "shutter": has.shutter,
    });
    assert!(same.as_object().unwrap().values().all(|v| !v.is_null()));
    let count = rig.relay.written();
    let answer = rig.call("PUT", path, same.clone()).await;
    assert_eq!(answer, (200, json!({ "ok": true })));
    assert_eq!(rig.relay.written(), count, "nothing to send");
    assert_eq!(rig.hands().await, 0);

    // Of two values one is new; and what cannot be compared always is.
    let two = json!({ "kelvin": has.kelvin, "iso": 400 });
    let auto_wb = json!({ "kelvin": has.kelvin, "autoWb": true });
    let iris = json!({ "apertureStep": 1 });
    for body in [two, auto_wb, iris] {
        let count = rig.relay.written();
        rig.call("PUT", path, body.clone()).await;
        let mut sent = rig.relay.writes.lock().unwrap()[count..].to_vec();
        for write in &mut sent {
            write.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        }
        assert_eq!(sent, [body], "sent whole");
    }

    // With the automatic not running every write goes to the camera.
    rig.set(json!({ "mode": "off" })).await;
    let count = rig.relay.written();
    rig.call("PUT", path, same).await;
    assert_eq!(rig.relay.written(), count + 1);
}

/// A rig with the automatic on, right after its first step from 4500 K.
async fn stepped(stuck: u32) -> Rig {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    *rig.relay.stuck.lock().unwrap() = stuck;
    rig.set(json!({ "mode": "auto" })).await;
    while rig.relay.written() == 0 {
        rig.run(1).await;
    }
    rig
}

/// The load reads the kelvin, the grader steps, the load writes what it has read.
#[tokio::test]
async fn a_write_of_a_value_the_grader_has_just_replaced_is_no_hand() {
    let rig = stepped(0).await;
    let now = rig.relay.kelvin();
    assert_ne!(now, Some(4500));
    let path = "/api/cameras/cam1/params";
    rig.call("PUT", path, json!({ "kelvin": 4500 })).await;
    assert_eq!(rig.hands().await, 0);
    assert_eq!(rig.relay.kelvin(), now, "the step stands");
    // Somebody who sees the step and takes it back by hand is slower than that.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    rig.call("PUT", path, json!({ "kelvin": 4500 })).await;
    assert_eq!(rig.relay.kelvin(), Some(4500));
}

/// The new value is seen only when the relay has answered.
#[tokio::test]
async fn a_slow_step_is_still_known_as_a_step() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    let slow = || std::thread::sleep(std::time::Duration::from_millis(2_100));
    *rig.relay.during.lock().unwrap() = Some(Box::new(slow));
    rig.set(json!({ "mode": "auto" })).await;
    while rig.relay.written() == 0 {
        rig.run(1).await;
    }
    let path = "/api/cameras/cam1/params";
    rig.call("PUT", path, json!({ "kelvin": 4500 })).await;
    assert_eq!(rig.hands().await, 0);
    assert_ne!(rig.relay.kelvin(), Some(4500), "the step stands");
}

/// Right after it is switched on the automatic takes over what it reads, so nothing would tell that a
/// write against an old reading was lost.
#[tokio::test]
async fn a_repeated_write_is_sent_while_the_automatic_still_learns() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.relay.turn_kelvin(5000);
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(1).await;
    let path = "/api/cameras/cam1/params";
    rig.call("PUT", path, json!({ "kelvin": 4500 })).await;
    assert_eq!(rig.relay.kelvin(), Some(4500));
    assert_eq!(rig.hands().await, 0);
}

#[tokio::test]
async fn a_write_of_the_value_the_camera_kept_against_a_step_is_no_hand() {
    let rig = stepped(1).await;
    assert_eq!(rig.relay.kelvin(), Some(4500), "the step was not taken");
    let path = "/api/cameras/cam1/params";
    tokio::time::sleep(std::time::Duration::from_millis(2_100)).await;
    rig.call("PUT", path, json!({ "kelvin": 4500 })).await;
    assert_eq!(rig.hands().await, 0);
}

/// The service reads a change at the camera's body only seconds later.
#[tokio::test]
async fn a_write_of_an_old_reading_does_not_undo_a_change_at_the_camera() {
    let mut rig = stepped(0).await;
    let read = rig.relay.kelvin();
    rig.relay.turn_kelvin(6000);
    let path = "/api/cameras/cam1/params";
    rig.call("PUT", path, json!({ "kelvin": read })).await;
    assert_eq!(rig.relay.kelvin(), Some(6000));
    rig.poll().await;
    rig.run(1).await;
    assert_eq!(rig.hands().await, 1);
}

#[tokio::test]
async fn a_change_made_right_before_it_was_switched_on_is_no_hand() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(1);
    // At the camera's body; the service's view still shows the old value.
    rig.relay.state.lock().unwrap().params.kelvin = Some(5000);
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(13).await;
    rig.poll().await;
    rig.run(2).await;
    assert_eq!(rig.hands().await, 0);
    // Later it is one, also before the first own step.
    assert_eq!(rig.relay.written(), 0);
    rig.relay.state.lock().unwrap().params.kelvin = Some(5600);
    rig.poll().await;
    rig.run(2).await;
    assert_eq!(rig.hands().await, 1);
}

#[tokio::test]
async fn it_goes_on_after_a_recalled_preset() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    let saved = rig.call("PUT", "/api/presets/A", Value::Null).await;
    assert_eq!(saved.0, 200, "{saved:?}");
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    assert!(rig.relay.written() > 0);
    let body = json!({ "cameras": ["cam1"], "confirmPgm": ["cam1"] });
    let answer = rig.call("POST", "/api/presets/A/recall", body).await;
    assert_eq!(answer.0, 200, "{answer:?}");
    let count = rig.relay.written();
    rig.run(60).await;
    assert!(rig.relay.written() > count);
}

#[tokio::test]
async fn a_restart_knows_its_own_write_and_sees_a_hand_from_the_time_it_was_down() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Grader::new(GradeStore::open(Some(dir.path().join("grade.json"))));
    let mut rig = Rig::new(4500, true, TALLY, open()).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    let count = rig.relay.written();
    assert!(count > 0);

    rig.state.grade = open();
    rig.state.previews.skin().restart("cam1", rig.now);
    rig.run(5).await;
    assert_eq!(rig.relay.written(), count, "a calm time comes first");
    rig.run(30).await;
    assert!(rig.relay.written() > count);
    assert!(rig.state.grade.store.camera("cam1").runs());

    rig.relay.state.lock().unwrap().params.kelvin = Some(3300);
    rig.poll().await;
    rig.state.grade = open();
    rig.run(1).await;
    // The routes still have the grader from before.
    let log = rig.state.grade.store.camera("cam1").log;
    assert!(log.iter().any(|l| l.event == GradeEvent::Hand), "{log:?}");
}

#[tokio::test]
async fn a_proposal_writes_nothing_until_it_is_pressed_and_can_be_taken_back() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(1);
    rig.set(json!({ "mode": "propose" })).await;
    rig.watched(12).await;
    assert_eq!(rig.relay.written(), 0);
    let report = rig.report().await;
    assert_eq!(report.status, GradeStatus::Proposal);
    assert!(report.proposal.iter().any(|c| c.key == "kelvin"));
    assert!(report.proposal.iter().any(|c| c.key == "saturation"));
    // Its numbers stand still while somebody reads them.
    rig.skin.color.hue = 113.0;
    rig.watched(3).await;
    assert_eq!(rig.report().await.proposal, report.proposal);

    assert_eq!(rig.press("apply", false).await, error("on-air"));
    rig.state.agg.set_tally(None);
    assert_eq!(rig.press("apply", false).await, error("maybe-on-air"));
    assert_eq!(rig.relay.written(), 0);
    let answer = rig.press("apply", true).await;
    assert_eq!(
        answer["log"].as_array().unwrap().last().unwrap()["event"],
        "applied"
    );
    assert_eq!(rig.relay.written(), 1);
    assert_eq!(rig.press("apply", true).await, error("nothing-to-do"));

    assert_eq!(rig.press("undo", false).await, error("maybe-on-air"));
    let answer = rig.press("undo", true).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert!(answer.get("undo").is_none(), "nothing left to undo");
    let state = rig.relay.state.lock().unwrap().clone();
    assert_eq!(state.params.kelvin, Some(4500));
    assert_eq!(state.color.unwrap().saturation, Some(1.0));
    assert_eq!(rig.press("undo", true).await, error("nothing-to-do"));
}

#[tokio::test]
async fn a_proposal_for_values_somebody_changed_is_not_written() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.set(json!({ "mode": "propose" })).await;
    rig.watched(12).await;
    rig.relay.state.lock().unwrap().params.kelvin = Some(5000);
    rig.poll().await;
    assert_eq!(rig.press("apply", false).await, error("nothing-to-do"));
    assert_eq!(rig.relay.written(), 0);
}

#[tokio::test]
async fn stop_switches_it_off_at_once_and_writes_the_look_only_when_confirmed() {
    let mut rig = Rig::new(5600, true, TALLY, Grader::default()).await;
    rig.in_program(1);
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    let count = rig.relay.written();
    assert_eq!(rig.press("stop", false).await, error("on-air"));
    assert_eq!(rig.report().await.mode, GradeMode::Off);
    rig.run(60).await;
    assert_eq!(rig.relay.written(), count, "it is off");
    let answer = rig.press("stop", true).await;
    assert!(answer.get("error").is_none(), "{answer}");
    let state = rig.relay.state.lock().unwrap().clone();
    assert_eq!(
        (state.params.kelvin, state.params.tint),
        (Some(4800), Some(0))
    );
    let color = state.color.unwrap();
    assert_eq!(color.saturation, Some(1.1));
    assert_eq!(color.gamma.unwrap().red, 0.008);
}

#[tokio::test]
async fn stop_brings_the_whole_look_back_also_when_the_last_reading_is_old() {
    let rig = Rig::new(4800, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.relay.turn_kelvin(6500);
    let answer = rig.press("stop", false).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert_eq!(rig.relay.kelvin(), Some(4800));
    // The log keeps to what is known to have changed.
    let last = rig.report().await.log.pop().unwrap();
    assert_eq!(last.event, GradeEvent::Restored);
    assert!(last.changes.iter().any(|c| c.key == "saturation"));
    assert!(last.changes.iter().all(|c| c.key != "kelvin"));

    // Without Blackmagic RAW it is the white balance alone.
    let rig = Rig::new(4800, false, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.relay.turn_kelvin(6500);
    rig.press("stop", false).await;
    assert_eq!(rig.relay.kelvin(), Some(4800));
    assert!(rig.relay.writes.lock().unwrap()[0]["color"].is_null());
}

#[tokio::test]
async fn a_look_the_camera_does_not_take_is_written_once_more_and_then_said() {
    for (stuck, kelvin) in [(1, 4800), (2, 6500)] {
        let rig = Rig::new(4800, true, TALLY, Grader::default()).await;
        rig.in_program(2);
        rig.relay.turn_kelvin(6500);
        *rig.relay.stuck.lock().unwrap() = stuck;
        let answer = rig.press("stop", false).await;
        assert_eq!(rig.relay.written(), 2);
        assert_eq!(rig.relay.kelvin(), Some(kelvin));
        let last = rig.state.grade.store.camera("cam1").log.pop().unwrap();
        if stuck == 1 {
            assert!(answer.get("error").is_none(), "{answer}");
            assert_eq!(last.event, GradeEvent::Restored);
        } else {
            assert_eq!(answer, error("not-written"));
            assert_eq!(last.event, GradeEvent::Failed);
            let what: Vec<_> = last.changes.iter().map(|c| c.key.as_str()).collect();
            assert_eq!(what, ["kelvin"], "only what is missing");
        }
    }
}

#[tokio::test]
async fn a_newer_press_in_the_answer_is_not_written_over() {
    let rig = Rig::new(5000, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    *rig.relay.newer.lock().unwrap() = Some(5600);
    let answer = rig.press("stop", false).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert_eq!((rig.relay.written(), rig.relay.kelvin()), (1, Some(5600)));
}

#[tokio::test]
async fn the_second_write_asks_about_the_program_again() {
    for (confirm, writes, on_air) in [(false, 1, Some(false)), (true, 2, Some(true))] {
        let rig = Rig::new(5000, true, TALLY, Grader::default()).await;
        rig.in_program(2);
        *rig.relay.stuck.lock().unwrap() = 1;
        // The operator cuts to this camera while the first one is written.
        let agg = rig.state.agg.clone();
        let cut = move || {
            agg.set_tally(Some(TallyState {
                pgm: 1,
                pvw: 0,
                obs_connected: true,
            }))
        };
        *rig.relay.during.lock().unwrap() = Some(Box::new(cut));
        let answer = rig.press("stop", confirm).await;
        assert_eq!(rig.relay.written(), writes);
        let last = rig.state.grade.store.camera("cam1").log.pop().unwrap();
        assert_eq!(last.on_air, on_air);
        if confirm {
            assert_eq!(last.event, GradeEvent::Restored, "{answer}");
        } else {
            assert_eq!(answer, error("not-written"));
            assert_eq!(last.event, GradeEvent::Failed);
        }
    }
}

#[tokio::test]
async fn a_stop_that_cannot_write_says_what_it_could_not() {
    let rig = Rig::new(4800, false, TALLY, Grader::default()).await;
    rig.in_program(2);
    *rig.relay.broken.lock().unwrap() = true;
    assert_eq!(rig.press("stop", false).await, error("not-written"));
    let last = rig.state.grade.store.camera("cam1").log.pop().unwrap();
    let what: Vec<_> = last.changes.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(what, ["kelvin", "tint"], "although both looked right");

    // A camera that reports nothing to go back from gets nothing.
    let count = rig.relay.written();
    rig.relay.state.lock().unwrap().params = Default::default();
    rig.poll().await;
    assert_eq!(rig.press("stop", false).await, error("no-values"));
    assert_eq!(rig.relay.written(), count);
}

#[tokio::test]
async fn undo_gives_every_old_value_back_also_when_the_last_reading_is_old() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(2);
    rig.set(json!({ "mode": "propose" })).await;
    rig.watched(12).await;
    let answer = rig.press("apply", false).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert_ne!(rig.relay.kelvin(), Some(4500));
    // Somebody turns it back by hand, the service sees that, and then turns it again.
    rig.relay.turn_kelvin(4500);
    rig.poll().await;
    rig.relay.turn_kelvin(6500);
    let answer = rig.press("undo", false).await;
    assert!(answer.get("error").is_none(), "{answer}");
    assert_eq!(rig.relay.kelvin(), Some(4500));
}

#[tokio::test]
async fn a_failed_write_is_said_and_tried_again_only_after_a_while() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    *rig.relay.broken.lock().unwrap() = true;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(40).await;
    assert_eq!(rig.relay.written(), 1);
    let report = rig.report().await;
    assert_eq!(report.status, GradeStatus::WriteFailed);
    assert_eq!(report.log.last().unwrap().event, GradeEvent::Failed);
    *rig.relay.broken.lock().unwrap() = false;
    rig.run(RETRY_MS / 1000).await;
    assert!(rig.relay.written() > 1);
    assert_ne!(rig.report().await.status, GradeStatus::WriteFailed);
}

#[tokio::test]
async fn pictures_are_wanted_only_for_an_automatic_camera_and_not_with_the_service_off() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    let previews = rig.state.previews.clone();
    let wants = |now: u64| (previews.demand("cam1", now), previews.demand("cam2", now));
    let nobody = (Demand::Nobody, Demand::Nobody);
    rig.run(3).await;
    assert_eq!(wants(rig.now), nobody, "off");
    rig.set(json!({ "mode": "propose" })).await;
    rig.run(3).await;
    assert_eq!(wants(rig.now), nobody, "nobody looks at the proposal");
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(3).await;
    assert_eq!(wants(rig.now), (Demand::Grader, Demand::Nobody));
    assert_eq!(wants(rig.now + GRADE_DEMAND_MS + 1), nobody);
    previews.viewer_seen(rig.now);
    assert_eq!(wants(rig.now), (Demand::Viewer, Demand::Viewer));

    rig.now += 60_000;
    rig.run(1).await;
    assert_eq!(wants(rig.now).0, Demand::Grader);
    let power = rig.state.agg.power();
    power
        .change(PowerState::Off, |_| power.apply_to_previews(&previews))
        .unwrap();
    assert_eq!(wants(rig.now), nobody);
    let count = rig.relay.written();
    rig.run(60).await;
    assert_eq!(rig.relay.written(), count);
    assert_eq!(rig.report().await.status, GradeStatus::ServiceOff);
}

/// A feed that delivers a frame every 20 ms, `left` times; how many were kept.
struct Feed {
    left: u32,
    kept: u32,
}

impl PreviewSource for Feed {
    fn name(&self) -> &str {
        "feed"
    }

    fn next_frame(
        &mut self,
        _timeout: std::time::Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        if self.left == 0 {
            anyhow::bail!("ended");
        }
        self.left -= 1;
        std::thread::sleep(std::time::Duration::from_millis(20));
        if !keep() {
            return Ok(None);
        }
        self.kept += 1;
        Ok(Some(RawFrame::new(64, 36, vec![90; 64 * 36 * 3])))
    }
}

#[test]
fn for_the_grader_alone_the_worker_keeps_one_picture_a_second() {
    let play = |snapshot: bool, viewer: bool, left: u32| {
        let store = PreviewStore::on_demand(10_000);
        store.grade_wants("cam1", wall_clock_ms());
        if viewer {
            store.viewer_seen(wall_clock_ms());
        }
        let cfg = PreviewConfig {
            snapshot,
            ..PreviewConfig::default()
        };
        let mut feed = Feed { left, kept: 0 };
        run_source(
            "cam1",
            &mut feed,
            &cfg,
            &store,
            &mut Decimator::new(cfg.fps),
            &mut RepeatGate::default(),
        );
        feed
    };
    // 2 seconds of a feed: at 0 and 0.9, perhaps at 1.8.
    let alone = play(false, false, 100).kept;
    assert!((2..=3).contains(&alone), "{alone}");
    assert!(play(false, true, 100).kept > alone);
    // Snapshot mode does not even ask in between: 3 captures take almost 2 seconds.
    let started = std::time::Instant::now();
    assert_eq!(play(true, false, 3).kept, 3);
    assert!(started.elapsed().as_millis() >= 1_800);
}

#[tokio::test]
async fn the_routes_refuse_with_a_word() {
    let mut rig = Rig::new(4500, false, TALLY, Grader::default()).await;
    rig.in_program(2);
    let grade = "/api/cameras/cam1/grade";
    for (method, path, body, answer) in [
        ("PUT", grade, json!({ "look": "nope" }), "unknown-look"),
        ("PUT", grade, json!({ "strength": 101 }), "malformed"),
        ("PUT", grade, json!({ "mode": "wild" }), "malformed"),
        (
            "PUT",
            "/api/cameras/cam2/grade",
            json!({ "mode": "auto" }),
            "no-preview",
        ),
        (
            "PUT",
            "/api/looks/A",
            json!({ "camera": "x" }),
            "unknown-camera",
        ),
        (
            "PUT",
            "/api/looks/A",
            json!({ "camera": "cam1" }),
            "no-reading",
        ),
        (
            "PUT",
            "/api/looks/natural",
            json!({ "camera": "cam1" }),
            "invalid-name",
        ),
        ("DELETE", "/api/looks/film-warm", json!({}), "unknown-look"),
    ] {
        let got = rig.call(method, path, body).await;
        assert_eq!(got, (200, error(answer)), "{method} {path}");
    }
    let x = rig.call("GET", "/api/cameras/x/grade", Value::Null).await;
    assert_eq!(x.0, 404);
    let y = format!("{grade}/explode");
    assert_eq!(rig.call("POST", &y, json!({})).await.0, 404);
    assert_eq!(rig.report().await.mode, GradeMode::Off, "nothing changed");

    // A look from this camera's picture: its corrector does not act, so neutral wheels are kept.
    rig.set(json!({ "mode": "propose" })).await;
    rig.now = wall_clock_ms() - 8_000;
    rig.watched(7).await;
    let path = "/api/looks/Ve%C4%8Der";
    let (_, looks) = rig.call("PUT", path, json!({ "camera": "cam1" })).await;
    assert_eq!(looks["looks"][3]["name"], "Večer", "{looks}");
    let look = rig.state.grade.store.doc().look("Večer").unwrap();
    assert_eq!((look.balance.kelvin, look.skin), (4500, rig.skin));
    rig.set(json!({ "look": "Večer" })).await;
    let gone = rig.call("DELETE", path, json!({})).await;
    assert_eq!(gone, (200, error("in-use")));
    // The camera whose panel deletes it goes over to the default look.
    let gone = rig
        .call("DELETE", path, json!({ "camera": "cam1" }))
        .await
        .1;
    assert_eq!(gone["looks"].as_array().unwrap().len(), 3, "{gone}");
    let report = rig.report().await;
    assert_eq!(
        (report.mode, report.look.as_str()),
        (GradeMode::Propose, "film-warm")
    );
}

/// shading#86: every camera gets a saved look, so what only the matched camera needs is taken off;
/// its wheels only while they act.
#[tokio::test]
async fn a_look_saved_on_a_matched_camera_is_without_its_own_part() {
    for raw in [true, false] {
        let mut rig = Rig::new(4500, raw, TALLY, Grader::default()).await;
        let mut offset = Offset::between(&camera_values(4500), &camera_values(4000)).unwrap();
        offset.wheels.set("gain.red", 0.05);
        offset.saturation = 1.2;
        let expected = 1e6 / (1e6 / 4500.0 - offset.mired);
        let matched = Match {
            reference: "cam2".into(),
            saved_ms: 1,
            expected: ChartError {
                mean: 1.0,
                worst: 2.0,
            },
            offset,
        };
        let one = CameraChart {
            matched: Some(matched),
            before: None,
        };
        rig.state
            .chart
            .change(|doc| drop(doc.cameras.insert("cam1".into(), one)))
            .unwrap();
        rig.set(json!({ "mode": "propose" })).await;
        rig.now = wall_clock_ms() - 8_000;
        rig.watched(7).await;
        let body = json!({ "camera": "cam1" });
        rig.call("PUT", "/api/looks/A", body).await;
        let look = rig.state.grade.store.doc().look("A").unwrap();
        assert!((look.balance.kelvin as f64 - expected).abs() <= 50.0);
        let has = rig.relay.state.lock().unwrap().color;
        let red = has.unwrap().gain.unwrap().red;
        let (gain, saturation) = (
            look.corrector.get("gain.red").unwrap(),
            look.corrector.get("saturation").unwrap(),
        );
        if raw {
            assert!((gain - (red - 0.05)).abs() < 1e-6 && saturation < 0.95);
        } else {
            assert_eq!((gain, saturation), (1.0, 1.0));
        }
    }
}

#[test]
fn a_cut_to_the_camera_while_a_write_is_prepared_stops_it() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(cut_while_writing());
}

async fn cut_while_writing() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    // A person's press without a confirmation: the settings file is being written when the cut comes.
    rig.in_program(2);
    rig.set(json!({ "mode": "propose" })).await;
    rig.watched(12).await;
    let (press, now) = (Default::default(), rig.now);
    let done = rig
        .cut_during(apply(&rig.state, &rig.cam, &press, now))
        .await;
    assert_eq!(done, Err(GradeRefusal::OnAir));
    assert_eq!(rig.relay.written(), 0);
    assert!(rig.report().await.undo.is_empty(), "nothing to take back");

    // Automatic's own full step.
    rig.set(json!({ "mode": "auto" })).await;
    for _ in 0..14 {
        rig.in_program(2);
        rig.now += 1_000;
        rig.see();
        rig.cut_during(tick(&rig.state, &rig.cam, rig.now)).await;
    }
    assert_eq!(rig.relay.written(), 0);
    rig.in_program(2);
    rig.run(3).await;
    assert_eq!(rig.relay.written(), 1, "it was ready to go");
}

#[tokio::test]
async fn a_press_writes_only_the_proposal_that_was_on_the_screen() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.in_program(1);
    rig.set(json!({ "mode": "propose" })).await;
    rig.watched(12).await;
    let shown = rig.report().await.proposal;
    let body = json!({ "confirm": true, "proposal": shown });
    // While the question waited, the light changed.
    rig.skin.color.saturation = 0.17;
    rig.watched(45).await;
    assert_ne!(rig.report().await.proposal, shown);
    let path = "/api/cameras/cam1/grade/apply";
    let answer = rig.call("POST", path, body).await.1;
    assert_eq!(answer, error("nothing-to-do"));
    assert_eq!(rig.relay.written(), 0);
    let shown = rig.report().await.proposal;
    let body = json!({ "confirm": true, "proposal": shown });
    let answer = rig.call("POST", path, body).await.1;
    // It measures again; it does not say that it corrects by itself.
    assert_eq!(answer["status"], "measuring");
    rig.watched(3).await;
    assert_eq!(rig.report().await.status, GradeStatus::Measuring);
}

#[tokio::test]
async fn off_counts_even_when_the_file_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grade.json");
    let grader = Grader::new(GradeStore::open(Some(path.clone())));
    let mut rig = Rig::new(4500, true, TALLY, grader).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(30).await;
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let url = "/api/cameras/cam1/grade";
    let answer = rig.call("PUT", url, json!({ "mode": "off" })).await;
    assert_eq!(answer, (500, error("write")));
    assert_eq!(rig.report().await.mode, GradeMode::Off);
    let count = rig.relay.written();
    rig.run(60).await;
    assert_eq!(rig.relay.written(), count);
}

#[tokio::test]
async fn the_proposal_a_panel_sends_back_is_known_at_every_strength() {
    for strength in (5..=100).step_by(5) {
        let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
        rig.in_program(2);
        let body = json!({ "mode": "propose", "strength": strength });
        rig.set(body).await;
        rig.watched(12).await;
        // As a browser does it: read, written again, and read by the service.
        let path = "/api/cameras/cam1/grade";
        let shown = rig.call("GET", path, Value::Null).await.1["proposal"].clone();
        assert!(!shown.as_array().unwrap().is_empty());
        let body = json!({ "proposal": shown });
        let answer = rig.call("POST", &format!("{path}/apply"), body).await.1;
        assert!(answer.get("error").is_none(), "{strength}: {answer}");
        assert_eq!(rig.relay.written(), 1);
    }
}

/// The saturation the camera has.
fn knob(rig: &Rig) -> f64 {
    let color = rig.relay.state.lock().unwrap().color;
    color.unwrap().saturation.unwrap()
}

/// Somebody turns the saturation at the camera.
async fn turn_knob(rig: &Rig, to: f64) {
    if let Some(c) = rig.relay.state.lock().unwrap().color.as_mut() {
        c.saturation = Some(to);
    }
    rig.poll().await;
}

/// shading#129: the steps against a much too strong skin come one a second, and none of them is
/// taken for a hand's.
#[tokio::test]
async fn it_takes_a_strong_colour_back_each_second_only_off_program() {
    let mut rig = Rig::new(4800, true, TALLY, Grader::default()).await;
    turn_knob(&rig, 1.359).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.skin = SkinReading {
        brightness: 0.18,
        ..skin(119.0, 0.44)
    };
    // Program 0 is a scene that is not one camera: this one may be in it.
    for (pgm, pvw) in [(1, 2), (0, 0), (2, 1)] {
        rig.state.agg.set_tally(Some(TallyState {
            pgm,
            pvw,
            obs_connected: true,
        }));
        rig.run(29).await;
        assert_eq!(rig.relay.written(), 0, "program {pgm}, preview {pvw}");
    }
    rig.in_program(2);
    for _ in 0..34 {
        rig.run(1).await;
        rig.poll().await;
    }
    let low = knob(&rig);
    assert!((0.85..=1.0).contains(&low), "{low}");
    assert!(rig.relay.written() >= 24);
    assert_eq!(rig.hands().await, 0);
}

/// 1.0 set by hand on cam5 went back to 1.395 in one step (27.12.2026, 11:05).
#[tokio::test]
async fn a_saturation_set_by_hand_is_the_most_there_is_until_a_look_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grade.json");
    let grader = Grader::new(GradeStore::open(Some(path.clone())));
    let mut rig = Rig::new(4700, true, TALLY, grader).await;
    rig.in_program(2);
    if let Some(gamma) = &mut rig
        .relay
        .state
        .lock()
        .unwrap()
        .color
        .as_mut()
        .unwrap()
        .gamma
    {
        gamma.luma = 0.145;
    }
    turn_knob(&rig, 1.13).await;
    rig.skin = SkinReading {
        brightness: 0.62,
        ..skin(124.1, 0.18)
    };
    rig.set(json!({ "mode": "auto", "look": "live" })).await;
    rig.run(30).await;
    turn_knob(&rig, 1.0).await;
    rig.run(300).await;
    assert_eq!((knob(&rig), rig.hands().await), (1.0, 1));
    // Another value by hand, somebody walking away and a restart change nothing about it.
    rig.relay.turn_kelvin(4750);
    rig.poll().await;
    rig.run(100).await;
    rig.now += 60_000;
    rig.run(100).await;
    assert_eq!((knob(&rig), rig.hands().await), (1.0, 2));
    rig.state.grade = Grader::new(GradeStore::open(Some(path)));
    rig.run(100).await;
    assert_eq!(knob(&rig), 1.0);
    // The look chosen again counts whole.
    let put = serde_json::from_value(json!({ "look": "live" })).unwrap();
    bkshading::grade::run::set(&rig.state, &rig.cam, put, "test", rig.now)
        .await
        .unwrap();
    rig.run(300).await;
    let own = knob(&rig);
    assert!((own - 1.14).abs() < 0.002, "{own}");
}

/// A camera with the skin, the brightness and the saturation (1.14) of "live", and automatic on.
async fn at_its_own() -> Rig {
    let mut rig = Rig::new(4700, true, TALLY, Grader::default()).await;
    let look = live();
    rig.skin = look.skin;
    if let Some(c) = rig.relay.state.lock().unwrap().color.as_mut() {
        c.gamma.as_mut().unwrap().luma = look.corrector.get(GAMMA_LUMA).unwrap();
        c.lift.as_mut().unwrap().luma = look.corrector.get(LIFT_LUMA).unwrap();
    }
    turn_knob(&rig, 1.14).await;
    rig.set(json!({ "mode": "auto", "look": "live" })).await;
    rig
}

#[tokio::test]
async fn a_hand_may_go_back_to_what_the_grader_wrote_last() {
    let mut rig = at_its_own().await;
    turn_knob(&rig, 1.12).await;
    rig.run(300).await;
    assert_eq!(knob(&rig), 1.14);
    turn_knob(&rig, 1.0).await;
    rig.run(60).await;
    turn_knob(&rig, 1.14).await;
    rig.run(300).await;
    assert_eq!((knob(&rig), rig.hands().await), (1.14, 2));
}

#[tokio::test]
async fn a_hand_on_the_saturation_counts_also_around_the_moment_it_is_switched_on() {
    let mut rig = at_its_own().await;
    rig.run(60).await;
    turn_knob(&rig, 1.0).await;
    rig.run(30).await;
    // More than that hand's, while it was off.
    rig.set(json!({ "mode": "off" })).await;
    turn_knob(&rig, 1.1).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(300).await;
    assert_eq!(knob(&rig), 1.1);
    // While it still takes everything over.
    rig.set(json!({ "mode": "off" })).await;
    rig.set(json!({ "mode": "auto" })).await;
    rig.run(3).await;
    turn_knob(&rig, 1.02).await;
    rig.run(300).await;
    assert_eq!(knob(&rig), 1.02);
}

#[tokio::test]
async fn a_hand_seen_in_the_answer_to_an_own_step_is_a_hand() {
    let mut rig = at_its_own().await;
    while rig.relay.written() < 1 {
        rig.run(1).await;
    }
    let camera = rig.relay.state.clone();
    *rig.relay.during.lock().unwrap() = Some(Box::new(move || {
        camera.lock().unwrap().color.as_mut().unwrap().saturation = Some(1.0);
    }));
    let count = rig.relay.written();
    while rig.relay.written() == count {
        rig.run(1).await;
    }
    assert_eq!((knob(&rig), rig.hands().await), (1.0, 1));
}

#[tokio::test]
async fn another_strength_a_saved_look_and_a_stop_forget_the_saturation_of_a_hand() {
    let mut rig = at_its_own().await;
    rig.run(120).await;
    let most = |rig: &Rig| rig.state.grade.store.camera("cam1").saturation;
    for (what, to) in [("strength", 1.0), ("look", 1.02), ("stop", 1.04)] {
        turn_knob(&rig, to).await;
        rig.run(2).await;
        assert_eq!(most(&rig), Some(to), "{what}");
        match what {
            "strength" => rig.set(json!({ "strength": 90 })).await,
            "look" => {
                rig.now = wall_clock_ms() - 8_000;
                rig.watched(7).await;
                let body = json!({ "camera": "cam1" });
                let (status, v) = rig.call("PUT", "/api/looks/A", body).await;
                assert!(status == 200 && v.get("error").is_none(), "{v}");
            }
            _ => {
                let v = rig.press("stop", false).await;
                assert!(v.get("error").is_none(), "{v}");
            }
        }
        assert_eq!(most(&rig), None, "{what}");
    }
}

/// Runs `seconds` one by one and says in which of them the camera was written to.
async fn seconds_with_a_write(rig: &mut Rig, seconds: u64) -> Vec<u64> {
    let mut out = Vec::new();
    for second in 1..=seconds {
        let count = rig.relay.written();
        rig.run(1).await;
        rig.poll().await;
        if rig.relay.written() > count {
            out.push(second);
        }
    }
    out
}

/// The owner, 27.12.2026: a camera that is in program for long may be corrected once in a while.
#[tokio::test]
async fn in_program_it_corrects_only_now_and_then_a_little() {
    let strong_in_the_dark = SkinReading {
        brightness: 0.18,
        ..skin(119.0, 0.44)
    };
    for (what, seen, pgm, pvw) in [
        ("a wrong white", skin(112.0, 0.10), 1, 2),
        ("a strong skin", strong_in_the_dark, 1, 2),
        ("in preview", strong_in_the_dark, 2, 1),
    ] {
        let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
        turn_knob(&rig, 1.359).await;
        rig.state.agg.set_tally(Some(TallyState {
            pgm,
            pvw,
            obs_connected: true,
        }));
        rig.set(json!({ "mode": "auto" })).await;
        rig.skin = seen;
        let writes = seconds_with_a_write(&mut rig, 300).await;
        assert!(writes[0] > 30, "{what}: {writes:?}");
        // Each correction: at most ten steps, one a second, then half a minute of quiet.
        let mut corrections = vec![vec![writes[0]]];
        for pair in writes.windows(2) {
            if pair[1] - pair[0] > 1 {
                assert!(pair[1] - pair[0] >= 30, "{what}: {writes:?}");
                corrections.push(Vec::new());
            }
            corrections.last_mut().unwrap().push(pair[1]);
        }
        assert!(corrections.len() > 1, "{what}: {writes:?}");
        assert!(corrections.iter().all(|c| c.len() <= 10), "{writes:?}");
        assert_eq!(rig.hands().await, 0, "{what}");
        for c in rig.report().await.log.iter().flat_map(|l| &l.changes) {
            let (size, most) = match c.key.as_str() {
                "kelvin" => ((1e6 / c.to - 1e6 / c.from).abs(), 3.4),
                "tint" => ((c.to - c.from).abs(), 2.0),
                "saturation" => ((c.to - c.from).abs(), 0.015),
                "gamma.luma" => ((c.to - c.from).abs(), 0.008),
                "contrast.adjust" => ((c.to - c.from).abs(), 0.01),
                _ => ((c.to - c.from).abs(), 0.004),
            };
            assert!(size <= most + 1e-9, "{what}: {c:?}");
        }
    }
}

#[tokio::test]
async fn a_cut_stops_the_correction_in_program_and_the_wait_begins_again() {
    let mut rig = Rig::new(4800, true, TALLY, Grader::default()).await;
    turn_knob(&rig, 1.359).await;
    rig.in_program(1);
    rig.set(json!({ "mode": "auto" })).await;
    rig.skin = SkinReading {
        brightness: 0.18,
        ..skin(119.0, 0.44)
    };
    let writes = seconds_with_a_write(&mut rig, 35).await;
    assert!((1..10).contains(&writes.len()), "{writes:?}");
    // From program into preview, and back.
    for (pgm, pvw) in [(2, 1), (1, 2)] {
        rig.state.agg.set_tally(Some(TallyState {
            pgm,
            pvw,
            obs_connected: true,
        }));
        let writes = seconds_with_a_write(&mut rig, 34).await;
        assert!(writes[0] > 30, "{writes:?}");
    }
    // Nobody knows where it is.
    rig.in_program(0);
    let writes = seconds_with_a_write(&mut rig, 120).await;
    assert!(writes.is_empty(), "{writes:?}");
}

/// Companion's variable `live`: what it answers, `None` = an error.
async fn companion(says: Arc<Mutex<Option<&'static str>>>) -> String {
    use axum::routing::get;
    let path = "/api/custom-variable/live/value";
    let answer = move || async move {
        let says = *says.lock().unwrap();
        says.ok_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
    };
    let app = axum::Router::new().route(path, get(answer));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}{path}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

/// The owner, 27.12.2026: a camera that is shown is spared only while the venue is live.
#[tokio::test]
async fn with_nobody_watching_it_corrects_in_program_too() {
    let says = Arc::new(Mutex::new(None));
    let url = companion(says.clone()).await;
    let extra = format!("{TALLY}[venue]\nlive_url = \"{url}\"\n");
    let mut rig = Rig::new(4500, true, &extra, Grader::default()).await;
    let url = rig.state.config.venue.poll_url().unwrap().to_string();
    let (venue, power) = (rig.state.grade.venue.clone(), rig.state.agg.power().clone());
    let often = std::time::Duration::from_millis(10);
    tokio::spawn(bkshading::grade::venue::follow(venue, url, often, power));
    let asked = || tokio::time::sleep(std::time::Duration::from_millis(300));
    rig.in_program(1);
    rig.set(json!({ "mode": "auto" })).await;

    // No answer yet, live, and a word nobody knows: it holds (in all less than its half minute).
    for word in [None, Some("1"), Some("undefined")] {
        *says.lock().unwrap() = word;
        asked().await;
        rig.run(9).await;
        assert_eq!(rig.relay.written(), 0, "{word:?}");
    }
    *says.lock().unwrap() = Some("0\n");
    asked().await;
    rig.run(12).await;
    let count = rig.relay.written();
    assert!(count > 0);
    let first = rig.relay.writes.lock().unwrap()[0].clone();
    assert_eq!(first["kelvin"], 4600, "still a small step");
    // Companion is gone: the last value counts.
    *says.lock().unwrap() = None;
    asked().await;
    rig.run(12).await;
    let more = rig.relay.written();
    assert!(more > count);
    *says.lock().unwrap() = Some("1");
    asked().await;
    rig.run(12).await;
    assert_eq!(rig.relay.written(), more);
}
