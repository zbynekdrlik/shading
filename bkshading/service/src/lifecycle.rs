//! The panel's page-lifecycle log (shading#44): `POST /api/panel/lifecycle` takes a panel's
//! transitions (visible, hidden, socket open/closed, freeze, resume, pagehide, stall, sleep), logs
//! ONE INFO line per event and keeps the last [`KEPT_EVENTS`] in memory for
//! `GET /api/panel/lifecycle`.
//!
//! The journal is the durable log (`journalctl -u bkshading-service | grep "panel lifecycle"`):
//! no file, nothing to prune. The rules (checks, the event's wall-clock time) are
//! `bkshading_proto::lifecycle`. Panel telemetry, not rig state: shading-local, like the usage
//! log (design on shading#44).
//!
//! An event can arrive twice (a send whose answer was lost is sent again; a beacon carries the
//! batch of a send in flight): an event with a `seq` is stored once per (client, panel, seq). The
//! client is part of the key because the post is unauthenticated and panel ids are listed by the
//! GET: another LAN host must not silence a live panel by posting its seqs first (a real resend
//! comes from the same client). And each client has a line budget ([`ClientBudget`]).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use bkshading_proto::lifecycle::{event_wall_ms, LifecycleBatch, LifecycleList, LifecycleRecord};

use crate::client_budget::{ClientBudget, LIFECYCLE_LINES_PER_WINDOW};

/// How many events `GET /api/panel/lifecycle` lists (the oldest go first).
pub const KEPT_EVENTS: usize = 200;

/// How many seqs are remembered per panel (the smallest go first: a resend is of a recent one).
pub const SEEN_SEQS_PER_PANEL: usize = 512;

/// How many panels' seqs are remembered (the panel heard from longest ago goes first).
pub const SEEN_PANELS: usize = 256;

/// What one batch did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Recorded {
    /// Events logged and kept.
    pub stored: usize,
    /// Events already stored before (the same panel + seq), skipped.
    pub duplicates: usize,
    /// Events over the client's line budget, dropped (counted in the budget's WARN).
    pub dropped: usize,
}

#[derive(Default)]
struct PanelSeen {
    seqs: BTreeSet<u64>,
    last_ms: u64,
}

#[derive(Default)]
struct State {
    events: VecDeque<LifecycleRecord>,
    seen: HashMap<String, PanelSeen>,
}

impl State {
    /// Whether `seq` of `panel` (the key `"<client> <panel>"`) was stored already.
    fn seen(&self, panel: &str, seq: u64) -> bool {
        seq != 0 && self.seen.get(panel).is_some_and(|p| p.seqs.contains(&seq))
    }

    fn mark(&mut self, panel: &str, seq: u64, now_ms: u64) {
        if seq == 0 {
            return;
        }
        if !self.seen.contains_key(panel) && self.seen.len() >= SEEN_PANELS {
            if let Some(oldest) = self
                .seen
                .iter()
                .min_by_key(|(_, p)| p.last_ms)
                .map(|(k, _)| k.clone())
            {
                self.seen.remove(&oldest);
            }
        }
        let p = self.seen.entry(panel.to_string()).or_default();
        p.last_ms = now_ms;
        p.seqs.insert(seq);
        while p.seqs.len() > SEEN_SEQS_PER_PANEL {
            p.seqs.pop_first();
        }
    }
}

/// The last panel lifecycle events. Cheap to clone.
#[derive(Clone)]
pub struct LifecycleLog {
    state: Arc<Mutex<State>>,
    budget: Arc<ClientBudget>,
}

impl Default for LifecycleLog {
    fn default() -> Self {
        Self::with_budget(LIFECYCLE_LINES_PER_WINDOW)
    }
}

impl LifecycleLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// A log whose clients may write `per_window` lines per minute (tests use a small one).
    pub fn with_budget(per_window: usize) -> Self {
        Self {
            state: Arc::default(),
            budget: Arc::new(ClientBudget::new("panel lifecycle", per_window)),
        }
    }

    /// The per-client line budget (a refusal's WARN line counts too).
    pub fn budget(&self) -> &ClientBudget {
        &self.budget
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock means a panic elsewhere while holding it; the list is only pushed to
        // and trimmed, so it stays usable.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Logs and keeps a checked batch from `client` (its IP) received at `now_ms` (wall clock):
    /// an event already stored (panel + seq) is skipped, and only as many new events as the
    /// client's budget admits are logged.
    pub fn record(&self, batch: &LifecycleBatch, client: &str, now_ms: u64) -> Recorded {
        let name = batch
            .name
            .as_deref()
            .and_then(bkshading_proto::presence::clean_panel_name);
        let mut st = self.lock();
        let mut in_batch = BTreeSet::new();
        let key = format!("{client} {}", batch.panel);
        let fresh: Vec<_> = batch
            .events
            .iter()
            .filter(|e| !st.seen(&key, e.seq) && (e.seq == 0 || in_batch.insert(e.seq)))
            .collect();
        let duplicates = batch.events.len() - fresh.len();
        let admitted = self.budget.admit(client, fresh.len(), now_ms);
        for e in &fresh[..admitted] {
            let at_ms = event_wall_ms(now_ms, batch.age_ms, e.age_ms);
            let ago_ms = now_ms - at_ms;
            // Every optional field is written only when set (`None` is skipped by `tracing`).
            tracing::info!(
                panel = %batch.panel,
                name = name.as_deref().unwrap_or("-"),
                client = %client,
                event = %e.kind.text(),
                seq = e.seq,
                age_ms = e.age_ms,
                stalled_ms = e.stalled_ms,
                wall_gap_ms = e.wall_gap_ms,
                ago_ms,
                "panel lifecycle"
            );
            if st.events.len() >= KEPT_EVENTS {
                st.events.pop_front();
            }
            st.events.push_back(LifecycleRecord {
                at_ms,
                received_ms: now_ms,
                panel: batch.panel.clone(),
                name: name.clone(),
                client: client.to_string(),
                kind: e.kind.clone(),
                age_ms: e.age_ms,
                seq: e.seq,
                stalled_ms: e.stalled_ms,
                wall_gap_ms: e.wall_gap_ms,
            });
            st.mark(&key, e.seq, now_ms);
        }
        if duplicates > 0 {
            tracing::debug!(
                panel = %batch.panel,
                client = %client,
                duplicates,
                "panel lifecycle: events already stored, skipped"
            );
        }
        Recorded {
            stored: admitted,
            duplicates,
            dropped: fresh.len() - admitted,
        }
    }

    /// The kept events, oldest first.
    pub fn list(&self) -> LifecycleList {
        LifecycleList {
            kept: KEPT_EVENTS,
            events: self.lock().events.iter().cloned().collect(),
        }
    }
}
