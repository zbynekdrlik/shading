//! shading#130: the exposure ride in the service, against the fake relay: it alone writes while the
//! venue is live, only the wheel and its saturation, and a hand on the wheel ends it.

use std::sync::{Arc, Mutex};

use bkshading::grade::ride_run;
use bkshading::grade::run::{tick, Grader};
use bkshading::grade::store::GradeStore;
use bkshading::preview::store::{Demand, GRADE_DEMAND_MS};
use bkshading_proto::color::{ColorSet, WheelSet};
use bkshading_proto::grade::{GradeEvent, GradeMode, RideState};
use bkshading_proto::skin::SkinReading;
use bkshading_proto::wire::SetRequest;
use serde_json::{json, Value};

use crate::grade_live_129::companion;
use crate::grade_run_90::{skin, Rig, TALLY};

/// The light on the face with the wheel at 0: right for the look `live`, and in the shadow.
const LIGHT: f64 = 0.54;
const SHADOW: f64 = 0.30;

struct Stage {
    rig: Rig,
    dir: tempfile::TempDir,
    /// The light on the face with the wheel at 0; `None` = nobody there.
    bare: Option<f64>,
    /// The wheel at each look: a picture shows it 600 ms later.
    had: Vec<f64>,
}

impl Stage {
    async fn open(extra: &str, put: Value) -> Stage {
        let dir = tempfile::tempdir().unwrap();
        let grader = Grader::new(GradeStore::open(Some(dir.path().join("grade.json"))));
        let rig = Rig::new(4500, true, &format!("{TALLY}{extra}"), grader).await;
        let stage = Stage {
            rig,
            dir,
            bare: Some(LIGHT),
            had: Vec::new(),
        };
        stage.put(put).await;
        stage
    }

    /// At a venue that says it is live.
    async fn live(put: Value) -> Stage {
        let url = companion(Arc::new(Mutex::new(Some("1")))).await;
        let stage = Stage::open(&format!("[venue]\nlive_url = \"{url}\"\n"), put).await;
        let state = &stage.rig.state;
        let (venue, power) = (state.grade.venue.clone(), state.agg.power().clone());
        let often = std::time::Duration::from_millis(10);
        tokio::spawn(bkshading::grade::venue::follow(venue, url, often, power));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        stage
    }

    async fn put(&self, body: Value) {
        let (state, cam) = (&self.rig.state, &self.rig.cam);
        let put = serde_json::from_value(body).unwrap();
        bkshading::grade::run::set(state, cam, put, "test", self.rig.now)
            .await
            .unwrap();
    }

    /// Three pictures and ten looks of the ride in a second, and one of the automatic.
    async fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            for i in 0..10 {
                self.rig.now += 100;
                self.had.push(self.wheel());
                if i % 3 == 0 {
                    let shows = self.had[self.had.len().saturating_sub(7)];
                    let light = self.bare.map(|b| b + 0.9 * shows);
                    let skins = self.rig.state.previews.skin();
                    skins.lit("cam1", self.rig.now, || light);
                }
                ride_run::tick(&self.rig.state, &self.rig.cam, self.rig.now).await;
            }
            self.rig.see();
            tick(&self.rig.state, &self.rig.cam, self.rig.now).await;
            self.rig.poll().await;
        }
    }

    fn wheel(&self) -> f64 {
        let state = self.rig.relay.state.lock().unwrap();
        state.color.as_ref().unwrap().gamma.unwrap().luma
    }

    fn turn(&self, luma: f64) {
        let mut state = self.rig.relay.state.lock().unwrap();
        let gamma = &mut state.color.as_mut().unwrap().gamma;
        gamma.as_mut().unwrap().luma = luma;
    }

    fn ride(&self) -> Option<RideState> {
        bkshading::grade::run::report(&self.rig.state, "cam1", self.rig.now).ride
    }

    fn hands(&self) -> usize {
        let log = self.rig.state.grade.store.camera("cam1").log;
        log.iter().filter(|l| l.event == GradeEvent::Hand).count()
    }

    /// Everything that was written, as `key` or `color.key.part`.
    fn keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for write in self.rig.relay.writes.lock().unwrap().iter() {
            walk("", write, &mut out);
        }
        out.sort();
        out.dedup();
        out
    }
}

fn walk(path: &str, v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (key, v) in o {
                walk(&format!("{path}.{key}"), v, out);
            }
        }
        Value::Null => {}
        _ => out.push(path.trim_start_matches('.').to_string()),
    }
}

fn riding() -> Value {
    json!({ "mode": "auto", "look": "live", "ride": true })
}

const ONLY: [&str; 2] = ["color.gamma.luma", "color.saturation"];

