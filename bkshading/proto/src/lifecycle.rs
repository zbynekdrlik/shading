//! The panel's page-lifecycle log (shading#44): why a panel went silent.
//!
//! 12.12.2026 the PP grading notebook's panel stopped every request at 17:09:35 (not even the 2 s
//! viewer post) and nothing could tell whether the page was hidden, frozen by Chrome, throttled or
//! had lost its socket. So the panel records its own transitions ([`LifecycleKind`]), each with its
//! monotonic page age, and posts them as a [`LifecycleBatch`] (`POST /api/panel/lifecycle`). The
//! service logs one INFO line per event (the journal is the durable log) and keeps the last ones
//! in memory for `GET /api/panel/lifecycle` ([`LifecycleRecord`]).
//!
//! Pure and IO-free: the panel builds the batches with these types, the service checks them with
//! [`parse_batch`]. Kept apart from the usage log (`usage`), which means "a person operated a
//! control" (design on shading#44).

use serde::{Deserialize, Serialize};

/// The most events one batch may carry (the panel queues at most
/// [`MAX_QUEUED_EVENTS`] between two sends).
pub const MAX_BATCH_EVENTS: usize = 200;

/// The most events the panel keeps while the service is unreachable (the oldest go first).
pub const MAX_QUEUED_EVENTS: usize = 100;

/// The longest panel id accepted (the panel makes 12 hex digits).
pub const MAX_PANEL_ID_LEN: usize = 64;

/// The service's endpoint.
pub const LIFECYCLE_URL: &str = "/api/panel/lifecycle";

/// What happened to the page. On the wire the kebab-case word ([`LifecycleKind::text`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleKind {
    /// The panel started (page load).
    Start,
    /// `visibilitychange` to visible.
    Visible,
    /// `visibilitychange` to hidden (minimised, another tab, a covered kiosk view).
    Hidden,
    /// The `/ws` push socket opened.
    WsOpen,
    /// The `/ws` push socket closed.
    WsClosed,
    /// Chrome froze the page (Page Lifecycle `freeze`): no timer, no request until `resume`.
    Freeze,
    /// Chrome resumed a frozen page.
    Resume,
    /// The page is being left or put into the back/forward cache.
    Pagehide,
    /// The clock tick of a visible page came more than [`STALL_MS`] late on the page's monotonic
    /// clock: `stalledMs` is the monotonic gap between the two ticks, `wallGapMs` the wall-clock
    /// gap. The page ran no timer for that long; the event does not say why.
    Stall,
    /// Between two clock ticks the wall clock moved more than [`STALL_MS`] further than the
    /// page's monotonic clock: the machine was suspended (the monotonic clock stops in a sleep) or
    /// the wall clock was set. `stalledMs` / `wallGapMs` as for [`LifecycleKind::Stall`].
    Sleep,
    /// A word this build does not know (a newer panel), kept as sent (cleaned by
    /// [`clean_kind_word`]) so the journal and the list still show it. Never a refused batch.
    Other(String),
}

/// The longest kind word kept from a newer panel.
pub const MAX_KIND_LEN: usize = 32;

/// A kind word this build does not know, made safe for a journal line: only `[a-z0-9-]` kept
/// (upper case lowered), at most [`MAX_KIND_LEN`] characters; nothing left = `unknown`.
pub fn clean_kind_word(raw: &str) -> String {
    let word: String = raw
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(MAX_KIND_LEN)
        .collect();
    if word.is_empty() {
        "unknown".to_string()
    } else {
        word
    }
}

impl LifecycleKind {
    /// The wire word (the journal line's `event=`).
    pub fn text(&self) -> &str {
        match self {
            LifecycleKind::Start => "start",
            LifecycleKind::Visible => "visible",
            LifecycleKind::Hidden => "hidden",
            LifecycleKind::WsOpen => "ws-open",
            LifecycleKind::WsClosed => "ws-closed",
            LifecycleKind::Freeze => "freeze",
            LifecycleKind::Resume => "resume",
            LifecycleKind::Pagehide => "pagehide",
            LifecycleKind::Stall => "stall",
            LifecycleKind::Sleep => "sleep",
            LifecycleKind::Other(word) => word,
        }
    }

