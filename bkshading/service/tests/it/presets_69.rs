//! shading#69: the service's preset store and `/api/presets` through the real router against
//! fake relays. A save takes the service's own live values; a recall writes each camera ITS OWN
//! values through the panel-press path, keeps a PGM camera's iris unless confirmed, and names the
//! cameras it skipped.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::presets::{load, presets_path, Loaded, PresetError, PresetStore};
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading_proto::preset::{PresetList, PresetRefusal, PresetValues};
use bkshading_proto::wire::{
    Aggregate, CameraCaps, CameraView, ControlStatus, FpsSync, RelayState, ShadingParams, Tally,
    Transport,
};
use serde_json::{json, Value};

type Writes = Arc<Mutex<Vec<Value>>>;

/// A fake relay recording every `PUT /api/params` body and answering `{state}` with `not_applied`.
async fn relay(writes: Writes, not_applied: Vec<&'static str>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().route(
        "/api/params",
        axum::routing::put(move |axum::Json(body): axum::Json<Value>| {
            let writes = writes.clone();
            let not_applied = not_applied.clone();
            async move {
                writes.lock().unwrap().push(body);
                let mut st = state(true, 4.0, 400);
                st.not_applied = not_applied.iter().map(|s| s.to_string()).collect();
                axum::Json(json!({ "ok": true, "state": st }))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr.to_string()
}

fn state(online: bool, f: f64, iso: i64) -> RelayState {
    RelayState {
        online,
        camera: Some("Pocket 4K".into()),
        params: ShadingParams {
            aperture_av: Some(2.0 * f64::log2(f)),
            iso: Some(iso),
            kelvin: Some(5600),
            tint: Some(0),
            shutter: Some(100),
            ..Default::default()
        },
        caps: Some(CameraCaps {
            iso_choices: vec![100, 200, 400, 800],
            fnumber_choices: vec![2.8, 4.0, 5.6, 8.0],
            shutter_choices: vec![50, 100],
            fps_choices: vec![],
            fps_min: 5,
            fps_max: 60,
            kelvin_min: 2500,
            kelvin_max: 10000,
        }),
        fps_supported: true,
        capture_fps: None,
        version: "0.2.37".into(),
        not_applied: vec![],
        offline_reason: None,
        not_applied_reason: Default::default(),
        outside_changes: vec![],
        bluetooth: None,
        lut: None,
        color: None,
        recording: None,
    }
}

fn view(id: &str, st: RelayState, tally: Option<Tally>) -> CameraView {
    let control = if st.online {
        ControlStatus::Ok
    } else {
        ControlStatus::CameraOffline
    };
    CameraView {
        id: id.into(),
        label: id.into(),
        transport: Transport::CamboxRelay,
        has_preview: false,
        preview_live: false,
        reachable: true,
        relay_refused: false,
        grab_fps: None,
        grab_fps_desync: false,
        fps_sync: FpsSync::Unknown,
        fps_align_settable: false,
        state: Some(st),
        registration: None,
        address: None,
        tally,
        control,
        expected_shutter: None,
        shutter_mismatch: false,
        expected_display_lut: Default::default(),
        lut_mismatch: false,
        record: None,
    }
}

struct Rig {
    addr: SocketAddr,
    live_tx: Arc<tokio::sync::watch::Sender<Arc<Aggregate>>>,
    store: PresetStore,
}

impl Rig {
    fn set_views(&self, views: Vec<CameraView>) {
        self.live_tx.send_modify(|a| {
            *a = Arc::new(Aggregate {
                version: "test".into(),
                tls: None,
                off: false,
                view: None,
                cameras: views,
            })
        });
    }
}

async fn serve(addresses: &[(&str, &str)], store: PresetStore) -> Rig {
    serve_with(addresses, store, "").await
}

async fn serve_with(addresses: &[(&str, &str)], store: PresetStore, extra: &str) -> Rig {
    let mut toml = format!("bind = \"127.0.0.1:0\"\n{extra}\n");
    for (id, address) in addresses {
        toml.push_str(&format!(
            "\n[[camera]]\nid = \"{id}\"\nlabel = \"{id}\"\ntransport = \"cambox-relay\"\naddress = \"{address}\"\n"
        ));
    }
    let cfg = Arc::new(ServiceConfig::from_toml_str(&toml).unwrap());
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let (live_tx, live_rx) = tokio::sync::watch::channel(Arc::new(Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![],
    }));
    let live_tx = Arc::new(live_tx);
    let state = AppState {
        config: cfg,
        agg,
        previews: PreviewStore::new(),
        live: live_rx,
        live_tx: live_tx.clone(),
        registry,
        layout: LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: store.clone(),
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
    Rig {
        addr,
        live_tx,
        store,
    }
}

async fn call(method: reqwest::Method, url: String, body: Option<Value>) -> (u16, Value) {
    let http = reqwest::Client::new();
    let mut req = http.request(method, url);
    if let Some(b) = body {
        req = req.json(&b);
    }
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap())
}

#[tokio::test]
async fn save_list_recall_and_delete_through_the_api() {
    let (w1, w2, w3): (Writes, Writes, Writes) = Default::default();
    let a1 = relay(w1.clone(), vec![]).await;
    let a2 = relay(w2.clone(), vec!["iso"]).await;
    let a3 = relay(w3.clone(), vec![]).await;
    let rig = serve(
        &[("cam1", &a1), ("cam2", &a2), ("cam3", &a3)],
        PresetStore::with_list(None, PresetList::default()),
    )
    .await;
    let url = |p: &str| format!("http://{}{p}", rig.addr);

    // The live scene at the save: cam1 f/4 ISO 400, cam2 f/8 ISO 800, cam3 offline.
    rig.set_views(vec![
        view("cam1", state(true, 4.0, 400), None),
        view("cam2", state(true, 8.0, 800), None),
        view("cam3", state(false, 5.6, 200), None),
    ]);
    let (st, saved) = call(
        reqwest::Method::PUT,
        url("/api/presets/K%C3%A1ze%C5%88"),
        None,
    )
    .await;
    assert_eq!(st, 200, "{saved}");
    assert_eq!(saved["saved"]["name"], "Kázeň");
    assert_eq!(saved["saved"]["cameras"]["cam1"]["fNumber"], 4.0);
    assert_eq!(saved["saved"]["cameras"]["cam2"]["iso"], 800);
    assert_eq!(saved["missing"], json!(["cam3"]));
    assert_eq!(saved["overwritten"], false);

    let (_, list) = call(reqwest::Method::GET, url("/api/presets"), None).await;
    assert_eq!(list["presets"].as_array().unwrap().len(), 1);

    // The scene changed; cam1 goes to PGM, cam3 comes online.
    rig.set_views(vec![
        view("cam1", state(true, 5.6, 200), Some(Tally::Pgm)),
        view("cam2", state(true, 5.6, 200), None),
        view("cam3", state(true, 5.6, 200), None),
    ]);
    let (st, ans) = call(
        reqwest::Method::POST,
        url("/api/presets/K%C3%A1ze%C5%88/recall"),
        Some(json!({"all": true})),
    )
    .await;
    assert_eq!(st, 200);
    let res = ans["results"].as_array().unwrap();
    assert_eq!(res.len(), 3);
    // cam1 in PGM: everything but the iris.
    assert_eq!(res[0]["outcome"], "partial");
    assert_eq!(
        res[0]["skipped"][0],
        json!({"key": "aperture", "reason": "pgm"})
    );
    let cam1 = w1.lock().unwrap().clone();
    assert_eq!(cam1.len(), 1);
    assert_eq!(cam1[0]["iso"], 400);
    assert_eq!(cam1[0]["apertureNorm"], Value::Null);
    // cam2 gets ITS OWN values; the relay did not take the ISO.
    let cam2 = w2.lock().unwrap().clone();
    assert_eq!(cam2[0]["iso"], 800);
    assert_eq!(cam2[0]["apertureNorm"], 1.0);
    assert_eq!(res[1]["outcome"], "partial");
    assert_eq!(res[1]["notApplied"], json!(["iso"]));
    // cam3 was offline at the save: skipped, named, nothing written.
    assert_eq!(res[2]["outcome"], "skipped");
    assert_eq!(res[2]["skip"], "not-in-preset");
    assert!(w3.lock().unwrap().is_empty());

    // The operator confirms cam1's iris: a recall onto cam1 alone with confirmPgm.
    let (_, ans) = call(
        reqwest::Method::POST,
        url("/api/presets/K%C3%A1ze%C5%88/recall"),
        Some(json!({"cameras": ["cam1"], "confirmPgm": ["cam1"]})),
    )
    .await;
    assert_eq!(ans["results"].as_array().unwrap().len(), 1);
    assert_eq!(ans["results"][0]["outcome"], "applied");
    assert_eq!(w1.lock().unwrap()[1]["apertureNorm"], 1.0 / 3.0);
    assert!(
        w2.lock().unwrap().len() == 1,
        "cam2 untouched by a one-camera recall"
    );

    // Refusals are answers.
    let (st, ans) = call(
        reqwest::Method::POST,
        url("/api/presets/nope/recall"),
        Some(json!({"all": true})),
    )
    .await;
    assert_eq!((st, ans["error"].clone()), (200, json!("not-found")));
    let (st, ans) = call(
        reqwest::Method::POST,
        url("/api/presets/K%C3%A1ze%C5%88/recall"),
        Some(json!({})),
    )
    .await;
    assert_eq!((st, ans["error"].clone()), (200, json!("no-targets")));

    let (st, ans) = call(
        reqwest::Method::DELETE,
        url("/api/presets/K%C3%A1ze%C5%88"),
        None,
    )
    .await;
    assert_eq!((st, ans["deleted"].clone()), (200, json!("Kázeň")));
    let (_, ans) = call(
        reqwest::Method::DELETE,
        url("/api/presets/K%C3%A1ze%C5%88"),
        None,
    )
    .await;
    assert_eq!(ans["error"], "not-found");
    assert!(rig.store.list().presets.is_empty());
}

#[tokio::test]
async fn a_save_with_no_camera_online_is_refused_in_the_body() {
    let rig = serve(
        &[("cam1", "127.0.0.1:9")],
        PresetStore::with_list(None, Default::default()),
    )
    .await;
    rig.set_views(vec![view("cam1", state(false, 4.0, 400), None)]);
    let (st, ans) = call(
        reqwest::Method::PUT,
        format!("http://{}/api/presets/x", rig.addr),
        None,
    )
    .await;
    assert_eq!((st, ans["error"].clone()), (200, json!("no-values")));
}

#[tokio::test]
async fn an_unreachable_relay_fails_that_camera_only() {
    let w1: Writes = Default::default();
    let a1 = relay(w1.clone(), vec![]).await;
    // A port nothing listens on: the write cannot reach the relay.
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let rig = serve(
        &[("cam1", &a1), ("cam2", &dead)],
        PresetStore::with_list(None, Default::default()),
    )
    .await;
    rig.set_views(vec![
        view("cam1", state(true, 4.0, 400), None),
        view("cam2", state(true, 8.0, 800), None),
    ]);
    call(
        reqwest::Method::PUT,
        format!("http://{}/api/presets/A", rig.addr),
        None,
    )
    .await;
    let (_, ans) = call(
        reqwest::Method::POST,
        format!("http://{}/api/presets/A/recall", rig.addr),
        Some(json!({"cameras": ["cam1", "cam2"]})),
    )
    .await;
    assert_eq!(ans["results"][0]["outcome"], "applied");
    assert_eq!(ans["results"][1]["outcome"], "failed");
    assert_eq!(ans["results"][1]["reason"], "relay-unreachable");
    assert_eq!(w1.lock().unwrap().len(), 1);
}

fn values() -> std::collections::BTreeMap<String, PresetValues> {
    [(
        "cam1".to_string(),
        PresetValues {
            iso: Some(400),
            ..Default::default()
        },
    )]
    .into()
}

#[test]
fn presets_survive_a_restart_in_their_file_beside_the_layout() {
    let dir = tempfile::tempdir().unwrap();
    let layout = dir.path().join("bkshading-layout.json");
    let path = presets_path(None, Some(&layout), None).unwrap();
    assert_eq!(path, dir.path().join("bkshading-presets.json"));
    assert_eq!(
        presets_path(Some(&dir.path().join("x.json")), Some(&layout), None).unwrap(),
        dir.path().join("x.json")
    );

    let store = PresetStore::open(Some(path.clone()));
    store.save("A", values(), "test", 7).unwrap();
    let again = PresetStore::open(Some(path.clone()));
    assert_eq!(again.list().presets.len(), 1);
    assert_eq!(again.get("A").unwrap().saved_at_ms, 7);
    assert!(
        !path.with_extension("json.tmp").exists(),
        "atomic write left no temp"
    );

    again.delete("A", "test").unwrap();
    assert!(PresetStore::open(Some(path)).list().presets.is_empty());
}

#[test]
fn a_broken_file_is_moved_aside_and_refusals_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bkshading-presets.json");
    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(load(&path), Loaded::List(PresetList::default()));
    assert!(dir.path().join("bkshading-presets.json.bad").exists());

    let store = PresetStore::open(Some(path.clone()));
    assert_eq!(
        store.save(" ", values(), "t", 1),
        Err(PresetError::Refused(PresetRefusal::InvalidName))
    );
    assert_eq!(
        store.delete("x", "t"),
        Err(PresetError::Refused(PresetRefusal::NotFound))
    );
    assert!(!path.exists(), "a refusal writes no file");
}

#[test]
fn a_failed_write_keeps_the_stored_presets() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the file should be: the rename fails.
    let path = dir.path().join("presets");
    let store = PresetStore::with_list(Some(path.clone()), PresetList::default());
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("x"), "keep").unwrap();
    assert!(matches!(
        store.save("A", values(), "t", 1),
        Err(PresetError::Write(_))
    ));
    assert!(store.list().presets.is_empty());
}

