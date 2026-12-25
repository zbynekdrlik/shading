//! Service configuration — the camera list.
//!
//! Per the owner architecture (issue 808, 2026-08-20): the camera list is NOT tied to
//! camboxes. A camera is a record with an `id`, a `transport` (cambox-USB relay / SBC
//! relay / ethernet REST), and the relay `address`. `ndi_preview` is OPTIONAL — a handheld
//! with no NDI feed simply has no preview name, and the panel renders a params-only block.

use bkshading_proto::wire::{Transport, ViewLink};
use serde::Deserialize;

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::power::{default_machine_file, MachineConfig};
use crate::preview::PreviewConfig;
use crate::tally::TallyConfig;
use crate::view::VswitcherConfig;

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
    /// The service's own HTTPS (shading#41, the #1414 standard): the optional `[tls]` table.
    /// Absent = no HTTPS listener, no ACME client, no `tls` in `/api/cameras` (today's behaviour).
    #[serde(default)]
    pub tls: Option<TlsConfig>,
    /// The venue-wide expected shutter (shading#47): a denominator, `100` = 1/100 s. A camera's
    /// own `expected_shutter` wins, and so does a value chosen in the panel (`crate::settings`).
    /// Absent = no venue-wide expectation (no alert).
    #[serde(default)]
    pub expected_shutter: Option<i64>,
    /// The venue-wide expected display LUT state (shading#47): `{ HDMI = true }` = the display LUT
    /// must be on on the HDMI output. A camera's own `expected_display_lut` table wins whole.
    /// Absent = no venue-wide expectation (no LUT alert).
    #[serde(default)]
    pub expected_display_lut: Option<BTreeMap<String, bool>>,
    /// The machine this service runs on (shading#54, rig-service contract v2 §2): the optional
    /// `[machine]` table, used when the machine file does not name it.
    #[serde(default)]
    pub machine: Option<MachineConfig>,
    /// mediabox's machine identity file (`--machine-file`; not a config key).
    #[serde(skip, default = "default_machine_file")]
    pub machine_file: PathBuf,
    /// Named operator panels whose machine's OBS the service watches (shading#68, `[[panel]]`
    /// tables). A panel needs no table to be named (`?panel=` on its URL); a table only adds OBS.
    #[serde(default, rename = "panel")]
    pub panels: Vec<PanelConfig>,
    /// The video switcher whose picture the page `/view` shows (shading#82, the optional
    /// `[vswitcher]` table). Absent = no such picture, no route and no task for it.
    #[serde(default)]
    pub vswitcher: Option<VswitcherConfig>,
}

/// `[[panel]]` (shading#68): a named panel's machine OBS, read over obs-websocket v5.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelConfig {
    /// The panel's name, as its URL's `?panel=` gives it (`grading-pp`).
    pub name: String,
    /// The OBS websocket of the panel's machine (`ws://<host>:4455`). Absent = OBS not watched.
    #[serde(default)]
    pub obs_url: Option<String>,
    /// The obs-websocket password file (mode 600, owned by the service's user; never in this
    /// config, never logged, never in any answer). Absent = OBS not watched.
    #[serde(default)]
    pub obs_password_file: Option<PathBuf>,
}

impl PanelConfig {
    /// The OBS to watch: its url and password file, when both are set.
    pub fn obs(&self) -> Option<(&str, &std::path::Path)> {
        Some((self.obs_url.as_deref()?, self.obs_password_file.as_deref()?))
    }

