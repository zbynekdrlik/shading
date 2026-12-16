//! The panel's per-control usage log (shading#43, the fleet rule airuleset#1450): `POST /api/usage`
//! appends the panel's batches to a JSONL file, `GET /api/usage` answers the per-control summary.
//!
//! The file is [`DEFAULT_USAGE_FILE`] next to `--layout-file`, else next to `--config`
//! (`--usage-file` overrides), the same place as the layout and the on/off state: the service's own
//! writable files live together. One event per line, append-only, so a crash or a power cut loses at
//! most the line being written; a torn or foreign line is skipped (and counted) at load. Lines older
//! than [`USAGE_RETENTION_DAYS`] are dropped when the file loads (the file is rewritten atomically
//! then). The summary is kept in memory ([`UsageAggregate`]), built at load and updated per batch.
//! The rules (checks, retention, the summary) are `bkshading_proto::usage`.
//!
//! The usage log is telemetry about the panel, not rig state: it stays shading-local (not in the
//! dcontroller rig-service contract, design on shading#43).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bkshading_proto::usage::{
    is_expired, valid_event, UsageAggregate, UsageBatch, UsageEvent, UsageSummary,
    USAGE_RETENTION_DAYS,
};

use crate::layout::atomic_write;

/// The usage file's name, next to the layout file (else the config file).
pub const DEFAULT_USAGE_FILE: &str = "bkshading-usage.jsonl";

/// Where the usage file goes: `explicit` when given, else [`DEFAULT_USAGE_FILE`] in the layout
/// file's directory, else in the config file's, else `None` (memory only).
pub fn usage_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let beside = layout_file.or(config)?;
    let dir = beside.parent().unwrap_or_else(|| Path::new(""));
    Some(dir.join(DEFAULT_USAGE_FILE))
}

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
    /// Held across the append and the summary update, so the two never disagree.
    agg: Mutex<UsageAggregate>,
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
        let text = match std::fs::read(&path) {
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
                return Self::memory();
            }
        };
        let loaded = load_events(&text, now_ms);
        let mut agg = UsageAggregate::new();
        for e in &loaded.kept {
            agg.add(e);
        }
        if loaded.expired > 0 || loaded.broken > 0 {
            // Rewrite with the kept lines only: the retention holds and a torn line does not
            // glue onto the next append.
            match lines_of(&loaded.kept).and_then(|text| atomic_write(&path, &text)) {
                Ok(()) => tracing::info!(
                    file = %path.display(),
                    expired = loaded.expired,
                    broken = loaded.broken,
                    retention_days = USAGE_RETENTION_DAYS,
                    "usage: pruned"
                ),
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
            "usage: loaded"
        );
        UsageStore {
            inner: Arc::new(Inner {
                path: Some(path),
                agg: Mutex::new(agg),
            }),
        }
    }

    /// A store in memory only (tests, no file).
    pub fn memory() -> Self {
        UsageStore {
            inner: Arc::new(Inner {
                path: None,
                agg: Mutex::new(UsageAggregate::new()),
            }),
        }
    }

    /// The file the events are appended to, if any.
    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, UsageAggregate> {
        // A poisoned lock means a panic elsewhere while holding it; the summary is only ever
        // added to, so it stays usable.
        self.inner.agg.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Appends a checked batch to the file and the summary. A failed append is logged and the
    /// events still count in memory (the panel's flush is fire-and-forget).
    pub fn record(&self, batch: &UsageBatch, peer: &str) -> Recorded {
        let mut agg = self.lock();
        let persisted = match &self.inner.path {
            Some(path) if !batch.events.is_empty() => match append(path, &batch.events) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        peer,
                        file = %path.display(),
                        error = %e,
                        events = batch.events.len(),
                        "usage: append failed, the events count in memory only"
                    );
                    false
                }
            },
            Some(_) => true,
            None => false,
        };
        for e in &batch.events {
            agg.add(e);
        }
        tracing::debug!(
            peer,
            events = batch.events.len(),
            persisted,
            "usage: batch recorded"
        );
        Recorded {
            stored: batch.events.len(),
            persisted,
        }
    }

    /// The per-control summary; the automation rows only when asked.
    pub fn summary(&self, include_automation: bool) -> UsageSummary {
        self.lock().summary(include_automation)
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

/// One write of every line of the batch (append mode: each write lands at the end).
fn append(path: &Path, events: &[UsageEvent]) -> std::io::Result<()> {
    let text = lines_of(events)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    file.flush()
}