#[tokio::test]
async fn a_body_that_is_not_a_recall_is_refused_in_the_body() {
    let rig = serve(
        &[("cam1", "127.0.0.1:9")],
        PresetStore::with_list(None, Default::default()),
    )
    .await;
    rig.set_views(vec![view("cam1", state(true, 4.0, 400), None)]);
    call(
        reqwest::Method::PUT,
        format!("http://{}/api/presets/A", rig.addr),
        None,
    )
    .await;
    let http = reqwest::Client::new();
    for body in ["garbage", "{\"all\": 3}"] {
        let r = http
            .post(format!("http://{}/api/presets/A/recall", rig.addr))
            .header("content-type", "text/plain")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "never a 4xx");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"], "malformed", "{body}");
    }
    // text/plain with a good body is a recall like any other.
    let r = http
        .post(format!("http://{}/api/presets/A/recall", rig.addr))
        .header("content-type", "text/plain")
        .body("{\"cameras\": [\"cam9\"]}")
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["results"][0]["skip"], "unknown-camera");
}

#[tokio::test]
async fn a_configured_tally_that_is_not_known_holds_every_iris() {
    let (w1, w2): (Writes, Writes) = Default::default();
    let a1 = relay(w1.clone(), vec![]).await;
    let a2 = relay(w2.clone(), vec![]).await;
    // A tally url nothing answers: the service never learns the tally.
    let rig = serve_with(
        &[("cam1", &a1), ("cam2", &a2)],
        PresetStore::with_list(None, Default::default()),
        "[tally]\nurl = \"http://127.0.0.1:9/state\"",
    )
    .await;
    rig.set_views(vec![
        view("cam1", state(true, 4.0, 400), None),
        view("cam2", state(true, 8.0, 800), None),
    ]);
    call(
        reqwest::Method::PUT,
        format!("http://{}/api/presets/A", rig.addr),
        None,
    )
    .await;
    let (_, ans) = call(
        reqwest::Method::POST,
        format!("http://{}/api/presets/A/recall", rig.addr),
        Some(json!({"all": true, "confirmPgm": ["cam2"]})),
    )
    .await;
    assert_eq!(ans["results"][0]["skipped"][0]["reason"], "tally-unknown");
    assert_eq!(w1.lock().unwrap()[0]["apertureNorm"], Value::Null);
    assert_eq!(w1.lock().unwrap()[0]["iso"], 400);
    assert_eq!(ans["results"][1]["outcome"], "applied", "cam2 confirmed");
    assert_eq!(w2.lock().unwrap()[0]["apertureNorm"], 1.0);

    // The confirm button: iris only.
    let (_, ans) = call(
        reqwest::Method::POST,
        format!("http://{}/api/presets/A/recall", rig.addr),
        Some(json!({"cameras": ["cam1"], "confirmPgm": ["cam1"], "onlyAperture": true})),
    )
    .await;
    assert_eq!(ans["results"][0]["outcome"], "applied");
    let last = w1.lock().unwrap()[1].clone();
    assert_eq!(last["apertureNorm"], 1.0 / 3.0);
    assert_eq!(last["iso"], Value::Null, "only the iris");
}

