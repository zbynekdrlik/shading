//! What Companion says about the venue: its custom variables `live` (shading#129), `1` or `0`, and
//! `scena` (shading#136), the word of the scene key pressed last.
//!
//! While it is live, and for some minutes after, the automatic grader writes nothing to any camera by itself
//! ([`super::run`]). Without an answer the last value counts, and until the first one the venue is live. The
//! scene is shown and recorded, its change can begin a look at the colours ([`super::scene_look`]), and without an
//! answer it is not known.
//!
//! Companion is only ever read, with `GET`: a `POST` to the same address sets the variable, and the whole
//! rig follows it.
//!
//! The stage lights (shading#136) come the same way from BlinderKitten's read-only interface. They are
//! shown and recorded and decide nothing.
//!
//! A person's key sets `live` and nothing puts it back, so the program that sends the event is asked too, when
//! the configuration names it (shading#141): [`LiveNow`].

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::scene::{Lights, Scene, VenueView};
use serde::Deserialize;

use crate::power::ServicePower;

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Companion is on the same network: a slower answer is none.
const POLL_TIMEOUT: Duration = Duration::from_millis(800);
/// So much of an answer is read; the longest one, the lights', has a few KB.
const MOST_BYTES: usize = 64 * 1024;

/// The key says live and nothing goes out for so long: LIVE OFF was forgotten. It can be pressed well before
/// the start, and a stream that breaks for a while must not free the colours.
pub const FORGOTTEN: Duration = Duration::from_secs(30 * 60);
/// So long after an event the colours stay locked (shading#136): the camera in program is still watched in
/// the hall, and the light is another one at once.
pub const AFTER: Duration = Duration::from_secs(10 * 60);
/// A shorter one was a key pressed by mistake.
pub const AN_EVENT: Duration = Duration::from_secs(60);

/// The optional `[venue]` table.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueConfig {
    /// Where Companion gives the value. Absent or empty = nobody says whether it is live.
    #[serde(default)]
    pub live_url: Option<String>,
    /// The status of the restreamer, whose `event_live` says that an event goes out. Absent or empty =
    /// Companion's value counts alone. Asked only beside `live_url`.
    #[serde(default)]
    pub stream_url: Option<String>,
    /// Where it gives the scene. Absent or empty = nobody asks for it.
    #[serde(default)]
    pub scene_url: Option<String>,
    /// Where BlinderKitten's read-only interface gives the stage lights. Absent or empty = nobody asks.
    #[serde(default)]
    pub lights_url: Option<String>,
}

fn address(url: &Option<String>) -> Option<&str> {
    let url = url.as_deref().map(str::trim);
    url.filter(|u| !u.is_empty())
}

impl VenueConfig {
    pub fn poll_url(&self) -> Option<&str> {
        address(&self.live_url)
    }

    pub fn stream_url(&self) -> Option<&str> {
        address(&self.stream_url)
    }

    pub fn scene_url(&self) -> Option<&str> {
        address(&self.scene_url)
    }

    pub fn lights_url(&self) -> Option<&str> {
        address(&self.lights_url)
    }
}

/// A variable of Companion, or the lights, that [`follow`] asks for.
pub trait Variable {
    /// For the log: who is asked, what is asked, and what counts without an answer.
    const WHO: &'static str = "Companion";
    const ASKED: &'static str;
    const WITHOUT: &'static str;

    /// It has another value now, or one again.
    fn says(&self, text: &str);
    /// There is no answer.
    fn silent(&self) {}
    /// Nobody asks any more.
    fn forget(&self);
}

/// Whether it is live, from the key and from the program that sends; pure.
#[derive(Debug, Default)]
pub struct LiveNow {
    /// What the key said last, and since when. `None` = nothing yet, which is live.
    key: Option<(bool, Instant)>,
    /// Whether an event goes out; `None` = not known.
    sends: Option<bool>,
    /// Since when none does. Kept while there is no answer.
    stopped: Option<Instant>,
    /// Since when it counts as live, and when the last event was over.
    began: Option<Instant>,
    ended: Option<Instant>,
}

impl LiveNow {
    pub fn key(&mut self, live: bool, now: Instant) {
        if self.key.is_none_or(|k| k.0 != live) {
            self.key = Some((live, now));
        }
    }

    pub fn sends(&mut self, sends: Option<bool>, now: Instant) {
        self.sends = sends;
        match sends {
            Some(true) => self.stopped = None,
            Some(false) => self.stopped = self.stopped.or(Some(now)),
            None => {}
        }
    }

