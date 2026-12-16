//! The panel's per-control usage log (shading#43, the fleet rule airuleset#1450): `POST /api/usage`
//! appends the panel's batches to a JSONL file, `GET /api/usage` answers the per-control summary.
//!
//! The file is [`DEFAULT_USAGE_FILE`] next to `--layout-file`, else next to `--config`
//! (`--usage-file` overrides), the same place as the layout and the on/off state: the service's own
//! writable files live together. One event per line, append-only, so a crash or a power cut loses at
//! most the line being written; a torn or foreign line is skipped (and counted) at load. Lines older
//! than [`USAGE_RETENTION_DAYS`] are dropped when the file loads and once a day after (the file is
//! rewritten atomically then). The log is bounded: [`MAX_CONTROL_KEYS`] rows and [`MAX_FILE_BYTES`].
//! The summary is kept in memory ([`UsageAggregate`]), built at load and updated per batch.
//! The rules (checks, retention, the summary) are `bkshading_proto::usage`.
//!
//! The usage log is telemetry about the panel, not rig state: it stays shading-local (not in the
//! dcontroller rig-service contract, design on shading#43).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bkshading_proto::usage::{
    is_expired, valid_event, UsageAggregate, UsageBatch, UsageEvent, UsageRefusal, UsageSummary,
    MAX_CONTROL_KEYS, USAGE_RETENTION_DAYS,
};

use crate::client_budget::{ClientBudget, LINES_PER_CLIENT_PER_WINDOW};
use crate::layout::atomic_write;

fn usage_budget() -> ClientBudget {
    ClientBudget::new("usage", LINES_PER_CLIENT_PER_WINDOW)
}

/// The usage file's name, next to the layout file (else the config file).
pub const DEFAULT_USAGE_FILE: &str = "bkshading-usage.jsonl";

/// Where the usage file goes: `explicit` when given, else [`DEFAULT_USAGE_FILE`] in the layout
/// file's directory, else in the config file's, else `None` (memory only).
pub fn usage_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_USAGE_FILE)
}

/// The file's size cap: a batch that would pass it is refused (`full`). ~100 bytes an event, so
/// ~600 000 uses, far above a venue's 400 days.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// How often a running service drops the uses past the retention (file and summary), besides at
/// start: a service may run for months.
pub const PRUNE_EVERY_MS: u64 = 24 * 60 * 60 * 1000;

/// Wall-clock ms since the epoch (the retention cut at load).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// What [`load_events`] read from a file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LoadedEvents {
    /// The events within the retention, in file order.
    pub kept: Vec<UsageEvent>,
    /// Lines past the retention.
    pub expired: usize,
    /// Lines that are not a valid event (a torn last line after a power cut, a foreign line).
    pub broken: usize,
}

/// Splits a usage file's text into kept, expired and broken lines (empty lines are ignored).
pub fn load_events(text: &str, now_ms: u64) -> LoadedEvents {
    let mut out = LoadedEvents::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<UsageEvent>(line) {
            Ok(e) if valid_event(&e) => {
                if is_expired(e.ts, now_ms) {
                    out.expired += 1;
                } else {
                    out.kept.push(e);
                }
            }
            _ => out.broken += 1,
        }
    }
    out
}

/// What a recorded batch did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded {
    /// Events added to the summary.
    pub stored: usize,
    /// They are in the file too (false: memory only, or the append failed and was logged).
    pub persisted: bool,
}

/// The usage log: its file (if any) and the in-memory summary. Cheap to clone.
#[derive(Clone)]
pub struct UsageStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: Option<PathBuf>,
    state: Mutex<State>,
    /// Rows per client per minute (the post is unauthenticated, shading#44 review).
    budget: ClientBudget,
}

#[derive(Default)]
struct State {
    agg: UsageAggregate,
    /// The file's size as last known (the cap).
    file_bytes: u64,
    /// The file does not end in a newline (a torn line a failed prune left): the next append
    /// starts with one, so it never glues onto the torn line.
    needs_newline: bool,
    /// When the next retention prune runs (ms).
    next_prune_ms: u64,
    /// The append is failing: logged once per streak.
    append_failing: bool,
    /// The log is full: logged once per streak.
    full: bool,
}

/// The file's events and the state built from them, pruned at `now_ms`. `None` = not readable.
fn load_state(path: &Path, now_ms: u64) -> Option<State> {
    let text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(file = %path.display(), "usage: no file yet, starting empty");
            String::new()
        }
        Err(e) => {
            tracing::error!(
                file = %path.display(),
                error = %e,
                "usage: file not readable; the usage log lives in memory only so the file is \
                 never overwritten (fix its permissions and restart)"
            );
            return None;
        }
    };
    let loaded = load_events(&text, now_ms);
    let mut state = State {
        file_bytes: text.len() as u64,
        needs_newline: !text.is_empty() && !text.ends_with('\n'),
        next_prune_ms: now_ms.saturating_add(PRUNE_EVERY_MS),
        ..State::default()
    };
    for e in &loaded.kept {
        state.agg.add(e);
    }
    if loaded.expired > 0 || loaded.broken > 0 {
        // Rewrite with the kept lines only: the retention holds and a torn line is gone.
        let rewrite = lines_of(&loaded.kept)
            .and_then(|text| atomic_write(path, &text).map(|()| text.len() as u64));
        match rewrite {
            Ok(bytes) => {
                state.file_bytes = bytes;
                state.needs_newline = false;
                tracing::info!(
                    file = %path.display(),
                    expired = loaded.expired,
                    broken = loaded.broken,
                    retention_days = USAGE_RETENTION_DAYS,
                    "usage: pruned"
                );
            }
            Err(e) => tracing::error!(
                file = %path.display(),
                error = %e,
                expired = loaded.expired,
                broken = loaded.broken,
                "usage: prune rewrite failed, the file keeps its old lines"
            ),
        }
    }
    tracing::info!(
        file = %path.display(),
        events = loaded.kept.len(),
        rows = state.agg.len(),
        bytes = state.file_bytes,
        "usage: loaded"
    );
    Some(state)
}

