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

/// A tick's gap, as [`StallWatch::tick`] reports it: the kind ([`LifecycleKind::Stall`] or
/// [`LifecycleKind::Sleep`]) and the gap between the two ticks on both clocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickGap {
    pub kind: LifecycleKind,
    /// On the page's monotonic clock (`performance.now()`).
    pub mono_ms: u64,
    /// On the wall clock (`Date.now()`); 0 when it went backwards.
    pub wall_ms: u64,
}

/// The transitions waiting for the service, oldest first, and the batch of the send in flight.
/// Bounded to [`MAX_QUEUED_EVENTS`] waiting: a long outage keeps the newest (they say how it
/// ended), the oldest are dropped and counted. Every event gets the page's next `seq` (from 1),
/// so the service stores an event sent twice once.
#[derive(Debug, Default)]
pub struct LifecycleQueue {
    events: VecDeque<LifecycleEvent>,
    /// The batch of the POST in flight (`None` = no send in flight). A beacon sends it too: a
    /// freeze or pagehide while the POST hangs must not lose it.
    in_flight: Option<Vec<LifecycleEvent>>,
    last_seq: u64,
    /// Events dropped because the queue was full (logged in the console, never sent).
    pub dropped: u64,
}

impl LifecycleQueue {
    /// Queues one event; `gap` is a stall's or sleep's measured gap.
    pub fn push(&mut self, kind: LifecycleKind, age_ms: u64, gap: Option<(u64, u64)>) {
        self.last_seq += 1;
        self.events.push_back(LifecycleEvent {
            kind,
            age_ms,
            seq: self.last_seq,
            stalled_ms: gap.map(|g| g.0),
            wall_gap_ms: gap.map(|g| g.1),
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

    pub fn in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Starts a send: everything queued moves into the in-flight slot and is returned (the
    /// POST's events). `None` while a send is in flight or nothing is queued.
    pub fn start_send(&mut self) -> Option<Vec<LifecycleEvent>> {
        if self.in_flight.is_some() || self.events.is_empty() {
            return None;
        }
        let batch: Vec<LifecycleEvent> = self.events.drain(..).collect();
        self.in_flight = Some(batch.clone());
        Some(batch)
    }

    /// The send in flight ended. `kept`: it did not reach the service, so its events go back,
    /// before anything queued since, and the order stays the page's.
    pub fn end_send(&mut self, kept: bool) {
        if let Some(batch) = self.in_flight.take() {
            if kept {
                self.restore(batch);
            }
        }
    }

    /// A beacon's events: the in-flight batch (kept in its slot, the POST still owns it) and
    /// everything queued (taken). Empty when nothing waits.
    pub fn beacon_events(&mut self) -> (Vec<LifecycleEvent>, Vec<LifecycleEvent>) {
        let in_flight = self.in_flight.clone().unwrap_or_default();
        (in_flight, self.events.drain(..).collect())
    }

    /// Events that did not reach the service go back in front (a refused beacon's queued ones).
    pub fn restore(&mut self, events: Vec<LifecycleEvent>) {
        for e in events.into_iter().rev() {
            self.events.push_front(e);
        }
        self.trim();
    }
}

/// The `POST /api/panel/lifecycle` body of `events` from `panel` (named `name`, shading#68), sent
/// at page age `age_ms`.
pub fn body(panel: &str, name: Option<&str>, age_ms: u64, events: Vec<LifecycleEvent>) -> String {
    serde_json::to_string(&LifecycleBatch {
        panel: panel.to_string(),
        name: name.map(str::to_string),
        age_ms: Some(age_ms),
        events,
    })
    .unwrap_or_default()
}

/// The gap detector on the panel's clock tick, measured on BOTH clocks (the monotonic
/// `performance.now()` and the wall `Date.now()`). It reports what it observed, never a guessed
/// cause beyond that:
/// - [`LifecycleKind::Sleep`]: the wall clock moved more than [`STALL_MS`] further than the
///   monotonic one. The monotonic clock stops while the machine is suspended, so this is a sleep
///   (or a wall clock that was set forward). Reported whatever the visibility.
/// - [`LifecycleKind::Stall`]: otherwise, a tick of a page that stayed VISIBLE more than
///   [`STALL_MS`] past its due time on the monotonic clock: the page ran no timer for that long.
///   A hidden page's timers are slowed by the browser on purpose (down to once a minute), so a
///   gap that included a hidden moment is not a stall: the `hidden` / `visible` events say it.
#[derive(Debug, Default)]
pub struct StallWatch {
    last_tick: Option<(f64, f64)>,
    hidden_since_tick: bool,
}

impl StallWatch {
    /// The page went hidden.
    pub fn hidden(&mut self) {
        self.hidden_since_tick = true;
    }

    /// A tick at monotonic `mono` and wall `wall` (ms) of a timer with period `period_ms`;
    /// `visible` is the page now. The gap when it is one.
    pub fn tick(&mut self, mono: f64, wall: f64, visible: bool, period_ms: u32) -> Option<TickGap> {
        let (prev_mono, prev_wall) = self.last_tick.replace((mono, wall))?;
        let was_hidden = std::mem::replace(&mut self.hidden_since_tick, !visible);
        let mono_gap = (mono - prev_mono).max(0.0);
        let wall_gap = (wall - prev_wall).max(0.0);
        let gap = |kind| TickGap {
            kind,
            mono_ms: mono_gap.round() as u64,
            wall_ms: wall_gap.round() as u64,
        };
        if wall_gap - mono_gap > STALL_MS as f64 {
            return Some(gap(LifecycleKind::Sleep));
        }
        if was_hidden || !visible {
            return None;
        }
        (mono_gap - f64::from(period_ms) > STALL_MS as f64).then(|| gap(LifecycleKind::Stall))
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

    /// A tick where both clocks moved the same (`wall` = 1e12 + `mono`).
    fn tick(w: &mut StallWatch, mono: f64, visible: bool) -> Option<TickGap> {
        w.tick(mono, 1e12 + mono, visible, 500)
    }

    fn stall(mono_ms: u64, wall_ms: u64) -> Option<TickGap> {
        Some(TickGap {
            kind: LifecycleKind::Stall,
            mono_ms,
            wall_ms,
        })
    }

    #[test]
    fn a_stall_is_a_visible_tick_more_than_10_s_late() {
        let mut w = StallWatch::default();
        assert_eq!(
            tick(&mut w, 0.0, true),
            None,
            "the first tick has nothing to compare"
        );
        assert_eq!(tick(&mut w, 500.0, true), None);
        // 10 s late exactly is not yet a stall; just past it is, with the whole gap on both clocks.
        assert_eq!(tick(&mut w, 11_000.0, true), None);
        assert_eq!(tick(&mut w, 21_501.0, true), stall(10_501, 10_501));
        assert_eq!(tick(&mut w, 22_000.0, true), None);
    }

    #[test]
    fn a_gap_with_a_hidden_moment_is_never_a_stall() {
        let mut w = StallWatch::default();
        tick(&mut w, 0.0, true);
        w.hidden();
        // Hidden and throttled to a minute: not a stall, not even on the first visible tick.
        assert_eq!(tick(&mut w, 60_000.0, false), None);
        assert_eq!(tick(&mut w, 120_000.0, true), None);
        // Visible since the last tick again: a long gap is a stall.
        assert_eq!(tick(&mut w, 140_000.0, true), stall(20_000, 20_000));
        // A tick that finds the page hidden (no hidden() call seen) poisons the next gap too.
        assert_eq!(tick(&mut w, 140_500.0, false), None);
        assert_eq!(tick(&mut w, 170_000.0, true), None);
    }

    #[test]
    fn a_wall_gap_far_beyond_the_monotonic_one_is_a_sleep_even_hidden() {
        let mut w = StallWatch::default();
        w.tick(1_000.0, 5_000_000.0, true, 500);
        // The machine slept 1 h: the monotonic clock stood still, the wall clock did not.
        assert_eq!(
            w.tick(1_600.0, 8_600_600.0, true, 500),
            Some(TickGap {
                kind: LifecycleKind::Sleep,
                mono_ms: 600,
                wall_ms: 3_600_600,
            })
        );
        // Hidden when it went to sleep: still reported (a lid close hides the page).
        w.hidden();
        assert_eq!(
            w.tick(2_100.0, 8_700_100.0, false, 500),
            Some(TickGap {
                kind: LifecycleKind::Sleep,
                mono_ms: 500,
                wall_ms: 99_500,
            })
        );
        // Wall 10 s ahead of the monotonic gap exactly is not yet a sleep.
        assert_eq!(w.tick(2_600.0, 8_710_600.0, true, 500), None);
    }

    #[test]
    fn a_late_tick_on_both_clocks_is_a_stall_never_a_sleep() {
        let mut w = StallWatch::default();
        w.tick(0.0, 1_000.0, true, 500);
        // Both clocks moved 40 s (throttled or frozen while visible, the machine awake).
        assert_eq!(w.tick(40_000.0, 41_000.0, true, 500), stall(40_000, 40_000));
        // A wall clock set BACK reads as a 0 gap, never a negative one.
        assert_eq!(w.tick(55_000.0, 0.0, true, 500), stall(15_000, 0));
    }

    fn ages(events: &[LifecycleEvent]) -> Vec<u64> {
        events.iter().map(|e| e.age_ms).collect()
    }

    #[test]
    fn the_queue_keeps_the_newest_and_a_failed_send_goes_back_in_front() {
        let mut q = LifecycleQueue::default();
        q.push(LifecycleKind::Start, 0, None);
        q.push(LifecycleKind::WsOpen, 10, None);
        let sent = q.start_send().unwrap();
        assert!(q.is_empty() && q.in_flight());
        assert_eq!(q.start_send(), None, "one send at a time");
        q.push(LifecycleKind::Hidden, 20, None);
        q.end_send(true);
        assert!(!q.in_flight());
        let again = q.start_send().unwrap();
        assert_eq!(ages(&again), [0, 10, 20]);
        assert_eq!(&again[..2], &sent[..], "the same events, the same seqs");
        q.end_send(false);
        assert!(q.is_empty() && !q.in_flight(), "an answer is final");

        for i in 0..(MAX_QUEUED_EVENTS as u64 + 5) {
            q.push(LifecycleKind::WsClosed, i, None);
        }
        assert_eq!(q.len(), MAX_QUEUED_EVENTS);
        assert_eq!(q.dropped, 5);
        let events = q.start_send().unwrap();
        assert_eq!(events[0].age_ms, 5, "the oldest went first");
        assert_eq!(events.last().unwrap().age_ms, MAX_QUEUED_EVENTS as u64 + 4);

        // A failed send past the bound drops the oldest of the restored ones.
        q.push(LifecycleKind::Visible, 1000, None);
        q.end_send(true);
        assert_eq!(q.len(), MAX_QUEUED_EVENTS);
        assert_eq!(q.dropped, 6);
        assert_eq!(
            q.start_send().unwrap().last().unwrap().kind,
            LifecycleKind::Visible
        );
    }

    #[test]
    fn every_event_has_its_own_rising_seq_and_its_gap() {
        let mut q = LifecycleQueue::default();
        q.push(LifecycleKind::Start, 0, None);
        q.push(LifecycleKind::Sleep, 9, Some((600, 3_600_600)));
        q.push(LifecycleKind::Hidden, 10, None);
        let sent = q.start_send().unwrap();
        let seqs: Vec<u64> = sent.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1, 2, 3]);
        assert_eq!(
            (sent[1].stalled_ms, sent[1].wall_gap_ms),
            (Some(600), Some(3_600_600))
        );
        assert_eq!((sent[0].stalled_ms, sent[0].wall_gap_ms), (None, None));
        // A restored batch keeps its numbers; the next event goes on from the last one.
        q.end_send(true);
        q.push(LifecycleKind::Visible, 11, None);
        let seqs: Vec<u64> = q.start_send().unwrap().iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1, 2, 3, 4]);
    }

    #[test]
    fn a_beacon_carries_the_send_in_flight_and_the_queue() {
        let mut q = LifecycleQueue::default();
        q.push(LifecycleKind::Start, 0, None);
        q.push(LifecycleKind::WsOpen, 5, None);
        q.start_send().unwrap();
        q.push(LifecycleKind::Freeze, 7, None);
        let (in_flight, queued) = q.beacon_events();
        assert_eq!(
            ages(&in_flight),
            [0, 5],
            "the POST's events go with the beacon"
        );
        assert_eq!(ages(&queued), [7]);
        assert!(
            q.is_empty() && q.in_flight(),
            "the POST still owns its batch"
        );
        // The POST then fails: its batch is sent again (the service stores each seq once).
        q.end_send(true);
        assert_eq!(ages(&q.start_send().unwrap()), [0, 5]);
        // A refused beacon puts back only the queued ones.
        q.push(LifecycleKind::Pagehide, 9, None);
        let (in_flight, queued) = q.beacon_events();
        assert_eq!(ages(&in_flight), [0, 5]);
        q.restore(queued);
        assert_eq!(q.len(), 1);
        // Nothing in flight, nothing queued: an empty beacon.
        q.end_send(false);
        q.start_send();
        q.end_send(false);
        let (a, b) = q.beacon_events();
        assert!(a.is_empty() && b.is_empty());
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
        q.push(LifecycleKind::Stall, 30_000, Some((12_000, 12_004)));
        let b = parse_batch(&body(&id, None, 31_000, q.start_send().unwrap())).unwrap();
        assert_eq!(b.panel, id);
        assert_eq!(b.age_ms, Some(31_000));
        assert_eq!(b.events[0].stalled_ms, Some(12_000));
        assert_eq!(b.events[0].wall_gap_ms, Some(12_004));
        assert_eq!(b.events[0].seq, 1);
    }
}