    /// Nobody asks any more.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Whether it counts as live at `now`.
    pub fn counts(&self, now: Instant) -> bool {
        if self.sends == Some(true) {
            return true;
        }
        let Some((live, since)) = self.key else {
            return true;
        };
        let stopped = self.stopped.filter(|_| self.sends == Some(false));
        let forgotten =
            stopped.is_some_and(|at| now.saturating_duration_since(at.max(since)) >= FORGOTTEN);
        live && !forgotten
    }

    /// Whether the colours are locked at `now`: while it is live and for [`AFTER`] an event. Only when it
    /// is asked does it see one begin and end, so the automatic asks at every look.
    pub fn locks(&mut self, now: Instant) -> bool {
        if self.counts(now) {
            // Before the first answer nobody knows it.
            if self.sends == Some(true) || self.key.is_some_and(|k| k.0) {
                self.began.get_or_insert(now);
            }
            return true;
        }
        let began = self.began.take();
        if began.is_some_and(|at| now.saturating_duration_since(at) >= AN_EVENT) {
            self.ended = Some(now);
        }
        self.ended
            .is_some_and(|at| now.saturating_duration_since(at) < AFTER)
    }
}

#[derive(Default)]
struct Asked {
    live: LiveNow,
    /// What the log said last.
    counted: Option<bool>,
}

/// What the grader knows of the venue. Cheap to clone.
#[derive(Clone, Default)]
pub struct Venue {
    asked: Arc<Mutex<Asked>>,
    pub scene: SceneNow,
    pub lights: LightsNow,
}

impl Venue {
    fn lock(&self) -> MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_live(&self) -> bool {
        let mut asked = self.lock();
        let now = Instant::now();
        asked.live.locks(now);
        let live = asked.live.counts(now);
        if asked.counted.replace(live) != Some(live) {
            tracing::info!(live, from = ?asked.live, "venue: counts as live");
        }
        live
    }

    /// Whether the automatic may not touch the colours: see [`LiveNow::locks`].
    pub fn locks(&self) -> bool {
        self.lock().live.locks(Instant::now())
    }

    /// All of it, as far as `config` has them asked for.
    pub fn view(&self, config: &VenueConfig) -> VenueView {
        VenueView {
            scene: self.scene.get(),
            live: config.poll_url().map(|_| self.is_live()),
            lights: config.lights_url().map(|_| self.lights.get()),
        }
    }
}

impl Variable for Venue {
    const ASKED: &'static str = "whether it is live";
    const WITHOUT: &'static str = "the last value counts";

    fn says(&self, text: &str) {
        let live = says_live(text);
        self.lock().live.key(live, Instant::now());
        tracing::info!(live, said = %text.chars().take(40).collect::<String>(), "venue: live");
    }

    fn forget(&self) {
        self.lock().live.forget();
    }
}

/// The program that sends the event, asked for a [`Venue`].
struct Sender(Venue);

impl Sender {
    fn tells(&self, sends: Option<bool>) {
        self.0.lock().live.sends(sends, Instant::now());
    }
}

impl Variable for Sender {
    const WHO: &'static str = "the restreamer";
    const ASKED: &'static str = "whether an event goes out";
    const WITHOUT: &'static str = "Companion's value counts alone";

    fn says(&self, text: &str) {
        let answer: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let sends = answer["event_live"].as_bool();
        tracing::info!(?sends, "venue: the restreamer");
        self.tells(sends);
    }

    fn silent(&self) {
        self.tells(None);
    }

    fn forget(&self) {
        self.0.lock().live.forget();
    }
}

/// The scene; `None` = not known. Cheap to clone.
#[derive(Clone, Default)]
pub struct SceneNow(Arc<Mutex<Option<Scene>>>);

impl SceneNow {
    fn lock(&self) -> MutexGuard<'_, Option<Scene>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Option<Scene> {
        self.lock().clone()
    }
}

impl Variable for SceneNow {
    const ASKED: &'static str = "for the scene";
    const WITHOUT: &'static str = "the scene is not known";

    fn says(&self, text: &str) {
        let scene = Scene::of(text);
        tracing::info!(word = %scene.word, kind = ?scene.kind, "venue: scene");
        *self.lock() = Some(scene);
    }

    fn silent(&self) {
        *self.lock() = None;
    }

    fn forget(&self) {
        self.silent();
    }
}

