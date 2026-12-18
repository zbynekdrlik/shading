//! The browser side of the page-lifecycle log (shading#44; the rules are `behave::lifecycle`):
//! the listeners for `visibilitychange`, `freeze`, `resume` and `pagehide`, the socket hook
//! [`socket`] called from `net`, and the gap check (stall / sleep) on its own [`conn::TICK_MS`]
//! tick. Every transition is queued with the page's monotonic age and its `seq`, and sent at once
//! (`POST /api/panel/lifecycle`); a send that does not reach the service puts its events back and
//! is retried every [`RETRY_MS`](crate::behave::lifecycle::RETRY_MS). When the page is hidden,
//! frozen or left, the queue AND the batch of a send still in flight go by `sendBeacon` (it
//! outlives the page); the service stores an event sent twice once (by panel + seq).
//!
//! The page's random id is on `<html data-panel-id>`, so its events can be found in
//! `GET /api/panel/lifecycle` (and in the service journal: `panel lifecycle panel=<id>`).

use std::cell::{Cell, RefCell};
use std::time::Duration;

use bkshading_proto::lifecycle::{LifecycleKind, LIFECYCLE_URL};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use super::{conn, net};
use crate::behave::lifecycle::{
    body, panel_id, socket_event, LifecycleQueue, StallWatch, TickGap, RETRY_MS, SEND_TIMEOUT_MS,
};

/// The `<html>` attribute carrying the page's id.
pub const PANEL_ID_ATTR: &str = "data-panel-id";

