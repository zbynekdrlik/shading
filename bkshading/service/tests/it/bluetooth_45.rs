//! shading#45: the service forwards the Orange's Bluetooth actions (pair, PIN, transport switch)
//! to the block's relay, typed, and only for a handheld (`sbc-relay`) block.

use std::sync::{Arc, Mutex};

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading_proto::bluetooth::{BleActionAnswer, BleRefusal, RelayTransport};
use reqwest::Method;
use serde_json::json;

fn config(transport: &str, address: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(&format!(
        "bind = \"127.0.0.1:0\"\n\n[[camera]]\nid = \"cam3\"\nlabel = \"Cam 3\"\ntransport = \"{transport}\"\naddress = \"{address}\"\n"
    ))
    .unwrap()
}

type Seen = Arc<Mutex<Vec<(String, serde_json::Value)>>>;

/// A relay that records each Bluetooth call and answers 202 `{ok:true}` (409 busy for a pair
/// while `busy`).
async fn recording_relay(busy: bool) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let rec = |path: &'static str, seen: Seen, status: u16, ans: BleActionAnswer| {
        move |axum::Json(body): axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            let ans = ans.clone();
            async move {
                seen.lock().unwrap().push((path.to_string(), body));
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    axum::Json(ans),
                )
            }
        }
    };
    let pair = if busy {
        rec(
            "/api/ble/pair",
            seen.clone(),
            409,
            BleActionAnswer::refused(BleRefusal::Busy),
        )
    } else {
        rec("/api/ble/pair", seen.clone(), 202, BleActionAnswer::ok())
    };
    let app = axum::Router::new()
        .route("/api/ble/pair", axum::routing::post(pair))
        .route(
            "/api/ble/pin",
            axum::routing::post(rec(
                "/api/ble/pin",
                seen.clone(),
                202,
                BleActionAnswer::ok(),
            )),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr.to_string(), seen)
}

#[tokio::test]
async fn a_handhelds_pair_and_pin_reach_its_relay_as_typed_45() {
    let (addr, seen) = recording_relay(false).await;
    let cfg = config("sbc-relay", &addr);
    let agg = Aggregator::new("0.2.24-test").unwrap();
    let cam = &cfg.cameras[0];
    let (s, a) = agg
        .forward_ble(cam, Method::POST, "/api/ble/pair", json!({"address": null}))
        .await;
    assert_eq!((s, a.ok), (202, true));
    let (s, a) = agg
        .forward_ble(cam, Method::POST, "/api/ble/pin", json!({"pin": "123456"}))
        .await;
    assert_eq!((s, a.ok), (202, true));
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("/api/ble/pair".to_string(), json!({"address": null})),
            ("/api/ble/pin".to_string(), json!({"pin": "123456"})),
        ]
    );
}

#[tokio::test]
async fn the_relays_refusal_comes_back_as_it_was_sent_45() {
    let (addr, _) = recording_relay(true).await;
    let cfg = config("sbc-relay", &addr);
    let agg = Aggregator::new("0.2.24-test").unwrap();
    let (s, a) = agg
        .forward_ble(&cfg.cameras[0], Method::POST, "/api/ble/pair", json!({}))
        .await;
    assert_eq!((s, a.ok, a.refusal), (409, false, Some(BleRefusal::Busy)));
}

#[tokio::test]
async fn a_cambox_block_never_gets_bluetooth_45() {
    let (addr, seen) = recording_relay(false).await;
    let cfg = config("cambox-relay", &addr);
    let agg = Aggregator::new("0.2.24-test").unwrap();
    let (s, a) = agg
        .forward_ble(
            &cfg.cameras[0],
            Method::PUT,
            "/api/transport",
            json!({"transport": "ble"}),
        )
        .await;
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::NotHandheld)));
    assert!(seen.lock().unwrap().is_empty(), "nothing sent");
}