#[tokio::test]
async fn while_live_the_ride_alone_writes_in_program_in_preview_and_not_shown() {
    for (place, pgm, pvw) in [("program", 1, 2), ("preview", 2, 1), ("not shown", 2, 3)] {
        let mut s = Stage::live(riding()).await;
        s.rig.on_the_switcher(pgm, pvw);
        // All colours are off the look, and the face is far too red.
        s.rig.skin = SkinReading {
            brightness: 0.30,
            ..skin(119.0, 0.33)
        };
        s.run(20).await;
        assert_eq!(s.wheel(), 0.0, "{place}: the face is right");
        s.bare = Some(SHADOW);
        s.run(8).await;
        let up = s.wheel();
        assert!(up > 0.08 && up <= 0.12, "{place}: {up}");
        s.bare = Some(LIGHT);
        s.run(8).await;
        assert!(s.wheel() < 0.04, "{place}: {}", s.wheel());
        for key in s.keys() {
            assert!(ONLY.contains(&key.as_str()), "{place}: wrote {key}");
        }
        assert_eq!(s.hands(), 0, "{place}: its own steps are no hand's");
        // The single steps are not in the log.
        let log = s.rig.state.grade.store.camera("cam1").log;
        assert!(log.iter().all(|l| l.event == GradeEvent::Set), "{log:?}");
    }
}

#[tokio::test]
async fn it_is_off_until_switched_on_and_works_only_in_auto() {
    for put in [
        json!({ "mode": "auto", "look": "live" }),
        json!({ "mode": "propose", "look": "live", "ride": true }),
        json!({ "mode": "off", "ride": true }),
    ] {
        let mut s = Stage::live(put.clone()).await;
        s.bare = Some(SHADOW);
        s.run(10).await;
        assert_eq!(s.rig.relay.written(), 0, "{put}");
        assert_eq!(s.ride(), None, "{put}");
    }
    // Switched off in the middle of a move it stays where it is.
    let mut s = Stage::live(riding()).await;
    s.bare = Some(SHADOW);
    s.run(3).await;
    assert_eq!(s.ride(), Some(RideState::Moving));
    s.put(json!({ "ride": false })).await;
    let (wheel, written) = (s.wheel(), s.rig.relay.written());
    s.run(10).await;
    assert_eq!((s.wheel(), s.rig.relay.written()), (wheel, written));
    assert_eq!(s.ride(), None);
}

#[tokio::test]
async fn not_live_the_automatic_leaves_the_wheel_to_the_ride() {
    let mut s = Stage::open("", riding()).await;
    // For the automatic alone this face is far too dark, for the ride it is right.
    s.rig.skin = SkinReading {
        brightness: 0.40,
        ..skin(112.0, 0.10)
    };
    s.run(60).await;
    assert_eq!(s.wheel(), 0.0);
    let keys = s.keys();
    assert!(keys.contains(&"kelvin".to_string()), "{keys:?}");
    assert!(!keys.contains(&"color.gamma.luma".to_string()), "{keys:?}");
    // The automatic's saturation is no hand's for the ride.
    let before = s.rig.relay.state.lock().unwrap().color.unwrap().saturation;
    s.bare = Some(0.85);
    s.run(6).await;
    let after = s.rig.relay.state.lock().unwrap().color.unwrap().saturation;
    assert!(s.wheel() < -0.05, "{}", s.wheel());
    assert!(after < before, "{before:?} {after:?}");
    assert_eq!(s.hands(), 0);
}

#[tokio::test]
async fn a_hand_on_the_wheel_ends_it_until_it_is_switched_on_again() {
    for at_the_camera in [true, false] {
        let mut s = Stage::open("", riding()).await;
        s.bare = Some(SHADOW);
        s.run(3).await;
        if at_the_camera {
            s.turn(-0.05);
        } else {
            let mut body = json!({});
            body["color"] = json!({ "gamma": { "luma": -0.05 } });
            let (status, _) = s.rig.call("PUT", "/api/cameras/cam1/params", body).await;
            assert_eq!(status, 200);
            assert_eq!(s.ride(), Some(RideState::Stopped), "at once");
        }
        s.rig.poll().await;
        s.run(120).await;
        assert_eq!(s.wheel(), -0.05, "nobody takes the hand's value away");
        assert_eq!(s.ride(), Some(RideState::Stopped));
        // Other settings do not start it.
        s.put(json!({ "strength": 90 })).await;
        assert_eq!(s.ride(), Some(RideState::Stopped));
        s.put(json!({ "ride": true })).await;
        s.run(6).await;
        let rest = s.rig.state.grade.store.ride("cam1").unwrap().rest;
        assert_eq!(rest, Some(-0.05), "it begins where the hand left it");
        assert!(s.wheel() > 0.0, "{}", s.wheel());
    }
}

