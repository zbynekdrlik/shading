//! shading#136: while live, once after a change of scene, the automatic looks at the colours anew by
//! itself, as if somebody had pressed "Prehodnotiť farby". A stored switch, off at first.

use bkshading::grade::reassess;
use bkshading::grade::run::Grader;
use bkshading::grade::scene_look::{Part, SceneLook};
use bkshading::grade::situation::{Situation, DEFAULT_SITUATION_FILE};
use bkshading::grade::store::{GradeDoc, GradeStore};
use bkshading::grade::venue::Variable;
use bkshading_proto::grade::GradeStatus;
use bkshading_proto::scene::Scene;
use bkshading_proto::skin::{SkinColor, SkinReading};
use serde_json::{json, Value};

use crate::grade_reassess_90::{Stage, LIVE};
use crate::grade_run_90::skin;

/// Two cameras off their common goal, while people sing.
struct Show {
    stage: Stage,
    /// The honest face both see.
    face: SkinReading,
}

/// What "live" makes of the two.
const GOAL: [(i64, i64, f64); 2] = [(4700, 0, 1.14); 2];
/// A person the white light left.
const UNLIT: SkinReading = SkinReading {
    color: SkinColor {
        hue: 117.0,
        saturation: 0.47,
    },
    brightness: 0.21,
};

impl Show {
    async fn open() -> Show {
        let stage = Stage::open(LIVE, (4000, 5200), 1.1).await;
        let face = stage.other;
        let mut show = Show { stage, face };
        show.switch(true).await;
        show.scene("chvaly");
        show.run(2).await;
        show
    }

    async fn switch(&self, on: bool) -> Value {
        let put = json!({ "sceneLook": on });
        self.stage.rig.call("PUT", "/api/grade", put).await.1
    }

    fn scene(&self, word: &str) {
        self.stage.rig.state.grade.venue.scene.says(word);
    }

    fn silence(&self) {
        self.stage.rig.state.grade.venue.scene.silent();
    }

    /// Both cameras see `face`.
    fn see(&mut self, face: SkinReading) {
        (self.stage.rig.skin, self.stage.other) = (face, face);
    }

    async fn run(&mut self, seconds: u64) {
        self.stage.run(seconds).await;
    }

    async fn state(&self) -> String {
        let state = self.stage.reassess().await["state"].clone();
        state.as_str().unwrap().to_string()
    }

    /// Seconds until the state is `wanted`.
    async fn until(&mut self, wanted: &str) -> u64 {
        for second in 0..200 {
            if self.state().await == wanted {
                return second;
            }
            self.run(1).await;
        }
        panic!("{}, never {wanted}", self.state().await);
    }

    /// Nothing begins and nothing is written for `seconds`.
    async fn stays(&mut self, seconds: u64, what: &str) {
        let before = (self.state().await, self.stage.written());
        for _ in 0..seconds {
            self.run(1).await;
            let now = (self.state().await, self.stage.written());
            assert_eq!(now, before, "{what}");
        }
    }
}

#[tokio::test]
async fn after_a_change_of_scene_it_looks_once_by_itself_and_locks_again() {
    let mut show = Show::open().await;
    show.stays(30, "the scene it began with").await;
    show.scene("kazen");
    let what = "it has to stand first, and then it only looks";
    show.stays(32, what).await;
    assert!(show.until("measuring").await <= 5);
    let seconds = show.until("done").await;
    assert!(seconds < 60, "{seconds}");
    assert_eq!(show.stage.colours(), GOAL);
    // Once, whatever comes, also another word for a person who speaks.
    show.see(skin(112.0, 0.10));
    show.stays(100, "the same scene").await;
    show.scene("modlitba");
    show.stays(100, "the same kind").await;
    show.scene("chvaly");
    show.until("measuring").await;
}

#[tokio::test]
async fn it_is_off_until_somebody_switches_it_on_and_makes_up_for_nothing() {
    let mut show = Show::open().await;
    let answer = show.switch(false).await;
    assert_eq!(answer["sceneLook"], false, "{answer}");
    show.scene("kazen");
    show.stays(30, "off").await;
    show.switch(true).await;
    show.stays(60, "the change is over").await;
    // Switched off while it waits.
    show.stage.rig.nobody = true;
    show.see(UNLIT);
    show.scene("chvaly");
    show.run(20).await;
    show.switch(false).await;
    show.stage.rig.nobody = false;
    show.see(show.face);
    show.stays(60, "switched off").await;
}

