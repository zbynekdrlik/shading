//! The panel's page-lifecycle log, its rules (shading#44): the queue of transitions waiting for
//! the service, the stall detection from the clock tick, and the page's random id. The browser
//! glue (listeners, the socket hook, the sends) is `store::lifecycle_io`; the wire types are
//! `bkshading_proto::lifecycle`.
//!
//! Why: 12.12.2026 the grading notebook's panel went silent at 17:09:35 and nothing could say
//! whether the page was hidden, frozen, throttled or had lost its socket. Every transition now
//! reaches the service's journal, the ones made while it was unreachable with the next send.

use std::collections::VecDeque;

use bkshading_proto::lifecycle::{
    LifecycleBatch, LifecycleEvent, LifecycleKind, MAX_QUEUED_EVENTS, STALL_MS,
};

/// How often a queue the service did not take is sent again.
pub const RETRY_MS: u32 = 5_000;

/// How long one send may take before it counts as not having reached the service (its events go
/// back into the queue). A half-open link can otherwise hang a request for minutes, and while it
/// hangs nothing else is sent.
pub const SEND_TIMEOUT_MS: u64 = 10_000;

/// The event a socket open (`open`) or close makes, given whether the socket was open before.
/// A close of a connect attempt that never opened is no event: during an outage the panel retries
/// every 15 s, and one `ws-closed` per attempt would push the events that explain the outage out
/// of the bounded queue.
pub fn socket_event(was_open: bool, open: bool) -> Option<LifecycleKind> {
    match (was_open, open) {
        (_, true) => Some(LifecycleKind::WsOpen),
        (true, false) => Some(LifecycleKind::WsClosed),
        (false, false) => None,
    }
}

/// The transitions waiting for the service, oldest first. Bounded to [`MAX_QUEUED_EVENTS`]: a
/// long outage keeps the newest (they say how it ended), the oldest are dropped and counted.
#[derive(Debug, Default)]
pub struct LifecycleQueue {
    events: VecDeque<LifecycleEvent>,
    /// Events dropped because the queue was full (logged in the console, never sent).
    pub dropped: u64,
}

impl LifecycleQueue {
    pub fn push(&mut self, kind: LifecycleKind, age_ms: u64, stalled_ms: Option<u64>) {
        self.events.push_back(LifecycleEvent {
            kind,
            age_ms,
            stalled_ms,
        });
        self.trim();
    }

