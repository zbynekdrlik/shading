//! One WebSocket of these pages, until it ends or is silent: a browser is not always told that the
//! other end is gone, so the service speaks at least every second.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use js_sys::Promise;
use leptos::leptos_dom::helpers::IntervalHandle;
use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{BinaryType, MessageEvent, WebSocket};

use crate::store::conn::socket_url;
use crate::store::net::perf_now;

const LOOK_MS: u64 = 500;

/// The address of the service's socket at `path`.
pub fn address(path: &str) -> Option<String> {
    let location = web_sys::window()?.location();
    let (protocol, host) = (location.protocol().ok()?, location.host().ok()?);
    Some(socket_url(&protocol, &host, path))
}

/// It is let go of with this, also when whoever waits for its end is dropped.
struct Open {
    socket: WebSocket,
    watch: Option<IntervalHandle>,
    _hears: Closure<dyn FnMut(MessageEvent)>,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(watch) = self.watch {
            watch.clear();
        }
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        // nothing is wrong when it is closed already
        let _ = self.socket.close();
    }
}

/// How long nothing may come, ms: until the first message, and after it.
#[derive(Clone, Copy)]
pub struct Patience {
    pub first: f64,
    pub then: f64,
}

/// Gives every message to `hear` until the connection ends. Binary ones are an `ArrayBuffer`.
pub async fn follow(url: &str, patience: Patience, mut hear: impl FnMut(JsValue) + 'static) {
    let Ok(socket) = WebSocket::new(url) else {
        return;
    };
    socket.set_binary_type(BinaryType::Arraybuffer);
    let silent_at = Rc::new(Cell::new(perf_now() + patience.first));
    let hears = Closure::<dyn FnMut(MessageEvent)>::new({
        let silent_at = silent_at.clone();
        move |event: MessageEvent| {
            silent_at.set(perf_now() + patience.then);
            hear(event.data());
        }
    });
    socket.set_onmessage(Some(hears.as_ref().unchecked_ref()));
    let mut watch = None;
    let ended = Promise::new(&mut |resolve, _| {
        socket.set_onclose(Some(&resolve));
        let silent_at = silent_at.clone();
        let look = move || {
            if perf_now() > silent_at.get() {
                // the promise takes the first call only
                let _ = resolve.call0(&JsValue::NULL);
            }
        };
        watch = set_interval_with_handle(look, Duration::from_millis(LOOK_MS)).ok();
    });
    let _open = Open {
        socket,
        watch,
        _hears: hears,
    };
    // it is never rejected
    let _ = JsFuture::from(ended).await;
}

pub async fn pause(ms: u32) {
    let done = Promise::new(&mut |resolve, _| {
        set_timeout(
            move || {
                let _ = resolve.call0(&JsValue::NULL);
            },
            Duration::from_millis(u64::from(ms)),
        );
    });
    let _ = JsFuture::from(done).await;
}