#[tokio::test]
async fn a_recall_with_look_from_writes_the_colours_of_that_camera_alone() {
    let writes: Writes = Default::default();
    let a1 = relay(writes.clone(), vec![]).await;
    let part = |saturation: f64| -> PresetValues {
        serde_json::from_value(json!({"iso": 800, "color": {"saturation": saturation}})).unwrap()
    };
    let store = PresetStore::with_list(None, PresetList::default());
    let cameras = [("cam1".to_string(), part(1.0)), ("cam2".into(), part(1.1))];
    store.save("A", cameras.into(), "test", 1).unwrap();
    let rig = serve(&[("cam1", &a1)], store).await;
    let mut st = state(true, 4.0, 400);
    st.color = Some(serde_json::from_value(json!({"saturation": 1.0})).unwrap());
    rig.set_views(vec![view("cam1", st, None)]);
    let url = format!("http://{}/api/presets/A/recall", rig.addr);
    let recall = |from: &str| {
        let body = json!({"cameras": ["cam1"], "lookFrom": from});
        call(reqwest::Method::POST, url.clone(), Some(body))
    };
    let (_, ans) = recall("cam2").await;
    assert_eq!(ans["results"][0]["outcome"], "applied", "{ans}");
    let got = writes.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["color"], json!({"saturation": 1.1}));
    assert_eq!(
        (&got[0]["iso"], &got[0]["kelvin"]),
        (&Value::Null, &Value::Null)
    );
    let (st, ans) = recall("cam3").await;
    assert_eq!((st, ans["error"].clone()), (200, json!("no-look")));
    assert_eq!(writes.lock().unwrap().len(), 1);
}
