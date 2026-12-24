//! shading#44: the panel lifecycle log in the service — `POST /api/panel/lifecycle` through the
//! real router logs one INFO line per event and lists it at `GET /api/panel/lifecycle`; a garbage
//! body is refused with 200 `{error}` and stores nothing; the list keeps the last 200. And
//! shading#109: what the preview worker logs of a camera that is off.
//!
//! A program of its own, not in `tests/it/` (shading#88): these tests read the log through a
//! subscriber of their own thread, but `tracing` remembers per PROCESS whether a log line is wanted.
//! A line first reached on a thread without a subscriber is switched off for the others too, so
//! every test here installs one, which the tests of the other files do not.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::lifecycle::{LifecycleLog, KEPT_EVENTS};
use bkshading::preview::decimate::Decimator;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::PreviewSource;
use bkshading::preview::store::PreviewStore;
use bkshading::preview::worker::{cycle, RepeatGate};
use bkshading::preview::PreviewConfig;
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
        view: None,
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
        presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
        skin_reference: Default::default(),
        grade: Default::default(),
        chart: Default::default(),
        presence: bkshading::presence::PresenceTable::new(),
        obs: bkshading::obs::ObsWatch::default(),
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
        seq: 0,
        stalled_ms,
        wall_gap_ms: None,
    }
}

fn seq_ev(kind: LifecycleKind, seq: u64) -> LifecycleEvent {
    LifecycleEvent {
        seq,
        ..ev(kind, seq * 100, None)
    }
}

