//! shading#130: the exposure ride in the service, against the fake relay: it alone writes while the
//! venue is live, only the wheel and its saturation, and a hand on the wheel ends it.

use std::sync::{Arc, Mutex};

use bkshading::grade::ride::TICK_MS;
use bkshading::grade::ride_run;
use bkshading::grade::run::{tick, Grader};
use bkshading::grade::store::GradeStore;
use bkshading::preview::store::{Demand, GRADE_DEMAND_MS};
use bkshading_proto::grade::{GradeEvent, GradeMode, RideState};
use bkshading_proto::skin::SkinReading;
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

    /// Three pictures and twenty looks of the ride in a second.
    async fn look(&mut self) {
        self.rig.now += TICK_MS;
        self.had.push(self.wheel());
        if self.had.len() % 6 == 1 {
            // 0.6 s ago.
            let shows = self.had[self.had.len().saturating_sub(13)];
            let light = self.bare.map(|b| b + 0.9 * shows);
            let skins = self.rig.state.previews.skin();
            skins.lit("cam1", self.rig.now, || light);
        }
        ride_run::tick(&self.rig.state, &self.rig.cam, self.rig.now).await;
    }

    /// And one look of the automatic in a second.
    async fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            for _ in 0..1000 / TICK_MS {
                self.look().await;
            }
            self.rig.see();
            tick(&self.rig.state, &self.rig.cam, self.rig.now).await;
            self.rig.poll().await;
        }
    }

    /// Until the wheel is so far from where it is now, in the middle of a move.
    async fn moves(&mut self, far: f64) {
        let from = self.wheel();
        for _ in 0..3000 / TICK_MS {
            if (self.wheel() - from).abs() >= far {
                self.rig.poll().await;
                assert_eq!(self.ride(), Some(RideState::Moving));
                return;
            }
            self.look().await;
        }
        panic!("it stays at {from}: {} {:?}", self.wheel(), self.ride());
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

    fn stopped(&self) -> bool {
        self.rig
            .state
            .grade
            .store
            .camera("cam1")
            .ride
            .unwrap()
            .stopped
    }

    async fn press(&self, color: Value) {
        let body = json!({ "color": color });
        let (status, _) = self.rig.call("PUT", "/api/cameras/cam1/params", body).await;
        assert_eq!(status, 200);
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
        assert!(up > 0.08 && up <= 0.15, "{place}: {up}");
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
    s.moves(0.05).await;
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
            s.press(json!({ "gamma": { "luma": -0.05 } })).await;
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

/// The ride went past these values a moment ago, or the press names no wheel at all.
#[tokio::test]
async fn a_press_on_a_value_the_ride_had_a_moment_ago_is_a_hand() {
    for reset in [false, true] {
        let mut s = Stage::open("", riding()).await;
        s.bare = Some(SHADOW);
        s.moves(0.04).await;
        let had = s.wheel();
        s.moves(0.03).await;
        assert!(had > 0.02 && s.wheel() > had + 0.02, "{had} {}", s.wheel());
        let (body, to) = if reset {
            (json!({ "reset": true }), 0.0)
        } else {
            (json!({ "gamma": { "luma": had } }), had)
        };
        s.press(body.clone()).await;
        // This relay does not know the reset.
        s.turn(to);
        s.rig.poll().await;
        s.run(1).await;
        assert_eq!(
            (s.wheel(), s.ride()),
            (to, Some(RideState::Stopped)),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_recalled_preset_is_a_hand_on_the_wheel_too() {
    let mut s = Stage::open("", riding()).await;
    s.run(1).await;
    let body = json!({ "cameras": ["cam1"] });
    let (_, v) = s.rig.call("PUT", "/api/presets/one", body).await;
    assert!(v.get("error").is_none(), "{v}");
    s.bare = Some(SHADOW);
    s.run(3).await;
    let body = json!({ "all": true });
    let (_, v) = s.rig.call("POST", "/api/presets/one/recall", body).await;
    assert_eq!(v["results"][0]["outcome"], "partial", "no iris: {v}");
    s.run(1).await;
    assert_eq!((s.wheel(), s.ride()), (0.0, Some(RideState::Stopped)));
}

/// The camera takes the gamma of a step and not its saturation, or takes it and the answer is lost.
#[tokio::test]
async fn a_step_that_landed_without_a_clean_answer_is_no_hands() {
    for lost in [false, true] {
        let mut s = Stage::live(riding()).await;
        s.run(2).await;
        if lost {
            *s.rig.relay.loses.lock().unwrap() = true;
        } else {
            *s.rig.relay.gamma_only.lock().unwrap() = Some(true);
        }
        s.bare = Some(SHADOW);
        s.run(8).await;
        assert!(s.wheel() > 0.0, "lost: {lost}");
        assert_eq!((s.hands(), s.stopped()), (0, false), "lost: {lost}");
        *s.rig.relay.loses.lock().unwrap() = false;
        s.run(12).await;
        assert!(s.wheel() > 0.08, "lost: {lost}, {}", s.wheel());
        assert_eq!((s.hands(), s.stopped()), (0, false), "lost: {lost}");
    }
}

/// The ride set this one a moment ago, with the wheel below the look's own gamma.
#[tokio::test]
async fn a_press_on_a_saturation_the_ride_had_a_moment_ago_is_a_hands() {
    let mut s = Stage::live(riding()).await;
    let is = |s: &Stage| s.rig.relay.state.lock().unwrap().color.unwrap().saturation;
    s.bare = Some(0.85);
    s.moves(0.05).await;
    let had = is(&s).unwrap();
    s.moves(0.03).await;
    assert!(
        had < 1.14 && is(&s).unwrap() < had - 0.02,
        "{had} {:?}",
        is(&s)
    );
    s.press(json!({ "saturation": had })).await;
    s.rig.poll().await;
    s.run(6).await;
    assert_eq!(is(&s), Some(had));
    assert_eq!(s.rig.state.grade.store.camera("cam1").saturation, Some(had));
    assert!(!s.stopped());
}

/// The colours to give back after a power cycle are the newest, also after an answer was lost.
#[tokio::test]
async fn the_colour_keeper_follows_the_ride_after_a_lost_answer() {
    let mut s = Stage::live(riding()).await;
    s.turn(0.01);
    s.rig.poll().await;
    s.run(2).await;
    let state = s.rig.state.clone();
    bkshading::keep::tick(&state.agg, &state.live_tx, &s.rig.cam, s.rig.now).await;
    let kept = || state.agg.keep().kept("cam1").unwrap().color.gamma.unwrap();
    assert_eq!(kept().luma, Some(0.01));
    *s.rig.relay.loses.lock().unwrap() = true;
    s.bare = Some(SHADOW);
    s.run(3).await;
    *s.rig.relay.loses.lock().unwrap() = false;
    s.run(10).await;
    assert!(s.wheel() > 0.08, "{}", s.wheel());
    assert_eq!(kept().luma, Some(s.wheel()));
}

/// While live nobody takes a wrong saturation back.
#[tokio::test]
async fn a_hands_saturation_stays_whatever_begins_anew_and_none_goes_above_the_look() {
    let saturate = |s: &Stage, v| {
        let mut state = s.rig.relay.state.lock().unwrap();
        state.color.as_mut().unwrap().saturation = Some(v);
    };
    let is = |s: &Stage| s.rig.relay.state.lock().unwrap().color.unwrap().saturation;
    let mut s = Stage::live(riding()).await;
    s.turn(-0.10);
    s.rig.poll().await;
    s.run(20).await;
    saturate(&s, 0.9);
    s.rig.poll().await;
    s.run(2).await;
    assert_eq!(s.rig.state.grade.store.camera("cam1").saturation, Some(0.9));
    // A camera that was gone for a moment, and the switch pressed again: a new ride.
    s.rig.relay.state.lock().unwrap().online = false;
    s.rig.poll().await;
    s.run(1).await;
    s.rig.relay.state.lock().unwrap().online = true;
    s.rig.poll().await;
    s.bare = Some(SHADOW);
    s.run(8).await;
    assert!(s.wheel() > -0.02, "{}", s.wheel());
    assert_eq!(is(&s), Some(0.9));

    // The look's own saturation at the look's own gamma is the most.
    let own = bkshading::grade::look::live().at(100).corrector;
    let own = own.get("saturation").unwrap();
    let mut s = Stage::live(riding()).await;
    saturate(&s, own);
    s.rig.poll().await;
    let mut last = own;
    for bare in [0.85, SHADOW] {
        s.bare = Some(bare);
        for _ in 0..8 {
            s.run(1).await;
            let now = is(&s).unwrap();
            assert!(now <= own + 1e-9, "{now} above {own}");
            // With the wheel, never at once.
            assert!((now - last).abs() <= 0.24, "{last} -> {now}");
            last = now;
        }
    }
}

#[tokio::test]
async fn pressed_on_again_while_it_runs_it_keeps_its_rest() {
    let mut s = Stage::open("", riding()).await;
    s.run(1).await;
    s.bare = Some(SHADOW);
    s.run(6).await;
    let up = s.wheel();
    assert!(up > 0.08);
    s.put(json!({ "ride": true })).await;
    s.run(8).await;
    assert_eq!(
        s.rig.state.grade.store.ride("cam1").unwrap().rest,
        Some(0.0)
    );
    assert!((s.wheel() - up).abs() < 0.03, "{up} -> {}", s.wheel());
}

#[tokio::test]
async fn a_late_reading_of_its_own_values_is_no_hands() {
    let mut s = Stage::live(riding()).await;
    s.bare = Some(0.66);
    s.moves(0.03).await;
    let old = s.rig.relay.state.lock().unwrap().clone();
    s.moves(0.02).await;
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
    s.moves(0.05).await;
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