#[tokio::test]
async fn the_first_scene_and_one_that_comes_back_after_a_silence_are_no_change() {
    let mut show = Show::open().await;
    show.silence();
    show.run(10).await;
    show.scene("chvaly");
    show.stays(60, "the same after a silence").await;
    show.silence();
    show.run(3).await;
    // This one is another.
    show.scene("kazen");
    show.until("measuring").await;

    let mut fresh = Stage::open(LIVE, (4000, 5200), 1.1).await;
    let on = json!({ "sceneLook": true });
    fresh.rig.call("PUT", "/api/grade", on).await;
    fresh.rig.state.grade.venue.scene.says("kazen");
    fresh.run(60).await;
    assert_eq!(fresh.reassess().await["state"], "idle");
    assert_eq!(fresh.written(), 0);
}

#[tokio::test]
async fn a_collection_a_film_or_no_scene_at_all_begins_none_and_ends_the_waiting() {
    for word in ["zbierka", "trailer", "5min", "krst", ""] {
        let mut show = Show::open().await;
        show.scene(word);
        show.stays(30, word).await;
        // A sermon that waits for the light.
        show.see(UNLIT);
        show.scene("kazen");
        show.run(20).await;
        show.scene(word);
        show.run(5).await;
        show.see(show.face);
        show.stays(60, word).await;
    }
    let mut show = Show::open().await;
    show.see(UNLIT);
    show.scene("kazen");
    show.run(20).await;
    show.silence();
    show.run(2).await;
    show.scene("kazen");
    show.see(show.face);
    show.stays(60, "silence").await;
}

#[tokio::test]
async fn it_waits_for_the_light_and_a_face_for_at_most_ten_minutes() {
    for (wait, begins) in [(500, true), (605, false)] {
        for what in ["coloured", "nobody", "one of two"] {
            let mut show = Show::open().await;
            let face = show.face;
            match what {
                "coloured" => show.see(UNLIT),
                "nobody" => {
                    show.stage.rig.nobody = true;
                    show.stage.other = SkinReading {
                        brightness: 0.1,
                        ..face
                    };
                }
                // The light is one for all.
                _ => show.stage.other = UNLIT,
            }
            show.run(10).await;
            show.scene("kazen");
            show.stays(wait, what).await;
            show.stage.rig.nobody = false;
            show.see(face);
            if begins {
                show.until("done").await;
                assert_eq!(show.stage.colours(), GOAL, "{what}");
            } else {
                show.stays(60, what).await;
            }
        }
    }
}

#[tokio::test]
async fn a_look_that_moved_nothing_is_tried_again_after_twenty_seconds() {
    let mut show = Show::open().await;
    show.scene("kazen");
    show.until("measuring").await;
    show.see(UNLIT);
    show.until("coloured-light").await;
    assert_eq!(show.stage.written(), 0);
    let face = show.face;
    show.see(face);
    show.stays(18, "too soon").await;
    show.until("moving").await;
    show.until("done").await;
    assert_eq!(show.stage.colours(), GOAL);
    show.stays(150, "it moved").await;
}

#[tokio::test]
async fn a_press_and_an_undo_by_a_person_use_it_up() {
    for what in ["press", "undo", "undo while it measures"] {
        let mut show = Show::open().await;
        let before = show.stage.colours();
        show.scene("kazen");
        let state = show.stage.rig.state.clone();
        let now = show.stage.rig.now;
        match what {
            "press" => reassess::press(&state, "test", now).unwrap(),
            "undo" => {
                show.until("moving").await;
                show.run(3).await;
                assert_ne!(show.stage.colours(), before);
                let now = show.stage.rig.now;
                reassess::undo(&state, "test", now).await.unwrap();
                assert_eq!(show.stage.colours(), before);
            }
            _ => {
                show.until("measuring").await;
                reassess::undo(&state, "test", now).await.unwrap();
            }
        }
        if what == "press" {
            // It ends without a movement, and still it was the person's.
            show.see(UNLIT);
            show.until("coloured-light").await;
            show.see(show.face);
        }
        show.stays(150, what).await;
        assert_eq!(show.stage.colours(), before, "{what}");
    }
}