#[tokio::test]
async fn an_unreachable_or_old_relay_is_named_45() {
    // Nothing listens on a port just freed.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cfg = config("sbc-relay", &format!("127.0.0.1:{port}"));
    let agg = Aggregator::new("0.2.24-test").unwrap();
    let (s, a) = agg
        .forward_ble(
            &cfg.cameras[0],
            Method::POST,
            "/api/ble/pin",
            json!({"pin": "1"}),
        )
        .await;
    assert_eq!((s, a.refusal), (502, Some(BleRefusal::RelayUnreachable)));
    // A register: block with no announcement yet.
    let cfg = config("sbc-relay", "register:cam3-shading");
    let (s, a) = agg
        .forward_ble(&cfg.cameras[0], Method::POST, "/api/ble/pair", json!({}))
        .await;
    assert_eq!((s, a.refusal), (502, Some(BleRefusal::RelayUnreachable)));
    // A relay older than 0.2.24 has no such route (404 text): unreadable, never a guessed ok.
    let (addr, _) = recording_relay(false).await;
    let cfg = config("sbc-relay", &addr);
    let (s, a) = agg
        .forward_ble(
            &cfg.cameras[0],
            Method::PUT,
            "/api/transport",
            json!({"transport": "rest"}),
        )
        .await;
    assert_eq!((s, a.ok, a.refusal), (502, false, Some(BleRefusal::Other)));
}

/// The real relay router behind the service: its answer passes through unchanged.
#[tokio::test]
async fn the_real_relay_answers_through_the_service_45() {
    use bkshading_relay::admin::rootfs::{RootFs, RootMode};
    use bkshading_relay::admin::BleAdmin;
    use bkshading_relay::transport::ble::BleSession;
    struct Ro;
    impl RootFs for Ro {
        fn mode(&self) -> Result<RootMode, String> {
            Ok(RootMode::Ro)
        }
        fn remount(&self, _: RootMode) -> Result<(), String> {
            Err("not in a test".into())
        }
    }
    // A relay built without Bluetooth, running USB.
    let admin = Arc::new(BleAdmin::new(
        RelayTransport::Rest,
        None,
        None,
        Arc::new(Ro),
    ));
    let session = Arc::new(BleSession::new("0.2.24"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        axum::serve(
            listener,
            bkshading_relay::http::router_with_admin(session, admin),
        )
        .await
        .unwrap()
    });
    let cfg = config("sbc-relay", &addr);
    let agg = Aggregator::new("0.2.24-test").unwrap();
    let cam = &cfg.cameras[0];
    let (s, a) = agg
        .forward_ble(
            cam,
            Method::POST,
            "/api/ble/pair",
            json!({"address": "B4:E3:F9:4B:12:08"}),
        )
        .await;
    assert_eq!((s, a.refusal), (422, Some(BleRefusal::NotSupported)));
    let (s, a) = agg
        .forward_ble(cam, Method::POST, "/api/ble/pin", json!({"pin": "12"}))
        .await;
    assert_eq!((s, a.refusal), (400, Some(BleRefusal::BadPin)));
    let (s, a) = agg
        .forward_ble(
            cam,
            Method::PUT,
            "/api/transport",
            json!({"transport": "rest"}),
        )
        .await;
    assert_eq!((s, a.ok, a.restarting), (200, true, false));
}

/// Review finding 4: the panel always gets 200 + the typed answer (Chromium logs every 4xx/5xx as
/// a console error); the relay's own status rides in a header for the logs and tools.
#[test]
fn the_panel_gets_200_with_the_refusal_and_the_relays_status_in_a_header_45() {
    for (status, answer) in [
        (409, BleActionAnswer::refused(BleRefusal::Busy)),
        (502, BleActionAnswer::refused(BleRefusal::RelayUnreachable)),
        (202, BleActionAnswer::ok()),
    ] {
        let resp = bkshading::http::ble_answer(status, answer);
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(
            resp.headers()[bkshading::http::RELAY_STATUS_HEADER],
            status.to_string().as_str()
        );
    }
}