    /// The kind of a wire word: a known one, else [`LifecycleKind::Other`] with the cleaned word.
    pub fn from_word(word: &str) -> Self {
        match word {
            "start" => LifecycleKind::Start,
            "visible" => LifecycleKind::Visible,
            "hidden" => LifecycleKind::Hidden,
            "ws-open" => LifecycleKind::WsOpen,
            "ws-closed" => LifecycleKind::WsClosed,
            "freeze" => LifecycleKind::Freeze,
            "resume" => LifecycleKind::Resume,
            "pagehide" => LifecycleKind::Pagehide,
            "stall" => LifecycleKind::Stall,
            "sleep" => LifecycleKind::Sleep,
            other => LifecycleKind::Other(clean_kind_word(other)),
        }
    }
}

impl Serialize for LifecycleKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.text())
    }
}

impl<'de> Deserialize<'de> for LifecycleKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let word = String::deserialize(d)?;
        Ok(LifecycleKind::from_word(&word))
    }
}

/// A tick later than this (past its own period) is a [`LifecycleKind::Stall`].
pub const STALL_MS: u64 = 10_000;

/// One transition of the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleEvent {
    pub kind: LifecycleKind,
    /// The page's monotonic age at the event (`performance.now()`, ms since the page loaded).
    pub age_ms: u64,
    /// The event's number on its page, from 1, never reused (since v0.2.33). A send whose answer
    /// was lost is sent again, and a beacon also carries the events of a send in flight: the
    /// service stores a (panel, seq) once. 0 = no number (not deduplicated).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seq: u64,
    /// A stall's or sleep's gap on the page's monotonic clock: the time between the two ticks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_ms: Option<u64>,
    /// The same gap on the wall clock (`Date.now()`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_gap_ms: Option<u64>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One `POST /api/panel/lifecycle` body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleBatch {
    /// The page's id, random per page load.
    pub panel: String,
    /// The page's age when the batch was sent: the service places each event on its own clock
    /// (`received - (ageMs - event.ageMs)`). Absent = every event at the receive time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u64>,
    /// The panel's name (`?panel=`, shading#68), when it has one. Absent from an older panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub events: Vec<LifecycleEvent>,
}

/// Why the service refused a batch (answered 200 with `{"error": <word>}`: Chromium logs every
/// 4xx as a console error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleRefusal {
    /// The body is not a lifecycle batch.
    Malformed,
    /// More than [`MAX_BATCH_EVENTS`] events.
    TooMany,
    /// The panel id is empty, too long or not `[A-Za-z0-9-]`.
    Invalid,
}

impl LifecycleRefusal {
    /// The wire word.
    pub fn text(self) -> &'static str {
        match self {
            LifecycleRefusal::Malformed => "malformed",
            LifecycleRefusal::TooMany => "too-many",
            LifecycleRefusal::Invalid => "invalid",
        }
    }
}

/// Whether `id` may name a panel (it goes into a journal line as is).
pub fn valid_panel_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PANEL_ID_LEN
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Parses and checks one `POST /api/panel/lifecycle` body.
pub fn parse_batch(body: &str) -> Result<LifecycleBatch, LifecycleRefusal> {
    let batch: LifecycleBatch =
        serde_json::from_str(body).map_err(|_| LifecycleRefusal::Malformed)?;
    if batch.events.len() > MAX_BATCH_EVENTS {
        return Err(LifecycleRefusal::TooMany);
    }
    if !valid_panel_id(&batch.panel) {
        return Err(LifecycleRefusal::Invalid);
    }
    Ok(batch)
}

/// When an event happened on the service's wall clock: `received_ms` minus how long before the
/// send it happened. Without the batch's age, or with an event "after" the send, the receive time.
pub fn event_wall_ms(received_ms: u64, batch_age_ms: Option<u64>, event_age_ms: u64) -> u64 {
    match batch_age_ms {
        Some(sent) => received_ms.saturating_sub(sent.saturating_sub(event_age_ms)),
        None => received_ms,
    }
}

/// One stored event, as `GET /api/panel/lifecycle` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleRecord {
    /// When it happened, the service's wall clock (ms since the epoch), see [`event_wall_ms`].
    pub at_ms: u64,
    /// When the service received it.
    pub received_ms: u64,
    pub panel: String,
    /// The panel's name (shading#68), when it sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The client's IP address.
    pub client: String,
    pub kind: LifecycleKind,
    pub age_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalled_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_gap_ms: Option<u64>,
}

/// `GET /api/panel/lifecycle`: the last events, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleList {
    /// How many events the service keeps.
    pub kept: usize,
    pub events: Vec<LifecycleRecord>,
}
