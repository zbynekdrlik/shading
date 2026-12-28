//! shading#136: the record of the situation, `bkshading-situation.jsonl`. It only watches: the grader
//! decides and writes the same with it and without it, also when the disk takes nothing more.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use bkshading::grade::ride_run;
use bkshading::grade::run::{tick, Grader};
use bkshading::grade::situation::{self, append, old, Situation};
use bkshading::grade::values::{Values, SATURATION};
use bkshading::grade::venue::Variable;
use bkshading::preview::store::wall_clock_ms;
use bkshading_proto::grade::GradeStatus;
use bkshading_proto::scene::SCENES;
use bkshading_proto::skin::SkinReading;
use serde_json::{json, Value};

use crate::grade_run_90::{skin, Rig, TALLY};
use crate::lights_136::{answer, zone};
use crate::scene_136::{Companion, Says};

fn lines(path: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let line = |l: &str| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"));
    text.lines().map(line).collect()
}

/// Waits until the record has a line that `is` it, and gives all of them.
fn until(path: &Path, is: impl Fn(&Value) -> bool, meanwhile: impl Fn()) -> Vec<Value> {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        meanwhile();
        let text = std::fs::read_to_string(path).unwrap_or_default();
        // The last line may be under way.
        if text.ends_with('\n') {
            let all = lines(path);
            if all.iter().any(&is) {
                return all;
            }
        }
        assert!(Instant::now() < end, "not in the record: {text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn on(line: &Value, what: &str) -> bool {
    line["on"].as_array().unwrap().iter().any(|w| w == what)
}

/// A service whose situation is recorded.
struct Recorded {
    rig: Rig,
    path: PathBuf,
}

impl Recorded {
    async fn open(extra: &str) -> Recorded {
        let mut rig = Rig::new(4500, true, extra, Grader::default()).await;
        let path = rig._dir.path().join(situation::DEFAULT_SITUATION_FILE);
        let grade = std::mem::take(&mut rig.state.grade);
        rig.state.grade = grade.with_situation(Situation::open(Some(path.clone())));
        Recorded { rig, path }
    }

    async fn set(&self, put: Value) {
        let (state, cam) = (&self.rig.state, &self.rig.cam);
        let put = serde_json::from_value(put).unwrap();
        bkshading::grade::run::set(state, cam, put, "test", self.rig.now)
            .await
            .unwrap();
    }

    fn scene(&self, word: &str) {
        self.rig.state.grade.venue.scene.says(word);
        situation::look(&self.rig.state, self.rig.now);
    }

    fn lights(&self, answer: &Value) {
        self.rig.state.grade.venue.lights.says(&answer.to_string());
        situation::look(&self.rig.state, self.rig.now);
    }

    /// Everything so far, once `mark`, a scene, is written behind it.
    fn all(&self, mark: &str) -> Vec<Value> {
        self.rig.state.grade.venue.scene.says(mark);
        until(
            &self.path,
            |l| l["scene"]["word"] == mark,
            || {
                // Again when the queue was full.
                situation::look(&self.rig.state, self.rig.now);
            },
        )
    }
}

#[tokio::test]
async fn every_change_and_every_write_is_a_line_and_a_face_one_every_five_seconds() {
    let table = "[venue]\nscene_url = \"http://127.0.0.1:9/scene\"\n";
    let mut r = Recorded::open(&format!("{TALLY}{table}")).await;
    r.scene("chvaly");
    // The same again is no change.
    r.scene("chvaly");
    r.set(json!({ "mode": "auto" })).await;
    r.rig.run(30).await;
    r.rig.poll().await;
    // In the look, on air and locked: nothing changes any more.
    r.rig.on_the_switcher(1, 2);
    situation::look(&r.rig.state, r.rig.now);
    r.rig.run(10).await;
    let quiet = r.rig.now;
    r.rig.run(20).await;
    let end = r.rig.now;
    // The face goes: one line says so, then none.
    r.rig.nobody = true;
    r.rig.run(30).await;
    let all = r.all("kazen");

    let first = &all[0];
    assert!(
        on(first, "start") && first["version"].is_string(),
        "{first}"
    );
    let venue: Vec<&Value> = all.iter().filter(|l| l.get("camera").is_none()).collect();
    assert_eq!(venue.len(), 3, "start, a cut, a scene: {venue:?}");
    assert!(on(venue[1], "tally") && !on(venue[1], "scene"));
    assert_eq!(venue[1]["tally"], json!({ "pgm": 1, "pvw": 2 }));
    assert!(on(venue[2], "scene") && !on(venue[2], "tally"));
    assert_eq!(
        venue[2]["scene"],
        json!({ "word": "kazen", "kind": "speech" })
    );
    assert_eq!(venue[2]["live"], Value::Null, "nobody says it");

    // What the grader saw, what it decided and what it wrote, one after the other.
    let writes: Vec<&Value> = all.iter().filter(|l| on(l, "step")).collect();
    assert_eq!(writes.len(), r.rig.relay.written());
    assert!(!writes.is_empty());
    for write in writes {
        let decided = all
            .iter()
            .find(|l| on(l, "decision") && l["atMs"] == write["atMs"])
            .unwrap_or_else(|| panic!("no decision for {write}"));
        assert_eq!(decided["changes"], write["changes"]);
        let from = &write["changes"][0];
        let key = from["key"].as_str().unwrap();
        assert_eq!(decided["values"][key], from["from"], "before the step");
        assert_eq!(write["onAir"], false);
    }
    let seen = all.iter().find(|l| on(l, "decision")).unwrap();
    assert_eq!(seen["scene"]["word"], "chvaly");
    assert_eq!(
        (&seen["camera"], &seen["mode"]),
        (&json!("cam1"), &json!("auto"))
    );
    assert_eq!(seen["values"]["iso"], 800.0);
    assert_eq!(seen["scope"], "all");
    assert_eq!(seen["faces"], "own");
    for part in ["skin", "target", "picture"] {
        assert!(seen[part].is_object(), "{part}: {seen}");
    }

    let within = |from: u64, to: u64| {
        let at = move |l: &&Value| {
            let at = l["atMs"].as_u64().unwrap();
            l.get("camera").is_some() && at > from && at <= to
        };
        all.iter().filter(at).collect::<Vec<_>>()
    };
    let steady = within(quiet, end);
    assert_eq!(steady.len(), 4, "20 seconds: {steady:?}");
    assert!(steady.iter().all(|l| on(l, "time") && l["onAir"] == true));
    let gone = within(end, u64::MAX);
    assert_eq!(gone.last().unwrap()["status"], "no-face");
    assert!(gone.iter().filter(|l| l["status"] == "no-face").count() == 1);
}

/// Numbers and words of its own: no picture, no name, not even the one a person gave a look.
#[tokio::test]
async fn a_line_has_nothing_but_the_known_keys() {
    let mut r = Recorded::open(&format!("{TALLY}{LIGHTS}")).await;
    r.lights(&serde_json::from_str(crate::lights_136::EXAMPLE).unwrap());
    r.set(json!({ "mode": "auto" })).await;
    r.rig.run(20).await;
    // On air nothing is written, so the readings settle and a look can be taken from them.
    r.rig.on_the_switcher(1, 2);
    r.rig.run(15).await;
    let (state, cam) = (&r.rig.state, &r.rig.cam);
    bkshading::grade::run::save_look(state, "Marienka", cam, "test", r.rig.now)
        .await
        .unwrap();
    r.rig.on_the_switcher(2, 3);
    r.set(json!({ "look": "Marienka" })).await;
    r.rig.run(20).await;
    r.rig.relay.turn_kelvin(6000);
    r.rig.poll().await;
    r.rig.run(2).await;
    let all = r.all("kazen");
    let text = std::fs::read_to_string(&r.path).unwrap();
    assert!(!text.contains("Marienka"));
    assert!(all.iter().any(|l| on(l, "hand")));
    let known = [
        "atMs", "on", "scene", "live", "lights", "tally", "version", "camera", "onAir", "preview",
        "mode", "strength", "status", "scope", "advice", "ride", "values", "faces", "skin",
        "target", "picture", "changes",
    ];
    let parts = [
        "pastor",
        "worship",
        "backlight",
        "backgroundBars",
        "backgroundPars",
        "beams",
    ];
    for line in &all {
        for key in line.as_object().unwrap().keys() {
            assert!(known.contains(&key.as_str()), "{key} in {line}");
        }
        for (key, zone) in line["lights"].as_object().unwrap() {
            assert!(parts.contains(&key.as_str()), "{key} in {line}");
            for key in zone.as_object().unwrap().keys() {
                let known = ["strength", "colour", "kelvin", "flashing"];
                assert!(known.contains(&key.as_str()), "{key} in {line}");
            }
        }
    }
}

const LIGHTS: &str = "[venue]\nlights_url = \"http://127.0.0.1:9/lights\"\n";

/// A line of their own at a clear change, at most one a second, and in every other line too.
#[tokio::test]
async fn the_lights_are_in_every_line_and_a_clear_change_is_one_of_its_own() {
    let mut r = Recorded::open(&format!("{TALLY}{LIGHTS}")).await;
    let pastor = |strength: f64| answer(json!({ "pastor": zone(strength, Value::Null) }));
    let strengths = |from: &[Value]| -> Vec<f64> {
        let of = |l: &Value| l["lights"]["pastor"]["strength"].as_f64();
        let lights = from.iter().filter(|l| on(l, "lights"));
        lights.map(|l| of(l).unwrap_or(-1.0)).collect()
    };
    situation::look(&r.rig.state, r.rig.now);
    // Noise is no change, and a slow one counts from the last line.
    for strength in [0.5, 0.53, 0.5, 0.56, 0.62, 0.66, 0.04, 0.06] {
        r.rig.now += 1_000;
        r.lights(&pastor(strength));
    }
    // Faster than a second: the last one is said when the second is over.
    for i in 1..=10 {
        r.rig.now += 100;
        r.lights(&pastor(if i % 2 == 0 { 0.9 } else { 0.3 }));
    }
    r.rig.now += 1_000;
    // Not known any more is a change too.
    r.lights(&answer(Value::Null));
    r.set(json!({ "mode": "auto" })).await;
    r.lights(&pastor(0.7));
    r.rig.run(3).await;
    let all = r.all("kazen");
    assert_eq!(
        strengths(&all),
        [0.5, 0.62, 0.04, 0.06, 0.9, -1.0, 0.7],
        "{all:?}"
    );
    assert_eq!(all[0]["lights"], json!({}), "not known before the first");
    let cameras: Vec<&Value> = all.iter().filter(|l| l.get("camera").is_some()).collect();
    assert!(!cameras.is_empty());
    for line in cameras {
        assert_eq!(line["lights"]["pastor"], json!({ "strength": 0.7 }));
    }
}

/// Ten steps a second are one line when the brightness has got there.
#[tokio::test]
async fn a_movement_of_the_exposure_ride_is_one_line() {
    let mut r = Recorded::open(TALLY).await;
    r.set(json!({ "mode": "auto", "look": "live", "ride": true }))
        .await;
    let wheel = |r: &Recorded| {
        let state = r.rig.relay.state.lock().unwrap();
        state.color.as_ref().unwrap().gamma.unwrap().luma
    };
    for i in 0..200 {
        r.rig.now += 100;
        // Right for the look, then in the shadow.
        let light = if i < 60 { 0.54 } else { 0.40 } + 0.9 * wheel(&r);
        let skins = r.rig.state.previews.skin();
        skins.lit("cam1", r.rig.now, || Some(light));
        ride_run::tick(&r.rig.state, &r.rig.cam, r.rig.now).await;
        r.rig.poll().await;
    }
    let steps = r.rig.relay.written();
    let rides = |l: &Value| on(l, "ride");
    let moved: Vec<Value> = r.all("kazen").into_iter().filter(rides).collect();
    assert!(steps > 3 && !moved.is_empty() && moved.len() < steps / 2);
    let change = &moved[0]["changes"][0];
    assert_eq!(change["key"], "gamma.luma");
    assert!(change["to"].as_f64() > change["from"].as_f64(), "{change}");
}

/// Switched off or stopped by a hand on the wheel, what the ride has sent so far is in the record all the
/// same, and only that.
#[tokio::test]
async fn a_movement_of_the_ride_that_breaks_off_is_a_line_too() {
    for by_hand in [false, true] {
        let mut r = Recorded::open(TALLY).await;
        r.set(json!({ "mode": "auto", "look": "live", "ride": true }))
            .await;
        let camera = |r: &Recorded| Values::of(&r.rig.relay.state.lock().unwrap());
        let before = camera(&r);
        let mut i = 0;
        while r.rig.relay.written() < 12 {
            i += 1;
            assert!(i < 300, "the ride does not move");
            r.rig.now += 100;
            let light = if i < 60 { 0.54 } else { 0.30 };
            let skins = r.rig.state.previews.skin();
            skins.lit("cam1", r.rig.now, || Some(light));
            ride_run::tick(&r.rig.state, &r.rig.cam, r.rig.now).await;
            r.rig.poll().await;
        }
        let sent = before.changes_to(&camera(&r));
        assert!(sent.iter().any(|c| c.key == SATURATION), "{sent:?}");
        if by_hand {
            let mut state = r.rig.relay.state.lock().unwrap();
            let gamma = &mut state.color.as_mut().unwrap().gamma;
            gamma.as_mut().unwrap().luma = -0.3;
        } else {
            r.set(json!({ "ride": false })).await;
        }
        r.rig.poll().await;
        r.rig.now += 100;
        ride_run::tick(&r.rig.state, &r.rig.cam, r.rig.now).await;
        let all = r.all("kazen");
        let moved: Vec<&Value> = all.iter().filter(|l| on(l, "ride")).collect();
        assert_eq!(moved.len(), 1, "by hand {by_hand}: {moved:?}");
        assert_eq!(moved[0]["changes"], json!(sent), "by hand {by_hand}");
    }
}

/// What the grader said, wrote and kept in a play with everything in it.
async fn play(now: u64, recorded: bool) -> (Vec<GradeStatus>, String, String) {
    let table = format!("{LIGHTS}scene_url = \"http://127.0.0.1:9/scene\"\n");
    let extra = if recorded { &table } else { "" };
    let mut r = Recorded::open(&format!("{TALLY}{extra}")).await;
    if !recorded {
        r.rig.state.grade = Grader::default();
    }
    r.rig.now = now;
    r.set(json!({ "mode": "auto", "look": "live" })).await;
    let mut said = Vec::new();
    for second in 0..420 {
        if recorded {
            r.scene(SCENES[second / 3 % SCENES.len()].0);
            r.lights(&match second % 7 {
                0 => json!({ "live": false, "zones": null }),
                1 => json!("no lights"),
                i => answer(json!({
                    "pastor": zone(i as f64 / 7.0, Value::Null),
                    "background_bars": zone(1.0, json!([i % 2, 0.2, 1 - i % 2])),
                })),
            });
        }
        r.rig.nobody = (200..220).contains(&second);
        r.rig.skin = match second {
            0..90 => skin(112.0, 0.10),
            90..160 => skin(119.0, 0.33),
            160..200 => skin(330.0, 0.6),
            300..360 => SkinReading {
                brightness: 0.30,
                ..skin(119.0, 0.25)
            },
            _ => skin(124.0, 0.12),
        };
        match second {
            60 => r.rig.relay.turn_kelvin(6000),
            30 | 240 => r.rig.on_the_switcher(1, 2),
            50 | 270 => r.rig.on_the_switcher(2, 3),
            _ => {}
        }
        *r.rig.relay.broken.lock().unwrap() = (100..104).contains(&second);
        r.rig.run(1).await;
        r.rig.poll().await;
        said.push(r.rig.says());
    }
    if recorded {
        let all = r.all("end");
        let lights = all.iter().filter(|l| on(l, "lights"));
        assert!(all.len() > 100 && lights.count() > 200);
    }
    let writes = serde_json::to_string(&*r.rig.relay.writes.lock().unwrap()).unwrap();
    let kept = serde_json::to_string(&r.rig.state.grade.store.doc()).unwrap();
    (said, writes, kept)
}

#[tokio::test]
async fn with_the_scene_and_the_record_every_decision_is_byte_for_byte_the_same() {
    // Ahead of the clock on the wall, which a restarted measurement looks at too.
    let now = wall_clock_ms() + 3_600_000;
    let (said, writes, kept) = play(now, false).await;
    let with = play(now, true).await;
    assert_eq!(said, with.0);
    assert_eq!(writes, with.1);
    assert_eq!(kept, with.2);
    use GradeStatus as S;
    for status in [S::Correcting, S::Locked, S::NoFace, S::ColouredLight] {
        assert!(said.contains(&status), "{status:?} was not played");
    }
    assert!(writes.len() > 1_000, "{writes}");
}

/// A pipe nobody reads: the writer stands still after 64 KB, as with a disk that hangs.
#[cfg(unix)]
#[test]
fn a_disk_that_hangs_never_holds_the_grader_up() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pipe");
    assert!(Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let (done, wait) = std::sync::mpsc::channel();
    // Its own thread, so that the test ends also when the grader does not.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let written = runtime.block_on(async {
            let mut rig = Rig::new(4500, true, TALLY, Grader::default()).await;
            let grade = std::mem::take(&mut rig.state.grade);
            rig.state.grade = grade.with_situation(Situation::open(Some(path)));
            rig.set(json!({ "mode": "auto" })).await;
            for i in 0..2_000 {
                // A cut is a line each time.
                rig.on_the_switcher(2 + i % 2, 4);
                situation::look(&rig.state, rig.now);
            }
            rig.run(30).await;
            tick(&rig.state, &rig.cam, rig.now).await;
            rig.relay.written()
        });
        done.send(written).unwrap();
    });
    let written = wait.recv_timeout(Duration::from_secs(60));
    assert!(written.expect("the grader stands") > 0);
}

