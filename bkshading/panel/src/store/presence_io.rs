//! The browser side of the panel's name (shading#68; the rules are `behave::presence`): read once
//! at start from `?panel=` and `localStorage`, put on `<html data-panel-name>`, and sent with every
//! beat and lifecycle post.

use std::cell::RefCell;

use super::look_io;
use crate::behave::presence::{name_param, resolve_name, Remember, NAME_ATTR, NAME_KEY};

thread_local! {
    static NAME: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The panel's name, if it has one.
pub fn name() -> Option<String> {
    NAME.with_borrow(Clone::clone)
}

/// Resolves the name (the URL's `?panel=` over the stored one), remembers it, and marks the page.
pub fn start() {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let stored = look_io::read(NAME_KEY);
    let (name, remember) = resolve_name(name_param(&search).as_deref(), stored.as_deref());
    match &remember {
        Remember::Save(n) => look_io::save(NAME_KEY, n),
        Remember::Forget => look_io::remove(NAME_KEY),
        Remember::Keep => {}
    }
    leptos::logging::log!(
        "[panel] name {:?} ({remember:?})",
        name.as_deref().unwrap_or("-")
    );
    if let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    {
        let _ = match &name {
            Some(n) => root.set_attribute(NAME_ATTR, n),
            None => root.remove_attribute(NAME_ATTR),
        };
    }
    NAME.with_borrow_mut(|n| *n = name);
}
