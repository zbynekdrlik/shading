//! shading#54: the rig-service contract v2 on the service: `GET /api/status` (app, version, run,
//! health, machine, on/off) and `PUT /api/state`. The REAL router over a real socket with the REAL
//! aggregator; the relays are a stub that counts every request it gets (the only replaced part).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{extract::State, http::StatusCode, routing::get, Router};
use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::power::ServicePower;
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading_proto::wire::{Aggregate, RelayState, ShadingParams};
use serde_json::Value;

/// Counts what a stub relay was asked.
#[derive(Default)]
struct Hits {
    state: AtomicUsize,
    params: AtomicUsize,
}

fn online() -> RelayState {
    RelayState {
        online: true,
        camera: Some("Blackmagic Pocket Cinema Camera 4K".into()),
        params: ShadingParams {
            iso: Some(400),
            ..Default::default()
        },
        caps: None,
        fps_supported: true,
        capture_fps: None,
        version: "0.2.28".into(),
        not_applied: vec![],
        offline_reason: None,
        not_applied_reason: Default::default(),
        outside_changes: Vec::new(),
        bluetooth: None,
        lut: None,
        color: None,
        recording: None,
    }
}

/// A relay that answers `/api/state` and `/api/params`, counting each.
async fn stub_relay(hits: Arc<Hits>) -> SocketAddr {
    async fn state(State(h): State<Arc<Hits>>) -> axum::Json<RelayState> {
        h.state.fetch_add(1, Ordering::SeqCst);
        axum::Json(online())
    }
    async fn params(State(h): State<Arc<Hits>>) -> axum::Json<Value> {
        h.params.fetch_add(1, Ordering::SeqCst);
        axum::Json(serde_json::json!({ "applied": 1, "state": online() }))
    }
    let app = Router::new()
        .route("/api/state", get(state))
        .route("/api/params", axum::routing::put(params))
        .with_state(hits);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn config(relay: SocketAddr, extra: &str, machine_file: &Path) -> Arc<ServiceConfig> {
    let mut c = ServiceConfig::from_toml_str(&format!(
        "{extra}\n[[camera]]\nid = \"cam1\"\nlabel = \"Cam 1\"\ntransport = \"cambox-relay\"\naddress = \"{relay}\"\nndi_preview = \"CAM1 (usb)\"\n"
    ))
    .unwrap();
    c.machine_file = machine_file.to_path_buf();
    Arc::new(c)
}

struct Svc {
    addr: SocketAddr,
    agg: Arc<Aggregator>,
    previews: PreviewStore,
    live: tokio::sync::watch::Receiver<Arc<Aggregate>>,
    live_tx: Arc<tokio::sync::watch::Sender<Arc<Aggregate>>>,
}

async fn service(cfg: Arc<ServiceConfig>, power: ServicePower) -> Svc {
    let registry = RelayRegistry::new();
    let power = Arc::new(power);
    let agg = Arc::new(
        Aggregator::with_registry("0.2.28", registry.clone())
            .unwrap()
            .with_power(power.clone()),
    );
    let (live_tx, live_rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "0.2.28".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    let previews = PreviewStore::on_demand(10_000);
    // The boot wiring of main.rs: a service that starts off connects no preview receiver.
    power.apply_to_previews(&previews);
    let live_tx = Arc::new(live_tx);
    let state = AppState {
        config: cfg,
        agg: agg.clone(),
        previews: previews.clone(),
        live: live_rx.clone(),
        live_tx: live_tx.clone(),
        registry,
        layout: bkshading::layout::LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: bkshading::presets::PresetStore::with_list(None, Default::default()),
        skin_reference: Default::default(),
        grade: Default::default(),
        chart: Default::default(),
        presence: bkshading::presence::PresenceTable::new(),
        obs: bkshading::obs::ObsWatch::default(),
    };
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            l,
            router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    Svc {
        addr,
        agg,
        previews,
        live: live_rx,
        live_tx,
    }
}

async fn call(
    svc: SocketAddr,
    method: reqwest::Method,
    path: &str,
    body: &str,
) -> (u16, reqwest::header::HeaderMap, Value) {
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .request(method, format!("http://{svc}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let text = resp.text().await.unwrap();
    (
        status,
        headers,
        serde_json::from_str(&text).unwrap_or(Value::Null),
    )
}

fn state_file(dir: &Path) -> PathBuf {
    dir.join("bkshading-state.json")
}

#[tokio::test]
async fn the_status_names_the_machine_and_its_state_54() {
    let dir = tempfile::tempdir().unwrap();
    let hits = Arc::new(Hits::default());
    let relay = stub_relay(hits.clone()).await;
    // shading#47: a healthy service has its shutter check armed (a top-level key, above [machine]).
    let machine =
        "expected_shutter = 100\nexpected_display_lut = { HDMI = true }\n[machine]\nname = \"strih-snv\"\naddresses = [\"10.77.8.10\"]\n";
    let svc = service(
        config(relay, machine, &dir.path().join("absent.json")),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    let (code, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert_eq!(code, 200, "{st}");
    assert_eq!(st["app"], "bkshading");
    assert_eq!(st["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(st["contract"], 2);
    assert_eq!(st["health"], "ok", "{st}");
    assert_eq!(st["machine"]["name"], "strih-snv");
    assert_eq!(
        st["machine"]["addresses"],
        serde_json::json!(["10.77.8.10"])
    );
    assert_eq!(st["state"], "on");
    assert_eq!(st["switchable"], true);
    assert!(st["run_id"].as_str().is_some_and(|r| !r.is_empty()));
    assert_eq!(
        hits.state.load(Ordering::SeqCst),
        0,
        "the status polls no relay"
    );

    // mediabox's machine file wins over the config.
    let file = dir.path().join("machine.json");
    std::fs::write(
        &file,
        r#"{"name":"strih-pp","venue":"pp","addresses":["10.77.8.202","192.168.1.5"]}"#,
    )
    .unwrap();
    let svc = service(
        config(relay, machine, &file),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    let (_, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert_eq!(st["machine"]["name"], "strih-pp");
    assert_eq!(
        st["machine"]["addresses"],
        serde_json::json!(["10.77.8.202", "192.168.1.5"])
    );
}

#[tokio::test]
async fn without_a_machine_the_status_warns_and_leaves_it_out_54() {
    let dir = tempfile::tempdir().unwrap();
    let relay = stub_relay(Arc::new(Hits::default())).await;
    let svc = service(
        config(relay, "", &dir.path().join("absent.json")),
        ServicePower::open(None),
    )
    .await;
    let (_, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert!(st.get("machine").is_none(), "{st}");
    assert_eq!(st["health"], "warn");
    assert!(
        st["problems"][0].as_str().unwrap().contains("[machine]"),
        "{st}"
    );
    // No --config, no --state-file: not switchable, a PUT is refused with the reason.
    assert_eq!(st["switchable"], false);
    let (code, _, e) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/state",
        r#"{"state":"off"}"#,
    )
    .await;
    assert_eq!(code, 400, "{e}");
    assert!(e["error"].as_str().unwrap().contains("--state-file"), "{e}");
}

/// Off: no relay is polled (neither by `GET /api/cameras` nor by the pump's snapshot), no write
/// reaches a relay, the previews are not wanted; the state survives a restart; on polls again.
#[tokio::test]
async fn off_stops_every_relay_poll_and_survives_a_restart_54() {
    let dir = tempfile::tempdir().unwrap();
    let hits = Arc::new(Hits::default());
    let relay = stub_relay(hits.clone()).await;
    let cfg = config(relay, "", &dir.path().join("absent.json"));
    let svc = service(
        cfg.clone(),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;

    let (code, _, agg) = call(svc.addr, reqwest::Method::GET, "/api/cameras", "").await;
    assert_eq!(code, 200);
    assert_eq!(agg["cameras"][0]["reachable"], true, "{agg}");
    assert!(agg.get("off").is_none(), "on: the pre-0.2.28 shape: {agg}");
    assert_eq!(hits.state.load(Ordering::SeqCst), 1);

    let (code, _, st) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/state",
        r#"{"state":"off"}"#,
    )
    .await;
    assert_eq!(code, 202, "{st}");
    assert_eq!(st["state"], "off");
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path()))
            .unwrap()
            .trim(),
        r#"{"state":"off"}"#
    );
    // Every panel got the off view at once.
    assert!(svc.live.borrow().off, "the off view is published");

    for _ in 0..3 {
        let (_, _, agg) = call(svc.addr, reqwest::Method::GET, "/api/cameras", "").await;
        assert_eq!(agg["off"], true, "{agg}");
        assert_eq!(agg["cameras"][0]["reachable"], false, "{agg}");
    }
    let _ = svc.agg.snapshot(&cfg, &svc.previews).await; // the pump's own call
    assert_eq!(
        hits.state.load(Ordering::SeqCst),
        1,
        "no relay poll while off"
    );

    let (code, h, _) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/cameras/cam1/params",
        r#"{"iso":800}"#,
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(h.get("x-bkshading-reason").unwrap(), "service-off");
    assert_eq!(
        hits.params.load(Ordering::SeqCst),
        0,
        "nothing reached the relay"
    );

    // A viewer is there, but an off service wants no preview frame (the receivers disconnect).
    svc.previews
        .viewer_seen(bkshading::preview::store::wall_clock_ms());
    assert!(!svc
        .previews
        .wanted(bkshading::preview::store::wall_clock_ms()));

    // A restart on the same state file: still off, still no poll.
    let svc = service(
        cfg.clone(),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    let (_, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert_eq!(st["state"], "off");
    svc.previews
        .viewer_seen(bkshading::preview::store::wall_clock_ms());
    assert!(
        !svc.previews
            .wanted(bkshading::preview::store::wall_clock_ms()),
        "a service that boots off connects no preview receiver"
    );
    let (_, _, agg) = call(svc.addr, reqwest::Method::GET, "/api/cameras", "").await;
    assert_eq!(agg["off"], true);
    assert_eq!(hits.state.load(Ordering::SeqCst), 1);

    // On: polled again, writes go through, previews wanted.
    let (code, _, st) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/state",
        r#"{"state":"on"}"#,
    )
    .await;
    assert_eq!(code, 202, "{st}");
    assert_eq!(st["state"], "on");
    let (_, _, agg) = call(svc.addr, reqwest::Method::GET, "/api/cameras", "").await;
    assert!(agg.get("off").is_none(), "{agg}");
    assert_eq!(hits.state.load(Ordering::SeqCst), 2);
    let (code, _, _) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/cameras/cam1/params",
        r#"{"iso":800}"#,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(hits.params.load(Ordering::SeqCst), 1);
    svc.previews
        .viewer_seen(bkshading::preview::store::wall_clock_ms());
    assert!(svc
        .previews
        .wanted(bkshading::preview::store::wall_clock_ms()));
}

#[tokio::test]
async fn a_bad_body_is_400_and_a_failed_save_changes_nothing_54() {
    let dir = tempfile::tempdir().unwrap();
    let relay = stub_relay(Arc::new(Hits::default())).await;
    let svc = service(
        config(relay, "", &dir.path().join("absent.json")),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    for bad in [r#"{"state":"standby"}"#, "off", ""] {
        let (code, _, e) = call(svc.addr, reqwest::Method::PUT, "/api/state", bad).await;
        assert_eq!(code, 400, "{bad}: {e}");
        assert!(e["error"].is_string(), "{e}");
    }
    // A state file under a regular file cannot be written.
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, "x").unwrap();
    let svc = service(
        config(relay, "", &dir.path().join("absent.json")),
        ServicePower::open(Some(blocker.join("bkshading-state.json"))),
    )
    .await;
    let (code, _, e) = call(
        svc.addr,
        reqwest::Method::PUT,
        "/api/state",
        r#"{"state":"off"}"#,
    )
    .await;
    assert_eq!(code, 500, "{e}");
    assert!(svc.agg.power().is_on(), "nothing changed");
}

/// The tally task polls nothing while the service is off and clears the tally; on, it reads again.
#[tokio::test]
async fn off_stops_the_tally_polls_54() {
    let dir = tempfile::tempdir().unwrap();
    let polls = Arc::new(AtomicUsize::new(0));
    async fn tally(State(p): State<Arc<AtomicUsize>>) -> (StatusCode, String) {
        p.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::OK,
            r#"{"pgm": 1, "pvw": 0, "obs_connected": true}"#.into(),
        )
    }
    let app = Router::new()
        .route("/state", get(tally))
        .with_state(polls.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/state", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let power = Arc::new(ServicePower::open(Some(state_file(dir.path()))));
    let agg = Arc::new(Aggregator::new("0.2.28").unwrap().with_power(power.clone()));
    let (live_tx, _rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "t".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    let live_tx = Arc::new(live_tx);
    tokio::spawn(bkshading::tally::run(
        url,
        Duration::from_millis(20),
        agg.clone(),
        live_tx,
    ));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while agg.tally().is_none() {
        assert!(tokio::time::Instant::now() < deadline, "tally never read");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let seen = Mutex::new(None);
    power
        .change(bkshading_proto::rig::PowerState::Off, |s| {
            *seen.lock().unwrap() = Some(s)
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let off_at = polls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        polls.load(Ordering::SeqCst),
        off_at,
        "no tally poll while off"
    );
    assert_eq!(agg.tally(), None, "the tally is cleared");

    power
        .change(bkshading_proto::rig::PowerState::On, |_| {})
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while agg.tally().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "tally not read again"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(polls.load(Ordering::SeqCst) > off_at);
}

/// A relay that answers `/api/state` slowly (a pump poll in flight), counting each request.
async fn slow_relay(hits: Arc<Hits>, delay: Duration) -> SocketAddr {
    async fn state(State((h, d)): State<(Arc<Hits>, Duration)>) -> axum::Json<RelayState> {
        h.state.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(d).await;
        axum::Json(online())
    }
    let app = Router::new()
        .route("/api/state", get(state))
        .with_state((hits, delay));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

/// A pump snapshot polled while on but published after `off` landed never overwrites the off view
/// (the pump then parks, so nothing would correct it).
#[tokio::test]
async fn a_pump_poll_in_flight_at_the_switch_off_never_publishes_over_the_off_view_54() {
    let dir = tempfile::tempdir().unwrap();
    let hits = Arc::new(Hits::default());
    let relay = slow_relay(hits.clone(), Duration::from_millis(400)).await;
    let cfg = config(relay, "", &dir.path().join("absent.json"));
    let svc = service(
        cfg.clone(),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    // A fresh preview frame from just before the off.
    svc.previews.put(
        "cam1",
        vec![0xff, 0xd8, 0xff, 0xd9],
        bkshading::preview::store::wall_clock_ms(),
    );
    let pump = {
        let (agg, cfg, previews) = (svc.agg.clone(), cfg.clone(), svc.previews.clone());
        tokio::spawn(async move { agg.snapshot_timed(&cfg, &previews).await })
    };
    while hits.state.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (code, st) = {
        let (c, _, v) = call(
            svc.addr,
            reqwest::Method::PUT,
            "/api/state",
            r#"{"state":"off"}"#,
        )
        .await;
        (c, v)
    };
    assert_eq!(code, 202, "{st}");
    assert!(svc.live.borrow().off);
    let (snapshot, polled_from) = pump.await.unwrap();
    assert!(!snapshot.off, "the poll started while on");
    assert!(snapshot.cameras[0].reachable);
    svc.agg
        .publish_snapshot(&svc.live_tx, snapshot, polled_from);
    let live = svc.live.borrow().clone();
    assert!(live.off, "the off view stays");
    assert!(
        !live.cameras.iter().any(|c| c.preview_live),
        "an off service shows no live preview (a frame stored just before is not live)"
    );
    assert!(
        !live.cameras.iter().any(|c| c.reachable),
        "no stale camera came back"
    );
}

/// An off-and-on between two tally ticks (the off's PUT cleared the tally) brings the tally back
/// at the next read, without waiting for the next cut.
#[tokio::test]
async fn an_off_and_on_inside_one_tally_tick_brings_the_tally_back_54() {
    let dir = tempfile::tempdir().unwrap();
    let polls = Arc::new(AtomicUsize::new(0));
    async fn tally(State(p): State<Arc<AtomicUsize>>) -> (StatusCode, String) {
        p.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::OK,
            r#"{"pgm": 1, "pvw": 0, "obs_connected": true}"#.into(),
        )
    }
    let app = Router::new()
        .route("/state", get(tally))
        .with_state(polls.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/state", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let power = Arc::new(ServicePower::open(Some(state_file(dir.path()))));
    let agg = Arc::new(Aggregator::new("0.2.28").unwrap().with_power(power.clone()));
    let (live_tx, _rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "t".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    tokio::spawn(bkshading::tally::run(
        url,
        Duration::from_millis(300),
        agg.clone(),
        Arc::new(live_tx),
    ));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while agg.tally().is_none() {
        assert!(tokio::time::Instant::now() < deadline, "tally never read");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Right after a poll: both changes land inside the next 300 ms tick.
    let before = polls.load(Ordering::SeqCst);
    while polls.load(Ordering::SeqCst) == before {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    power
        .change(bkshading_proto::rig::PowerState::Off, |_| {})
        .unwrap();
    agg.set_tally(None); // what `PUT /api/state off` does
    power
        .change(bkshading_proto::rig::PowerState::On, |_| {})
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while agg.tally().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the tally stayed cleared after an off-and-on inside one tick"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Live strih-pp 15.12.2026 (v0.2.28): the unit runs as a non-root user with
/// `--config /etc/bkshading/bkshading.toml --layout-file /var/lib/bkshading/...`. The state went
/// next to the root-owned config, so every switch-off answered 500 "Permission denied". The
/// service's own writable files live next to its layout file, so the state goes there too.
#[test]
fn the_state_file_lives_next_to_the_layout_file_when_one_is_given_54() {
    use bkshading::power::state_path;
    let cfg = Path::new("/etc/bkshading/bkshading.toml");
    let layout = Path::new("/var/lib/bkshading/bkshading-layout.json");
    assert_eq!(
        state_path(None, Some(layout), Some(cfg)),
        Some(PathBuf::from("/var/lib/bkshading/bkshading-state.json"))
    );
    // Without a layout file: next to the config, as before.
    assert_eq!(
        state_path(None, None, Some(cfg)),
        Some(PathBuf::from("/etc/bkshading/bkshading-state.json"))
    );
    // --state-file always wins.
    let explicit = Path::new("/srv/s.json");
    assert_eq!(
        state_path(Some(explicit), Some(layout), Some(cfg)),
        Some(explicit.to_path_buf())
    );
    assert_eq!(state_path(None, None, None), None);
}

/// shading#47 (12.12.2026): the shutter alert existed but no venue config armed it, so a wrong
/// shutter went on air with nothing on any screen. A camera without an expected shutter is now a
/// problem on `/api/status` (health warn on dcontroller's map) that names the camera.
#[tokio::test]
async fn a_camera_without_an_expected_shutter_makes_the_status_warn_47() {
    let dir = tempfile::tempdir().unwrap();
    let relay = stub_relay(Arc::new(Hits::default())).await;
    let machine = "[machine]\nname = \"strih-pp\"\naddresses = [\"10.77.8.202\"]\n";
    let svc = service(
        config(relay, machine, &dir.path().join("absent.json")),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    let (_, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert_eq!(st["health"], "warn", "{st}");
    let problems: Vec<&str> = st["problems"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        problems
            .iter()
            .any(|p| p.contains("cam1") && p.contains("expected_shutter")),
        "{st}"
    );

    // A camera's own key arms it as well as the venue-wide one.
    let mut c = ServiceConfig::from_toml_str(&format!(
        "{machine}\n[[camera]]\nid = \"cam1\"\nlabel = \"Cam 1\"\ntransport = \"cambox-relay\"\naddress = \"{relay}\"\nexpected_shutter = 60\nexpected_display_lut = {{ HDMI = true }}\n"
    ))
    .unwrap();
    c.machine_file = dir.path().join("absent.json");
    let svc = service(
        Arc::new(c),
        ServicePower::open(Some(state_file(dir.path()))),
    )
    .await;
    let (_, _, st) = call(svc.addr, reqwest::Method::GET, "/api/status", "").await;
    assert_eq!(st["health"], "ok", "{st}");
}