    fn validate(&self, seen: &mut Vec<String>) -> anyhow::Result<()> {
        if bkshading_proto::presence::clean_panel_name(&self.name).as_deref() != Some(&self.name) {
            anyhow::bail!(
                "[[panel]] name {:?}: lower case letters, digits and '-' only (as ?panel= keeps it)",
                self.name
            );
        }
        if seen.contains(&self.name) {
            anyhow::bail!("[[panel]] name {:?} is listed twice", self.name);
        }
        seen.push(self.name.clone());
        if let Some(url) = &self.obs_url {
            let ok =
                reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "ws" && u.host().is_some());
            if !ok {
                anyhow::bail!(
                    "[[panel]] {}: obs_url {url:?} must be ws://<host>:<port>",
                    self.name
                );
            }
        }
        if self.obs_url.is_some() != self.obs_password_file.is_some() {
            anyhow::bail!(
                "[[panel]] {}: obs_url and obs_password_file go together (obs-websocket with auth)",
                self.name
            );
        }
        Ok(())
    }
}

/// The longest `[tls] propagation_s` (10 min): a longer wait means a misconfiguration.
pub const MAX_PROPAGATION_S: u64 = 600;
/// Let's Encrypt's production directory, the `[tls] acme_directory` default.
pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";

fn default_tls_port() -> u16 {
    443
}

fn default_data_dir() -> PathBuf {
    PathBuf::from("/var/lib/bkshading")
}

fn default_acme_directory() -> String {
    LETS_ENCRYPT.to_string()
}

fn default_propagation_s() -> u64 {
    20
}

/// Whether `directory` may be the ACME CA's: `https://`, or plain `http://` to a loopback host
/// only (the tests' double), parsed as a URL, so `http://localhost:1@ca.example/` (a userinfo
/// prefix in front of another host) is refused.
pub fn acme_directory_allowed(directory: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(directory) else {
        return false;
    };
    match url.scheme() {
        "https" => url.host().is_some(),
        "http" => {
            let host = url.host_str().unwrap_or("");
            let loopback = host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            loopback && url.username().is_empty() && url.password().is_none()
        }
        _ => false,
    }
}

/// `[tls]` (shading#41): the name the service serves over HTTPS with a Let's Encrypt certificate
/// it gets by DNS-01 through Cloudflare and renews itself.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    /// The DNS name (e.g. `shading.newlevel.media`); the certificate is for exactly this name.
    pub name: String,
    /// The Cloudflare API token file (Zone > DNS > Edit on the name's zone), mode 600, owned by
    /// the service's user. Never in this config.
    pub token_file: PathBuf,
    /// The HTTPS port (443: the service needs `CAP_NET_BIND_SERVICE`).
    #[serde(default = "default_tls_port")]
    pub port: u16,
    /// Where the certificate (`tls/cert.pem`, `tls/key.pem`) and the ACME account live.
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    /// The ACME account's contact (optional).
    #[serde(default)]
    pub email: Option<String>,
    /// The ACME CA's directory (Let's Encrypt production; plain `http://` only on loopback, for
    /// the tests' double).
    #[serde(default = "default_acme_directory")]
    pub acme_directory: String,
    /// The wait for the challenge record to reach Cloudflare's name servers (seconds).
    #[serde(default = "default_propagation_s")]
    pub propagation_s: u64,
}