/// v0.2.25 (the approved connection redesign): the panel's scan, rename and cancel go through the
/// REAL service router to the REAL relay router and come back 200 + the typed answer, the relay's
/// status in the header; the name lands in the relay's names file.
#[tokio::test]
async fn scan_rename_and_cancel_pass_the_service_router_to_the_relay_45() {
    use bkshading::http::{router, AppState};
    use bkshading::preview::store::PreviewStore;
    use bkshading::registry::RelayRegistry;
    use bkshading_proto::bluetooth::BleCamera;
    use bkshading_proto::wire::Aggregate;
    use bkshading_relay::admin::rootfs::{RootFs, RootMode};
    use bkshading_relay::admin::{BleAdmin, BleRadio, PairFailure, PinGate};
    use bkshading_relay::transport::ble::BleSession;
    use std::time::Duration;

    const CAM: &str = "B4:E3:F9:4B:12:08";
    /// A board before its read-only reboot: no remount needed.
    struct Rw;
    impl RootFs for Rw {
        fn mode(&self) -> Result<RootMode, String> {
            Ok(RootMode::Rw)
        }
        fn remount(&self, _: RootMode) -> Result<(), String> {
            Err("not in a test".into())
        }
    }
    struct OneCamera;
    impl BleRadio for OneCamera {
        fn pair(&self, _: &str, _: Arc<PinGate>, _: Duration) -> Result<(), PairFailure> {
            Err(PairFailure::Other("not in this test".into()))
        }
        fn scan(&self, _: u64) -> Result<Vec<BleCamera>, String> {
            Ok(vec![BleCamera {
                address: CAM.into(),
                name: "Pocket Cinema Camera 4K".into(),
                rssi: Some(-58),
                paired: true,
                ..Default::default()
            }])
        }
    }
    let dir = std::env::temp_dir().join(format!("bkshading-svc-ble-45-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let names = dir.join("ble-names.json");
    let _ = std::fs::remove_file(&names);
    let admin = Arc::new(
        BleAdmin::new(
            RelayTransport::Ble,
            Some(CAM.into()),
            Some(Arc::new(OneCamera) as Arc<dyn BleRadio>),
            Arc::new(Rw),
        )
        .with_names_file(&names)
        .with_timing(bkshading_relay::admin::AdminTiming {
            scan_secs: 0,
            ..Default::default()
        }),
    );
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay.local_addr().unwrap().to_string();
    let session = Arc::new(BleSession::new("0.2.25"));
    tokio::spawn(async move {
        axum::serve(
            relay,
            bkshading_relay::http::router_with_admin(session, admin),
        )
        .await
        .unwrap()
    });
    let (live_tx, live_rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    let registry = RelayRegistry::new();
    let state = AppState {
        config: Arc::new(config("sbc-relay", &relay_addr)),
        agg: Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap()),
        previews: PreviewStore::new(),
        live: live_rx,
        live_tx: Arc::new(live_tx),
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
    let svc = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let svc_addr = svc.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            svc,
            router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let http = reqwest::Client::new();
    let base = format!("http://{svc_addr}/api/cameras/cam3");

    let r = http
        .put(format!("{base}/ble/name"))
        .json(&json!({"address": CAM, "name": "cam5"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()[bkshading::http::RELAY_STATUS_HEADER], "200");
    assert!(std::fs::read_to_string(&names).unwrap().contains("cam5"));

    let r = http.post(format!("{base}/ble/scan")).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let a: BleActionAnswer = r.json().await.unwrap();
    assert!(a.ok);
    assert_eq!(a.cameras.len(), 1);
    assert_eq!(a.cameras[0].custom_name.as_deref(), Some("cam5"));
    assert!(a.cameras[0].in_use && a.cameras[0].paired);
    assert_eq!(a.cameras[0].rssi, Some(-58));

    let r = http
        .post(format!("{base}/ble/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let a: BleActionAnswer = r.json().await.unwrap();
    assert!(a.ok);

    // A bad name: the relay's 400 rides in the header, the panel still gets 200.
    let r = http
        .put(format!("{base}/ble/name"))
        .json(&json!({"address": CAM, "name": "x".repeat(40)}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()[bkshading::http::RELAY_STATUS_HEADER], "400");
    let a: BleActionAnswer = r.json().await.unwrap();
    assert_eq!(a.refusal, Some(BleRefusal::BadName));
}
