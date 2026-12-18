//! Which operator panels are open (shading#68): every panel's 2 s beat (`POST
//! /api/preview/viewer` with a [`PanelBeat`] body) lands here; `GET /api/panels` lists them and
//! `GET /api/status` carries the NAMED ones (`panels.<name>.live`, rig-service contract v2,
//! additive). Memory only: presence is "now", a restart starts empty and the panels beat again
//! within 2 s.
//!
//! The beat is unauthenticated (the rig LAN is the trust boundary, like the lifecycle log), so the
//! table is bounded: [`MAX_PANELS`] pages, a page unheard for [`FORGET_AFTER_MS`] is dropped.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::client_budget::ClientBudget;
use bkshading_proto::presence::{clean_panel_name, is_live, PanelBeat, PanelList, PanelPresence};

/// The most pages the table holds; a new one past it drops the longest-unheard.
pub const MAX_PANELS: usize = 64;

/// A page unheard this long is forgotten (10 min).
pub const FORGET_AFTER_MS: u64 = 600_000;

/// The most pages one client keeps (a notebook with a few tabs; a flood stays in its own share).
pub const MAX_PANELS_PER_CLIENT: usize = 8;

/// The key of the longest-unheard page, among `prefix`'s keys when given.
fn oldest(table: &BTreeMap<String, Entry>, prefix: Option<&str>) -> Option<String> {
    table
        .iter()
        .filter(|(k, _)| prefix.is_none_or(|p| k.starts_with(p)))
        .min_by_key(|(_, e)| e.last_ms)
        .map(|(k, _)| k.clone())
}

/// The longest page id kept (a random id is far shorter).
pub const MAX_PANEL_ID: usize = 64;

#[derive(Debug, Clone)]
struct Entry {
    panel: String,
    name: Option<String>,
    client: String,
    last_ms: u64,
    visible: bool,
    ws_open: bool,
}

/// WARN lines a client's refused beats may write per minute.
pub const BEAT_LINES_PER_WINDOW: usize = 10;

/// The panels heard from, keyed by (client, page id): another LAN host that posts a live page's
/// id makes its OWN entry, it cannot hide or rename the real panel (the lifecycle log's rule).
/// Cheap to clone.
#[derive(Clone)]
pub struct PresenceTable {
    inner: Arc<Mutex<BTreeMap<String, Entry>>>,
    budget: Arc<ClientBudget>,
}

impl Default for PresenceTable {
    fn default() -> Self {
        PresenceTable {
            inner: Arc::default(),
            budget: Arc::new(ClientBudget::new("panel beat", BEAT_LINES_PER_WINDOW)),
        }
    }
}

/// Why a beat was not taken (it still counts as a preview viewer when visible).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeatRefusal {
    /// An empty, too long or odd page id.
    BadPanel,
}

impl BeatRefusal {
    pub fn text(self) -> &'static str {
        match self {
            BeatRefusal::BadPanel => "bad-panel",
        }
    }
}

fn panel_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PANEL_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl PresenceTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// The WARN-line budget of refused beats, per client.
    pub fn budget(&self) -> &ClientBudget {
        &self.budget
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Entry>> {
        // Entries are replaced whole: a poisoned lock still holds whole entries.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// One beat from `client` at `now_ms`. A new page, a new name and a visibility or socket
    /// change are logged (INFO); a steady beat is not.
    pub fn beat(&self, beat: &PanelBeat, client: &str, now_ms: u64) -> Result<(), BeatRefusal> {
        if !panel_id_ok(&beat.panel) {
            return Err(BeatRefusal::BadPanel);
        }
        let name = beat.name.as_deref().and_then(clean_panel_name);
        let key = format!("{client} {}", beat.panel);
        let mut table = self.lock();
        table.retain(|_, e| now_ms.saturating_sub(e.last_ms) < FORGET_AFTER_MS);
        match table.get(&key) {
            None => tracing::info!(
                panel = %beat.panel,
                name = name.as_deref().unwrap_or("-"),
                client,
                visible = beat.visible,
                ws_open = beat.ws_open,
                "panel presence: new panel"
            ),
            Some(old)
                if old.visible != beat.visible
                    || old.ws_open != beat.ws_open
                    || old.name != name =>
            {
                tracing::info!(
                    panel = %beat.panel,
                    name = name.as_deref().unwrap_or("-"),
                    client,
                    visible = beat.visible,
                    ws_open = beat.ws_open,
                    "panel presence: changed"
                )
            }
            Some(_) => {}
        }
        if !table.contains_key(&key) {
            // A client past its own share drops ITS longest-unheard page (a flood of fresh ids
            // from one host never evicts another host's panel); a full table drops the oldest.
            let prefix = format!("{client} ");
            let own = table.keys().filter(|k| k.starts_with(&prefix)).count();
            let victim = if own >= MAX_PANELS_PER_CLIENT {
                oldest(&table, Some(&prefix))
            } else if table.len() >= MAX_PANELS {
                oldest(&table, None)
            } else {
                None
            };
            if let Some(victim) = victim {
                tracing::warn!(dropped = %victim, client, "panel presence: full, the longest-unheard page dropped");
                table.remove(&victim);
            }
        }
        table.insert(
            key,
            Entry {
                panel: beat.panel.clone(),
                name,
                client: client.to_string(),
                last_ms: now_ms,
                visible: beat.visible,
                ws_open: beat.ws_open,
            },
        );
        Ok(())
    }

    /// Every page heard in the last [`FORGET_AFTER_MS`], most recent first.
    pub fn list(&self, now_ms: u64) -> PanelList {
        let table = self.lock();
        let mut panels: Vec<PanelPresence> = table
            .values()
            .filter_map(|e| {
                let age_ms = now_ms.saturating_sub(e.last_ms);
                (age_ms < FORGET_AFTER_MS).then(|| PanelPresence {
                    panel: e.panel.clone(),
                    name: e.name.clone(),
                    client: e.client.clone(),
                    age_ms,
                    visible: e.visible,
                    ws_open: e.ws_open,
                    live: is_live(age_ms, e.visible),
                })
            })
            .collect();
        panels.sort_by_key(|p| p.age_ms);
        PanelList { panels }
    }
}
