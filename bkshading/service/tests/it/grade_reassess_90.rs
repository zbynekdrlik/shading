//! shading#90: "Prehodnotiť farby". While live the colours are locked; one press opens the lock for all
//! cameras together, for at most a minute, and one press takes it back.

use bkshading::grade::look::live;
use bkshading::grade::reassess;
use bkshading::grade::run::Grader;
use bkshading::grade::values::{CONTRAST, GAMMA_LUMA, LIFT_LUMA};
use bkshading::preview::store::wall_clock_ms;
use bkshading_proto::grade::GradeMode;
use bkshading_proto::rig::PowerState;
use bkshading_proto::skin::SkinReading;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{Arc, Mutex};

use crate::grade_live_129::companion;
use crate::grade_run_90::{camera, skin, Relay, Rig, TALLY};

/// Two cameras on "live", one in program and one in preview, at a venue that is live.
pub struct Stage {
    pub rig: Rig,
    pub second: Relay,
    /// What camera 2 sees.
    pub other: SkinReading,
}

pub const LIVE: &str = "[venue]\nlive_url = \"http://127.0.0.1:9/live\"\n";

impl Stage {
    pub async fn open(extra: &str, kelvins: (i64, i64), saturation: f64) -> Stage {
        let (second, address) = Relay::serve(kelvins.1, true).await;
        let beside = format!("{address}\"\nndi_preview = \"Y");
        let extra = format!("{TALLY}{extra}");
        let mut rig = Rig::build(&beside, kelvins.0, true, &extra, Grader::default()).await;
        for relay in [&rig.relay, &second] {
            let mut s = relay.state.lock().unwrap();
            // What it does not move is at the look's own, but for the tints of the wheels.
            let (c, look) = (s.color.as_mut().unwrap(), live().corrector);
            c.saturation = Some(saturation);
            c.contrast.as_mut().unwrap().adjust = look.get(CONTRAST).unwrap();
            c.gamma.as_mut().unwrap().luma = look.get(GAMMA_LUMA).unwrap();
            c.lift.as_mut().unwrap().luma = look.get(LIFT_LUMA).unwrap();
        }
        rig.poll().await;
        rig.on_the_switcher(1, 2);
        rig.skin = live().skin;
        let other = rig.skin;
        for id in ["cam1", "cam2"] {
            let body = json!({ "mode": "auto", "look": "live" });
            rig.call("PUT", &format!("/api/cameras/{id}/grade"), body)
                .await;
        }
        let mut stage = Stage { rig, second, other };
        // The routes have the real time, so the pictures come up to it.
        stage.rig.now = wall_clock_ms() - 15_000;
        stage.run(15).await;
        stage
    }

    pub async fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.rig.run_both(1, self.other).await;
            self.rig.poll().await;
        }
    }

    async fn press(&self, what: &str) -> Value {
        self.rig.call("POST", what, Value::Null).await.1
    }

    pub async fn reassess(&self) -> Value {
        let v = self.rig.call("GET", "/api/grade", Value::Null).await.1;
        v["reassess"].clone()
    }

    pub fn written(&self) -> usize {
        self.rig.relay.written() + self.second.written()
    }

    /// Kelvin, tint and saturation of both cameras.
    pub fn colours(&self) -> [(i64, i64, f64); 2] {
        [&self.rig.relay, &self.second].map(|r| {
            let s = r.state.lock().unwrap();
            let saturation = s.color.unwrap().saturation.unwrap();
            (s.params.kelvin.unwrap(), s.params.tint.unwrap(), saturation)
        })
    }
}

const PRESS: &str = "/api/grade/reassess";
const UNDO: &str = "/api/grade/reassess/undo";

#[tokio::test]
async fn one_press_brings_all_cameras_to_the_common_goal_in_small_steps_and_locks_again() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.1).await;
    assert_eq!(stage.written(), 0, "locked");
    let at_rest = json!({ "state": "idle", "possible": true, "undo": false });
    assert_eq!(stage.reassess().await, at_rest);

    let answer = stage.press(PRESS).await;
    assert_eq!(answer["reassess"]["state"], "measuring", "{answer}");
    stage.run(4).await;
    assert_eq!(stage.written(), 0, "it measures first");
    stage.run(4).await;
    assert!(stage.written() > 0);
    assert_eq!(stage.reassess().await["state"], "moving");
    // A second press starts nothing anew.
    stage.press(PRESS).await;
    assert_eq!(stage.reassess().await["state"], "moving");
    stage.run(52).await;
    assert_eq!(stage.reassess().await["state"], "done");
    assert_eq!(stage.colours(), [(4700, 0, 1.14); 2]);

    let count = stage.written();
    for relay in [&stage.rig.relay, &stage.second] {
        let mut before = None;
        for w in relay.writes.lock().unwrap().iter() {
            let fields = w.as_object().unwrap().iter();
            for (key, v) in fields.filter(|(_, v)| !v.is_null()) {
                match key.as_str() {
                    "kelvin" => {
                        let v = v.as_i64().unwrap();
                        assert!((v - before.unwrap_or(v)).abs() <= 100, "{w}");
                        before = Some(v);
                    }
                    "tint" => {}
                    // The exposure, the black and the contrast are no part of it.
                    "color" => {
                        let v = v.as_object().unwrap().iter();
                        let keys: Vec<_> =
                            v.filter(|(_, v)| !v.is_null()).map(|(k, _)| k).collect();
                        assert_eq!(keys, ["saturation"], "{w}");
                    }
                    _ => panic!("{w}"),
                }
            }
        }
    }
    // Locked again, whatever the light does.
    stage.rig.skin = skin(112.0, 0.10);
    stage.other = stage.rig.skin;
    stage.run(120).await;
    assert_eq!(stage.written(), count);
}

