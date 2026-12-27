//! Whether the venue is live (shading#129): the custom variable `live` of Companion, `1` or `0`.
//!
//! While it is live the automatic grader writes nothing to any camera by itself ([`super::run`]). Companion is
//! only ever read. Without an answer the last value counts, and until the first one the venue is live.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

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
}

impl VenueConfig {
    pub fn poll_url(&self) -> Option<&str> {
        let url = self.live_url.as_deref().map(str::trim);
        url.filter(|u| !u.is_empty())
    }
}

/// What the grader knows of the venue. Cheap to clone.
#[derive(Clone, Default)]
pub struct Venue {
    /// Companion said that nobody watches.
    quiet: Arc<AtomicBool>,
}

impl Venue {
    pub fn is_live(&self) -> bool {
        !self.quiet.load(Ordering::Relaxed)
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

/// Reads `url` every `interval` as long as the service runs; nothing while it is switched off, and then it
/// counts as live until the next answer.
pub async fn follow(venue: Venue, url: String, interval: Duration, power: Arc<ServicePower>) {
    let client = match reqwest::Client::builder().timeout(POLL_TIMEOUT).build() {
        Ok(client) => client,
        Err(e) => {
            tracing::error!(error = %e, "venue: no HTTP client; it counts as live");
            return;
        }
    };
    tracing::info!(%url, "venue: asking Companion whether it is live");
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut said: Option<String> = None;
    let mut answers = true;
    loop {
        ticker.tick().await;
        if !power.is_on() {
            // Nobody asks now, so what was said last is old.
            said = None;
            venue.quiet.store(false, Ordering::Relaxed);
            continue;
        }
        match read(&client, &url).await {
            Ok(text) => {
                if !answers {
                    tracing::info!("venue: Companion answers again");
                }
                answers = true;
                if said.as_ref() != Some(&text) {
                    let live = says_live(&text);
                    venue.quiet.store(!live, Ordering::Relaxed);
                    let text = said.insert(text);
                    tracing::info!(live, said = %text.chars().take(40).collect::<String>(), "venue: live");
                }
            }
            Err(e) => {
                if answers {
                    tracing::warn!(error = %e, live = venue.is_live(), "venue: no answer from Companion, the last value counts");
                }
                answers = false;
            }
        }
    }
}