impl TlsConfig {
    /// Refuses a `[tls]` the service cannot use, at load (so `--check-config` catches it).
    fn validate(&self) -> anyhow::Result<()> {
        let name_ok = self.name.contains('.')
            && self.name.split('.').all(|l| {
                !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        if !name_ok {
            anyhow::bail!("[tls] name '{}' is not a DNS name", self.name);
        }
        if self.port == 0 {
            anyhow::bail!("[tls] port must not be 0");
        }
        if self.propagation_s > MAX_PROPAGATION_S {
            anyhow::bail!(
                "[tls] propagation_s {} is over {MAX_PROPAGATION_S}",
                self.propagation_s
            );
        }
        let directory = self.acme_directory.as_str();
        if !acme_directory_allowed(directory) {
            anyhow::bail!(
                "[tls] acme_directory '{directory}' must be https:// (plain http only on loopback)"
            );
        }
        Ok(())
    }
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
    /// The shutter this camera must run (shading#47): a denominator, `100` = 1/100 s. When the
    /// camera reads another one, the panel shows a red alert and the service logs it. Absent =
    /// the venue's (`crate::settings`), else no alert.
    #[serde(default)]
    pub expected_shutter: Option<i64>,
    /// Whether the display LUT must be on or off, per display the camera names (shading#47):
    /// `{ HDMI = true }`; `ble` is the Bluetooth handheld's 1.15 Display LUT. When the camera
    /// reads another state, the panel shows a red alert and the service logs it. Absent = the
    /// venue-wide `expected_display_lut` (the whole table; `{}` = no LUT check for this camera),
    /// else no alert. After loading it holds the EFFECTIVE table.
    #[serde(default)]
    pub expected_display_lut: Option<BTreeMap<String, bool>>,
    /// The autofocus service of this camera (shading#90), `http://<host>:<port>`: the skin helper and
    /// the grader take the faces from it. Never derived from `address`: a wireless camera's relay
    /// runs on another machine. Absent = the service looks for the faces itself.
    #[serde(default)]
    pub autofocus: Option<String>,
}

impl ServiceConfig {
    pub fn from_toml_str(s: &str) -> anyhow::Result<Self> {
        let mut cfg: ServiceConfig = toml::from_str(s)?;
        cfg.validate()?;
        // shading#47: a camera without its own display LUT table takes the venue-wide one. The
        // expected shutter is not filled in: the panel may change the venue's (`crate::settings`).
        let venue_lut = cfg.expected_display_lut.clone();
        for cam in &mut cfg.cameras {
            if cam.expected_display_lut.is_none() {
                cam.expected_display_lut = venue_lut.clone();
            }
        }
        Ok(cfg)
    }

    /// shading#47: one problem per camera whose shutter this config does not check (no
    /// `expected_shutter`, own or venue-wide). `GET /api/status` lists them, so an unarmed check is
    /// a visible `warn` on dcontroller's map instead of silence (12.12.2026: the alert existed,
    /// nobody had armed it).
    pub fn shutter_check_problems(&self) -> Vec<String> {
        self.cameras
            .iter()
            .filter(|c| c.expected_shutter.or(self.expected_shutter).is_none())
            .map(|c| {
                format!(
                    "shutter check off for {}: no expected_shutter in the service config",
                    c.id
                )
            })
            .collect()
    }

    /// shading#47: one `/api/status` problem per camera with NO `expected_display_lut` at all, so
    /// an unarmed LUT check is visible (the 12.12.2026 lesson). A deliberate `{}` (this camera is
    /// not checked) is a choice written in the config, not a problem.
    pub fn lut_check_problems(&self) -> Vec<String> {
        self.cameras
            .iter()
            .filter(|c| c.expected_display_lut.is_none())
            .map(|c| {
                format!(
                    "display LUT check off for {}: no expected_display_lut in the service config",
                    c.id
                )
            })
            .collect()
    }

    /// Every problem of the config's own checks, the shutter's first. `/api/status` asks
    /// `SettingsStore::check_problems`, which knows the panel's choice too.
    pub fn check_problems(&self) -> Vec<String> {
        let mut p = self.shutter_check_problems();
        p.extend(self.lut_check_problems());
        p
    }

    /// Issue 1431: a `visiting` camera is listed only once its relay registered, so it must name
    /// that relay by `register:<id>`; a plain address would make it a camera that never appears.
    fn validate(&self) -> anyhow::Result<()> {
        if let Some(tls) = &self.tls {
            tls.validate()?;
        }
        if let Some(v) = self.vswitcher.as_ref().filter(|v| !is_base_url(&v.address)) {
            anyhow::bail!(
                "[vswitcher] address {:?} must be http://<host>:<port>",
                v.address
            );
        }
        if !self.preview.ndi && self.vswitcher.is_none() {
            anyhow::bail!(
                "[preview] ndi = false needs [vswitcher]: the previews have no other source"
            );
        }
        let mut panel_names = Vec::new();
        for panel in &self.panels {
            panel.validate(&mut panel_names)?;
        }
        if let Some(s) = self.expected_shutter.filter(|s| *s <= 0) {
            anyhow::bail!("expected_shutter {s} must be a positive denominator (100 = 1/100 s)");
        }
        check_lut_names("expected_display_lut", self.expected_display_lut.as_ref())?;
        for cam in &self.cameras {
            check_lut_names(
                &format!("camera '{}' expected_display_lut", cam.id),
                cam.expected_display_lut.as_ref(),
            )?;
            if let Some(s) = cam.expected_shutter.filter(|s| *s <= 0) {
                anyhow::bail!(
                    "camera '{}' expected_shutter {s} must be a positive denominator (100 = 1/100 s)",
                    cam.id
                );
            }
            if let Some(url) = cam.autofocus.as_deref().filter(|u| !is_base_url(u)) {
                anyhow::bail!(
                    "camera '{}' autofocus {url:?} must be http://<host>:<port>",
                    cam.id
                );
            }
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
            tls: None,
            expected_shutter: None,
            expected_display_lut: None,
            machine: None,
            machine_file: default_machine_file(),
            panels: Vec::new(),
            vswitcher: None,
        }
    }
}

impl ServiceConfig {
    /// `Aggregate.view`: where the panel's button leads (shading#82), `None` without `[vswitcher]`.
    pub fn view_link(&self) -> Option<ViewLink> {
        self.vswitcher.as_ref()?;
        let secure_url = self.tls.as_ref().map(|tls| match tls.port {
            443 => format!("https://{}/view", tls.name),
            port => format!("https://{}:{port}/view", tls.name),
        });
        Some(ViewLink {
            secure_url,
            only_previews: !self.preview.ndi,
        })
    }
}

/// Whether `url` is `http://<host>:<port>` and nothing more.
fn is_base_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        let user = u.username().is_empty() && u.password().is_none();
        let bare = u.path() == "/" && u.query().is_none() && u.fragment().is_none();
        let port = u.port().is_some() && url.trim() == url;
        u.scheme() == "http" && u.host().is_some() && port && user && bare
    })
}

