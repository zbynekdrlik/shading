//! shading#72: `GET /api/status` (rig-service contract v2) carries each camera's control,
//! `cameras: {<id>: {control}}`, the same word as `CameraView.control` in `GET /api/cameras`, so
//! dcontroller's readiness can name a camera that cannot be shaded. The real router, real
//! aggregator and fake relays: one online (`ok`), one refusing its port (`relay-unreachable`), one
//! with no camera on USB (`no-camera-link`).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::presence::PresenceTable;
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading_proto::wire::{Aggregate, OfflineReason, RelayState};
use serde_json::{json, Value};
use tokio::sync::watch;

/// A fake relay answering every `GET /api/state` with `state`.
async fn fake_relay(state: RelayState) -> String {
    let body = serde_json::to_string(&state).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().route(
        "/api/state",
        axum::routing::get(move || {
            let b = body.clone();
            async move { ([("content-type", "application/json")], b) }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr.to_string()
}

fn config(cams: &[(&str, &str)]) -> ServiceConfig {
    // Every config check armed, so `problems` holds nothing but what a camera's control would add.
    let mut toml = String::from(
        "bind = \"127.0.0.1:0\"\nexpected_shutter = 100\nexpected_display_lut = {}\n\n[machine]\nname = \"strih-test\"\naddresses = [\"10.77.8.10\"]\n",
    );
    for (id, address) in cams {
        toml.push_str(&format!(
            "\n[[camera]]\nid = \"{id}\"\nlabel = \"{id}\"\ntransport = \"cambox-relay\"\naddress = \"{address}\"\n"
        ));
    }
    ServiceConfig::from_toml_str(&toml).unwrap()
}

struct Svc {
    addr: SocketAddr,
    live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
}

/// The service with `cfg`, its `live` channel seeded by ONE real aggregator snapshot (what the
/// pump publishes every ~2 s).
async fn serve(cfg: ServiceConfig) -> Svc {
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let previews = PreviewStore::new();
    let first = agg.snapshot(&cfg, &previews).await;
    let (live_tx, live_rx) = watch::channel(Arc::new(first));
    let live_tx = Arc::new(live_tx);
    let state = AppState {
        config: Arc::new(cfg),
        agg,
        previews,
        live: live_rx,
        live_tx: live_tx.clone(),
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
    Svc { addr, live_tx }
}

async fn get(addr: SocketAddr, path: &str) -> Value {
    reqwest::get(format!("http://{addr}{path}"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn status_carries_each_cameras_control_as_api_cameras_says_it_72() {
    let mut online = RelayState::offline("0.2.39");
    online.online = true;
    let ok = fake_relay(online).await;
    let no_link = fake_relay(RelayState {
        offline_reason: Some(OfflineReason::NoCameraLink),
        ..RelayState::offline("0.2.39")
    })
    .await;
    // The host answers but refuses the relay port: its relay is not running.
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let svc = serve(config(&[
        ("cam1", &dead),
        ("cam6", &ok),
        ("cam3", &no_link),
    ]))
    .await;

    let status = get(svc.addr, "/api/status").await;
    assert_eq!(
        status["cameras"],
        json!({
            "cam1": {"control": "relay-unreachable", "problems":
                ["cambox beží, ale nebeží v ňom relay (program na ovládanie kamery)"]},
            "cam3": {"control": "no-camera-link", "problems":
                ["kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu"]},
            "cam6": {"control": "ok", "problems": []},
        }),
        "{status}"
    );
    // Additive: contract stays 2, health is not driven by a camera's control.
    assert_eq!(status["contract"], 2);
    assert_eq!(status["health"], "ok", "{status}");
    assert_eq!(status["problems"], json!([]), "{status}");

    // The same word as `CameraView.control` on `/api/cameras`, camera by camera.
    let cams = get(svc.addr, "/api/cameras").await;
    let from_cameras: BTreeMap<String, Value> = cams["cameras"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap().to_string(), c["control"].clone()))
        .collect();
    for (id, control) in from_cameras {
        assert_eq!(status["cameras"][&id]["control"], control, "{id}");
    }
}

/// `/api/status` reads the pump's latest aggregate (it polls no relay): a new publish is what it
/// reports next, and an empty aggregate gives `{}`, never a missing key.
#[tokio::test]
async fn status_follows_the_published_aggregate_and_is_empty_without_cameras_72() {
    let svc = serve(config(&[])).await;
    let status = get(svc.addr, "/api/status").await;
    assert_eq!(status["cameras"], json!({}), "{status}");

    let cfg = config(&[("cam7", "127.0.0.1:1")]);
    let view = bkshading::aggregator::camera_view(&cfg.cameras[0], None, false);
    svc.live_tx.send_modify(|current| {
        let mut next = (**current).clone();
        next.cameras = vec![view];
        *current = Arc::new(next);
    });
    let status = get(svc.addr, "/api/status").await;
    assert_eq!(
        status["cameras"],
        json!({"cam7": {"control": "relay-unreachable", "problems":
            ["cambox pri kamere je vypnutý alebo nie je v sieti"]}}),
        "{status}"
    );
}
