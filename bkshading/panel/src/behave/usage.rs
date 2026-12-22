//! The per-control usage recorder's rules (shading#43, the fleet rule airuleset#1450): which DOM
//! events count as a use of a control, how a use becomes a [`UsageEvent`], and the queue the
//! panel flushes to `POST /api/usage`. The browser glue is `store::usage_io`: ONE delegated
//! `click` + `change` listener on the document, so a new control needs no code; only a
//! `data-role` on itself or an ancestor (its id; an E2E fails a control without one).
//!
//! Never a value: a slider's position, a typed name or a Bluetooth PIN are not recorded.

use bkshading_proto::usage::{UsageBatch, UsageEvent, UsageKind, MAX_BATCH_EVENTS};

/// The elements a person operates. A click or change inside one is a use of the control whose
/// `data-role` is on it or its nearest ancestor. `[data-usage]` opts in an element that is
/// operated by pointer gestures only (the ARRANGE drag cover: the click after its drag counts).
/// The page publishes it on `<html data-usage-controls>` so the E2E checks the same set.
pub const CONTROL_SELECTOR: &str = "button, input, select, textarea, a[href], summary, \
     [role=button], [role=tab], [role=radio], [role=checkbox], [role=switch], [role=menuitem], \
     [role=option], [data-usage]";

/// The `<html>` attribute carrying [`CONTROL_SELECTOR`].
pub const SELECTOR_ATTR: &str = "data-usage-controls";

/// The camera card, or a sheet of one camera outside it (the colour wheels, shading#83): a control
/// inside is recorded with its camera (`data-id`).
pub const CARD_SELECTOR: &str = "[data-role=\"camera-block\"], [data-usage-camera]";

/// How often the queued uses are posted (and on page hide / pagehide with `sendBeacon`).
pub const FLUSH_MS: u32 = 5_000;

/// The service's usage endpoint.
pub const USAGE_URL: &str = "/api/usage";

/// Whether a DOM event of `event_type` on a control with tag `tag` (lower case) is a use, and
/// which kind. A form field counts on its `change` only (its click is the same use: a checkbox,
/// a radio, a slider released); anything else on its `click`.
pub fn kind_for(event_type: &str, tag: &str) -> Option<UsageKind> {
    let field = matches!(tag, "input" | "select" | "textarea");
    match (event_type, field) {
        ("click", false) => Some(UsageKind::Click),
        ("change", true) => Some(UsageKind::Change),
        _ => None,
    }
}

/// A local calendar date as `YYYY-MM-DD` (`month0` is JavaScript's 0-based month).
pub fn local_day(year: u32, month0: u32, date: u32) -> String {
    format!("{year:04}-{:02}-{date:02}", month0 + 1)
}

/// The uses waiting for the next flush. Bounded: when the service cannot be reached the panel
/// drops what it cannot send (a flush is fire-and-forget), and a queue never outgrows one batch.
#[derive(Debug, Default)]
pub struct UsageQueue {
    events: Vec<UsageEvent>,
    /// Uses dropped because the queue was full (logged at the next flush).
    pub dropped: u64,
}

