//! The browser side of the per-control usage log (shading#43; the rules are `behave::usage`):
//! ONE capture-phase `click` + `change` listener on the document records every control by its
//! `data-role`, with the camera of the enclosing card; the queue is posted every
//! [`FLUSH_MS`](crate::behave::usage::FLUSH_MS) and handed to `sendBeacon` when the page is hidden
//! or left. A page under automation (`navigator.webdriver`, Playwright) marks its uses, so the
//! service keeps them out of the operators' numbers.

use std::cell::RefCell;
use std::time::Duration;

use bkshading_proto::usage::UsageEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::behave::usage::{
    kind_for, local_day, UsageQueue, BEACON_MAX_BYTES, CARD_SELECTOR, CONTROL_SELECTOR, FLUSH_MS,
    SELECTOR_ATTR, USAGE_URL,
};

thread_local! {
    static QUEUE: RefCell<UsageQueue> = RefCell::new(UsageQueue::default());
}

/// `navigator.webdriver` (web-sys has no binding for it).
fn automation() -> bool {
    web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w.navigator(), &"webdriver".into()).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn page() -> String {
    web_sys::window()
        .and_then(|w| w.location().pathname().ok())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/".into())
}

/// The use one DOM event makes, if it is one.
fn event_of(ev: &web_sys::Event) -> Option<UsageEvent> {
    let target = ev.target()?.dyn_into::<web_sys::Element>().ok()?;
    let ctrl = target.closest(CONTROL_SELECTOR).ok()??;
    let kind = kind_for(&ev.type_(), &ctrl.tag_name().to_ascii_lowercase())?;
    let Some(control) = ctrl
        .closest("[data-role]")
        .ok()
        .flatten()
        .and_then(|e| e.get_attribute("data-role"))
    else {
        // Not a console warning: an operator's console stays clean. The E2E fails such a control.
        leptos::logging::log!(
            "[usage] a <{}> without a data-role was used; not recorded",
            ctrl.tag_name()
        );
        return None;
    };
    let cam = ctrl
        .closest(CARD_SELECTOR)
        .ok()
        .flatten()
        .and_then(|card| card.get_attribute("data-id"))
        .filter(|id| !id.is_empty());
    let now = js_sys::Date::new_0();
    Some(UsageEvent {
        page: page(),
        control,
        cam,
        kind,
        ts: now.get_time() as u64,
        day: local_day(now.get_full_year(), now.get_month(), now.get_date()),
        automation: automation(),
    })
}

fn record(ev: web_sys::Event) {
    if let Some(e) = event_of(&ev) {
        QUEUE.with_borrow_mut(|q| q.push(e));
    }
}

/// Everything queued, as one body (and the drops since the last flush logged).
fn take_body() -> Option<String> {
    QUEUE.with_borrow_mut(|q| {
        if q.dropped > 0 {
            leptos::logging::log!("[usage] queue full, {} uses dropped", q.dropped);
            q.dropped = 0;
        }
        q.take_body()
    })
}

/// The periodic flush: a normal POST (fire-and-forget; a failure drops that batch).
fn flush() {
    let Some(body) = take_body() else { return };
    spawn_local(async move {
        if let Err(e) = super::net::fetch("POST", USAGE_URL, Some(body), None).await {
            leptos::logging::log!("[usage] flush failed: {e}");
        }
    });
}

/// The flush when the page goes away: `sendBeacon` outlives the page. Bodies stay under its
/// quota ([`BEACON_MAX_BYTES`]); a refused one is dropped and logged.
fn flush_beacon() {
    let bodies = QUEUE.with_borrow_mut(|q| {
        if q.dropped > 0 {
            leptos::logging::log!("[usage] queue full, {} uses dropped", q.dropped);
            q.dropped = 0;
        }
        q.take_bodies(BEACON_MAX_BYTES)
    });
    let Some(nav) = web_sys::window().map(|w| w.navigator()) else {
        return;
    };
    for body in bodies {
        if !nav
            .send_beacon_with_opt_str(USAGE_URL, Some(&body))
            .unwrap_or(false)
        {
            leptos::logging::log!("[usage] sendBeacon refused, batch dropped");
        }
    }
}

fn listen(
    target: &web_sys::EventTarget,
    event: &str,
    capture: bool,
    f: Closure<dyn Fn(web_sys::Event)>,
) {
    let _ = target.add_event_listener_with_callback_and_bool(
        event,
        f.as_ref().unchecked_ref(),
        capture,
    );
    f.forget(); // one per page, lives as long as the page
}

/// Starts the recorder (once per page).
pub fn start() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(doc) = window.document() else { return };
    if let Some(html) = doc.document_element() {
        let _ = html.set_attribute(SELECTOR_ATTR, CONTROL_SELECTOR);
    }
    // Capture phase: a handler that stops the event's propagation never hides a use.
    for event in ["click", "change"] {
        listen(&doc, event, true, Closure::new(record));
    }
    set_interval(flush, Duration::from_millis(u64::from(FLUSH_MS)));
    listen(
        &doc,
        "visibilitychange",
        false,
        Closure::new(|_: web_sys::Event| {
            if !super::net::page_visible() {
                flush_beacon();
            }
        }),
    );
    listen(
        &window,
        "pagehide",
        false,
        Closure::new(|_: web_sys::Event| flush_beacon()),
    );
}
