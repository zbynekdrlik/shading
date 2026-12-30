//! shading#68: panel presence through the real router (`POST /api/preview/viewer` with a beat,
//! `GET /api/panels`, `GET /api/status` `panels.<name>.live`).

use std::net::SocketAddr;
use std::sync::Arc;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, viewer_beat, AppState};
use bkshading::layout::LayoutStore;
use bkshading::presence::{PresenceTable, FORGET_AFTER_MS, MAX_PANELS, MAX_PANELS_PER_CLIENT};
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading_proto::presence::{PanelBeat, LIVE_WITHIN_MS};
use bkshading_proto::wire::Aggregate;
use serde_json::{json, Value};

fn beat(panel: &str, name: Option<&str>, visible: bool) -> PanelBeat {
    PanelBeat {
        panel: panel.into(),
        name: name.map(str::to_string),
        visible,
        ws_open: true,
    }
}

#[test]
fn live_follows_the_beat_age_and_visibility() {
    let t = PresenceTable::new();
    t.beat(&beat("p1", Some("Grading-PP"), true), "10.0.0.5", 1_000)
        .unwrap();
    let l = t.list(1_000 + LIVE_WITHIN_MS - 1);
    assert_eq!(l.panels[0].name.as_deref(), Some("grading-pp"));
    assert!(l.panels[0].live);
    assert!(
        !t.list(1_000 + LIVE_WITHIN_MS).panels[0].live,
        "10 s without a beat"
    );
    // The page goes hidden: not live at once, whatever the age.
    t.beat(&beat("p1", Some("grading-pp"), false), "10.0.0.5", 2_000)
        .unwrap();
    let p = &t.list(2_000).panels[0];
    assert!(!p.visible && !p.live);
    assert!(
        t.list(2_000 + FORGET_AFTER_MS).panels.is_empty(),
        "forgotten after 10 min"
    );
}

#[test]
fn the_table_is_bounded_and_odd_ids_are_refused() {
    let t = PresenceTable::new();
    assert!(t.beat(&beat("", None, true), "c", 0).is_err());
    assert!(t.beat(&beat("a b", None, true), "c", 0).is_err());
    assert!(t.beat(&beat(&"x".repeat(65), None, true), "c", 0).is_err());
    // Many clients fill the table; the longest-unheard page goes first.
    for i in 0..MAX_PANELS + 5 {
        t.beat(
            &beat(&format!("p{i}"), None, true),
            &format!("10.0.1.{i}"),
            i as u64,
        )
        .unwrap();
    }
    let l = t.list(1_000);
    assert_eq!(l.panels.len(), MAX_PANELS);
    assert!(
        l.panels.iter().all(|p| p.panel != "p0"),
        "the oldest went first"
    );
}

#[test]
fn another_host_can_neither_hide_nor_evict_a_named_panel() {
    let t = PresenceTable::new();
    t.beat(&beat("real", Some("grading-pp"), true), "10.0.0.5", 1_000)
        .unwrap();
    // A LAN host posts the real page's id as hidden: its own entry, the real one stays live.
    t.beat(&beat("real", Some("grading-pp"), false), "10.0.0.66", 1_001)
        .unwrap();
    let live: Vec<_> = t
        .list(1_002)
        .panels
        .into_iter()
        .filter(|p| p.client == "10.0.0.5")
        .collect();
    assert!(live[0].live);
    // A flood of fresh ids from that host stays in its own share.
    for i in 0..200 {
        t.beat(&beat(&format!("f{i}"), None, true), "10.0.0.66", 2_000 + i)
            .unwrap();
    }
    let l = t.list(2_500);
    assert!(l
        .panels
        .iter()
        .any(|p| p.panel == "real" && p.client == "10.0.0.5"));
    assert_eq!(
        l.panels.iter().filter(|p| p.client == "10.0.0.66").count(),
        MAX_PANELS_PER_CLIENT
    );
}

#[test]
fn a_beat_counts_as_a_viewer_only_when_visible_and_an_old_empty_body_still_does() {
    let t = PresenceTable::new();
    assert!(viewer_beat(&t, "", "c", 0), "an older panel sends no body");
    assert!(viewer_beat(
        &t,
        r#"{"panel":"p1","name":"grading-pp","visible":true,"wsOpen":true}"#,
        "c",
        0
    ));
    assert!(!viewer_beat(
        &t,
        r#"{"panel":"p1","visible":false}"#,
        "c",
        0
    ));
    assert!(viewer_beat(&t, "garbage", "c", 0));
    assert_eq!(t.list(0).panels.len(), 1);
}

async fn serve() -> SocketAddr {
    let cfg = ServiceConfig::empty();
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let (live_tx, live_rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    let state = AppState {
        config: Arc::new(cfg),
        agg,
        previews: PreviewStore::new(),
        live: live_rx,
        live_tx: Arc::new(live_tx),
        registry,
        layout: LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
        skin_reference: Default::default(),
        grade: Default::default(),
        chart: Default::default(),
        presence: PresenceTable::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    addr
}

#[tokio::test]
async fn panels_and_status_answer_over_http() {
    let addr = serve().await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{addr}{p}");
    let status: Value = http
        .get(url("/api/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        status["panels"],
        json!({}),
        "always present, empty without a named panel"
    );
    assert_eq!(status["contract"], 2);

    for body in [
        json!({"panel": "page1", "name": "grading-pp", "visible": true, "wsOpen": true}),
        json!({"panel": "page2", "visible": true, "wsOpen": false}),
    ] {
        let r = http
            .post(url("/api/preview/viewer"))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 204);
    }
    let panels: Value = http
        .get(url("/api/panels"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(panels["panels"].as_array().unwrap().len(), 2);
    let named = panels["panels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["panel"] == "page1")
        .unwrap();
    assert_eq!(named["name"], "grading-pp");
    assert_eq!(named["live"], true);
    assert_eq!(named["wsOpen"], true);
    assert_eq!(named["client"], "127.0.0.1");

    let status: Value = http
        .get(url("/api/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        status["panels"],
        json!({"grading-pp": {"live": true}}),
        "only NAMED panels"
    );

    http.post(url("/api/preview/viewer"))
        .body(json!({"panel": "page1", "name": "grading-pp", "visible": false}).to_string())
        .send()
        .await
        .unwrap();
    let status: Value = http
        .get(url("/api/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        status["panels"]["grading-pp"]["live"], false,
        "hidden = not live"
    );
}

#[test]
fn a_lifecycle_batch_keeps_the_panel_name() {
    use bkshading_proto::lifecycle::{LifecycleBatch, LifecycleEvent, LifecycleKind};
    let log = bkshading::lifecycle::LifecycleLog::new();
    let batch = LifecycleBatch {
        panel: "000000ffffff".into(),
        name: Some("Grading-PP".into()),
        age_ms: Some(10),
        events: vec![LifecycleEvent {
            kind: LifecycleKind::Start,
            age_ms: 1,
            seq: 1,
            stalled_ms: None,
            wall_gap_ms: None,
        }],
    };
    log.record(&batch, "10.0.0.5", 1_000);
    assert_eq!(log.list().events[0].name.as_deref(), Some("grading-pp"));
}