/// shading#47: a display name is the camera's (`HDMI`, `LCD`, `ble`): never empty, never two that
/// differ only in case (the check matches names without case, so one would shadow the other).
fn check_lut_names(what: &str, table: Option<&BTreeMap<String, bool>>) -> anyhow::Result<()> {
    let Some(table) = table else {
        return Ok(());
    };
    let mut seen: Vec<String> = Vec::new();
    for name in table.keys() {
        let n = name.trim();
        if n.is_empty() {
            anyhow::bail!("{what}: a display name is empty");
        }
        if n != name {
            anyhow::bail!(
                "{what}: display '{name}' has spaces around it (the camera's names have none)"
            );
        }
        let lower = n.to_ascii_lowercase();
        if seen.contains(&lower) {
            anyhow::bail!("{what}: display '{n}' is listed twice (names match without case)");
        }
        seen.push(lower);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::acme_directory_allowed;

    #[test]
    fn plain_http_acme_is_allowed_on_loopback_only() {
        for ok in [
            "https://acme-v02.api.letsencrypt.org/directory",
            "http://127.0.0.1:4001/directory",
            "http://127.9.9.9:1/d",
            "http://localhost:4001/directory",
            "http://[::1]:4001/directory",
        ] {
            assert!(acme_directory_allowed(ok), "{ok}");
        }
        for bad in [
            "http://ca.example/directory",
            "http://localhost:1@ca.example/dir",
            "http://127.0.0.1:1@ca.example/dir",
            "http://user:pw@127.0.0.1:1/dir",
            "http://10.0.0.1/dir",
            "ftp://127.0.0.1/dir",
            "not a url",
            "",
        ] {
            assert!(!acme_directory_allowed(bad), "{bad}");
        }
    }
}
