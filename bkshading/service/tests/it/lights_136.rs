//! shading#136: the service reads the stage lights from BlinderKitten's read-only interface, on a loop of
//! its own and only ever with `GET`, and says them in `GET /api/grade`. The example is what the interface's
//! description on zbynekdrlik/blinderkitten#45 shows.

use std::time::Duration;

use bkshading::config::ServiceConfig;
use bkshading::grade::run::Grader;
use bkshading::grade::venue;
use bkshading_proto::rig::PowerState;
use serde_json::{json, Value};

use crate::grade_run_90::{Rig, TALLY};
use crate::scene_136::{until, venue_of, Companion, Says, OFTEN};

pub const EXAMPLE: &str = include_str!("../fixtures/lights.json");
/// With the lighting program off.
const OFF: &str = r#"{"live": false, "problem": "no DMX from BlinderKitten", "zones": {"pastor":
    {"live": false, "strength": null, "strength_avg": null, "colour": null, "kelvin": null, "mix": null,
     "flashing": null, "since": null, "steady_s": null, "lights": null}}}"#;

/// The interface's answer with these zones.
pub fn answer(zones: Value) -> Value {
    json!({ "live": true, "problem": null, "zones": zones })
}

pub fn zone(strength: f64, colour: Value) -> Value {
    json!({ "live": true, "strength_avg": strength, "colour": colour, "kelvin": null, "flashing": false })
}

async fn at(companion: &Companion) -> Rig {
    let lights = companion.url("lights");
    let table = companion.table();
    let extra = format!("{TALLY}{table}lights_url = \"{lights}\"\n");
    let rig = Rig::new(4500, true, &extra, Grader::default()).await;
    let (config, power) = (&rig.state.config.venue, rig.state.agg.power());
    venue::start(config, &rig.state.grade.venue, power, OFTEN);
    rig
}

fn view(lights: &Value) -> Value {
    let scene = json!({ "word": "kazen", "kind": "speech" });
    json!({ "scene": scene, "live": false, "lights": lights })
}

/// A companion with a scene that is not live.
async fn companion() -> Companion {
    let companion = Companion::open().await;
    companion.says("live", Says::Word("0"));
    companion.says("scena", Says::Word("kazen"));
    companion
}

#[tokio::test]
async fn the_lights_are_read_and_whatever_else_comes_is_not_known() {
    let companion = companion().await;
    companion.says("lights", Says::Word(EXAMPLE));
    let rig = at(&companion).await;
    let lights = view(&json!({
        "pastor": { "strength": 0.7, "kelvin": 5290 },
        "worship": { "strength": 0.0, "kelvin": 5290 },
        "backgroundBars": { "strength": 1.0, "colour": [0.0, 0.16, 1.0], "flashing": true },
    }));
    until(&rig, lights.clone()).await;
    // A good answer, but far too long to be read.
    let long = format!("{}{EXAMPLE}", " ".repeat(1_000_000));
    let long: &'static str = Box::leak(long.into_boxed_str());
    for other in [
        Says::Word(OFF),
        Says::Error,
        Says::Hangs,
        Says::Word("<html>"),
        Says::Word(""),
        Says::Word("[1, 2]"),
        Says::Word(long),
    ] {
        companion.says("lights", other);
        until(&rig, view(&json!({}))).await;
        companion.says("lights", Says::Word(EXAMPLE));
        until(&rig, lights.clone()).await;
    }
    // Switched off nobody asks, so nothing is known.
    let power = rig.state.agg.power().clone();
    assert!(power.change(PowerState::Off, |_| ()).is_ok());
    let nothing = json!({ "scene": null, "live": true, "lights": {} });
    until(&rig, nothing).await;
}

/// The lock of the colours hangs on `live`, the look after a change on the scene.
#[tokio::test]
async fn lights_that_never_answer_hold_neither_live_nor_the_scene_up() {
    let companion = companion().await;
    companion.says("lights", Says::Hangs);
    let rig = at(&companion).await;
    until(&rig, view(&json!({}))).await;
    let asked = |name| companion.asked(name);
    let end = std::time::Instant::now() + Duration::from_secs(20);
    let (live, scene, lights) = (asked("live"), asked("scena"), asked("lights"));
    while asked("live") < live + 4 || asked("scena") < scene + 4 {
        assert!(std::time::Instant::now() < end, "live or the scene waits");
        tokio::time::sleep(OFTEN).await;
    }
    assert!(asked("lights") <= lights + 1, "live waits for the lights");
}

#[tokio::test]
async fn without_a_lights_url_nothing_is_said_of_them() {
    let table = "[venue]\nscene_url = \"http://127.0.0.1:9/scene\"\n";
    let extra = format!("{TALLY}{table}");
    let rig = Rig::new(4500, true, &extra, Grader::default()).await;
    let venue = venue_of(&rig).await;
    assert!(
        venue.is_object() && venue.get("lights").is_none(),
        "{venue}"
    );
}

#[test]
fn the_config_takes_a_lights_url() {
    let load = |table: &str| ServiceConfig::from_toml_str(&format!("[venue]\n{table}\n"));
    let url = "http://songs-snv.lan:42010/api/lights";
    let venue = load(&format!("lights_url = \" {url} \"")).unwrap().venue;
    assert_eq!((venue.lights_url(), venue.scene_url()), (Some(url), None));
    assert_eq!(load("lights_url = \" \"").unwrap().venue.lights_url(), None);
    assert!(load("light_url = \"x\"").is_err());
}