thread_local! {
    static PANEL: String = panel_id(js_sys::Math::random(), js_sys::Math::random());
    static QUEUE: RefCell<LifecycleQueue> = RefCell::new(LifecycleQueue::default());
    static WATCH: RefCell<StallWatch> = RefCell::new(StallWatch::default());
    static SOCKET_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// The page's monotonic age, ms.
fn age_ms() -> u64 {
    net::perf_now().max(0.0) as u64
}

/// The page's random id (also the beat's, shading#68).
pub fn panel() -> String {
    PANEL.with(Clone::clone)
}

/// Queues one transition (and logs it in the console).
fn push(kind: LifecycleKind, gap: Option<(u64, u64)>) {
    let age = age_ms();
    match gap {
        Some((mono, wall)) => leptos::logging::log!(
            "[lifecycle] {} at {age} ms (no tick for {mono} ms monotonic, {wall} ms wall clock)",
            kind.text()
        ),
        None => leptos::logging::log!("[lifecycle] {} at {age} ms", kind.text()),
    }
    QUEUE.with_borrow_mut(|q| q.push(kind, age, gap));
}

/// Logs the drops since the last send.
fn log_drops() {
    QUEUE.with_borrow_mut(|q| {
        if q.dropped > 0 {
            leptos::logging::log!("[lifecycle] queue full, {} events dropped", q.dropped);
            q.dropped = 0;
        }
    });
}

/// Sends the queue with a normal POST (one at a time). A send that never got an answer gives its
/// events back; an answer is final (a refusal is logged, never retried: the same body would be
/// refused again).
fn flush() {
    if QUEUE.with_borrow(|q| q.in_flight() || q.is_empty()) {
        return;
    }
    // No send without its abort: a POST that may hang for minutes would hold the queue. Without
    // an AbortController the events stay queued for the next try.
    let Ok(ctrl) = web_sys::AbortController::new() else {
        leptos::logging::log!("[lifecycle] no AbortController, send skipped, events kept");
        return;
    };
    // Aborted after SEND_TIMEOUT_MS: a hung request must not hold the queue (Err = kept).
    let abort = ctrl.clone();
    let Ok(timer) = set_timeout_with_handle(
        move || abort.abort(),
        Duration::from_millis(SEND_TIMEOUT_MS),
    ) else {
        leptos::logging::log!("[lifecycle] no abort timer, send skipped, events kept");
        return;
    };
    let Some(events) = QUEUE.with_borrow_mut(LifecycleQueue::start_send) else {
        timer.clear();
        return;
    };
    log_drops();
    let text = body(
        &panel(),
        super::presence_io::name().as_deref(),
        age_ms(),
        events,
    );
    spawn_local(async move {
        let signal = ctrl.signal();
        let answer = net::fetch_text("POST", LIFECYCLE_URL, Some(text), Some(&signal)).await;
        timer.clear();
        let kept = match answer {
            Ok(a) if a.status == 200 => {
                let refusal = serde_json::from_str::<serde_json::Value>(&a.text)
                    .ok()
                    .and_then(|v| v.get("error").cloned());
                if let Some(word) = refusal {
                    leptos::logging::log!("[lifecycle] the service refused the batch: {word}");
                }
                false
            }
            // A proxy in front of an unreachable service (the Cloudflare remote) answers 5xx.
            Ok(a) if a.status >= 500 => {
                leptos::logging::log!("[lifecycle] send answered {}, kept", a.status);
                true
            }
            Ok(a) => {
                leptos::logging::log!("[lifecycle] send answered {}, dropped", a.status);
                false
            }
            Err(e) => {
                leptos::logging::log!("[lifecycle] send failed, kept for the next one: {e}");
                true
            }
        };
        QUEUE.with_borrow_mut(|q| q.end_send(kept));
        if kept {
            return;
        }
        flush(); // anything queued meanwhile
    });
}

/// Hands the queue to `sendBeacon` (the page is being hidden, frozen or left), with the batch of
/// a send still in flight: a page frozen while its POST hangs would otherwise lose those (the
/// service stores an event it gets twice once). A beacon the browser refuses keeps the queued
/// events for the next send (the in-flight ones stay with their POST).
fn beacon() {
    let (in_flight, queued) = QUEUE.with_borrow_mut(LifecycleQueue::beacon_events);
    if in_flight.is_empty() && queued.is_empty() {
        return;
    }
    log_drops();
    let mut events = in_flight;
    events.extend(queued.iter().cloned());
    let text = body(
        &panel(),
        super::presence_io::name().as_deref(),
        age_ms(),
        events,
    );
    let sent = web_sys::window()
        .map(|w| w.navigator())
        .and_then(|n| n.send_beacon_with_opt_str(LIFECYCLE_URL, Some(&text)).ok())
        .unwrap_or(false);
    if !sent {
        leptos::logging::log!("[lifecycle] sendBeacon refused, kept for the next send");
        QUEUE.with_borrow_mut(|q| q.restore(queued));
    }
}

/// The push socket opened or closed (called from `net`).
pub fn socket(open: bool) {
    let was_open = SOCKET_OPEN.replace(open);
    if let Some(kind) = socket_event(was_open, open) {
        push(kind, None);
        flush();
    }
}

fn on_visibility() {
    if net::page_visible() {
        push(LifecycleKind::Visible, None);
        flush();
    } else {
        WATCH.with_borrow_mut(StallWatch::hidden);
        push(LifecycleKind::Hidden, None);
        beacon();
    }
}

fn tick() {
    let visible = net::page_visible();
    let gap =
        WATCH.with_borrow_mut(|w| w.tick(net::perf_now(), net::now_ms(), visible, conn::TICK_MS));
    if let Some(TickGap {
        kind,
        mono_ms,
        wall_ms,
    }) = gap
    {
        push(kind, Some((mono_ms, wall_ms)));
        flush();
    }
}

fn listen(target: &web_sys::EventTarget, event: &str, f: fn()) {
    let cb = Closure::<dyn Fn()>::new(f);
    let _ = target.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref());
    cb.forget(); // one per page, lives as long as the page
}

/// Starts the log (once per page, before the socket opens).
pub fn start() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(doc) = window.document() else { return };
    if let Some(html) = doc.document_element() {
        let _ = html.set_attribute(PANEL_ID_ATTR, &panel());
    }
    push(LifecycleKind::Start, None);
    if !net::page_visible() {
        WATCH.with_borrow_mut(StallWatch::hidden);
        push(LifecycleKind::Hidden, None);
    }
    listen(&doc, "visibilitychange", on_visibility);
    listen(&doc, "freeze", || {
        push(LifecycleKind::Freeze, None);
        beacon();
    });
    listen(&doc, "resume", || {
        push(LifecycleKind::Resume, None);
        flush();
    });
    listen(&window, "pagehide", || {
        push(LifecycleKind::Pagehide, None);
        beacon();
    });
    set_interval(tick, Duration::from_millis(u64::from(conn::TICK_MS)));
    set_interval(flush, Duration::from_millis(u64::from(RETRY_MS)));
    flush();
}
