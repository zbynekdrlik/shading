//! shading#44: the panel lifecycle log in the service — `POST /api/panel/lifecycle` through the
//! real router logs one INFO line per event and lists it at `GET /api/panel/lifecycle`; a garbage
//! body is refused with 200 `{error}` and stores nothing; the list keeps the last 200.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::lifecycle::{LifecycleLog, KEPT_EVENTS};
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading::usage::UsageStore;
use bkshading_proto::lifecycle::{
    LifecycleBatch, LifecycleEvent, LifecycleKind, LifecycleList, LIFECYCLE_URL,
};
use bkshading_proto::wire::Aggregate;

/// The log lines written while the guard lives (this thread's default subscriber).
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn install(&self) -> tracing::subscriber::DefaultGuard {
        let sink = self.clone();
        let sub = tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish();
        tracing::subscriber::set_default(sub)
    }

    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock().unwrap())
            .lines()
            .map(String::from)
            .collect()
    }
}

async fn serve(lifecycle: LifecycleLog) -> SocketAddr {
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
        usage: UsageStore::memory(),
        lifecycle,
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

fn ev(kind: LifecycleKind, age_ms: u64, stalled_ms: Option<u64>) -> LifecycleEvent {
    LifecycleEvent {
        kind,
        age_ms,
        stalled_ms,
    }
}

// current_thread: the server task runs on this thread, so the thread's default subscriber sees
// its log lines.
#[tokio::test(flavor = "current_thread")]
async fn a_beacon_batch_is_logged_per_event_and_listed() {
    let cap = Captured::default();
    let _guard = cap.install();
    let addr = serve(LifecycleLog::new()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}{LIFECYCLE_URL}");

    let body = serde_json::to_string(&LifecycleBatch {
        panel: "0f3a9c".into(),
        age_ms: Some(60_000),
        events: vec![
            ev(LifecycleKind::Hidden, 20_000, None),
            ev(LifecycleKind::Stall, 50_000, Some(25_000)),
            ev(LifecycleKind::WsClosed, 59_000, None),
        ],
    })
    .unwrap();
    // sendBeacon with a string body: text/plain, no JSON content type.
    let resp = http
        .post(&url)
        .header("content-type", "text/plain;charset=UTF-8")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let answer: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(answer, serde_json::json!({ "stored": 3 }));

    let list: LifecycleList = http.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(list.kept, KEPT_EVENTS);
    let kinds: Vec<_> = list.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            LifecycleKind::Hidden,
            LifecycleKind::Stall,
            LifecycleKind::WsClosed
        ]
    );
    let hidden = &list.events[0];
    assert_eq!(hidden.panel, "0f3a9c");
    assert_eq!(hidden.client, "127.0.0.1");
    assert_eq!(hidden.age_ms, 20_000);
    // 40 s before the send: placed on the service clock by the batch's own age.
    assert_eq!(hidden.received_ms - hidden.at_ms, 40_000);
    assert_eq!(list.events[1].stalled_ms, Some(25_000));
    assert_eq!(list.events[2].received_ms - list.events[2].at_ms, 1_000);

    let lines: Vec<String> = cap
        .lines()
        .into_iter()
        .filter(|l| l.contains("panel lifecycle"))
        .collect();
    assert_eq!(lines.len(), 3, "one line per event: {lines:#?}");
    assert!(lines.iter().all(|l| l.contains(" INFO ")), "{lines:#?}");
    assert!(
        lines[0].contains("panel=0f3a9c")
            && lines[0].contains("client=127.0.0.1 ")
            && lines[0].contains("event=hidden ")
            && lines[0].contains("age_ms=20000")
            && lines[0].contains("ago_ms=40000")
            && !lines[0].contains("stalled_ms"),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].contains("event=stall ") && lines[1].contains("stalled_ms=25000"),
        "{}",
        lines[1]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_garbage_body_is_refused_with_200_and_stores_nothing() {
    let cap = Captured::default();
    let _guard = cap.install();
    let log = LifecycleLog::new();
    let addr = serve(log.clone()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}{LIFECYCLE_URL}");

    for (body, word) in [
        ("{not json", "malformed"),
        (r#"{"panel":"a b","events":[]}"#, "invalid"),
    ] {
        let resp = http.post(&url).body(body).send().await.unwrap();
        assert_eq!(resp.status(), 200, "a refusal is an answer, never a 4xx");
        let answer: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(answer, serde_json::json!({ "error": word }));
    }
    assert!(log.list().events.is_empty());
    let lines = cap.lines();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("panel lifecycle: batch refused"))
            .count(),
        2,
        "{lines:#?}"
    );
    assert!(!lines.iter().any(|l| l.contains("panel lifecycle panel=")));
}

#[test]
fn the_list_keeps_the_last_200_events_oldest_first() {
    let log = LifecycleLog::new();
    let events: Vec<_> = (0..150)
        .map(|i| ev(LifecycleKind::Visible, i, None))
        .collect();
    for panel in ["one", "two"] {
        log.record(
            &LifecycleBatch {
                panel: panel.into(),
                age_ms: None,
                events: events.clone(),
            },
            "10.0.0.1",
            1_000,
        );
    }
    let list = log.list().events;
    assert_eq!(list.len(), KEPT_EVENTS);
    assert_eq!((list[0].panel.as_str(), list[0].age_ms), ("one", 100));
    assert_eq!((list[199].panel.as_str(), list[199].age_ms), ("two", 149));
    assert!(
        list.iter().all(|e| e.at_ms == 1_000),
        "no batch age: the receive time"
    );
}
