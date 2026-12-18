//! The panel's name and its beat (shading#68): a panel opened with `?panel=<name>` keeps the name
//! on this device (`localStorage` `shading.panel`) and sends it with its 2 s beat
//! (`POST /api/preview/viewer`) and its lifecycle posts, so the service can tell dcontroller that
//! THIS panel (the PP grading notebook's, `grading-pp`) is open and visible.

use bkshading_proto::presence::{clean_panel_name, PanelBeat};

/// The `localStorage` key of the panel's name.
pub const NAME_KEY: &str = "shading.panel";

/// The `<html>` attribute carrying the panel's name (absent without one).
pub const NAME_ATTR: &str = "data-panel-name";

/// The URL parameter that names the panel.
pub const NAME_PARAM: &str = "panel";

/// What to do with the stored name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remember {
    /// Nothing changes.
    Keep,
    /// Store this name.
    Save(String),
    /// Forget the stored name (`?panel=` with nothing usable).
    Forget,
}

/// The value of `?panel=` in a `location.search` (`?a=1&panel=grading-pp`): `None` without the
/// parameter, `Some("")` for an empty one. `+` reads as a space; nothing else is decoded (a name
/// keeps only `[a-z0-9-]` anyway).
pub fn name_param(search: &str) -> Option<String> {
    search
        .trim_start_matches('?')
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(k, _)| *k == NAME_PARAM)
        .map(|(_, v)| v.replace('+', " "))
}

/// The panel's name from the URL parameter and the stored name: a parameter wins and is
/// remembered (an empty or unusable one forgets the stored name); no parameter keeps the stored
/// one, so the notebook's shortcut needs the parameter only once.
pub fn resolve_name(param: Option<&str>, stored: Option<&str>) -> (Option<String>, Remember) {
    match param {
        Some(p) => match clean_panel_name(p) {
            Some(name) if stored == Some(name.as_str()) => (Some(name), Remember::Keep),
            Some(name) => (Some(name.clone()), Remember::Save(name)),
            None => (None, Remember::Forget),
        },
        None => (stored.and_then(clean_panel_name), Remember::Keep),
    }
}

/// The beat's body.
pub fn beat_body(panel: &str, name: Option<&str>, visible: bool, ws_open: bool) -> String {
    serde_json::to_string(&PanelBeat {
        panel: panel.to_string(),
        name: name.map(str::to_string),
        visible,
        ws_open,
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parameter_is_read_from_the_query() {
        assert_eq!(name_param("?panel=grading-pp"), Some("grading-pp".into()));
        assert_eq!(name_param("?x=1&panel=a&y"), Some("a".into()));
        assert_eq!(name_param("?panel="), Some(String::new()));
        assert_eq!(name_param("?panel"), Some(String::new()));
        assert_eq!(name_param("?panelx=a"), None);
        assert_eq!(name_param(""), None);
    }

    #[test]
    fn a_parameter_is_remembered_and_later_loads_keep_it() {
        assert_eq!(
            resolve_name(Some("Grading-PP"), None),
            (
                Some("grading-pp".into()),
                Remember::Save("grading-pp".into())
            )
        );
        assert_eq!(
            resolve_name(None, Some("grading-pp")),
            (Some("grading-pp".into()), Remember::Keep)
        );
        assert_eq!(
            resolve_name(Some("grading-pp"), Some("grading-pp")),
            (Some("grading-pp".into()), Remember::Keep)
        );
        assert_eq!(
            resolve_name(Some("other"), Some("grading-pp")),
            (Some("other".into()), Remember::Save("other".into()))
        );
        assert_eq!(
            resolve_name(Some(""), Some("grading-pp")),
            (None, Remember::Forget)
        );
        assert_eq!(resolve_name(None, None), (None, Remember::Keep));
    }

    #[test]
    fn the_beat_carries_the_name_visibility_and_socket() {
        let b: PanelBeat =
            serde_json::from_str(&beat_body("p1", Some("grading-pp"), false, true)).unwrap();
        assert_eq!(b.panel, "p1");
        assert_eq!(b.name.as_deref(), Some("grading-pp"));
        assert!(!b.visible);
        assert!(b.ws_open);
        let v: serde_json::Value =
            serde_json::from_str(&beat_body("p1", None, true, false)).unwrap();
        assert!(v.get("name").is_none());
    }

    #[test]
    fn the_lifecycle_posts_carry_the_name_too() {
        let b = bkshading_proto::lifecycle::parse_batch(&crate::behave::lifecycle::body(
            "000000ffffff",
            Some("grading-pp"),
            5,
            vec![],
        ))
        .unwrap();
        assert_eq!(b.name.as_deref(), Some("grading-pp"));
    }
}
