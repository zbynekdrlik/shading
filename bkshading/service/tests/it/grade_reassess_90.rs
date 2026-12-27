//! shading#90: "Prehodnotiť farby". While live the colours are locked; one press opens the lock for all
//! cameras together, for at most a minute, and one press takes it back.

use bkshading::grade::look::live;
use bkshading::grade::run::Grader;
use bkshading::grade::values::{CONTRAST, GAMMA_LUMA, LIFT_LUMA};
use bkshading::preview::store::wall_clock_ms;
use bkshading_proto::skin::SkinReading;
use serde_json::{json, Value};

use crate::grade_run_90::{skin, Relay, Rig, TALLY};

/// Two cameras on "live", one in program and one in preview, at a venue that is live.
struct Stage {
    rig: Rig,
    second: Relay,
    /// What camera 2 sees.
    other: SkinReading,
}

const LIVE: &str = "[venue]\nlive_url = \"http://127.0.0.1:9/live\"\n";

impl Stage {
    async fn open(extra: &str, kelvins: (i64, i64), saturation: f64) -> Stage {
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

    async fn run(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.rig.run_both(1, self.other).await;
            self.rig.poll().await;
        }
    }

    async fn press(&self, what: &str) -> Value {
        self.rig.call("POST", what, Value::Null).await.1
    }

    async fn reassess(&self) -> Value {
        let v = self.rig.call("GET", "/api/grade", Value::Null).await.1;
        v["reassess"].clone()
    }

    fn written(&self) -> usize {
        self.rig.relay.written() + self.second.written()
    }

    /// Kelvin, tint and saturation of both cameras.
    fn colours(&self) -> [(i64, i64, f64); 2] {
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
