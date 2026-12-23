//! shading#98: the venue's default shutter is chosen in the panel. The real router and aggregator:
//! `GET` / `PUT /api/settings`, what every view and `/api/status` say after it, and the file.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bkshading::aggregator::{camera_view, Aggregator};
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::monitor::shutter_alert_transitions;
use bkshading::settings::{settings_path, SettingsStore, DEFAULT_SETTINGS_FILE};
use bkshading_proto::settings::{SettingSource, SettingsPut};
use bkshading_proto::wire::{Aggregate, CameraView, RelayState};
use serde_json::{json, Value};
use tokio::sync::watch;

/// cam3 follows the venue, cam7 has its own shutter. Nothing answers at the addresses.
const CAMERAS: &str = r#"
[machine]
name = "strih-test"
addresses = ["10.0.0.1"]

[[camera]]
id = "cam3"
label = "Cam 3"
transport = "cambox-relay"
address = "127.0.0.1:1"

[[camera]]
id = "cam7"
label = "Cam 7"
transport = "cambox-relay"
address = "127.0.0.1:1"
expected_shutter = 50
"#;

fn config(venue: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(&format!("expected_display_lut = {{}}\n{venue}\n{CAMERAS}"))
        .unwrap()
}

/// Both cameras answer and run 1/60.
fn views(cfg: &ServiceConfig) -> Aggregate {
    let mut state = RelayState::offline("test");
    state.online = true;
    state.params.shutter = Some(60);
    Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        view: None,
        cameras: cfg
            .cameras
            .iter()
            .map(|c| camera_view(c, Some(state.clone()), false))
            .collect(),
    }
}

struct Svc {
    addr: SocketAddr,
    agg: Arc<Aggregator>,
    live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
    live: watch::Receiver<Arc<Aggregate>>,
    config: Arc<ServiceConfig>,
}

async fn serve(cfg: ServiceConfig, file: PathBuf) -> Svc {
    let config = Arc::new(cfg);
    let settings = SettingsStore::open(Some(file), &config);
    let agg = Arc::new(Aggregator::new("test").unwrap().with_settings(settings));
    let (live_tx, live) = watch::channel(Arc::new(views(&config)));
    let live_tx = Arc::new(live_tx);
    agg.publish_snapshot(&live_tx, views(&config), Instant::now());
    let state = AppState {
        config: config.clone(),
        agg: agg.clone(),
        previews: Default::default(),
        live: live.clone(),
        live_tx: live_tx.clone(),
        registry: Default::default(),
        layout: LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
        skin_reference: Default::default(),
        grade: Default::default(),
        chart: Default::default(),
        presence: bkshading::presence::PresenceTable::new(),
        obs: Default::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Svc {
        addr,
        agg,
        live_tx,
        live,
        config,
    }
}

impl Svc {
    async fn call(&self, method: reqwest::Method, path: &str, body: &str) -> (u16, Value) {
        let resp = reqwest::Client::new()
            .request(method, format!("http://{}{path}", self.addr))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        (resp.status().as_u16(), resp.json().await.unwrap())
    }

    async fn get(&self, path: &str) -> Value {
        self.call(reqwest::Method::GET, path, "").await.1
    }

    async fn put(&self, body: &str) -> (u16, Value) {
        self.call(reqwest::Method::PUT, "/api/settings", body).await
    }

    /// Camera `id` as every panel sees it now.
    fn seen(&self, id: &str) -> CameraView {
        let live = self.live.borrow();
        live.cameras.iter().find(|c| c.id == id).unwrap().clone()
    }
}

fn file_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join(DEFAULT_SETTINGS_FILE)
}

