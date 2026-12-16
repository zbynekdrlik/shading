//! Per-control UI usage (shading#43, the fleet rule airuleset#1450): which panel controls the
//! operators actually use, so adding or removing a control is judged from data.
//!
//! The panel records every control generically (one delegated listener, the control's `data-role`
//! as its id, the camera from the enclosing camera card) and posts batches of [`UsageEvent`]s
//! (`POST /api/usage`). The service appends them to a JSONL file and keeps a [`UsageAggregate`];
//! `GET /api/usage` answers its [`UsageSummary`]: per (page, control, camera) the count, the
//! distinct days, the first and the last use. Automation traffic (Playwright,
//! `navigator.webdriver`) is kept apart and left out unless asked for.
//!
//! Pure and IO-free: the panel builds the events with these types, the service validates and
//! aggregates with these rules. No value a control carries is ever recorded (a PIN box is an input).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// How long an event is kept: older lines are dropped when the service loads the file.
pub const USAGE_RETENTION_DAYS: u64 = 400;

/// [`USAGE_RETENTION_DAYS`] in ms.
pub const USAGE_RETENTION_MS: u64 = USAGE_RETENTION_DAYS * 24 * 60 * 60 * 1000;

/// The most events one batch may carry (the panel sends every 5 s; a human does not click 100/s).
pub const MAX_BATCH_EVENTS: usize = 500;

/// The most distinct (automation, page, control, camera) rows the summary keeps. The panel has
/// ~100 controls x 8 cameras; a batch that would pass the cap is refused.
pub const MAX_CONTROL_KEYS: usize = 10_000;

/// The longest page, control or camera id accepted.
pub const MAX_ID_LEN: usize = 96;

/// What the operator did to the control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsageKind {
    /// A button or anything clickable that is not a form field.
    Click,
    /// A form field's committed change (a slider released, a box left, a radio picked).
    Change,
}

/// One use of one control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageEvent {
    /// The page the control is on (`location.pathname`).
    pub page: String,
    /// The control's id: the `data-role` of the control or its nearest ancestor.
    pub control: String,
    /// The camera of the enclosing camera card; `None` outside a card.
    #[serde(default)]
    pub cam: Option<String>,
    pub kind: UsageKind,
    /// The browser's wall clock at the use, ms since the epoch.
    pub ts: u64,
    /// The browser's LOCAL date of the use, `YYYY-MM-DD` (distinct days are local days).
    pub day: String,
    /// The page runs under automation (`navigator.webdriver`): a test, never an operator.
    #[serde(default)]
    pub automation: bool,
}

/// One `POST /api/usage` body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBatch {
    pub events: Vec<UsageEvent>,
}

/// Why the service refused a batch (answered 200 with `{"error": <word>}`: Chromium logs every
/// 4xx as a console error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRefusal {
    /// The body is not a usage batch.
    Malformed,
    /// More than [`MAX_BATCH_EVENTS`] events.
    TooMany,
    /// An event has an empty / too long / control-character id, a bad day or no time.
    Invalid,
    /// The log is full ([`MAX_CONTROL_KEYS`] distinct controls, or the file at its size cap):
    /// a looping or foreign sender cannot fill the service's disk or memory.
    Full,
}

impl UsageRefusal {
    /// The wire word.
    pub fn text(self) -> &'static str {
        match self {
            UsageRefusal::Malformed => "malformed",
            UsageRefusal::TooMany => "too-many",
            UsageRefusal::Invalid => "invalid",
            UsageRefusal::Full => "full",
        }
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID_LEN && !s.chars().any(char::is_control)
}

/// `YYYY-MM-DD` with a month 01-12 and a day 01-31.
pub fn valid_day(day: &str) -> bool {
    let b = day.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if !(digits(0..4) && digits(5..7) && digits(8..10)) {
        return false;
    }
    let month: u8 = day[5..7].parse().unwrap_or(0);
    let dom: u8 = day[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&dom)
}

