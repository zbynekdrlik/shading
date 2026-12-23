//! The window of the page `/view` (shading#82): one, which the operator moves to a monitor.

use std::cell::RefCell;

use bkshading_proto::wire::ViewLink;
use web_sys::Window;

use crate::behave::view_link::view_url;

/// Its name: a panel that was loaded again finds it by this.
const NAME: &str = "shading-view";
const FEATURES: &str = "popup,width=1280,height=720";

thread_local! {
    static OPENED: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// Opens it, or brings the open one to the front as it is.
pub fn open(link: &ViewLink) {
    let is_open = |w: &Window| !w.closed().unwrap_or(true);
    let opened = OPENED.with_borrow(|w| w.clone().filter(is_open));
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
    );
    leptos::logging::log!("[view] opening {url}");
    match window.open_with_url_and_target_and_features(&url, NAME, FEATURES) {
        Ok(opened) => OPENED.set(opened),
        Err(e) => leptos::logging::log!("[view] the window did not open: {e:?}"),
    }
}