#[tokio::test]
async fn a_choice_in_the_panel_ends_the_red_line_at_once_and_survives_a_restart_98() {
    let dir = tempfile::tempdir().unwrap();
    // 23.12.2026: the venue's config said 1/100, the cameras went to 1/60.
    let mut svc = serve(config("expected_shutter = 100"), file_in(&dir)).await;
    assert_eq!(
        svc.get("/api/settings").await,
        json!({"expectedShutter": 100, "source": "config", "ownCameras": ["cam7"]})
    );
    assert!(svc.seen("cam3").shutter_mismatch);
    let mut alerts = Default::default();
    assert_eq!(
        shutter_alert_transitions(&mut alerts, &svc.live.borrow().cameras).len(),
        2
    );

    svc.live.mark_unchanged();
    let (code, answer) = svc.put(r#"{"expectedShutter": 60}"#).await;
    assert_eq!(code, 200, "{answer}");
    assert_eq!(
        answer,
        json!({"expectedShutter": 60, "source": "panel", "ownCameras": ["cam7"],
               "caller": "127.0.0.1", "previous": 100})
    );
    // Pushed with the answer, no pump tick in between.
    assert!(svc.live.has_changed().unwrap());
    let cam3 = svc.seen("cam3");
    assert_eq!(
        (cam3.expected_shutter, cam3.shutter_mismatch),
        (Some(60), false)
    );
    // The camera's own key wins over the panel.
    let cam7 = svc.seen("cam7");
    assert_eq!(
        (cam7.expected_shutter, cam7.shutter_mismatch),
        (Some(50), true)
    );
    let lines = shutter_alert_transitions(&mut alerts, &svc.live.borrow().cameras);
    assert_eq!(
        lines,
        [(
            false,
            "camera cam3 shutter is the expected 1/60 again".to_string()
        )]
    );

    let svc = serve(config("expected_shutter = 100"), file_in(&dir)).await;
    assert_eq!(svc.get("/api/settings").await["source"], "panel");
    assert_eq!(svc.seen("cam3").expected_shutter, Some(60));
    let polled = svc.get("/api/cameras").await;
    assert_eq!(polled["cameras"][0]["expectedShutter"], 60, "{polled}");
}

#[tokio::test]
async fn not_checked_is_a_choice_the_status_keeps_visible_98() {
    let dir = tempfile::tempdir().unwrap();
    let svc = serve(config("expected_shutter = 100"), file_in(&dir)).await;
    assert_eq!(svc.get("/api/status").await["problems"], json!([]));

    let (_, answer) = svc.put(r#"{"expectedShutter": null}"#).await;
    assert_eq!(answer["expectedShutter"], Value::Null, "{answer}");
    assert_eq!(answer["source"], "panel", "{answer}");
    let cam3 = svc.seen("cam3");
    assert_eq!(
        (cam3.expected_shutter, cam3.shutter_mismatch),
        (None, false)
    );
    // cam7 is still checked against its own.
    assert_eq!(
        svc.get("/api/status").await["problems"],
        json!(["shutter check off for cam3: switched off in the panel"])
    );
    // A restart does not bring the config's value back.
    let again = SettingsStore::open(Some(file_in(&dir)), &svc.config);
    assert_eq!(again.current().expected_shutter, None);
    assert_eq!(again.current().source, SettingSource::Panel);

    // A value armed in the panel makes up for a config without one.
    let svc = serve(config(""), dir.path().join("other.json")).await;
    assert_eq!(svc.get("/api/settings").await["source"], "none");
    assert_eq!(svc.get("/api/status").await["health"], "warn");
    svc.put(r#"{"expectedShutter": 100}"#).await;
    assert_eq!(svc.get("/api/status").await["health"], "ok");
    assert!(svc.seen("cam3").shutter_mismatch);
}

#[tokio::test]
async fn a_refused_or_failed_put_changes_nothing_98() {
    let dir = tempfile::tempdir().unwrap();
    let svc = serve(config("expected_shutter = 100"), file_in(&dir)).await;
    for bad in [
        "",
        "{}",
        r#"{"expectedShutter": 0}"#,
        r#"{"expectedShutter": -60}"#,
        r#"{"expectedShutter": "60"}"#,
    ] {
        let (code, answer) = svc.put(bad).await;
        assert_eq!(
            (code, &answer),
            (200, &json!({"error": "malformed"})),
            "{bad}"
        );
    }
    assert!(!file_in(&dir).exists());
    assert_eq!(svc.get("/api/settings").await["source"], "config");

    let nowhere = Path::new("no-such-directory").join(DEFAULT_SETTINGS_FILE);
    let svc = serve(config("expected_shutter = 100"), dir.path().join(nowhere)).await;
    let (code, answer) = svc.put(r#"{"expectedShutter": 60}"#).await;
    assert_eq!((code, answer), (500, json!({"error": "write"})));
    assert_eq!(svc.get("/api/settings").await["expectedShutter"], 100);
    assert_eq!(svc.seen("cam3").expected_shutter, Some(100));
}

#[tokio::test]
async fn a_snapshot_polled_before_the_change_is_judged_by_the_new_value_98() {
    let dir = tempfile::tempdir().unwrap();
    let svc = serve(config("expected_shutter = 100"), file_in(&dir)).await;
    let before = Aggregate::clone(&svc.live.borrow());
    assert!(before.cameras[0].shutter_mismatch);
    svc.put(r#"{"expectedShutter": 60}"#).await;
    svc.agg
        .publish_snapshot(&svc.live_tx, before, Instant::now());
    assert_eq!(svc.seen("cam3").expected_shutter, Some(60));
    assert!(!svc.seen("cam3").shutter_mismatch);
    // A write's answer republishes one camera through the same step.
    let mut state = svc.seen("cam3").state.unwrap();
    state.params.shutter = Some(100);
    svc.agg
        .publish_update(&svc.live_tx, &svc.config.cameras[0], state);
    assert_eq!(svc.seen("cam3").expected_shutter, Some(60));
    assert!(svc.seen("cam3").shutter_mismatch);
}

#[test]
fn a_broken_file_is_moved_aside_and_the_config_decides_98() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config("expected_shutter = 100");
    for broken in [
        "not json",
        r#"{"expectedShutter": {}}"#,
        r#"{"expectedShutter": {"value": -1}}"#,
    ] {
        std::fs::write(file_in(&dir), broken).unwrap();
        let store = SettingsStore::open(Some(file_in(&dir)), &cfg);
        assert_eq!(store.current().source, SettingSource::Config, "{broken}");
        assert!(!file_in(&dir).exists(), "{broken}");
        let put = SettingsPut {
            expected_shutter: Some(60),
        };
        store.set(&put, "test").unwrap();
        assert!(file_in(&dir).exists());
    }
}

#[test]
fn the_file_goes_beside_the_layout_98() {
    let layout = Path::new("/var/lib/bkshading/layout.json");
    let config = Path::new("/etc/bkshading/bkshading.toml");
    assert_eq!(
        settings_path(None, Some(layout), Some(config)),
        Some("/var/lib/bkshading/bkshading-settings.json".into())
    );
    assert_eq!(settings_path(None, None, None), None);
}
