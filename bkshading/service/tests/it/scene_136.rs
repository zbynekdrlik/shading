//! shading#136: the service reads the scene from Companion beside `live`, only ever with `GET`, and
//! says both in `GET /api/grade`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading::config::ServiceConfig;
use bkshading::grade::run::Grader;
use bkshading::grade::venue;
use bkshading_proto::rig::PowerState;
use serde_json::{json, Value};

use crate::grade_run_90::{Rig, TALLY};

pub const OFTEN: Duration = Duration::from_millis(10);

/// What a variable answers.
#[derive(Clone, Copy, PartialEq)]
pub enum Says {
    /// `NOW` in it is another number in every answer.
    Word(&'static str),
    Error,
    /// The connection stays open without an answer.
    Hangs,
}

/// Companion's custom variables, and every request that came.
#[derive(Clone, Default)]
pub struct Companion {
    says: Arc<Mutex<HashMap<&'static str, Says>>>,
    requests: Arc<Mutex<Vec<String>>>,
    address: String,
}

impl Companion {
    pub async fn open() -> Companion {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let companion = Companion {
            address: l.local_addr().unwrap().to_string(),
            ..Companion::default()
        };
        let answers = companion.clone();
        let app = axum::Router::new().fallback(
            move |method: axum::http::Method, uri: axum::http::Uri| async move {
                let asked = format!("{method} {}", uri.path());
                let count = {
                    let mut requests = answers.requests.lock().unwrap();
                    requests.push(asked);
                    requests.len()
                };
                let name = uri.path().split('/').nth(3).unwrap_or_default();
                let says = answers.says.lock().unwrap().get(name).copied();
                match says.unwrap_or(Says::Error) {
                    Says::Word(word) => Ok(word.replace("NOW", &count.to_string())),
                    Says::Error => Err(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
                    Says::Hangs => std::future::pending().await,
                }
            },
        );
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        companion
    }

    pub fn says(&self, name: &'static str, what: Says) {
        self.says.lock().unwrap().insert(name, what);
    }

    pub fn url(&self, name: &str) -> String {
        let address = &self.address;
        format!("http://{address}/api/custom-variable/{name}/value")
    }

    /// How often variable `name` was asked for.
    pub fn asked(&self, name: &str) -> usize {
        let get = format!("GET /api/custom-variable/{name}/value");
        let requests = self.requests.lock().unwrap();
        requests.iter().filter(|r| **r == get).count()
    }

    /// The `[venue]` table that names both.
    pub fn table(&self) -> String {
        let (live, scene) = (self.url("live"), self.url("scena"));
        format!("[venue]\nlive_url = \"{live}\"\nscene_url = \"{scene}\"\n")
    }
}

/// A service at a venue with that Companion, which it asks often.
async fn at(companion: &Companion) -> Rig {
    let extra = format!("{TALLY}{}", companion.table());
    let rig = Rig::new(4500, true, &extra, Grader::default()).await;
    let (config, power) = (&rig.state.config.venue, rig.state.agg.power());
    venue::start(config, &rig.state.grade.venue, power, OFTEN);
    rig
}

pub async fn venue_of(rig: &Rig) -> Value {
    let (_, v) = rig.call("GET", "/api/grade", Value::Null).await;
    v["venue"].clone()
}

/// Waits until `GET /api/grade` says `wanted`.
pub async fn until(rig: &Rig, wanted: Value) {
    let mut last = Value::Null;
    for _ in 0..500 {
        last = venue_of(rig).await;
        if last == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{last}, not {wanted}");
}

fn scene(word: &str, kind: &str, live: bool) -> Value {
    json!({ "scene": { "word": word, "kind": kind }, "live": live })
}

#[tokio::test]
async fn the_scene_is_read_beside_live_and_only_ever_with_get() {
    let companion = Companion::open().await;
    companion.says("live", Says::Word("0"));
    companion.says("scena", Says::Word(""));
    let rig = at(&companion).await;
    // No scene was pressed yet.
    until(&rig, scene("", "other", false)).await;
    companion.says("scena", Says::Word("chvaly\n"));
    until(&rig, scene("chvaly", "singing", false)).await;
    companion.says("live", Says::Word("1"));
    companion.says("scena", Says::Word("kazen"));
    until(&rig, scene("kazen", "speech", true)).await;
    // A word nobody told the service about is no error.
    companion.says("scena", Says::Word("krst"));
    until(&rig, scene("krst", "other", true)).await;

    let mut asked = companion.requests.lock().unwrap().clone();
    asked.sort();
    asked.dedup();
    let get = |name| format!("GET /api/custom-variable/{name}/value");
    assert_eq!(asked, [get("live"), get("scena")]);
}

#[tokio::test]
async fn without_an_answer_the_scene_is_not_known_and_live_keeps_its_last_value() {
    let companion = Companion::open().await;
    companion.says("live", Says::Word("0"));
    companion.says("scena", Says::Word("kazen"));
    let rig = at(&companion).await;
    until(&rig, scene("kazen", "speech", false)).await;
    companion.says("live", Says::Error);
    companion.says("scena", Says::Error);
    until(&rig, json!({ "scene": null, "live": false })).await;
    // The same word as before counts again.
    companion.says("scena", Says::Word("kazen"));
    until(&rig, scene("kazen", "speech", false)).await;
    // Switched off nobody asks, so nothing is known.
    let power = rig.state.agg.power().clone();
    assert!(power.change(PowerState::Off, |_| ()).is_ok());
    until(&rig, json!({ "scene": null, "live": true })).await;
}

/// What the lock of the colours hangs on must not wait for the scene.
#[tokio::test]
async fn a_scene_that_never_answers_does_not_hold_live_up() {
    let companion = Companion::open().await;
    companion.says("live", Says::Word("0"));
    companion.says("scena", Says::Hangs);
    let rig = at(&companion).await;
    until(&rig, json!({ "scene": null, "live": false })).await;
    // Four more answers while the first question for the scene is still open.
    let end = std::time::Instant::now() + Duration::from_secs(20);
    let (before, scenes) = (companion.asked("live"), companion.asked("scena"));
    while companion.asked("live") < before + 4 {
        assert!(std::time::Instant::now() < end, "live is not asked");
        tokio::time::sleep(OFTEN).await;
    }
    assert!(
        companion.asked("scena") <= scenes + 1,
        "live waits for the scene"
    );
}

#[tokio::test]
async fn without_a_scene_url_nothing_is_said_and_without_a_live_url_live_is_not_known() {
    let rig = Rig::new(4500, true, TALLY, Grader::default()).await;
    let (_, v) = rig.call("GET", "/api/grade", Value::Null).await;
    assert!(v.get("venue").is_none(), "{v}");
    assert!(v.get("reassess").is_some(), "{v}");

    let table = "[venue]\nscene_url = \"http://127.0.0.1:9/scene\"\n";
    let extra = format!("{TALLY}{table}");
    let rig = Rig::new(4500, true, &extra, Grader::default()).await;
    let unknown = json!({ "scene": null, "live": null });
    assert_eq!(venue_of(&rig).await, unknown);
}

#[test]
fn the_config_takes_a_scene_url_and_still_refuses_other_keys() {
    let load = |table: &str| ServiceConfig::from_toml_str(&format!("[venue]\n{table}\n"));
    let url = "http://companion.lan:8000/api/custom-variable/scena/value";
    let venue = load(&format!("scene_url = \" {url} \"")).unwrap().venue;
    assert_eq!((venue.scene_url(), venue.poll_url()), (Some(url), None));
    assert_eq!(load("scene_url = \"\"").unwrap().venue.scene_url(), None);
    assert!(load("scena_url = \"x\"").is_err());
}