impl UsageQueue {
    pub fn push(&mut self, e: UsageEvent) {
        if self.events.len() >= MAX_BATCH_EVENTS {
            self.dropped += 1;
        } else {
            self.events.push(e);
        }
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The `POST /api/usage` body of everything queued, emptying the queue; `None` when empty.
    pub fn take_body(&mut self) -> Option<String> {
        if self.events.is_empty() {
            return None;
        }
        let batch = UsageBatch {
            events: std::mem::take(&mut self.events),
        };
        serde_json::to_string(&batch).ok()
    }

    /// Everything queued as bodies of at most `max_bytes` each (one event per body at least),
    /// emptying the queue. `sendBeacon` refuses a body over the browser's ~64 KiB quota, and a full
    /// queue of [`MAX_BATCH_EVENTS`] is larger than that.
    pub fn take_bodies(&mut self, max_bytes: usize) -> Vec<String> {
        // `{"events":[` + `]}` around the events, a comma between two.
        const FRAME: usize = 13;
        let mut bodies = Vec::new();
        let mut chunk: Vec<UsageEvent> = Vec::new();
        let mut size = FRAME;
        for e in std::mem::take(&mut self.events) {
            let len = serde_json::to_string(&e).map(|t| t.len()).unwrap_or(0) + 1;
            if !chunk.is_empty() && size + len > max_bytes {
                bodies.extend(body_of_opt(std::mem::take(&mut chunk)));
                size = FRAME;
            }
            size += len;
            chunk.push(e);
        }
        bodies.extend(body_of_opt(chunk));
        bodies
    }
}

/// The body sendBeacon may carry: below the browsers' 64 KiB quota, with room to spare.
pub const BEACON_MAX_BYTES: usize = 60_000;

fn body_of(events: &[UsageEvent]) -> String {
    serde_json::to_string(&UsageBatch {
        events: events.to_vec(),
    })
    .unwrap_or_default()
}

fn body_of_opt(events: Vec<UsageEvent>) -> Option<String> {
    (!events.is_empty()).then(|| body_of(&events))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::usage::parse_batch;

    fn ev(control: &str) -> UsageEvent {
        UsageEvent {
            page: "/".into(),
            control: control.into(),
            cam: Some("cam1".into()),
            kind: UsageKind::Click,
            ts: 1_765_900_000_000,
            day: local_day(2026, 11, 16),
            automation: true,
        }
    }

    #[test]
    fn a_button_counts_on_click_and_a_field_on_change_never_both() {
        assert_eq!(kind_for("click", "button"), Some(UsageKind::Click));
        assert_eq!(
            kind_for("click", "span"),
            Some(UsageKind::Click),
            "role=button value"
        );
        assert_eq!(kind_for("change", "button"), None);
        for field in ["input", "select", "textarea"] {
            assert_eq!(kind_for("click", field), None, "{field}");
            assert_eq!(
                kind_for("change", field),
                Some(UsageKind::Change),
                "{field}"
            );
        }
        assert_eq!(
            kind_for("input", "input"),
            None,
            "a slider's drag is not a use"
        );
    }

    #[test]
    fn the_day_is_the_local_calendar_date() {
        assert_eq!(local_day(2026, 11, 16), "2026-12-16");
        assert_eq!(local_day(2027, 0, 1), "2027-01-01");
    }

    #[test]
    fn the_queue_flushes_one_valid_batch_and_empties() {
        let mut q = UsageQueue::default();
        assert_eq!(q.take_body(), None);
        q.push(ev("iso-inc"));
        q.push(ev("pane-sys"));
        let body = q.take_body().expect("a body");
        assert!(q.is_empty());
        let batch = parse_batch(&body).expect("the service accepts it");
        assert_eq!(batch.events.len(), 2);
        assert_eq!(batch.events[1].control, "pane-sys");
        assert_eq!(q.take_body(), None);
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let mut q = UsageQueue::default();
        for _ in 0..MAX_BATCH_EVENTS + 3 {
            q.push(ev("iso-inc"));
        }
        assert_eq!(q.len(), MAX_BATCH_EVENTS);
        assert_eq!(q.dropped, 3);
        assert!(parse_batch(&q.take_body().unwrap()).is_ok());
    }

    #[test]
    fn a_full_queue_goes_out_in_beacon_sized_bodies_43() {
        let mut q = UsageQueue::default();
        for i in 0..MAX_BATCH_EVENTS {
            q.push(ev(&format!("control-{i}")));
        }
        let bodies = q.take_bodies(BEACON_MAX_BYTES);
        assert!(q.is_empty());
        assert!(bodies.len() > 1, "a full queue is over one beacon");
        let mut total = 0;
        for b in &bodies {
            assert!(b.len() <= BEACON_MAX_BYTES, "{} bytes", b.len());
            total += parse_batch(b).expect("the service accepts it").events.len();
        }
        assert_eq!(total, MAX_BATCH_EVENTS, "no use lost");
        assert!(q.take_bodies(BEACON_MAX_BYTES).is_empty());
    }
}