#[tokio::test]
async fn after_a_minute_it_locks_wherever_the_cameras_are() {
    let mut stage = Stage::open(LIVE, (10_000, 4700), 0.5).await;
    stage.press(PRESS).await;
    stage.run(61).await;
    let count = stage.written();
    assert!(count > 0);
    assert_eq!(stage.reassess().await["state"], "timeout");
    stage.run(60).await;
    assert_eq!(stage.written(), count);
}

#[tokio::test]
async fn in_coloured_light_or_without_a_face_it_changes_nothing_and_says_so() {
    for (what, word) in [("lamp", "coloured-light"), ("nobody", "no-face")] {
        let mut stage = Stage::open(LIVE, (4000, 5200), 1.0).await;
        if what == "lamp" {
            // One camera in it is enough: the light is one for all.
            stage.other = skin(330.0, 0.6);
        } else {
            stage.rig.nobody = true;
        }
        stage.run(3).await;
        stage.press(PRESS).await;
        stage.run(80).await;
        let at_rest = json!({ "state": word, "possible": true, "undo": false });
        assert_eq!(stage.reassess().await, at_rest);
        assert_eq!(stage.written(), 0, "{what}");
    }
}

#[tokio::test]
async fn a_coloured_light_in_the_middle_of_it_stops_it() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.0).await;
    stage.press(PRESS).await;
    stage.run(12).await;
    let count = stage.written();
    assert!(count > 0);
    stage.other = skin(330.0, 0.6);
    // It is read only once the steps of the white are over, which need no reading.
    stage.run(12).await;
    let state = stage.reassess().await;
    assert_eq!(
        (&state["state"], &state["undo"]),
        (&json!("coloured-light"), &json!(true))
    );
    let count = stage.written();
    stage.run(60).await;
    assert_eq!(stage.written(), count);
}

/// shading#136: what a camera reads of a person the white light left. As honest skin it is far too strong,
/// and a camera alone would turn its white by it.
#[tokio::test]
async fn a_face_the_white_light_left_ends_it_without_a_further_write() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.14).await;
    let off = json!({ "mode": "off" });
    let second = "/api/cameras/cam2/grade";
    stage.rig.call("PUT", second, off).await;
    stage.rig.skin = skin(131.0, 0.13);
    stage.run(30).await;
    reassess::press(&stage.rig.state, "test", stage.rig.now).unwrap();
    stage.run(8).await;
    let count = stage.written();
    assert!(count > 0);
    stage.rig.skin = SkinReading {
        brightness: 0.21,
        ..skin(117.0, 0.47)
    };
    stage.run(50).await;
    assert_eq!(stage.written(), count);
    assert_eq!(stage.reassess().await["state"], "coloured-light");
}

#[tokio::test]
async fn one_press_takes_it_back_at_the_end_and_in_the_middle() {
    for seconds in [70, 14] {
        let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
        let before = stage.colours();
        stage.press(PRESS).await;
        stage.run(seconds).await;
        assert_ne!(stage.colours(), before);
        let answer = stage.press(UNDO).await;
        assert_eq!(answer["reassess"]["state"], "undone", "{answer}");
        assert_eq!(answer["reassess"]["undo"], false);
        assert_eq!(stage.colours(), before);
        let count = stage.written();
        stage.rig.poll().await;
        stage.run(60).await;
        assert_eq!((stage.written(), stage.colours()), (count, before));
        let again = stage.press(UNDO).await;
        assert_eq!(again, json!({ "error": "nothing-to-do" }));
    }
}