#[tokio::test]
async fn a_whole_wheel_with_an_old_luma_of_its_own_is_no_hand_on_it() {
    let mut s = Stage::open("", riding()).await;
    s.bare = Some(SHADOW);
    s.run(2).await;
    let old = s.wheel();
    s.run(1).await;
    assert!(s.wheel() > old);
    let set = |gamma| SetRequest {
        color: Some(Box::new(ColorSet {
            gamma: Some(gamma),
            ..ColorSet::default()
        })),
        ..SetRequest::default()
    };
    let gamma = WheelSet {
        red: Some(0.02),
        luma: Some(old),
        ..WheelSet::default()
    };
    let body = serde_json::to_value(set(gamma)).unwrap();
    s.rig.call("PUT", "/api/cameras/cam1/params", body).await;
    s.rig.poll().await;
    s.run(4).await;
    assert_ne!(s.ride(), Some(RideState::Stopped));
    assert!(s.wheel() > 0.08, "{}", s.wheel());
}

#[tokio::test]
async fn a_late_reading_of_its_own_values_is_no_hands() {
    let mut s = Stage::live(riding()).await;
    s.bare = Some(0.66);
    s.run(2).await;
    let old = s.rig.relay.state.lock().unwrap().clone();
    s.run(1).await;
    // The pump asked before the last steps and publishes after them.
    let state = &s.rig.state;
    state
        .agg
        .publish_update(&state.live_tx, &s.rig.cam, old.clone());
    s.rig.see();
    tick(state, &s.rig.cam, s.rig.now).await;
    s.rig.poll().await;
    s.run(5).await;
    let camera = s.rig.state.grade.store.camera("cam1");
    assert_eq!((s.hands(), camera.saturation), (0, None));
    assert_eq!(s.ride(), Some(RideState::Steady));
}

#[tokio::test]
async fn a_new_start_keeps_the_switch_and_the_rest() {
    let mut s = Stage::open("", riding()).await;
    s.turn(0.05);
    s.rig.poll().await;
    s.run(2).await;
    s.bare = Some(SHADOW);
    // Started again in the middle of a move, whose steps are not in the file.
    s.run(3).await;
    assert_eq!(s.ride(), Some(RideState::Moving));
    let file = s.dir.path().join("grade.json");
    s.rig.state.grade = Grader::new(GradeStore::open(Some(file)));
    let ride = s.rig.state.grade.store.ride("cam1").unwrap();
    assert_eq!((ride.rest, ride.stopped), (Some(0.05), false));
    s.run(6).await;
    assert_eq!(s.hands(), 0);
    let ride = s.rig.state.grade.store.ride("cam1").unwrap();
    assert_eq!((ride.rest, ride.stopped), (Some(0.05), false));
    assert!(s.wheel() > 0.13 && s.wheel() <= 0.17, "{}", s.wheel());
}

#[tokio::test]
async fn a_camera_that_does_not_answer_gets_the_next_step_after_five_seconds() {
    let mut s = Stage::live(riding()).await;
    s.run(2).await;
    *s.rig.relay.broken.lock().unwrap() = true;
    s.bare = Some(SHADOW);
    s.run(11).await;
    let tried = s.rig.relay.written();
    assert!((1..=3).contains(&tried), "{tried}");
    *s.rig.relay.broken.lock().unwrap() = false;
    s.run(12).await;
    assert!(s.wheel() > 0.08, "{}", s.wheel());
    assert_ne!(s.ride(), Some(RideState::Stopped));
}

#[tokio::test]
async fn nothing_moves_with_nobody_there_or_with_the_service_off() {
    let mut s = Stage::live(riding()).await;
    s.bare = None;
    s.run(8).await;
    assert_eq!(s.ride(), Some(RideState::Holding));
    s.bare = Some(SHADOW);
    let off = bkshading_proto::rig::PowerState::Off;
    s.rig.state.agg.power().change(off, |_| ()).unwrap();
    s.run(8).await;
    assert_eq!(s.rig.relay.written(), 0);
}

#[tokio::test]
async fn only_a_riding_camera_gets_every_picture() {
    let mut s = Stage::open("", json!({ "mode": "auto" })).await;
    s.run(1).await;
    let demand = |s: &Stage, after| s.rig.state.previews.demand("cam1", s.rig.now + after);
    assert_eq!(demand(&s, 0), Demand::Grader);
    s.put(json!({ "ride": true })).await;
    s.run(1).await;
    assert_eq!(demand(&s, 0), Demand::Viewer);
    assert_eq!(demand(&s, GRADE_DEMAND_MS + 1_000), Demand::Nobody);
    s.rig.state.previews.set_suspended(true);
    assert_eq!(demand(&s, 0), Demand::Nobody);
    s.rig.state.previews.set_suspended(false);
    s.put(json!({ "ride": false, "mode": "off" })).await;
    // A picture is only read for a ride that asks.
    let skins = s.rig.state.previews.skin();
    skins.lit("cam1", s.rig.now + 10_000, || panic!("nobody asked"));
    assert_eq!(s.rig.state.grade.store.camera("cam1").mode, GradeMode::Off);
}