impl UsageStore {
    /// A store over `path`, loaded and pruned at `now_ms`; in memory only when `path` is `None`
    /// or the file cannot be read.
    pub fn open(path: Option<PathBuf>, now_ms: u64) -> Self {
        let Some(path) = path else {
            tracing::warn!(
                "usage: no --config, --layout-file or --usage-file, the panel usage log lives in \
                 memory only and is lost at restart"
            );
            return Self::memory();
        };
        match load_state(&path, now_ms) {
            Some(state) => UsageStore {
                inner: Arc::new(Inner {
                    path: Some(path),
                    state: Mutex::new(state),
                    budget: usage_budget(),
                }),
            },
            None => Self::memory(),
        }
    }

    /// A store in memory only (tests, no file).
    pub fn memory() -> Self {
        UsageStore {
            inner: Arc::new(Inner {
                path: None,
                state: Mutex::new(State {
                    next_prune_ms: u64::MAX,
                    ..State::default()
                }),
                budget: usage_budget(),
            }),
        }
    }

    /// The per-client row budget (`POST /api/usage` admits a batch's events through it).
    pub fn budget(&self) -> &ClientBudget {
        &self.inner.budget
    }

    /// The file the events are appended to, if any.
    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock means a panic elsewhere while holding it; the summary is only ever
        // added to or rebuilt whole, so it stays usable.
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Appends a checked batch to the file and the summary at `now_ms`, or refuses it when the
    /// log is full. A failed append is logged (once per streak) and the events still count in
    /// memory (the panel's flush is fire-and-forget). Runs the daily prune when it is due.
    pub fn record(
        &self,
        batch: &UsageBatch,
        peer: &str,
        now_ms: u64,
    ) -> Result<Recorded, UsageRefusal> {
        let mut st = self.lock();
        // While appends fail, memory holds uses the file lacks: a rebuild from the file would
        // drop them, so the prune waits until an append succeeds again.
        if now_ms >= st.next_prune_ms && !st.append_failing {
            if let Some(path) = &self.inner.path {
                match load_state(path, now_ms) {
                    Some(fresh) => *st = fresh,
                    None => st.next_prune_ms = now_ms.saturating_add(PRUNE_EVERY_MS),
                }
            }
        }
        let text = lines_of(&batch.events).map_err(|_| UsageRefusal::Malformed)?;
        let new_keys = st.agg.new_keys(&batch.events);
        let over_keys = st.agg.len() + new_keys > MAX_CONTROL_KEYS;
        let over_bytes =
            self.inner.path.is_some() && st.file_bytes + text.len() as u64 + 1 > MAX_FILE_BYTES;
        if over_keys || over_bytes {
            if !st.full {
                tracing::warn!(
                    peer,
                    rows = st.agg.len(),
                    new_keys,
                    file_bytes = st.file_bytes,
                    "usage: log full, batches refused until it has room (logged once)"
                );
                st.full = true;
            }
            return Err(UsageRefusal::Full);
        }
        if st.full {
            tracing::info!(peer, "usage: log has room again");
            st.full = false;
        }
        let persisted = match &self.inner.path {
            Some(path) if !batch.events.is_empty() => {
                let lead = if st.needs_newline { "\n" } else { "" };
                match append(path, lead, &text) {
                    Ok(()) => {
                        st.file_bytes += (lead.len() + text.len()) as u64;
                        st.needs_newline = false;
                        if st.append_failing {
                            tracing::info!(peer, file = %path.display(), "usage: append works again");
                            st.append_failing = false;
                        }
                        true
                    }
                    Err(e) => {
                        if !st.append_failing {
                            tracing::warn!(
                                peer,
                                file = %path.display(),
                                error = %e,
                                events = batch.events.len(),
                                "usage: append failed, the events count in memory only (logged \
                                 once until it works again)"
                            );
                            st.append_failing = true;
                        }
                        false
                    }
                }
            }
            Some(_) => true,
            None => false,
        };
        for e in &batch.events {
            st.agg.add(e);
        }
        tracing::debug!(
            peer,
            events = batch.events.len(),
            persisted,
            "usage: batch recorded"
        );
        Ok(Recorded {
            stored: batch.events.len(),
            persisted,
        })
    }

    /// The per-control summary; the automation rows only when asked.
    pub fn summary(&self, include_automation: bool) -> UsageSummary {
        self.lock().agg.summary(include_automation)
    }
}

fn lines_of(events: &[UsageEvent]) -> std::io::Result<String> {
    let mut text = String::new();
    for e in events {
        text.push_str(&serde_json::to_string(e).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    Ok(text)
}

/// One write of the batch's lines (append mode: each write lands at the end).
fn append(path: &Path, lead: &str, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(format!("{lead}{text}").as_bytes())?;
    file.flush()
}