/// Whether one event may be stored.
pub fn valid_event(e: &UsageEvent) -> bool {
    valid_id(&e.page)
        && valid_id(&e.control)
        && e.cam.as_deref().is_none_or(valid_id)
        && e.ts > 0
        && valid_day(&e.day)
}

/// Parses and checks one `POST /api/usage` body. One bad event refuses the whole batch (the panel
/// builds every event the same way, so a bad one means a broken or foreign sender).
pub fn parse_batch(body: &str) -> Result<UsageBatch, UsageRefusal> {
    let batch: UsageBatch = serde_json::from_str(body).map_err(|_| UsageRefusal::Malformed)?;
    if batch.events.len() > MAX_BATCH_EVENTS {
        return Err(UsageRefusal::TooMany);
    }
    if !batch.events.iter().all(valid_event) {
        return Err(UsageRefusal::Invalid);
    }
    Ok(batch)
}

/// Whether an event at `ts` is past the retention at `now_ms` (a `ts` in the future is kept).
pub fn is_expired(ts: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(ts) > USAGE_RETENTION_MS
}

/// One control's usage in the summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    pub page: String,
    pub control: String,
    pub cam: Option<String>,
    /// How many times it was used.
    pub count: u64,
    /// On how many distinct local days.
    pub days: u64,
    /// The first and the last use, ms since the epoch.
    pub first: u64,
    pub last: u64,
}

/// `GET /api/usage`: the operators' usage, most used first; the automation's only on
/// `?include=automation`, apart from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub retention_days: u64,
    pub controls: Vec<UsageRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<Vec<UsageRow>>,
}

#[derive(Debug, Clone, Default)]
struct Acc {
    count: u64,
    days: BTreeSet<String>,
    first: u64,
    last: u64,
}

/// (automation, page, control, camera)
type Key = (bool, String, String, Option<String>);

/// The running usage per control, built from every stored event.
#[derive(Debug, Clone, Default)]
pub struct UsageAggregate {
    rows: BTreeMap<Key, Acc>,
}

impl UsageAggregate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one event.
    pub fn add(&mut self, e: &UsageEvent) {
        let key = (
            e.automation,
            e.page.clone(),
            e.control.clone(),
            e.cam.clone(),
        );
        let acc = self.rows.entry(key).or_default();
        if acc.count == 0 {
            acc.first = e.ts;
            acc.last = e.ts;
        } else {
            acc.first = acc.first.min(e.ts);
            acc.last = acc.last.max(e.ts);
        }
        acc.count += 1;
        acc.days.insert(e.day.clone());
    }

    /// How many distinct rows the summary holds.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows the batch would add.
    pub fn new_keys(&self, events: &[UsageEvent]) -> usize {
        let mut new = BTreeSet::new();
        for e in events {
            let key = (
                e.automation,
                e.page.clone(),
                e.control.clone(),
                e.cam.clone(),
            );
            if !self.rows.contains_key(&key) {
                new.insert(key);
            }
        }
        new.len()
    }

    fn rows(&self, automation: bool) -> Vec<UsageRow> {
        let mut rows: Vec<UsageRow> = self
            .rows
            .iter()
            .filter(|((a, ..), _)| *a == automation)
            .map(|((_, page, control, cam), acc)| UsageRow {
                page: page.clone(),
                control: control.clone(),
                cam: cam.clone(),
                count: acc.count,
                days: acc.days.len() as u64,
                first: acc.first,
                last: acc.last,
            })
            .collect();
        // Most used first; the map's key order breaks ties (stable sort).
        rows.sort_by_key(|r| std::cmp::Reverse(r.count));
        rows
    }

    /// The summary; the automation rows only when `include_automation`.
    pub fn summary(&self, include_automation: bool) -> UsageSummary {
        UsageSummary {
            retention_days: USAGE_RETENTION_DAYS,
            controls: self.rows(false),
            automation: include_automation.then(|| self.rows(true)),
        }
    }
}
