//! Service configuration — the camera list.
//!
//! Per the owner architecture (issue 808, 2026-08-20): the camera list is NOT tied to
//! camboxes. A camera is a record with an `id`, a `transport` (cambox-USB relay / SBC
//! relay / ethernet REST), and the relay `address`. `ndi_preview` is OPTIONAL — a handheld
//! with no NDI feed simply has no preview name, and the panel renders a params-only block.

use bkshading_proto::wire::Transport;
use serde::Deserialize;

use crate::preview::PreviewConfig;
use crate::tally::TallyConfig;

fn default_bind() -> String {
    "0.0.0.0:8770".to_string()
}

/// The whole service config (a TOML file).
#[derive(Debug, Clone, Deserialize)]
pub struct ServiceConfig {
    /// Address:port the service web panel binds on.
    #[serde(default = "default_bind")]
    pub bind: String,
    /// The cameras this service aggregates (`[[camera]]` tables).
    #[serde(default, rename = "camera")]
    pub cameras: Vec<CameraConfig>,
    /// Live-preview tuning (the optional `[preview]` table). Defaults are sensible, so it may
    /// be omitted entirely.
    #[serde(default)]
    pub preview: PreviewConfig,
    /// The PGM/PVW tally source (the optional `[tally]` table, shading#25): `url` = the strih tally
    /// service's `/state`; absent or empty = no tally.
    #[serde(default)]
    pub tally: TallyConfig,
}

/// One camera the service controls through its relay.
#[derive(Debug, Clone, Deserialize)]
pub struct CameraConfig {
    /// Stable id used in the API path and the panel.
    pub id: String,
    /// Human label shown in the panel block.
    pub label: String,
    /// How the camera's shading is reached.
    pub transport: Transport,
    /// `host:port` of the relay serving this camera (for `ethernet-rest`, the camera's own
    /// REST endpoint — M1 treats every transport as a relay-shaped `/api/state` endpoint).
    pub address: String,
    /// Optional NDI source name for the preview. Present => the panel shows a preview block
    /// (an M1 placeholder; real NDI via presenter tech is M2). Absent => params-only block
    /// (a handheld without a video feed).
    #[serde(default)]
    pub ndi_preview: Option<String>,
    /// The box's grab-mode fps this camera should match (issue 809, e.g. `60` for a cam
    /// grabbed at 60 fps). When set, the panel compares the camera's reported project fps
    /// against it and warns on a mismatch (a mismatch makes duplicate/beat artefacts at
    /// the capture source). Absent => no grab comparison for this camera. A static config
    /// field for now (the follow-up is deriving it from the box's live capture_fps).
    #[serde(default)]
    pub grab_fps: Option<i64>,
    /// Issue 1431: the relay's literal `host:port`, used while a `register:<id>` address has no
    /// fresh registration (a cambox relay that has not announced itself, an older relay). Absent
    /// => a stale/missing registration reads unreachable, as before.
    #[serde(default)]
    pub fallback_address: Option<String>,
    /// Issue 1431: a camera of the OTHER venue (a joint event). Its block is left out of the panel
    /// until its relay, or the cambox with the camera's own id (shading#39), has announced itself
    /// once, so a normal event lists only the venue's own
    /// cameras (owner 26.10.2026). Needs a `register:<id>` address.
    #[serde(default)]
    pub visiting: bool,
}

impl ServiceConfig {
    pub fn from_toml_str(s: &str) -> anyhow::Result<Self> {
        let cfg: ServiceConfig = toml::from_str(s)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Issue 1431: a `visiting` camera is listed only once its relay registered, so it must name
    /// that relay by `register:<id>`; a plain address would make it a camera that never appears.
    fn validate(&self) -> anyhow::Result<()> {
        for cam in &self.cameras {
            if cam.visiting && crate::registry::registered_id(&cam.address).is_none() {
                anyhow::bail!(
                    "camera '{}' is visiting = true but its address '{}' is not register:<id> \
                     (a visiting camera appears only once its relay registers)",
                    cam.id,
                    cam.address
                );
            }
        }
        Ok(())
    }

    pub fn from_path(path: &std::path::Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("read config {}: {e}", path.display()))?;
        Self::from_toml_str(&text)
    }

    /// An empty config (no cameras) — the default when no config file is given, so the
    /// service still starts and serves the panel (empty grid).
    pub fn empty() -> Self {
        ServiceConfig {
            bind: default_bind(),
            cameras: Vec::new(),
            preview: PreviewConfig::default(),
            tally: TallyConfig::default(),
        }
    }
}
