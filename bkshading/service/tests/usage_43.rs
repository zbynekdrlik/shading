//! shading#43: the panel's per-control usage log in the service — the JSONL file beside the layout,
//! its 400-day prune at load, a torn line, the summary, and `POST`/`GET /api/usage` through the
//! real router.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading::usage::{load_events, usage_path, UsageStore, DEFAULT_USAGE_FILE};
use bkshading_proto::usage::{UsageBatch, UsageEvent, UsageKind, USAGE_RETENTION_MS};
use bkshading_proto::wire::Aggregate;

const NOW: u64 = 1_800_000_000_000;

fn ev(control: &str, cam: Option<&str>, ts: u64, automation: bool) -> UsageEvent {
    UsageEvent {
        page: "/".into(),
        control: control.into(),
        cam: cam.map(String::from),
        kind: UsageKind::Click,
        ts,
        day: "2026-12-16".into(),
        automation,
    }
}

fn line(e: &UsageEvent) -> String {
    serde_json::to_string(e).unwrap() + "\n"
}

#[test]
fn the_file_lives_beside_the_layout_file_else_the_config() {
    assert_eq!(
        usage_path(
            Some(Path::new("/x/u.jsonl")),
            Some(Path::new("/s/l.json")),
            None
        ),
        Some("/x/u.jsonl".into())
    );
    assert_eq!(
        usage_path(
            None,
            Some(Path::new("/var/lib/bk/l.json")),
            Some(Path::new("/etc/bk/c.toml"))
        ),
        Some(Path::new("/var/lib/bk").join(DEFAULT_USAGE_FILE))
    );
    assert_eq!(
        usage_path(None, None, Some(Path::new("/etc/bk/c.toml"))),
        Some(Path::new("/etc/bk").join(DEFAULT_USAGE_FILE))
    );
    assert_eq!(usage_path(None, None, None), None);
}

#[test]
fn load_keeps_recent_lines_and_counts_expired_and_torn_ones() {
    let old = ev("iso-inc", Some("cam1"), NOW - USAGE_RETENTION_MS - 1, false);
    let fresh = ev("iso-inc", Some("cam1"), NOW - 1000, false);
    let text = format!("{}{}\n{{\"page\":\"/\",\"contr", line(&old), line(&fresh));
    let loaded = load_events(&text, NOW);
    assert_eq!(loaded.kept, vec![fresh]);
    assert_eq!((loaded.expired, loaded.broken), (1, 1));
}

#[test]
fn a_batch_is_appended_and_survives_a_restart_while_old_lines_are_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DEFAULT_USAGE_FILE);
    let old = ev("dec", Some("cam2"), NOW - USAGE_RETENTION_MS - 5, false);
    std::fs::write(&path, line(&old) + "{torn").unwrap();

    let store = UsageStore::open(Some(path.clone()), NOW);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text, "",
        "the expired and the torn line are pruned from the file"
    );
    assert!(store.summary(true).controls.is_empty());

    let rec = store.record(
        &UsageBatch {
            events: vec![
                ev("iso-inc", Some("cam1"), NOW, false),
                ev("iso-inc", Some("cam1"), NOW + 10, false),
                ev("pane-sys", Some("cam1"), NOW + 20, true),
            ],
        },
        "test",
    );
    assert_eq!((rec.stored, rec.persisted), (3, true));
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);

    let again = UsageStore::open(Some(path.clone()), NOW + 30);
    let s = again.summary(true);
    assert_eq!(s.controls.len(), 1);
    assert_eq!(
        (s.controls[0].count, s.controls[0].first, s.controls[0].last),
        (2, NOW, NOW + 10)
    );
    assert_eq!(s.automation.unwrap()[0].control, "pane-sys");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().lines().count(),
        3,
        "a clean file is not rewritten"
    );
}

#[test]
fn a_store_without_a_file_counts_in_memory() {
    let store = UsageStore::open(None, NOW);
    assert_eq!(store.path(), None);
    let rec = store.record(
        &UsageBatch {
            events: vec![ev("x", None, NOW, false)],
        },
        "t",
    );
    assert_eq!((rec.stored, rec.persisted), (1, false));
    assert_eq!(store.summary(false).controls[0].count, 1);
}

async fn serve(usage: UsageStore) -> SocketAddr {
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let (live_tx, live_rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        cameras: vec![],
    }));
    let state = AppState {
        config: Arc::new(ServiceConfig::empty()),
        agg,
        previews: PreviewStore::new(),
        live: live_rx,
        live_tx: Arc::new(live_tx),
        registry,
        layout: LayoutStore::with_doc(None, Default::default()),
        usage,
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
async fn the_api_records_a_beacon_and_answers_the_summary_without_automation_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DEFAULT_USAGE_FILE);
    let addr = serve(UsageStore::open(Some(path.clone()), NOW)).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}/api/usage");

    // sendBeacon with a string body: text/plain, no JSON content type.
    let body = serde_json::to_string(&UsageBatch {
        events: vec![
            ev("iso-inc", Some("cam2"), NOW, false),
            ev("theme-pill", None, NOW + 1, true),
        ],
    })
    .unwrap();
    let resp = http
        .post(&url)
        .header("content-type", "text/plain;charset=UTF-8")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let answer: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(answer, serde_json::json!({"stored": 2, "persisted": true}));
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);

    let plain: serde_json::Value = http.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(plain["retentionDays"], 400);
    assert!(plain.get("automation").is_none());
    assert_eq!(
        plain["controls"],
        serde_json::json!([{"page": "/", "control": "iso-inc", "cam": "cam2", "count": 1,
            "days": 1, "first": NOW, "last": NOW}])
    );

    let with: serde_json::Value = http
        .get(format!("{url}?include=automation"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(with["controls"].as_array().unwrap().len(), 1);
    assert_eq!(with["automation"][0]["control"], "theme-pill");
    assert_eq!(with["automation"][0]["cam"], serde_json::Value::Null);
}

#[tokio::test]
async fn a_bad_batch_is_refused_with_200_and_stores_nothing() {
    let addr = serve(UsageStore::memory()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}/api/usage");
    for (body, word) in [
        ("not json", "malformed"),
        (
            r#"{"events":[{"page":"/","control":"","kind":"click","ts":1,"day":"2026-12-16"}]}"#,
            "invalid",
        ),
    ] {
        let resp = http.post(&url).body(body).send().await.unwrap();
        assert_eq!(
            resp.status(),
            200,
            "a refusal is an answer, never a console error"
        );
        let v: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(v, serde_json::json!({ "error": word }));
    }
    let s: serde_json::Value = http
        .get(format!("{url}?include=automation"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s["controls"], serde_json::json!([]));
    assert_eq!(s["automation"], serde_json::json!([]));
}