/// The stage lights; empty = not known. Cheap to clone.
#[derive(Clone, Default)]
pub struct LightsNow(Arc<Mutex<Told>>);

#[derive(Default)]
struct Told {
    lights: Lights,
    /// What the log said last: known or not.
    known: Option<bool>,
}

impl LightsNow {
    fn lock(&self) -> MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Lights {
        self.lock().lights.clone()
    }
}

impl Variable for LightsNow {
    const WHO: &'static str = "BlinderKitten";
    const ASKED: &'static str = "for the lights";
    const WITHOUT: &'static str = "the lights are not known";

    /// Comes with every answer, because the time is in it.
    fn says(&self, text: &str) {
        let answer: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let lights = Lights::of(&answer);
        let known = lights.known();
        let mut told = self.lock();
        if told.known != Some(known) {
            let problem = answer["problem"].as_str().unwrap_or_default();
            let problem: String = problem.chars().take(80).collect();
            tracing::info!(known, %problem, "venue: the lights");
        }
        *told = Told {
            lights,
            known: Some(known),
        };
    }

    fn silent(&self) {
        *self.lock() = Told::default();
    }

    fn forget(&self) {
        self.silent();
    }
}

/// Only a plain `0` says that the venue is not live.
fn says_live(text: &str) -> bool {
    text.trim() != "0"
}

async fn read(client: &reqwest::Client, url: &str) -> reqwest::Result<String> {
    let mut answer = client.get(url).send().await?.error_for_status()?;
    let mut read = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        read.extend_from_slice(&chunk);
        if read.len() > MOST_BYTES {
            read.truncate(MOST_BYTES);
            break;
        }
    }
    Ok(String::from_utf8_lossy(&read).into_owned())
}

/// Asks for what `config` names, each on its own: none of them holds `live` up.
pub fn start(config: &VenueConfig, venue: &Venue, power: &Arc<ServicePower>, interval: Duration) {
    match config.poll_url() {
        Some(url) => {
            tokio::spawn(follow(venue.clone(), url.into(), interval, power.clone()));
        }
        None => tracing::info!("venue: no [venue] live_url in the config, the automatic holds cameras in program and preview"),
    }
    match config.poll_url().and(config.stream_url()) {
        Some(url) => {
            let sender = Sender(venue.clone());
            tokio::spawn(follow(sender, url.into(), interval, power.clone()));
        }
        None => tracing::info!(
            "venue: no [venue] stream_url beside live_url in the config, a forgotten key stays"
        ),
    }
    match config.scene_url() {
        Some(url) => {
            let scene = venue.scene.clone();
            tokio::spawn(follow(scene, url.into(), interval, power.clone()));
        }
        None => tracing::info!("venue: no [venue] scene_url in the config, the scene is not known"),
    }
    match config.lights_url() {
        Some(url) => {
            let lights = venue.lights.clone();
            tokio::spawn(follow(lights, url.into(), interval, power.clone()));
        }
        None => {
            tracing::info!("venue: no [venue] lights_url in the config, the lights are not known")
        }
    }
}

/// Reads `variable` at `url` every `interval` as long as the service runs; nothing while it is switched
/// off, and then what was said counts no more until the next answer.
pub async fn follow<V: Variable>(
    variable: V,
    url: String,
    interval: Duration,
    power: Arc<ServicePower>,
) {
    let client = match reqwest::Client::builder().timeout(POLL_TIMEOUT).build() {
        Ok(client) => client,
        Err(e) => {
            tracing::error!(error = %e, "venue: no HTTP client, {} is not asked {}", V::WHO, V::ASKED);
            return;
        }
    };
    tracing::info!(%url, "venue: asking {} {}", V::WHO, V::ASKED);
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut said: Option<String> = None;
    let mut answers = true;
    loop {
        ticker.tick().await;
        if !power.is_on() {
            // Nobody asks now, so what was said last is old.
            said = None;
            variable.forget();
            continue;
        }
        match read(&client, &url).await {
            Ok(text) => {
                if !answers {
                    tracing::info!(%url, "venue: {} answers again", V::WHO);
                }
                answers = true;
                if said.as_ref() != Some(&text) {
                    variable.says(&text);
                    said = Some(text);
                }
            }
            Err(e) => {
                if answers {
                    tracing::warn!(error = %e, "venue: no answer from {}, {}", V::WHO, V::WITHOUT);
                    said = None;
                    variable.silent();
                }
                answers = false;
            }
        }
    }
}