/// On 31.12.2026 the sermon came 53 s after the announcements, and it was no change.
#[tokio::test]
async fn the_sermon_gets_its_own_look_also_after_another_speech() {
    let mut show = Show::open().await;
    show.scene("oznamy");
    show.until("done").await;
    show.stage.rig.relay.turn_kelvin(4300);
    show.scene("kazen");
    show.run(3).await;
    show.until("measuring").await;
    show.until("done").await;
    assert_eq!(show.stage.colours(), GOAL);
}

/// The steps of a look at the scene before are not the look at this one.
#[tokio::test]
async fn a_scene_that_changes_in_the_middle_of_a_look_still_gets_its_own() {
    let mut show = Show::open().await;
    show.scene("kazen");
    show.until("moving").await;
    show.run(1).await;
    show.scene("chvaly");
    show.until("done").await;
    show.stage.rig.relay.turn_kelvin(4300);
    show.until("measuring").await;
}

#[tokio::test]
async fn while_nothing_is_locked_none_begins() {
    let mut show = Show::open().await;
    show.stage.rig.state.grade.venue.says("0");
    show.scene("kazen");
    show.run(60).await;
    assert_eq!(show.state().await, "idle");
}

#[tokio::test]
async fn the_switch_is_kept_over_a_restart_and_the_record_says_who_began() {
    let mut show = Show::open().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bkshading-grade.json");
    let store = GradeStore::open(Some(file.clone()));
    let kept = |store: &GradeStore| serde_json::to_value(store.doc()).unwrap()["sceneLook"].clone();
    assert_eq!(kept(&store), false, "off at first");
    let path = dir.path().join(DEFAULT_SITUATION_FILE);
    let doc = show.stage.rig.state.grade.store.doc();
    let record = Situation::open(Some(path.clone()));
    // The routes keep the first grader; what is asked of this one goes to it directly.
    let grader = Grader::new(store).with_situation(record);
    show.stage.rig.state.grade = grader;
    let state = show.stage.rig.state.clone();
    let store = &state.grade.store;
    let take = |d: &mut GradeDoc| std::mem::replace(d, doc);
    store.change(|d| Ok(take(d))).unwrap();
    assert_eq!(kept(&GradeStore::open(Some(file))), true);

    show.scene("chvaly");
    show.run(20).await;
    show.scene("kazen");
    show.run(40).await;
    let mut begun = Vec::new();
    for _ in 0..500 {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let lines = text.lines().filter_map(|l| serde_json::from_str(l).ok());
        begun = lines.filter(|l: &Value| l["on"][0] == "look").collect();
        if !begun.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(begun.len(), 1, "{begun:?}");
    assert_eq!(begun[0]["scene"]["word"], "kazen");
    assert!(begun[0].get("camera").is_none());
}

#[tokio::test]
async fn the_switch_is_said_and_nonsense_is_refused() {
    let stage = Stage::open(LIVE, (4700, 4700), 1.14).await;
    let get = async || stage.rig.call("GET", "/api/grade", Value::Null).await.1;
    assert_eq!(get().await["sceneLook"], false);
    let put = async |body| stage.rig.call("PUT", "/api/grade", body).await;
    let (status, answer) = put(json!({ "sceneLook": "yes" })).await;
    assert_eq!((status, answer), (200, json!({ "error": "malformed" })));
    let (status, answer) = put(json!({ "sceneLook": true })).await;
    assert_eq!((status, &answer["sceneLook"]), (200, &json!(true)));
    assert!(answer.get("cameras").is_some());
    // Nothing named changes nothing.
    put(json!({})).await;
    assert_eq!(get().await["sceneLook"], true);
}

#[tokio::test]
async fn a_key_pressed_by_mistake_is_no_change_of_the_scene() {
    for undone in [false, true] {
        let mut show = Show::open().await;
        show.scene("kazen");
        show.until("done").await;
        if undone {
            let (state, now) = (show.stage.rig.state.clone(), show.stage.rig.now);
            reassess::undo(&state, "test", now).await.unwrap();
        }
        for word in ["chvaly", "zbierka"] {
            show.scene(word);
            show.run(2).await;
            show.scene("kazen");
            show.stays(60, word).await;
        }
    }
    // Neither does it end the waiting.
    let mut show = Show::open().await;
    show.see(UNLIT);
    show.scene("kazen");
    show.run(20).await;
    show.scene("zbierka");
    show.see(show.face);
    show.stays(3, "it may be another scene").await;
    show.scene("kazen");
    show.until("measuring").await;
}

#[tokio::test]
async fn switched_off_in_the_middle_it_stops_and_the_way_back_stays() {
    for word in ["measuring", "moving"] {
        let mut show = Show::open().await;
        let before = show.stage.colours();
        show.scene("kazen");
        show.until(word).await;
        show.run(2).await;
        let answer = show.switch(false).await;
        let moved = word == "moving";
        let at_rest = json!({ "state": "idle", "possible": true, "undo": moved });
        assert_eq!(answer["reassess"], at_rest);
        assert_eq!(show.stage.colours() != before, moved);
        show.stays(60, word).await;
        if moved {
            let (state, now) = (show.stage.rig.state.clone(), show.stage.rig.now);
            reassess::undo(&state, "test", now).await.unwrap();
            assert_eq!(show.stage.colours(), before);
        }
    }
    // What a person asked for goes on.
    let mut show = Show::open().await;
    show.scene("kazen");
    show.until("measuring").await;
    let state = show.stage.rig.state.clone();
    reassess::press(&state, "test", show.stage.rig.now).unwrap();
    show.switch(false).await;
    show.until("done").await;
}

/// Until then the automatic was free to work.
#[tokio::test]
async fn a_change_from_before_it_is_live_is_not_made_up_for() {
    let mut show = Show::open().await;
    // Also not for one that did not stand yet.
    for (word, seconds) in [("kazen", 60), ("chvaly", 3)] {
        show.stage.rig.state.grade.venue.says("0");
        show.run(1).await;
        show.scene(word);
        show.run(seconds).await;
        show.stage.rig.state.grade.venue.says("1");
        show.see(skin(112.0, 0.10));
        show.stays(100, word).await;
    }
}

/// A press from before the clock stepped back is not one for every scene until then.
#[test]
fn a_clock_that_stepped_back_keeps_no_scene_from_its_look() {
    let mut look = SceneLook::default();
    look.scene(Some(Part::of(&Scene::of("chvaly"))), true, 9_000_000);
    look.used(9_000_000);
    let mut begins = false;
    for now in (1_000_000..1_080_000).step_by(1_000) {
        let speech = now >= 1_030_000;
        let word = ["chvaly", "oznamy"][usize::from(speech)];
        look.scene(Some(Part::of(&Scene::of(word))), true, now);
        look.saw("cam1", GradeStatus::Locked, now);
        begins |= look.begins(&["cam1"], false, now);
    }
    assert!(begins);
}

/// shading#136: that it waits for ten minutes now must not mean a look every half a minute.
#[tokio::test]
async fn a_look_that_found_every_camera_right_was_the_one_of_this_scene() {
    let mut show = Show::open().await;
    show.scene("kazen");
    show.until("done").await;
    show.scene("chvaly");
    show.until("moving").await;
    let written = show.stage.written();
    show.until("done").await;
    show.stays(150, "nothing was wrong").await;
    assert_eq!(show.stage.written(), written);
}

/// A look that finds everything right has nothing to take back, and leaves what there was.
#[tokio::test]
async fn a_look_without_a_step_keeps_the_way_back_of_the_one_before() {
    let mut show = Show::open().await;
    let before = show.stage.colours();
    show.scene("kazen");
    show.until("done").await;
    show.scene("chvaly");
    show.until("moving").await;
    show.until("done").await;
    let (state, now) = (show.stage.rig.state.clone(), show.stage.rig.now);
    reassess::undo(&state, "test", now).await.unwrap();
    assert_eq!(show.stage.colours(), before);
}