    fn trim(&mut self) {
        while self.events.len() > MAX_QUEUED_EVENTS {
            self.events.pop_front();
            self.dropped += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Everything queued, emptying the queue (a send in flight owns them).
    pub fn take(&mut self) -> Vec<LifecycleEvent> {
        self.events.drain(..).collect()
    }

    /// A send that did not reach the service gives its events back, before anything queued
    /// since, so the order stays the page's.
    pub fn restore(&mut self, events: Vec<LifecycleEvent>) {
        for e in events.into_iter().rev() {
            self.events.push_front(e);
        }
        self.trim();
    }
}

/// The `POST /api/panel/lifecycle` body of `events` from `panel`, sent at page age `age_ms`.
pub fn body(panel: &str, age_ms: u64, events: Vec<LifecycleEvent>) -> String {
    serde_json::to_string(&LifecycleBatch {
        panel: panel.to_string(),
        age_ms: Some(age_ms),
        events,
    })
    .unwrap_or_default()
}

/// The stall detector on the panel's clock tick. A tick of a page that stayed VISIBLE that comes
/// more than [`STALL_MS`] after its due time means the page was frozen or throttled while it was
/// on screen. A hidden page's timers are slowed by the browser on purpose (down to once a minute),
/// so a gap that included a hidden moment is not a stall: the `hidden` / `visible` events say it.
#[derive(Debug, Default)]
pub struct StallWatch {
    last_tick: Option<f64>,
    hidden_since_tick: bool,
}

impl StallWatch {
    /// The page went hidden.
    pub fn hidden(&mut self) {
        self.hidden_since_tick = true;
    }

    /// A tick at `now` (monotonic ms) of a timer with period `period_ms`; `visible` is the page
    /// now. The stall's length (the time between the two ticks) when it is one.
    pub fn tick(&mut self, now: f64, visible: bool, period_ms: u32) -> Option<u64> {
        let prev = self.last_tick.replace(now)?;
        let was_hidden = std::mem::replace(&mut self.hidden_since_tick, !visible);
        if was_hidden || !visible {
            return None;
        }
        let gap = now - prev;
        (gap - f64::from(period_ms) > STALL_MS as f64).then_some(gap.round() as u64)
    }
}

/// A page's id from two `Math.random()` draws: 12 hex digits (the service accepts
/// `[A-Za-z0-9-]`, up to 64).
pub fn panel_id(r1: f64, r2: f64) -> String {
    let part = |r: f64| (r.clamp(0.0, 1.0) * f64::from(0xff_ffff)) as u32;
    format!("{:06x}{:06x}", part(r1), part(r2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::lifecycle::{parse_batch, valid_panel_id};

    #[test]
    fn a_stall_is_a_visible_tick_more_than_10_s_late() {
        let mut w = StallWatch::default();
        assert_eq!(
            w.tick(0.0, true, 500),
            None,
            "the first tick has nothing to compare"
        );
        assert_eq!(w.tick(500.0, true, 500), None);
        // 10 s late exactly is not yet a stall; just past it is, with the whole gap.
        assert_eq!(w.tick(11_000.0, true, 500), None);
        assert_eq!(w.tick(21_501.0, true, 500), Some(10_501));
        assert_eq!(w.tick(22_000.0, true, 500), None);
    }

    #[test]
    fn a_gap_with_a_hidden_moment_is_never_a_stall() {
        let mut w = StallWatch::default();
        w.tick(0.0, true, 500);
        w.hidden();
        // Hidden and throttled to a minute: not a stall, not even on the first visible tick.
        assert_eq!(w.tick(60_000.0, false, 500), None);
        assert_eq!(w.tick(120_000.0, true, 500), None);
        // Visible since the last tick again: a long gap is a stall.
        assert_eq!(w.tick(140_000.0, true, 500), Some(20_000));
        // A tick that finds the page hidden (no hidden() call seen) poisons the next gap too.
        assert_eq!(w.tick(140_500.0, false, 500), None);
        assert_eq!(w.tick(170_000.0, true, 500), None);
    }

    #[test]
    fn the_queue_keeps_the_newest_and_a_failed_send_goes_back_in_front() {
        let mut q = LifecycleQueue::default();
        q.push(LifecycleKind::Start, 0, None);
        q.push(LifecycleKind::WsOpen, 10, None);
        let sent = q.take();
        assert!(q.is_empty());
        q.push(LifecycleKind::Hidden, 20, None);
        q.restore(sent);
        let ages: Vec<u64> = q.take().iter().map(|e| e.age_ms).collect();
        assert_eq!(ages, [0, 10, 20]);

        for i in 0..(MAX_QUEUED_EVENTS as u64 + 5) {
            q.push(LifecycleKind::WsClosed, i, None);
        }
        assert_eq!(q.len(), MAX_QUEUED_EVENTS);
        assert_eq!(q.dropped, 5);
        let events = q.take();
        assert_eq!(events[0].age_ms, 5, "the oldest went first");
        assert_eq!(events.last().unwrap().age_ms, MAX_QUEUED_EVENTS as u64 + 4);

        // A restore past the bound drops the oldest of the restored ones.
        q.push(LifecycleKind::Visible, 1000, None);
        q.restore(events);
        assert_eq!(q.len(), MAX_QUEUED_EVENTS);
        assert_eq!(q.dropped, 6);
        assert_eq!(q.take().last().unwrap().kind, LifecycleKind::Visible);
    }

    #[test]
    fn only_a_socket_that_was_open_makes_a_closed_event() {
        assert_eq!(socket_event(false, true), Some(LifecycleKind::WsOpen));
        assert_eq!(socket_event(true, false), Some(LifecycleKind::WsClosed));
        assert_eq!(
            socket_event(false, false),
            None,
            "a failed reconnect attempt"
        );
    }

    #[test]
    fn the_body_is_a_batch_the_service_accepts() {
        let id = panel_id(0.123, 0.987);
        assert_eq!(id.len(), 12);
        assert!(valid_panel_id(&id));
        assert_eq!(panel_id(0.0, 1.0), "000000ffffff");
        let mut q = LifecycleQueue::default();
        q.push(LifecycleKind::Stall, 30_000, Some(12_000));
        let b = parse_batch(&body(&id, 31_000, q.take())).unwrap();
        assert_eq!(b.panel, id);
        assert_eq!(b.age_ms, Some(31_000));
        assert_eq!(b.events[0].stalled_ms, Some(12_000));
    }
}
