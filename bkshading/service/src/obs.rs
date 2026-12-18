//! The OBS of a named panel's machine (shading#68, owner 18.12.2026: "nie len panel ale aj obs"):
//! the service reads each `[[panel]]`'s OBS over obs-websocket v5 (`GetStats` + `GetVideoSettings`
//! every 2 s on one kept connection) and `/api/status` carries `panels.<name>.obs` = `{running,
//! fps, renderSkippedPct, live, reason?}`. dcontroller reads only `/api/status`; the password
//! stays in the service's 0600 file (read at every connect, never logged, never answered).
//!
//! Protocol (obs-websocket 5.x `docs/generated/protocol.md`): the server's `Hello` (op 0) carries
//! `authentication {challenge, salt}`; the client answers `Identify` (op 1) with
//! `base64(sha256(base64(sha256(password + salt)) + challenge))`; `Identified` (op 2); then
//! `Request` (op 6) / `RequestResponse` (op 7). A wrong password closes the socket with 4009.
//! No obs-websocket crate is used: the maintained ones (`obws`) pull a large tree for two
//! requests; tokio-tungstenite is already in the build (axum's ws).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use bkshading_proto::presence::{obs_live, skipped_pct, ObsStatus, OBS_LIVE_WITHIN_MS};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::config::PanelConfig;

/// How often OBS is asked.
pub const POLL_MS: u64 = 2_000;
/// The bound of one connect or one answer.
pub const ANSWER_TIMEOUT_MS: u64 = 3_000;
/// The wait before a new connection after a failure.
pub const RETRY_MS: u64 = 5_000;
/// obs-websocket's close code for a refused password.
pub const AUTH_FAILED_CLOSE: u16 = 4009;

/// `base64(sha256(base64(sha256(password + salt)) + challenge))` (obs-websocket v5 auth).
pub fn auth_response(password: &str, salt: &str, challenge: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    let sha = |s: &str| ring::digest::digest(&ring::digest::SHA256, s.as_bytes());
    let secret = b64.encode(sha(&format!("{password}{salt}")));
    b64.encode(sha(&format!("{secret}{challenge}")))
}

/// The `Identify` (op 1) for a `Hello` (op 0) message: with the auth string when the server asks
/// for one. No event subscriptions (`eventSubscriptions: 0`): only requests are made.
pub fn identify_for(hello: &Value, password: &str) -> Result<Value, String> {
    if hello["op"] != 0 {
        return Err(format!("expected Hello (op 0), got op {}", hello["op"]));
    }
    let d = &hello["d"];
    let rpc = d["rpcVersion"].as_u64().unwrap_or(1);
    let mut identify = json!({"op": 1, "d": {"rpcVersion": rpc, "eventSubscriptions": 0}});
    if let Some(auth) = d.get("authentication").filter(|a| a.is_object()) {
        let (Some(challenge), Some(salt)) = (auth["challenge"].as_str(), auth["salt"].as_str())
        else {
            return Err("Hello authentication without challenge/salt".into());
        };
        identify["d"]["authentication"] = json!(auth_response(password, salt, challenge));
    }
    Ok(identify)
}

/// A `Request` (op 6).
pub fn request(kind: &str, id: &str) -> Value {
    json!({"op": 6, "d": {"requestType": kind, "requestId": id}})
}

/// The fps OBS renders at (`GetVideoSettings`: `fpsNumerator / fpsDenominator`).
pub fn video_fps(data: &Value) -> Option<f64> {
    let num = data["fpsNumerator"].as_f64()?;
    let den = data["fpsDenominator"].as_f64()?;
    (den > 0.0).then_some(num / den)
}

/// One OBS reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObsSample {
    pub active_fps: Option<f64>,
    pub render_skipped_pct: Option<f64>,
    pub video_fps: Option<f64>,
}

/// A reading from `GetStats` + `GetVideoSettings` response data.
pub fn sample_of(stats: &Value, video: &Value) -> ObsSample {
    ObsSample {
        active_fps: stats["activeFps"].as_f64(),
        render_skipped_pct: skipped_pct(
            stats["renderSkippedFrames"].as_f64(),
            stats["renderTotalFrames"].as_f64(),
        ),
        video_fps: video_fps(video),
    }
}

