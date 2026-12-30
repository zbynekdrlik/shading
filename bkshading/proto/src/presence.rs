//! Panel presence (shading#68): which operator panels are open and live.
//!
//! A panel opened with `?panel=<name>` keeps that name in its browser and sends it with its 2 s
//! `POST /api/preview/viewer` beat ([`PanelBeat`]); the service lists every panel it heard from
//! (`GET /api/panels`) and puts the NAMED ones into the rig-service contract v2 `GET /api/status`
//! as `panels.<name>.live` (additive, contract stays 2; dcontroller#294 reads it).
//!
//! Pure and IO-free: the service and the panel share these types and rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A panel is live while its last beat is younger than this AND it said it is visible.
pub const LIVE_WITHIN_MS: u64 = 10_000;

/// The longest panel name.
pub const MAX_NAME_CHARS: usize = 32;

/// A panel name as stored and sent: lower case, `[a-z0-9-]` only (any other character is
/// dropped), at most [`MAX_NAME_CHARS`]; `None` when nothing is left. It goes into a journal line
/// and a JSON key, so it is kept plain.
pub fn clean_panel_name(raw: &str) -> Option<String> {
    let name: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .take(MAX_NAME_CHARS)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// A panel's beat (`POST /api/preview/viewer` body, since v0.2.38). An older panel sends no body
/// at all; the service then counts it as a preview viewer only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelBeat {
    /// The page's id, random per page load (the lifecycle log's `panel`).
    pub panel: String,
    /// The panel's name (`?panel=`), when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the page can be seen (`document.visibilityState` is not `hidden`).
    pub visible: bool,
    /// Whether the page's `/ws` push socket is open.
    #[serde(default)]
    pub ws_open: bool,
}

/// One panel as `GET /api/panels` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelPresence {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The client's address (`client_budget::client_of`).
    pub client: String,
    /// How long ago its last beat arrived.
    pub age_ms: u64,
    pub visible: bool,
    pub ws_open: bool,
    /// [`is_live`].
    pub live: bool,
}

/// `GET /api/panels`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelList {
    pub panels: Vec<PanelPresence>,
}

/// Whether a panel is live: it beat less than [`LIVE_WITHIN_MS`] ago and said it is visible.
pub fn is_live(age_ms: u64, visible: bool) -> bool {
    visible && age_ms < LIVE_WITHIN_MS
}

/// A named panel in `/api/status` (`panels.<name>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedPanelStatus {
    pub live: bool,
}

/// The `/api/status` `panels` map: every NAMED panel of `panels`, live when any page of that name is.
pub fn status_map(panels: &[PanelPresence]) -> BTreeMap<String, NamedPanelStatus> {
    let mut out: BTreeMap<String, NamedPanelStatus> = BTreeMap::new();
    for p in panels {
        let Some(name) = &p.name else { continue };
        let entry = out
            .entry(name.clone())
            .or_insert(NamedPanelStatus { live: false });
        entry.live |= p.live;
    }
    out
}
