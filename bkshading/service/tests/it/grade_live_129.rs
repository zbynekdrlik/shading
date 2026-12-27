//! shading#129: while the venue is live the automatic writes nothing to any camera, whatever happens
//! before it. Every scene is played with the camera in program, in preview and not shown.

use std::sync::{Arc, Mutex};

use bkshading::grade::run::Grader;
use bkshading::grade::store::GradeStore;
use bkshading_proto::grade::{GradeLogLine, GradeStatus};
use bkshading_proto::rig::PowerState;
use bkshading_proto::skin::SkinReading;
use serde_json::json;

use crate::grade_run_90::{knob, skin, Relay, Rig, TALLY};

/// Companion's variable `live`: what it answers, `None` = an error.
pub async fn companion(says: Arc<Mutex<Option<&'static str>>>) -> String {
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

/// The three places of camera 1: its name, what is in program and what in preview.
const PLACES: [(&str, u64, u64); 3] = [("program", 1, 2), ("preview", 2, 1), ("not shown", 2, 3)];

/// Camera 1 on "live" with the automatic on and all its values off the look, at a venue whose
/// Companion can be asked.
struct Show {
    rig: Rig,
    says: Arc<Mutex<Option<&'static str>>>,
    file: std::path::PathBuf,
}

impl Show {
    async fn open(pgm: u64, pvw: u64) -> Show {
        let says = Arc::new(Mutex::new(Some("1")));
        let url = companion(says.clone()).await;
        let extra = format!("{TALLY}[venue]\nlive_url = \"{url}\"\n");
        let rig = Rig::new(4500, true, &extra, Grader::default()).await;
        let file = rig._dir.path().join("grade.json");
        let mut show = Show { rig, says, file };
        show.rig.on_the_switcher(pgm, pvw);
        show.start();
        let put = json!({ "mode": "auto", "look": "live" });
        let put = serde_json::from_value(put).unwrap();
        bkshading::grade::run::set(&show.rig.state, &show.rig.cam, put, "test", show.rig.now)
            .await
            .unwrap();
        show
    }

    /// The service starts, with what the last one left in the file.
    fn start(&mut self) {
        let rig = &mut self.rig;
        rig.state.grade = Grader::new(GradeStore::open(Some(self.file.clone())));
        let url = rig.state.config.venue.poll_url().unwrap().to_string();
        let (venue, power) = (rig.state.grade.venue.clone(), rig.state.agg.power().clone());
        let often = std::time::Duration::from_millis(10);
        tokio::spawn(bkshading::grade::venue::follow(venue, url, often, power));
    }

    /// Companion answers `word` from now on, `None` = an error.
    async fn companion_says(&self, word: Option<&'static str>) {
        *self.says.lock().unwrap() = word;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }

    /// Runs `seconds` with the pump's polls and gives the writes of that time.
    async fn run(&mut self, seconds: u64) -> usize {
        let before = self.rig.relay.written();
        for _ in 0..seconds {
            self.rig.run(1).await;
            self.rig.poll().await;
        }
        self.rig.relay.written() - before
    }

    fn log(&self) -> Vec<GradeLogLine> {
        self.rig.state.grade.store.camera("cam1").log
    }

    /// Live ends: from what the camera has it goes on in small steps.
    async fn live_ends(&mut self, what: &str) {
        self.companion_says(Some("0")).await;
        self.rig.nobody = false;
        // The strength of the look, turned to the blue side.
        self.rig.skin = SkinReading {
            brightness: 0.62,
            ..skin(112.0, 0.10)
        };
        let from = self.log().len();
        assert!(self.run(60).await > 0, "{what}: nothing after live");
        let steps = &self.log()[from..];
        let changes: Vec<_> = steps.iter().flat_map(|l| l.changes.clone()).collect();
        assert!(!changes.is_empty(), "{what}");
        for c in changes {
            let most = match c.key.as_str() {
                "kelvin" => 100.0,
                "tint" => 2.0,
                "gamma.luma" => 0.02,
                "saturation" => 0.015,
                "contrast.adjust" => 0.01,
                "contrast.pivot" => 0.05,
                _ => 0.004,
            };
            assert!((c.to - c.from).abs() <= most + 1e-9, "{what}: {c:?}");
        }
    }
}

/// Plays `scene` while live, with the camera at each place. Nothing may be written to it. When live
/// ends, the automatic works: only the lock kept it from it.
async fn while_live(scene: impl AsyncFn(&mut Show, &str)) {
    for (place, pgm, pvw) in PLACES {
        let mut show = Show::open(pgm, pvw).await;
        show.run(20).await;
        assert_eq!(show.rig.says(), GradeStatus::Locked, "{place}");
        scene(&mut show, place).await;
        show.run(20).await;
        assert_eq!(
            show.rig.relay.written(),
            0,
            "{place}: written to while live"
        );
        show.live_ends(place).await;
    }
}

#[tokio::test]
async fn while_live_a_red_face_in_the_shadow_changes_nothing() {
    while_live(async |show, place| {
        // Readable, and too dark for it.
        for brightness in [0.30, 0.15] {
            show.rig.skin = SkinReading {
                brightness,
                ..skin(119.0, 0.33)
            };
            show.run(60).await;
        }
        assert_eq!(show.rig.says(), GradeStatus::TooDark, "{place}");
    })
    .await;
}

#[tokio::test]
async fn while_live_a_pale_face_in_strong_light_changes_nothing() {
    while_live(async |show, place| {
        show.rig.skin = SkinReading {
            brightness: 0.85,
            ..skin(124.0, 0.10)
        };
        show.run(60).await;
        assert_eq!(show.rig.says(), GradeStatus::Locked, "{place}");
    })
    .await;
}

#[tokio::test]
async fn while_live_a_coloured_light_changes_nothing() {
    while_live(async |show, place| {
        show.rig.skin = skin(330.0, 0.6);
        show.run(60).await;
        assert_eq!(show.rig.says(), GradeStatus::ColouredLight, "{place}");
    })
    .await;
}

#[tokio::test]
async fn while_live_a_picture_without_a_face_changes_nothing() {
    while_live(async |show, place| {
        show.rig.nobody = true;
        show.run(60).await;
        assert_eq!(show.rig.says(), GradeStatus::NoFace, "{place}");
    })
    .await;
}

#[tokio::test]
async fn while_live_a_cut_changes_nothing() {
    while_live(async |show, _| {
        for (_, pgm, pvw) in PLACES.into_iter().chain([("a scene", 0, 0)]).chain(PLACES) {
            show.rig.on_the_switcher(pgm, pvw);
            show.run(15).await;
        }
        show.rig.state.agg.set_tally(None);
        show.run(15).await;
    })
    .await;
}

#[tokio::test]
async fn a_restart_of_the_service_while_live_changes_nothing() {
    while_live(async |show, _| {
        // Until Companion's first answer nobody knows, and that is live too.
        show.companion_says(None).await;
        show.start();
        show.run(60).await;
        show.companion_says(Some("1")).await;
        show.run(60).await;
    })
    .await;
}

#[tokio::test]
async fn a_hand_while_live_simply_stays_and_the_automatic_starts_from_it() {
    for (place, pgm, pvw) in PLACES {
        let mut show = Show::open(pgm, pvw).await;
        show.run(20).await;
        let camera = |show: &Show| {
            let s = show.rig.relay.state.lock().unwrap();
            (s.params.kelvin, s.params.tint, s.color)
        };
        {
            let mut s = show.rig.relay.state.lock().unwrap();
            (s.params.kelvin, s.params.tint) = (Some(5600), Some(6));
            let c = s.color.as_mut().unwrap();
            c.saturation = Some(0.95);
            c.contrast.as_mut().unwrap().adjust = 1.1;
            c.lift.as_mut().unwrap().luma = -0.02;
        }
        let set = camera(&show);
        assert_eq!(show.run(120).await, 0, "{place}");
        assert_eq!(camera(&show), set, "{place}");
        let from = show.log().len();
        show.live_ends(place).await;
        let log = show.log();
        let mut steps = log[from..].iter().flat_map(|l| &l.changes);
        let first = steps.find(|c| c.key == "kelvin").unwrap();
        assert_eq!(first.from, 5600.0, "{place}");
        assert_eq!(knob(&show.rig), 0.95, "{place}: a hand's saturation");
    }
}

/// The common white is written without a face: that way is locked too.
#[tokio::test]
async fn while_live_two_cameras_do_not_go_to_their_common_white() {
    let (second, address) = Relay::serve(5600, true).await;
    let says = Arc::new(Mutex::new(Some("1")));
    let url = companion(says).await;
    let extra = format!("{TALLY}[venue]\nlive_url = \"{url}\"\n");
    let beside = format!("{address}\"\nndi_preview = \"Y");
    let mut rig = Rig::build(&beside, 4000, true, &extra, Grader::default()).await;
    rig.on_the_switcher(3, 0);
    rig.auto_on_both().await;
    let other = rig.skin;
    rig.run_both(60, other).await;
    assert_eq!((rig.relay.written(), second.written()), (0, 0));
    // The same without a venue in the configuration.
    let mut rig = Rig::beside(&address, 4000).await;
    rig.on_the_switcher(3, 0);
    rig.auto_on_both().await;
    rig.run_both(60, other).await;
    assert!(rig.relay.written() > 0 && second.written() > 0);
}

/// An old "0" says nothing after a time in which nobody asked.
#[tokio::test]
async fn after_the_service_was_off_it_is_live_until_companion_answers() {
    let show = Show::open(2, 3).await;
    show.companion_says(Some("0")).await;
    assert!(!show.rig.state.grade.venue.is_live());
    let power = show.rig.state.agg.power().clone();
    assert!(power.change(PowerState::Off, |_| ()).is_ok());
    show.companion_says(None).await;
    assert!(power.change(PowerState::On, |_| ()).is_ok());
    assert!(show.rig.state.grade.venue.is_live());
    show.companion_says(Some("0")).await;
    assert!(!show.rig.state.grade.venue.is_live());
}

#[tokio::test]
async fn live_begins_in_the_middle_of_a_correction_and_stops_it() {
    for (place, pgm, pvw) in PLACES {
        let mut show = Show::open(pgm, pvw).await;
        show.companion_says(Some("0\n")).await;
        // With nobody watching the place of a camera does not matter.
        while show.rig.relay.written() < 3 {
            show.run(1).await;
        }
        // Companion is gone: the last value counts.
        show.companion_says(None).await;
        assert!(show.run(12).await > 0, "{place}");
        // Anything but 0 is live.
        for word in ["1", "undefined"] {
            show.companion_says(Some(word)).await;
            assert_eq!(show.run(60).await, 0, "{place}: {word}");
            assert_eq!(show.rig.says(), GradeStatus::Locked, "{place}");
        }
        show.live_ends(place).await;
    }
}

/// Without `[venue]` nobody says whether it is live: a camera that is, or may be, shown is held.
#[tokio::test]
async fn without_a_venue_in_the_config_only_a_camera_that_is_not_shown_is_written_to() {
    let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    rig.set(json!({ "mode": "auto" })).await;
    for (pgm, pvw) in [(1, 2), (2, 1), (0, 0)] {
        rig.on_the_switcher(pgm, pvw);
        rig.run(300).await;
        assert_eq!(rig.relay.written(), 0, "program {pgm}, preview {pvw}");
    }
    rig.on_the_switcher(2, 3);
    rig.run(30).await;
    assert!(rig.relay.written() > 0);
}
