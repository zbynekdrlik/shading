//! shading#83: the service's side of the colour corrector through the real router against fake
//! relays. A colour write passes through to the relay as sent; the switch to Blackmagic RAW is
//! refused for a camera in program (or when that cannot be told) before anything is sent.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::layout::LayoutStore;
use bkshading::presets::PresetStore;
use bkshading::preview::store::PreviewStore;
use bkshading::registry::RelayRegistry;
use bkshading::tally::TallyState;
use bkshading_proto::color::{ColorState, Wheel};
use bkshading_proto::preset::PresetList;
use bkshading_proto::wire::{Aggregate, RelayState};
use serde_json::{json, Value};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

fn state(active: bool) -> RelayState {
    RelayState {
        online: true,
        color: Some(ColorState {
            lift: Some(Wheel::all(0.0)),
            active: Some(active),
            ..ColorState::default()
        }),
        ..RelayState::offline("0.2.44")
    }
}

async fn listen(app: axum::Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr.to_string()
}

/// A relay that records what reaches it and answers the codec switch with `codec_answer`.
async fn relay(seen: Seen, codec_answer: Value) -> String {
    let writes = seen.clone();
    listen(
        axum::Router::new()
            .route(
                "/api/params",
                axum::routing::put(move |axum::Json(body): axum::Json<Value>| async move {
                    writes.lock().unwrap().push(("params".into(), body));
                    axum::Json(json!({"applied": 1, "state": state(false)}))
                }),
            )
            .route(
                "/api/color/raw-codec",
                axum::routing::post(move || async move {
                    seen.lock().unwrap().push(("raw-codec".into(), Value::Null));
                    axum::Json(codec_answer)
                }),
            ),
    )
    .await
}

struct Rig {
    addr: SocketAddr,
    agg: Arc<Aggregator>,
    live: tokio::sync::watch::Receiver<Arc<Aggregate>>,
}

/// The service with cam1 at `address`; `extra` goes on top of the config.
async fn serve(address: &str, extra: &str) -> Rig {
    let toml = format!(
        "bind = \"127.0.0.1:0\"\n{extra}\n\n[[camera]]\nid = \"cam1\"\nlabel = \"cam1\"\n\
         transport = \"cambox-relay\"\naddress = \"{address}\"\n"
    );
    let config = Arc::new(ServiceConfig::from_toml_str(&toml).unwrap());
    let registry = RelayRegistry::new();
    let agg = Arc::new(Aggregator::with_registry("test", registry.clone()).unwrap());
    let previews = PreviewStore::new();
    let first = agg.snapshot(&config, &previews).await;
    let (live_tx, live) = tokio::sync::watch::channel(Arc::new(first));
    let state = AppState {
        config,
        agg: agg.clone(),
        previews,
        live: live.clone(),
        live_tx: Arc::new(live_tx),
        registry,
        layout: LayoutStore::with_doc(None, Default::default()),
        usage: bkshading::usage::UsageStore::memory(),
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets: PresetStore::with_list(None, PresetList::default()),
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
    Rig { addr, agg, live }
}

impl Rig {
    async fn raw_codec(&self, id: &str) -> (u16, Value) {
        let r = reqwest::Client::new()
            .post(format!("http://{}/api/cameras/{id}/raw-codec", self.addr))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn color(&self) -> Option<ColorState> {
        self.live.borrow().cameras[0].state.as_ref()?.color
    }
}

fn tally(pgm: u64) -> Option<TallyState> {
    Some(TallyState {
        pgm,
        pvw: 0,
        obs_connected: true,
    })
}

const TALLY: &str = "[tally]\nurl = \"http://127.0.0.1:9/state\"";

#[tokio::test]
async fn a_colour_write_reaches_the_relay_as_sent_and_its_state_the_panel() {
    let seen = Seen::default();
    let rig = serve(&relay(seen.clone(), Value::Null).await, "").await;
    let body = json!({"color": {"lift": {"red": 0.15}, "reset": true}});
    let r = reqwest::Client::new()
        .put(format!("http://{}/api/cameras/cam1/params", rig.addr))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let got = seen.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1["color"], body["color"]);
    assert_eq!(rig.color().unwrap().active, Some(false));
}

#[tokio::test]
async fn the_switch_goes_to_the_relay_and_its_state_to_the_panel() {
    let seen = Seen::default();
    let answer = json!({"ok": true, "codec": "BRaw:12_1", "state": state(true)});
    let rig = serve(&relay(seen.clone(), answer).await, TALLY).await;
    rig.agg.set_tally(tally(2));
    let (status, body) = rig.raw_codec("cam1").await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"ok": true, "codec": "BRaw:12_1"}));
    assert_eq!(rig.color().unwrap().active, Some(true));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_camera_in_program_is_refused_and_nothing_is_sent() {
    let seen = Seen::default();
    let rig = serve(&relay(seen.clone(), json!({"ok": true})).await, TALLY).await;
    // The tally is not known yet: the camera on air cannot be told.
    let (status, body) = rig.raw_codec("cam1").await;
    assert_eq!(status, 200);
    assert_eq!(body, json!({"ok": false, "refusal": "tally-unknown"}));
    rig.agg.set_tally(tally(1));
    let (_, body) = rig.raw_codec("cam1").await;
    assert_eq!(body, json!({"ok": false, "refusal": "in-program"}));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_relays_own_refusal_an_old_relay_and_no_relay_each_have_a_word() {
    let refused = json!({"ok": false, "refusal": "recording"});
    let rig = serve(&relay(Seen::default(), refused.clone()).await, "").await;
    assert_eq!(rig.raw_codec("cam1").await, (200, refused));

    let rig = serve(&listen(axum::Router::new()).await, "").await;
    let (_, body) = rig.raw_codec("cam1").await;
    assert_eq!(body["refusal"], "not-supported");

    let rig = serve("127.0.0.1:9", "").await;
    let (_, body) = rig.raw_codec("cam1").await;
    assert_eq!(body["refusal"], "relay-unreachable");
    assert_eq!(rig.raw_codec("cam9").await.0, 404);
}