#[derive(Debug, Clone, Default)]
struct ObsState {
    last_ok_ms: Option<u64>,
    sample: Option<ObsSample>,
    reason: Option<String>,
}

/// The OBS readings per panel name. Cheap to clone.
#[derive(Clone, Default)]
pub struct ObsWatch {
    inner: Arc<Mutex<BTreeMap<String, ObsState>>>,
}

impl ObsWatch {
    /// A watch over the `[[panel]]`s with an OBS (each starts "not running").
    pub fn new(panels: &[PanelConfig]) -> Self {
        let map = panels
            .iter()
            .filter(|p| p.obs().is_some())
            .map(|p| {
                (
                    p.name.clone(),
                    ObsState {
                        reason: Some("not read yet".into()),
                        ..Default::default()
                    },
                )
            })
            .collect();
        ObsWatch {
            inner: Arc::new(Mutex::new(map)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ObsState>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A reading of `name` at `now_ms`.
    pub fn ok(&self, name: &str, sample: ObsSample, now_ms: u64) {
        if let Some(s) = self.lock().get_mut(name) {
            s.last_ok_ms = Some(now_ms);
            s.sample = Some(sample);
            s.reason = None;
        }
    }

    /// `name`'s OBS did not answer: `reason`. Returns whether the reason is new (log it once).
    pub fn fail(&self, name: &str, reason: &str) -> bool {
        let mut map = self.lock();
        let Some(s) = map.get_mut(name) else {
            return false;
        };
        let new = s.reason.as_deref() != Some(reason);
        s.reason = Some(reason.to_string());
        new
    }

    /// The `/api/status` view of every watched OBS at `now_ms`.
    pub fn status(&self, now_ms: u64) -> BTreeMap<String, ObsStatus> {
        self.lock()
            .iter()
            .map(|(name, s)| (name.clone(), status_of(s, now_ms)))
            .collect()
    }
}

fn status_of(s: &ObsState, now_ms: u64) -> ObsStatus {
    let age = s.last_ok_ms.map(|t| now_ms.saturating_sub(t));
    let running = age.is_some_and(|a| a < OBS_LIVE_WITHIN_MS);
    let sample = s.sample.filter(|_| running);
    let fps = sample.and_then(|x| x.active_fps);
    let target = sample.and_then(|x| x.video_fps);
    let live = obs_live(age, fps, target);
    let reason = if live {
        None
    } else if !running {
        Some(s.reason.clone().unwrap_or_else(|| "no answer".into()))
    } else {
        Some(match (fps, target) {
            (Some(f), Some(t)) => format!("active fps {f:.1} below 90 % of {t:.2}"),
            _ => "fps not reported".into(),
        })
    };
    ObsStatus {
        running,
        fps,
        render_skipped_pct: sample.and_then(|x| x.render_skipped_pct),
        live,
        reason,
    }
}

/// Starts one watcher task per `[[panel]]` with an OBS.
pub fn start(panels: &[PanelConfig], watch: ObsWatch) {
    for p in panels {
        let Some((url, file)) = p.obs() else {
            continue;
        };
        let (name, url, file) = (p.name.clone(), url.to_string(), file.to_path_buf());
        let watch = watch.clone();
        tracing::info!(panel = %name, url = %url, "OBS watch: started");
        match password_file_open_to_others(&file) {
            Some(true) => tracing::warn!(panel = %name, file = %file.display(),
                "OBS watch: the password file is readable by others; make it mode 600"),
            Some(false) => {}
            None => tracing::warn!(panel = %name, file = %file.display(),
                "OBS watch: the password file is not readable (yet); OBS stays not running"),
        }
        tokio::spawn(async move {
            loop {
                let err = session(&name, &url, &file, &watch).await;
                if watch.fail(&name, &err) {
                    tracing::warn!(panel = %name, url = %url, reason = %err, "OBS watch: no answer");
                }
                tokio::time::sleep(Duration::from_millis(RETRY_MS)).await;
            }
        });
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Sends one message, bounded by [`ANSWER_TIMEOUT_MS`] (a stalled TCP send never hangs the
/// watcher).
async fn send(ws: &mut Socket, msg: &Value) -> Result<(), String> {
    let wait = Duration::from_millis(ANSWER_TIMEOUT_MS);
    match tokio::time::timeout(wait, ws.send(Message::Text(msg.to_string()))).await {
        Err(_) => Err("send timeout".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(())) => Ok(()),
    }
}

/// Whether a password file is readable by others than its owner (Unix mode bits); `None` when it
/// cannot be read (yet).
pub fn password_file_open_to_others(path: &Path) -> Option<bool> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o077 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Some(false)
    }
}

/// The next JSON message, bounded by [`ANSWER_TIMEOUT_MS`]; a close is its reason.
async fn next_json(ws: &mut Socket) -> Result<Value, String> {
    let wait = Duration::from_millis(ANSWER_TIMEOUT_MS);
    loop {
        let msg = tokio::time::timeout(wait, ws.next())
            .await
            .map_err(|_| "timeout".to_string())?;
        match msg {
            None => return Err("connection closed".into()),
            Some(Err(e)) => return Err(e.to_string()),
            Some(Ok(Message::Text(t))) => {
                return serde_json::from_str(&t).map_err(|e| format!("not JSON: {e}"))
            }
            Some(Ok(Message::Close(frame))) => {
                let code = frame.as_ref().map(|f| u16::from(f.code));
                return Err(if code == Some(AUTH_FAILED_CLOSE) {
                    "authentication failed (password refused)".into()
                } else {
                    format!("closed by OBS ({code:?})")
                });
            }
            Some(Ok(_)) => continue,
        }
    }
}

/// The response to request `id` (events and other responses are skipped).
async fn response(ws: &mut Socket, id: &str) -> Result<Value, String> {
    loop {
        let msg = next_json(ws).await?;
        if msg["op"] == 7 && msg["d"]["requestId"] == id {
            if msg["d"]["requestStatus"]["result"] != true {
                return Err(format!(
                    "{} refused: {}",
                    msg["d"]["requestType"], msg["d"]["requestStatus"]["comment"]
                ));
            }
            return Ok(msg["d"]["responseData"].clone());
        }
    }
}

/// One connection: connect, identify, then read every [`POLL_MS`] until something fails; the
/// failure is the return value.
async fn session(name: &str, url: &str, password_file: &Path, watch: &ObsWatch) -> String {
    // Read at every connect, so a password provisioned later needs no restart. Never logged.
    let password = match std::fs::read_to_string(password_file) {
        Ok(p) => p.trim_end_matches(['\r', '\n']).to_string(),
        Err(e) => return format!("password file not readable ({})", e.kind()),
    };
    let wait = Duration::from_millis(ANSWER_TIMEOUT_MS);
    let mut ws = match tokio::time::timeout(wait, tokio_tungstenite::connect_async(url)).await {
        Err(_) => return "connect timeout".into(),
        Ok(Err(e)) => return format!("connect failed: {e}"),
        Ok(Ok((ws, _))) => ws,
    };
    let identified = async {
        let hello = next_json(&mut ws).await?;
        let identify = identify_for(&hello, &password)?;
        send(&mut ws, &identify).await?;
        let ack = next_json(&mut ws).await?;
        if ack["op"] != 2 {
            return Err(format!("expected Identified (op 2), got op {}", ack["op"]));
        }
        Ok::<_, String>(())
    }
    .await;
    if let Err(e) = identified {
        return e;
    }
    tracing::info!(panel = %name, url = %url, "OBS watch: connected");
    let mut n: u64 = 0;
    loop {
        n += 1;
        let (sid, vid) = (format!("stats-{n}"), format!("video-{n}"));
        let read = async {
            for (kind, id) in [("GetStats", &sid), ("GetVideoSettings", &vid)] {
                send(&mut ws, &request(kind, id)).await?;
            }
            let stats = response(&mut ws, &sid).await?;
            let video = response(&mut ws, &vid).await?;
            Ok::<_, String>(sample_of(&stats, &video))
        }
        .await;
        match read {
            Ok(sample) => watch.ok(name, sample, crate::preview::store::wall_clock_ms()),
            Err(e) => return e,
        }
        tokio::time::sleep(Duration::from_millis(POLL_MS)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Hello example of obs-websocket's protocol.md (salt + challenge); the expected strings
    /// were computed independently (Python hashlib + base64) for the password
    /// `supersecretpassword`.
    #[test]
    fn the_auth_string_follows_the_protocol() {
        let salt = "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=";
        let challenge = "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=";
        assert_eq!(
            auth_response("supersecretpassword", salt, challenge),
            "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4="
        );
        let hello = json!({"op": 0, "d": {"obsWebSocketVersion": "5.1.0", "rpcVersion": 1,
            "authentication": {"challenge": challenge, "salt": salt}}});
        let id = identify_for(&hello, "supersecretpassword").unwrap();
        assert_eq!(id["op"], 1);
        assert_eq!(id["d"]["rpcVersion"], 1);
        assert_eq!(id["d"]["eventSubscriptions"], 0);
        assert_eq!(
            id["d"]["authentication"],
            "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4="
        );
    }

    #[test]
    fn a_server_without_auth_gets_no_auth_string_and_a_non_hello_is_refused() {
        let id = identify_for(&json!({"op": 0, "d": {"rpcVersion": 1}}), "x").unwrap();
        assert!(id["d"].get("authentication").is_none());
        assert!(identify_for(&json!({"op": 2, "d": {}}), "x").is_err());
    }

    #[test]
    fn a_sample_reads_stats_and_video_settings() {
        let s = sample_of(
            &json!({"activeFps": 59.97, "renderSkippedFrames": 3, "renderTotalFrames": 1000}),
            &json!({"fpsNumerator": 60000, "fpsDenominator": 1001}),
        );
        assert_eq!(s.active_fps, Some(59.97));
        assert_eq!(s.render_skipped_pct, Some(0.3));
        assert!((s.video_fps.unwrap() - 59.94).abs() < 0.01);
        assert_eq!(
            video_fps(&json!({"fpsNumerator": 60, "fpsDenominator": 0})),
            None
        );
    }

    fn panel(name: &str) -> PanelConfig {
        PanelConfig {
            name: name.into(),
            obs_url: Some("ws://127.0.0.1:4455".into()),
            obs_password_file: Some("/nonexistent".into()),
        }
    }

    #[test]
    fn status_is_live_only_on_a_fresh_reading_at_ninety_percent() {
        let w = ObsWatch::new(&[panel("grading-pp")]);
        let st = &w.status(0)["grading-pp"];
        assert!(!st.running && !st.live);
        assert_eq!(st.reason.as_deref(), Some("not read yet"));

        let good = ObsSample {
            active_fps: Some(60.0),
            render_skipped_pct: Some(0.0),
            video_fps: Some(60.0),
        };
        w.ok("grading-pp", good, 1_000);
        let st = &w.status(1_000 + OBS_LIVE_WITHIN_MS - 1)["grading-pp"];
        assert!(st.running && st.live, "{st:?}");
        assert_eq!(st.reason, None);
        let st = &w.status(1_000 + OBS_LIVE_WITHIN_MS)["grading-pp"];
        assert!(!st.running && !st.live, "a 10 s old reading is not running");
        assert_eq!(st.fps, None);

        w.ok(
            "grading-pp",
            ObsSample {
                active_fps: Some(50.0),
                ..good
            },
            2_000,
        );
        let st = &w.status(2_000)["grading-pp"];
        assert!(st.running && !st.live);
        assert!(st.reason.as_deref().unwrap().contains("below 90 %"));
    }

    #[test]
    fn a_failure_reason_is_reported_once_per_change() {
        let w = ObsWatch::new(&[panel("grading-pp")]);
        assert!(w.fail("grading-pp", "connect failed: refused"));
        assert!(!w.fail("grading-pp", "connect failed: refused"));
        assert!(w.fail("grading-pp", "timeout"));
        assert_eq!(w.status(0)["grading-pp"].reason.as_deref(), Some("timeout"));
        assert!(!w.fail("unknown", "x"));
    }

    #[cfg(unix)]
    #[test]
    fn a_password_file_open_to_others_is_seen() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("pw");
        std::fs::write(&f, "x").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(password_file_open_to_others(&f), Some(false));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(password_file_open_to_others(&f), Some(true));
        assert_eq!(password_file_open_to_others(&dir.path().join("none")), None);
    }

    #[test]
    fn a_panel_without_obs_is_not_watched() {
        let mut p = panel("kiosk");
        p.obs_url = None;
        p.obs_password_file = None;
        assert!(ObsWatch::new(&[p]).status(0).is_empty());
    }
}
