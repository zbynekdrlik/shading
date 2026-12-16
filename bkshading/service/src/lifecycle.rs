//! The panel's page-lifecycle log (shading#44): `POST /api/panel/lifecycle` takes a panel's
//! transitions (visible, hidden, socket open/closed, freeze, resume, pagehide, stall), logs ONE
//! INFO line per event and keeps the last [`KEPT_EVENTS`] in memory for
//! `GET /api/panel/lifecycle`.
//!
//! The journal is the durable log (`journalctl -u bkshading-service | grep "panel lifecycle"`):
//! no file, nothing to prune. The rules (checks, the event's wall-clock time) are
//! `bkshading_proto::lifecycle`. Panel telemetry, not rig state: shading-local, like the usage
//! log (design on shading#44).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bkshading_proto::lifecycle::{event_wall_ms, LifecycleBatch, LifecycleList, LifecycleRecord};

/// How many events `GET /api/panel/lifecycle` lists (the oldest go first).
pub const KEPT_EVENTS: usize = 200;

/// The last panel lifecycle events. Cheap to clone.
#[derive(Clone, Default)]
pub struct LifecycleLog {
    events: Arc<Mutex<VecDeque<LifecycleRecord>>>,
}

impl LifecycleLog {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<LifecycleRecord>> {
        // A poisoned lock means a panic elsewhere while holding it; the list is only pushed to
        // and trimmed, so it stays usable.
        self.events.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Logs and keeps a checked batch from `client` (its IP) received at `now_ms` (wall clock).
    /// Returns how many events it stored.
    pub fn record(&self, batch: &LifecycleBatch, client: &str, now_ms: u64) -> usize {
        let mut list = self.lock();
        for e in &batch.events {
            let at_ms = event_wall_ms(now_ms, batch.age_ms, e.age_ms);
            let ago_ms = now_ms - at_ms;
            match e.stalled_ms {
                Some(stalled_ms) => tracing::info!(
                    panel = %batch.panel,
                    client = %client,
                    event = %e.kind.text(),
                    age_ms = e.age_ms,
                    stalled_ms,
                    ago_ms,
                    "panel lifecycle"
                ),
                None => tracing::info!(
                    panel = %batch.panel,
                    client = %client,
                    event = %e.kind.text(),
                    age_ms = e.age_ms,
                    ago_ms,
                    "panel lifecycle"
                ),
            }
            if list.len() >= KEPT_EVENTS {
                list.pop_front();
            }
            list.push_back(LifecycleRecord {
                at_ms,
                received_ms: now_ms,
                panel: batch.panel.clone(),
                client: client.to_string(),
                kind: e.kind,
                age_ms: e.age_ms,
                stalled_ms: e.stalled_ms,
            });
        }
        batch.events.len()
    }

    /// The kept events, oldest first.
    pub fn list(&self) -> LifecycleList {
        LifecycleList {
            kept: KEPT_EVENTS,
            events: self.lock().iter().cloned().collect(),
        }
    }
}
