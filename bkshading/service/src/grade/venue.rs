//! What Companion says about the venue: its custom variables `live` (shading#129), `1` or `0`, and
//! `scena` (shading#136), the word of the scene key pressed last.
//!
//! While it is live the automatic grader writes nothing to any camera by itself ([`super::run`]). Without an
//! answer the last value counts, and until the first one the venue is live. The scene is
//! shown and recorded, its change can begin a look at the colours ([`super::scene_look`]), and without an
//! answer it is not known.
//!
//! Companion is only ever read, with `GET`: a `POST` to the same address sets the variable, and the whole
//! rig follows it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bkshading_proto::scene::{Scene, VenueView};
use serde::Deserialize;

use crate::power::ServicePower;

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Companion is on the same network: a slower answer is none.
const POLL_TIMEOUT: Duration = Duration::from_millis(800);

/// The optional `[venue]` table.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VenueConfig {
    /// Where Companion gives the value. Absent or empty = nobody says whether it is live.
    #[serde(default)]
    pub live_url: Option<String>,
    /// Where it gives the scene. Absent or empty = nobody asks for it.
    #[serde(default)]
    pub scene_url: Option<String>,
}

fn address(url: &Option<String>) -> Option<&str> {
    let url = url.as_deref().map(str::trim);
    url.filter(|u| !u.is_empty())
}

impl VenueConfig {
    pub fn poll_url(&self) -> Option<&str> {
        address(&self.live_url)
    }

    pub fn scene_url(&self) -> Option<&str> {
        address(&self.scene_url)
    }
}

/// A variable of Companion that [`follow`] asks for.
pub trait Variable {
    /// For the log: what is asked, and what counts without an answer.
    const ASKED: &'static str;
    const WITHOUT: &'static str;

    /// It has another value now, or one again.
    fn says(&self, text: &str);
    /// Companion does not answer.
    fn silent(&self) {}
    /// Nobody asks any more.
    fn forget(&self);
}

/// What the grader knows of the venue. Cheap to clone.
#[derive(Clone, Default)]
pub struct Venue {
    /// Companion said that nobody watches.
    quiet: Arc<AtomicBool>,
    pub scene: SceneNow,
}

impl Venue {
    pub fn is_live(&self) -> bool {
        !self.quiet.load(Ordering::Relaxed)
    }

    /// Both, as far as `config` has them asked for.
    pub fn view(&self, config: &VenueConfig) -> VenueView {
        VenueView {
            scene: self.scene.get(),
            live: config.poll_url().map(|_| self.is_live()),
        }
    }
}

impl Variable for Venue {
    const ASKED: &'static str = "whether it is live";
    const WITHOUT: &'static str = "the last value counts";

    fn says(&self, text: &str) {
        let live = says_live(text);
        self.quiet.store(!live, Ordering::Relaxed);
        tracing::info!(live, said = %text.chars().take(40).collect::<String>(), "venue: live");
    }

    fn forget(&self) {
        self.quiet.store(false, Ordering::Relaxed);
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

/// Only a plain `0` says that the venue is not live.
fn says_live(text: &str) -> bool {
    text.trim() != "0"
}

async fn read(client: &reqwest::Client, url: &str) -> reqwest::Result<String> {
    let answer = client.get(url).send().await?.error_for_status()?;
    answer.text().await
}

/// Asks for what `config` names, each on its own: the scene never holds `live` up.
pub fn start(config: &VenueConfig, venue: &Venue, power: &Arc<ServicePower>, interval: Duration) {
    match config.poll_url() {
        Some(url) => {
            tokio::spawn(follow(venue.clone(), url.into(), interval, power.clone()));
        }
        None => tracing::info!("venue: no [venue] live_url in the config, the automatic holds cameras in program and preview"),
    }
    match config.scene_url() {
        Some(url) => {
            let scene = venue.scene.clone();
            tokio::spawn(follow(scene, url.into(), interval, power.clone()));
        }
        None => tracing::info!("venue: no [venue] scene_url in the config, the scene is not known"),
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
            tracing::error!(error = %e, "venue: no HTTP client, Companion is not asked {}", V::ASKED);
            return;
        }
    };
    tracing::info!(%url, "venue: asking Companion {}", V::ASKED);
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
                    tracing::info!(%url, "venue: Companion answers again");
                }
                answers = true;
                if said.as_ref() != Some(&text) {
                    variable.says(&text);
                    said = Some(text);
                }
            }
            Err(e) => {
                if answers {
                    tracing::warn!(error = %e, "venue: no answer from Companion, {}", V::WITHOUT);
                    said = None;
                    variable.silent();
                }
                answers = false;
            }
        }
    }
}
