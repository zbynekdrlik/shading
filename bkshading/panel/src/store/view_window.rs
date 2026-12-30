//! The windows of the pages `/view` (shading#82) and `/view-big` (shading#150): one of each, which the
//! operator moves to a monitor.

use std::cell::RefCell;
use std::collections::HashMap;

use bkshading_proto::wire::ViewLink;
use web_sys::Window;

use crate::behave::view_link::{view_url, ViewPlace};

const FEATURES: &str = "popup,width=1280,height=720";

thread_local! {
    /// By the window's name.
    static OPENED: RefCell<HashMap<&'static str, Window>> = RefCell::default();
}

/// Opens it, or brings the open one to the front as it is.
pub fn open(link: &ViewLink, place: &ViewPlace) {
    let is_open = |w: &Window| !w.closed().unwrap_or(true);
    let opened = OPENED.with_borrow(|all| all.get(place.window).cloned().filter(is_open));
    if let Some(opened) = opened {
        if let Err(e) = opened.focus() {
            leptos::logging::log!("[view] its window does not come to the front: {e:?}");
        }
        return;
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    let location = window.location();
    let url = view_url(
        &location.protocol().unwrap_or_default(),
        &location.hostname().unwrap_or_default(),
        link,
        place,
    );
    leptos::logging::log!("[view] opening {url}");
    match window.open_with_url_and_target_and_features(&url, place.window, FEATURES) {
        Ok(Some(opened)) => {
            OPENED.with_borrow_mut(|all| all.insert(place.window, opened));
        }
        Ok(None) => leptos::logging::log!("[view] the browser gave no window"),
        Err(e) => leptos::logging::log!("[view] the window did not open: {e:?}"),
    }
}