fn batch(panel: &str, events: Vec<LifecycleEvent>) -> LifecycleBatch {
    LifecycleBatch {
        name: None,
        panel: panel.into(),
        age_ms: None,
        events,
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
        name: None,
        panel: "0f3a9c".into(),
        age_ms: Some(60_000),
        events: vec![
            ev(LifecycleKind::Hidden, 20_000, None),
            LifecycleEvent {
                wall_gap_ms: Some(25_004),
                ..ev(LifecycleKind::Stall, 50_000, Some(25_000))
            },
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
    let kinds: Vec<_> = list.events.iter().map(|e| e.kind.clone()).collect();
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
        lines[1].contains("event=stall ")
            && lines[1].contains("stalled_ms=25000")
            && lines[1].contains("wall_gap_ms=25004"),
        "{}",
        lines[1]
    );
    assert!(!lines[0].contains("wall_gap_ms"), "{}", lines[0]);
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
    let _guard = Captured::default().install();
    // 300 events from one client: past the 200-a-minute budget, so this log has a larger one.
    let log = LifecycleLog::with_budget(1_000);
    let events: Vec<_> = (0..150)
        .map(|i| ev(LifecycleKind::Visible, i, None))
        .collect();
    for panel in ["one", "two"] {
        log.record(
            &LifecycleBatch {
                name: None,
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

#[test]
fn an_event_sent_twice_is_stored_once_by_panel_and_seq() {
    let _guard = Captured::default().install();
    let log = LifecycleLog::new();
    let first = log.record(
        &batch(
            "p1",
            vec![
                seq_ev(LifecycleKind::Start, 1),
                seq_ev(LifecycleKind::WsOpen, 2),
            ],
        ),
        "10.0.0.1",
        1_000,
    );
    assert_eq!((first.stored, first.duplicates), (2, 0));
    // The answer was lost: the same two again, with a newer one (a beacon plus the queue).
    let again = log.record(
        &batch(
            "p1",
            vec![
                seq_ev(LifecycleKind::Start, 1),
                seq_ev(LifecycleKind::WsOpen, 2),
                seq_ev(LifecycleKind::Hidden, 3),
                seq_ev(LifecycleKind::Hidden, 3),
            ],
        ),
        "10.0.0.1",
        2_000,
    );
    assert_eq!((again.stored, again.duplicates), (1, 3));
    // Another page's seq 1 is its own; an older panel's seq 0 is never deduplicated.
    let other = log.record(
        &batch("p2", vec![seq_ev(LifecycleKind::Start, 1)]),
        "10.0.0.1",
        3_000,
    );
    assert_eq!(other.stored, 1);
    for _ in 0..2 {
        let old = log.record(
            &batch("p3", vec![ev(LifecycleKind::Visible, 5, None)]),
            "10.0.0.1",
            4_000,
        );
        assert_eq!(old.stored, 1);
    }
    let kinds: Vec<_> = log
        .list()
        .events
        .iter()
        .map(|e| (e.panel.clone(), e.seq))
        .collect();
    assert_eq!(
        kinds,
        [
            ("p1".into(), 1),
            ("p1".into(), 2),
            ("p1".into(), 3),
            ("p2".into(), 1),
            ("p3".into(), 0),
            ("p3".into(), 0)
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_resent_batch_through_the_router_answers_its_duplicates() {
    let _guard = Captured::default().install();
    let addr = serve(LifecycleLog::new()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}{LIFECYCLE_URL}");
    let body = serde_json::to_string(&batch(
        "ab12",
        vec![
            seq_ev(LifecycleKind::Freeze, 4),
            seq_ev(LifecycleKind::Resume, 5),
        ],
    ))
    .unwrap();
    let mut answers = Vec::new();
    for _ in 0..2 {
        let v: serde_json::Value = http
            .post(&url)
            .body(body.clone())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        answers.push(v);
    }
    assert_eq!(
        answers,
        [
            serde_json::json!({"stored": 2}),
            serde_json::json!({"stored": 0, "duplicates": 2})
        ]
    );
    let list: LifecycleList = http.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(list.events.len(), 2);
    assert_eq!(list.events[1].seq, 5);
}

#[test]
fn a_client_past_its_line_budget_has_the_rest_dropped_and_one_warn_per_window() {
    let cap = Captured::default();
    let _guard = cap.install();
    let log = LifecycleLog::with_budget(5);
    let events = |from: u64, n: u64| {
        (from..from + n)
            .map(|i| seq_ev(LifecycleKind::Visible, i))
            .collect()
    };
    let a = log.record(&batch("p1", events(1, 4)), "10.0.0.9", 1_000);
    let b = log.record(&batch("p1", events(5, 4)), "10.0.0.9", 2_000);
    let c = log.record(&batch("p1", events(9, 3)), "10.0.0.9", 3_000);
    assert_eq!((a.stored, a.dropped), (4, 0));
    assert_eq!((b.stored, b.dropped), (1, 3));
    assert_eq!((c.stored, c.dropped), (0, 3));
    // Another client has its own budget.
    let other = log.record(&batch("p2", events(1, 5)), "10.0.0.10", 3_000);
    assert_eq!(other.stored, 5);
    let warns = |cap: &Captured| {
        cap.lines()
            .into_iter()
            .filter(|l| l.contains("over its line budget"))
            .collect::<Vec<_>>()
    };
    assert!(
        warns(&cap).is_empty(),
        "the count is logged when the window ends"
    );
    // The minute is over: ONE WARN with the window's whole count, and a fresh budget.
    let d = log.record(&batch("p1", events(20, 2)), "10.0.0.9", 61_000);
    assert_eq!(d.stored, 2);
    let w = warns(&cap);
    assert_eq!(w.len(), 1, "{w:#?}");
    assert!(
        w[0].contains(" WARN ")
            && w[0].contains("client=10.0.0.9")
            && w[0].contains("dropped=6")
            && w[0].contains("panel lifecycle"),
        "{}",
        w[0]
    );
    // The dropped ones were never stored, nor logged as events.
    assert_eq!(log.list().events.len(), 4 + 1 + 5 + 2);
    assert_eq!(
        cap.lines()
            .iter()
            .filter(|l| l.contains("panel lifecycle panel="))
            .count(),
        12
    );
    // A window without drops ends quietly.
    log.record(&batch("p1", events(30, 1)), "10.0.0.9", 200_000);
    assert_eq!(warns(&cap).len(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_body_over_64_kib_is_refused_with_200_too_large() {
    let _guard = Captured::default().install();
    let log = LifecycleLog::new();
    let addr = serve(log.clone()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}{LIFECYCLE_URL}");
    let big = format!(
        r#"{{"panel":"ab12","events":[],"pad":"{}"}}"#,
        "x".repeat(bkshading::client_budget::MAX_POST_BODY_BYTES)
    );
    let resp = http.post(&url).body(big).send().await.unwrap();
    assert_eq!(resp.status(), 200, "a refusal is an answer, never a 4xx");
    let v: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(v, serde_json::json!({ "error": "too-large" }));
    // A body at the cap's size minus a little is read and stored.
    let ok_body =
        serde_json::to_string(&batch("ab12", vec![seq_ev(LifecycleKind::Hidden, 1)])).unwrap();
    let pad = bkshading::client_budget::MAX_POST_BODY_BYTES - ok_body.len() - 20;
    let fits = ok_body.replacen('{', &format!(r#"{{"pad":"{}","#, "x".repeat(pad)), 1);
    assert!(fits.len() < bkshading::client_budget::MAX_POST_BODY_BYTES);
    let v: serde_json::Value = http
        .post(&url)
        .body(fits)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v, serde_json::json!({ "stored": 1 }));
    assert_eq!(log.list().events.len(), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn a_newer_panels_kind_and_a_sleep_reach_the_journal_and_the_list() {
    let cap = Captured::default();
    let _guard = cap.install();
    let addr = serve(LifecycleLog::new()).await;
    let http = reqwest::Client::new();
    let url = format!("http://{addr}{LIFECYCLE_URL}");
    let body = r#"{"panel":"ab12","events":[{"kind":"prerender","ageMs":5,"seq":1},{"kind":"sleep","ageMs":9,"seq":2,"stalledMs":600,"wallGapMs":3600600}]}"#;
    let v: serde_json::Value = http
        .post(&url)
        .body(body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v, serde_json::json!({ "stored": 2 }));
    let raw: serde_json::Value = http.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(raw["events"][0]["kind"], "prerender");
    assert_eq!(raw["events"][1]["kind"], "sleep");
    assert_eq!(raw["events"][1]["wallGapMs"], 3_600_600);
    let lines: Vec<String> = cap
        .lines()
        .into_iter()
        .filter(|l| l.contains("panel lifecycle panel="))
        .collect();
    assert!(lines[0].contains("event=prerender "), "{}", lines[0]);
    assert!(
        lines[1].contains("event=sleep ")
            && lines[1].contains("stalled_ms=600")
            && lines[1].contains("wall_gap_ms=3600600"),
        "{}",
        lines[1]
    );
}

/// shading#44 review: the dedupe key holds the client. Panel ids are listed by the GET, so
/// another LAN host posting a live panel's seqs first must not silence that panel's real events.
#[test]
fn another_client_posting_a_panels_seqs_does_not_silence_that_panel() {
    let _guard = Captured::default().install();
    let log = LifecycleLog::new();
    let spoof = log.record(
        &batch("p1", vec![seq_ev(LifecycleKind::Stall, 1)]),
        "10.0.0.66",
        1_000,
    );
    assert_eq!(spoof.stored, 1);
    let real = log.record(
        &batch("p1", vec![seq_ev(LifecycleKind::Start, 1)]),
        "10.0.0.1",
        2_000,
    );
    assert_eq!((real.stored, real.duplicates), (1, 0));
}

/// shading#44 review: the remote panels come through the Cloudflare tunnel, whose cloudflared
/// connects over loopback; each counts as the client the tunnel names. A LAN peer's header is
/// not trusted.
#[test]
fn a_tunnel_client_is_the_one_cloudflare_names_only_over_loopback() {
    let _guard = Captured::default().install();
    use bkshading::client_budget::client_of;
    let loopback: SocketAddr = "127.0.0.1:40000".parse().unwrap();
    let lan: SocketAddr = "10.77.9.50:40000".parse().unwrap();
    assert_eq!(client_of(loopback, Some("203.0.113.7")), "203.0.113.7");
    assert_eq!(client_of(loopback, Some(" 2001:db8::1 ")), "2001:db8::1");
    assert_eq!(client_of(loopback, Some("not-an-ip")), "127.0.0.1");
    assert_eq!(client_of(loopback, None), "127.0.0.1");
    assert_eq!(client_of(lan, Some("203.0.113.7")), "10.77.9.50");
}

/// shading#44 review: the default budget is the largest batch the panel sends (a beacon = the
/// outage queue + the send in flight), so the panel's own replay after an outage is never cut.
#[test]
fn the_default_budget_takes_a_whole_beacon_after_an_outage() {
    let _guard = Captured::default().install();
    let log = LifecycleLog::new();
    let full: Vec<_> = (1..=bkshading_proto::lifecycle::MAX_BATCH_EVENTS as u64)
        .map(|i| seq_ev(LifecycleKind::Visible, i))
        .collect();
    let n = full.len();
    let got = log.record(&batch("p1", full), "10.0.0.1", 1_000);
    assert_eq!((got.stored, got.dropped), (n, 0));
}

/// Gives `frames` pictures, then ends.
struct Feed {
    frames: u32,
}

impl PreviewSource for Feed {
    fn name(&self) -> &str {
        "feed"
    }
    fn next_frame(
        &mut self,
        _: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        if self.frames == 0 {
            anyhow::bail!("not found within 5s");
        }
        self.frames -= 1;
        Ok(keep().then(|| RawFrame::new(2, 2, vec![90; 12])))
    }
}

/// shading#109: the log says "connected again" only when a camera shows a picture again. Since the
/// previews come from the switcher's picture first, building a source always succeeds, and a camera
/// that is off was said to be connected again every seven seconds while a panel was open.
#[test]
fn a_camera_that_is_off_is_not_said_to_be_connected_again() {
    let log = Captured::default();
    let _guard = log.install();
    let count = |text: &str| log.lines().iter().filter(|l| l.contains(text)).count();
    let cfg = PreviewConfig::default();
    let store = PreviewStore::new();
    let mut decim = Decimator::new(cfg.fps);
    let mut trouble = RepeatGate::default();
    let mut run = |frames| {
        let build = move |_: &str, _: &PreviewConfig| -> anyhow::Result<Box<dyn PreviewSource>> {
            Ok(Box::new(Feed { frames }))
        };
        cycle(
            "cam1",
            "CAM1 (usb)",
            &cfg,
            &store,
            build,
            &mut decim,
            &mut trouble,
        )
    };

    for _ in 0..4 {
        run(0);
    }
    assert_eq!(count("not found within 5s"), 1, "one warning");
    assert_eq!(count("connected again"), 0, "no picture came");

    assert!(run(3).recovered);
    assert_eq!(count("connected again"), 1, "said once, at the picture");
}