#[tokio::test]
async fn a_camera_that_does_not_take_it_back_can_be_asked_again() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    let before = stage.colours();
    stage.press(PRESS).await;
    stage.run(70).await;
    *stage.second.broken.lock().unwrap() = true;
    let answer = stage.press(UNDO).await;
    assert_eq!(answer, json!({ "error": "not-written" }));
    let state = stage.reassess().await;
    assert_eq!(state["state"], "not-undone");
    assert_eq!(state["undo"], true);
    *stage.second.broken.lock().unwrap() = false;
    let answer = stage.press(UNDO).await;
    assert_eq!(answer["reassess"]["undo"], false, "{answer}");
    assert_eq!(stage.colours(), before);
}

/// Without a lock the automatic works anyway, and without the automatic nobody would write.
#[tokio::test]
async fn without_a_locked_camera_there_is_nothing_to_reassess() {
    let stage = Stage::open("", (4700, 4700), 1.14).await;
    stage.rig.on_the_switcher(3, 0);
    assert_eq!(stage.reassess().await["possible"], false);
    assert_eq!(
        stage.press(PRESS).await,
        json!({ "error": "nothing-to-do" })
    );
    stage.rig.on_the_switcher(1, 2);
    assert_eq!(stage.reassess().await["possible"], true);
    for id in ["cam1", "cam2"] {
        let body = json!({ "mode": "off" });
        stage
            .rig
            .call("PUT", &format!("/api/cameras/{id}/grade"), body)
            .await;
    }
    assert_eq!(
        stage.press(PRESS).await,
        json!({ "error": "nothing-to-do" })
    );
}

#[tokio::test]
async fn while_it_still_measures_the_way_back_only_ends_it() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    stage.press(PRESS).await;
    stage.run(2).await;
    assert_eq!(stage.reassess().await["undo"], true);
    let answer = stage.press(UNDO).await;
    // Nothing went back, because nothing had moved.
    assert_eq!(answer["reassess"]["state"], "idle", "{answer}");
    stage.run(60).await;
    assert_eq!(stage.written(), 0);
}

/// The values of the morning are no way back in the evening.
#[tokio::test]
async fn when_live_ends_the_way_back_ends_too() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    stage.press(PRESS).await;
    stage.run(70).await;
    assert_eq!(stage.reassess().await["undo"], true);
    let says = Arc::new(Mutex::new(Some("0")));
    let url = companion(says.clone()).await;
    let often = std::time::Duration::from_millis(10);
    let (venue, power) = (
        stage.rig.state.grade.venue.clone(),
        stage.rig.state.agg.power().clone(),
    );
    tokio::spawn(bkshading::grade::venue::follow(venue, url, often, power));
    let heard = || tokio::time::sleep(std::time::Duration::from_millis(300));
    heard().await;
    let count = stage.written();
    let refused = json!({ "error": "nothing-to-do" });
    assert_eq!(stage.press(UNDO).await, refused);
    assert_eq!(stage.written(), count);
    stage.run(2).await;
    *says.lock().unwrap() = Some("1");
    heard().await;
    let at_rest = json!({ "state": "idle", "possible": true, "undo": false });
    assert_eq!(stage.reassess().await, at_rest);
}

#[tokio::test]
async fn a_camera_that_joins_in_the_middle_goes_back_too() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    let before = stage.colours();
    let second = "/api/cameras/cam2/grade";
    let call = |stage: &Stage, mode: &str| {
        let body = json!({ "mode": mode });
        let rig = &stage.rig;
        let (addr, body) = (rig.addr, body.to_string());
        async move {
            let put = reqwest::Client::new().put(format!("http://{addr}{second}"));
            put.body(body).send().await.unwrap();
        }
    };
    call(&stage, "off").await;
    stage.press(PRESS).await;
    stage.run(8).await;
    call(&stage, "auto").await;
    stage.run(30).await;
    assert_ne!(stage.colours()[1], before[1], "it moved");
    let answer = stage.press(UNDO).await;
    assert_eq!(answer["reassess"]["state"], "undone", "{answer}");
    assert_eq!(stage.colours(), before);
}

/// Nobody can say that the colours fit when nobody was measured.
#[tokio::test]
async fn a_face_that_is_gone_in_the_middle_is_not_done() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.0).await;
    stage.press(PRESS).await;
    stage.run(12).await;
    stage.rig.nobody = true;
    stage.run(40).await;
    assert_eq!(stage.reassess().await["state"], "moving");
    stage.run(12).await;
    assert_eq!(stage.reassess().await["state"], "timeout");
}