#[test]
fn the_file_is_limited_and_one_old_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    let line = |i: usize| format!("{{\"line\":{}}}", i + 100);
    for i in 0..25 {
        append(&path, &line(i), 100).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() <= 100);
    }
    let numbers = |path: &Path| {
        let all = lines(path);
        all.iter()
            .map(|l| l["line"].as_u64().unwrap() - 100)
            .collect::<Vec<_>>()
    };
    let (before, now) = (numbers(&old(&path)), numbers(&path));
    let last: Vec<u64> = (25 - (before.len() + now.len()) as u64..25).collect();
    assert_eq!([before, now].concat(), last);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// After a power cut the next line does not hang on a torn one.
#[test]
fn a_torn_line_stays_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    std::fs::write(&path, "{\"a\":1}\n{\"b\":").unwrap();
    append(&path, "{\"c\":3}", 1_000).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text, "{\"a\":1}\n{\"b\":\n{\"c\":3}\n");
}

struct Service(std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The program itself: it asks Companion and for the lights and keeps the record beside the grader's file.
#[tokio::test(flavor = "multi_thread")]
async fn the_service_asks_for_the_scene_and_the_lights_and_records_them() {
    let companion = Companion::open().await;
    companion.says("live", Says::Word("1"));
    companion.says("scena", Says::Word("chvaly"));
    companion.says("lights", Says::Word(crate::lights_136::EXAMPLE));
    let lights = format!("lights_url = \"{}\"\n", companion.url("lights"));
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("bkshading.toml");
    let bind = "bind = \"127.0.0.1:0\"\n";
    std::fs::write(&config, format!("{bind}{}{lights}", companion.table())).unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let log = dir.path().join("log");
    let _service = Service(
        Command::new(env!("CARGO_BIN_EXE_bkshading"))
            .arg("--config")
            .arg(&config)
            .arg("--grade-file")
            .arg(state.join("grade.json"))
            .env("RUST_LOG", "info")
            .stdout(std::fs::File::create(&log).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let path = state.join(situation::DEFAULT_SITUATION_FILE);
    let chvaly = |l: &Value| l["scene"]["word"] == "chvaly" && l["live"] == true;
    until(&path, chvaly, || ());
    companion.says("scena", Says::Word("kazen"));
    let all = until(&path, |l| l["scene"]["word"] == "kazen", || ());
    assert!(on(&all[0], "start") && on(all.last().unwrap(), "scene"));
    let bright = |l: &Value| l["lights"]["pastor"]["strength"] == 0.7;
    until(&path, |l| bright(l) && l["scene"]["word"] == "kazen", || ());

    // The clock in the answer is another one every time: no reason for a line in the log.
    let asked = companion.asked("lights");
    let end = Instant::now() + Duration::from_secs(30);
    while companion.asked("lights") < asked + 4 {
        assert!(Instant::now() < end, "the lights are not asked for");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("lights")).collect();
    assert_eq!(lines.len(), 2, "the start and the first answer: {lines:?}");
}
