//! Panel presence (shading#68): which operator panels are open and live, and (owner 18.12.2026
//! "nie len panel ale aj obs") the OBS of a named panel's machine.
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

/// An OBS answer is fresh while younger than this.
pub const OBS_LIVE_WITHIN_MS: u64 = 10_000;

/// OBS is live while its active fps reaches this share of its own video fps.
pub const OBS_MIN_FPS_SHARE: f64 = 0.9;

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

/// The OBS of a named panel's machine, as `/api/status` carries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsStatus {
    /// OBS answered (obs-websocket) less than [`OBS_LIVE_WITHIN_MS`] ago.
    pub running: bool,
    /// OBS's active fps (`GetStats.activeFps`), from the last answer.
    pub fps: Option<f64>,
    /// Render frames skipped, % of the rendered frames (`GetStats`), from the last answer.
    pub render_skipped_pct: Option<f64>,
    /// [`obs_live`].
    pub live: bool,
    /// Why OBS is not running / not live (a refused connection, a timeout, a refused password).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Whether OBS is live: an answer younger than [`OBS_LIVE_WITHIN_MS`] whose active fps reaches
/// [`OBS_MIN_FPS_SHARE`] of OBS's own video fps. An unknown fps or target is not live.
pub fn obs_live(
    answer_age_ms: Option<u64>,
    active_fps: Option<f64>,
    video_fps: Option<f64>,
) -> bool {
    let fresh = answer_age_ms.is_some_and(|a| a < OBS_LIVE_WITHIN_MS);
    match (active_fps, video_fps) {
        (Some(fps), Some(target)) if target > 0.0 => fresh && fps >= OBS_MIN_FPS_SHARE * target,
        _ => false,
    }
}

/// The render skipped share, % (`renderSkippedFrames / renderTotalFrames * 100`), two decimals.
pub fn skipped_pct(skipped: Option<f64>, total: Option<f64>) -> Option<f64> {
    match (skipped, total) {
        (Some(s), Some(t)) if t > 0.0 => Some((s / t * 10_000.0).round() / 100.0),
        _ => None,
    }
}

/// A named panel in `/api/status` (`panels.<name>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedPanelStatus {
    pub live: bool,
    /// Only for a panel whose machine's OBS the service is configured to watch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obs: Option<ObsStatus>,
}

/// The `/api/status` `panels` map: every NAMED panel of `panels` (live when any page of that name
/// is live), plus every name in `obs` (OBS watched, the panel maybe never seen: not live).
pub fn status_map(
    panels: &[PanelPresence],
    obs: &BTreeMap<String, ObsStatus>,
) -> BTreeMap<String, NamedPanelStatus> {
    let mut out: BTreeMap<String, NamedPanelStatus> = BTreeMap::new();
    for p in panels {
        let Some(name) = &p.name else { continue };
        let entry = out.entry(name.clone()).or_insert(NamedPanelStatus {
            live: false,
            obs: None,
        });
        entry.live |= p.live;
    }
    for (name, status) in obs {
        out.entry(name.clone())
            .or_insert(NamedPanelStatus {
                live: false,
                obs: None,
            })
            .obs = Some(status.clone());
    }
    out
}