/// The panel gives up after some seconds, a Companion button sooner.
#[tokio::test]
async fn the_way_back_goes_on_when_the_one_who_asked_is_gone() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    let before = stage.colours();
    stage.press(PRESS).await;
    stage.run(70).await;
    {
        let undo = reassess::undo(&stage.rig.state, "test", stage.rig.now);
        let mut undo = Box::pin(undo);
        // Asked, and gone before anything went out.
        std::future::poll_fn(|cx| {
            assert!(undo.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(stage.colours(), before);
}

#[tokio::test]
async fn a_run_nobody_looks_after_does_not_stand_in_the_way_of_the_next() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
    let now = stage.rig.now;
    reassess::press(&stage.rig.state, "test", now - 100_000).unwrap();
    stage.press(PRESS).await;
    stage.run(8).await;
    assert_eq!(stage.reassess().await["state"], "moving");
}

/// Its neutral saturation is nobody's wish and no value from before.
#[tokio::test]
async fn a_camera_that_lost_its_colours_keeps_no_neutral_saturation_from_it() {
    let mut stage = Stage::open(LIVE, (4000, 5200), 1.1).await;
    let cam = stage.rig.state.config.cameras[1].clone();
    let (agg, live) = (stage.rig.state.agg.clone(), stage.rig.state.live_tx.clone());
    stage.run(20).await;
    bkshading::keep::tick(&agg, &live, &cam, stage.rig.now).await;
    *stage.second.broken.lock().unwrap() = true;
    stage.second.state.lock().unwrap().color = camera(5200, true).color;
    for _ in 0..70 {
        stage.run(1).await;
        bkshading::keep::tick(&agg, &live, &cam, stage.rig.now).await;
    }
    *stage.second.broken.lock().unwrap() = false;
    // At the time of the pictures, which is past the real one by now.
    reassess::press(&stage.rig.state, "test", stage.rig.now).unwrap();
    stage.run(70).await;
    let hand = |stage: &Stage| stage.rig.state.grade.store.camera("cam2").saturation;
    assert_eq!(hand(&stage), None);
    let after = stage.colours()[1].2;
    assert!(after > 1.05, "{after}");
    stage.press(UNDO).await;
    assert_eq!(stage.colours()[1], (5200, 0, after));
    stage.run(5).await;
    assert_eq!(hand(&stage), None);
}

/// Nobody works on the colours, so nothing says that they are still the same.
#[tokio::test]
async fn the_way_back_ends_with_the_automatic_and_with_the_service() {
    for what in ["automatic", "service"] {
        let mut stage = Stage::open(LIVE, (4000, 5200), 1.05).await;
        // It stays in the file when it is gone from the configuration.
        let store = &stage.rig.state.grade.store;
        store.update("gone", |c| c.mode = GradeMode::Auto);
        stage.press(PRESS).await;
        stage.run(70).await;
        assert_eq!(stage.reassess().await["undo"], true);
        if what == "automatic" {
            for mode in ["off", "auto"] {
                for id in ["cam1", "cam2"] {
                    let url = format!("/api/cameras/{id}/grade");
                    stage.rig.call("PUT", &url, json!({ "mode": mode })).await;
                }
                stage.run(2).await;
            }
        } else {
            let power = stage.rig.state.agg.power().clone();
            assert!(power.change(PowerState::Off, |_| ()).is_ok());
            stage.run(2).await;
            assert!(power.change(PowerState::On, |_| ()).is_ok());
            // The cameras are asked again.
            stage.run(1).await;
        }
        let at_rest = json!({ "state": "idle", "possible": true, "undo": false });
        assert_eq!(stage.reassess().await, at_rest, "{what}");
    }
}

/// A camera says that it corrects for some seconds after its last step, also when nobody is there.
#[tokio::test]
async fn a_step_from_before_is_no_sure_face() {
    let mut stage = Stage::open("", (4000, 5200), 1.05).await;
    stage.rig.on_the_switcher(3, 0);
    stage.run(9).await;
    assert!(stage.written() > 0);
    stage.rig.on_the_switcher(1, 2);
    stage.rig.nobody = true;
    let count = stage.written();
    reassess::press(&stage.rig.state, "test", stage.rig.now).unwrap();
    stage.run(45).await;
    assert_eq!(stage.reassess().await["state"], "no-face");
    assert_eq!(stage.written(), count);
}

/// shading#136: somebody presses because the light is another one, so what was seen in the one before must
/// not outweigh it.
#[tokio::test]
async fn a_press_shortly_after_the_light_changed_goes_by_the_new_light() {
    let mut stage = Stage::open(LIVE, (4700, 4700), 1.14).await;
    stage.run(70).await;
    let before = live().skin;
    let warmer = SkinReading {
        color: bkshading::skin::propose::moved(&before.color, -25.0, 0.0),
        ..before
    };
    (stage.rig.skin, stage.other) = (warmer, warmer);
    stage.run(10).await;
    assert_eq!(stage.written(), 0);
    reassess::press(&stage.rig.state, "test", stage.rig.now).unwrap();
    stage.run(60).await;
    let [a, b] = stage.colours();
    assert_eq!(a, b);
    assert!(a.0 < 4500 && a.1 == 0, "{a:?}");
}
