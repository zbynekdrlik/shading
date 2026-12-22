//! shading#54: the rig-service contract v2 on the relay: `GET /api/status` (app, version, run,
//! health, machine, on/off) and `PUT /api/state`. Through the real router over a real socket, with
//! the real camera session against the fake camera (`support/`) and a fake read-only root.

use crate::ble_fakes;
use crate::support;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading_relay::admin::rootfs::{RootFs, RootMode};
use bkshading_relay::admin::LinkPause;
use bkshading_relay::http::RelayApi;
use bkshading_relay::power::{GatedLink, RelayPower, RigInfo, StateStore};
use bkshading_relay::transport::{CameraAddr, CameraLocator, CameraSession};
use ble_fakes::FakeRoot;
use serde_json::Value;
use support::{Cam, FakeCamera};

const VERSION: &str = "0.2.28-test";

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "bkshading-54-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn session(cam: &FakeCamera) -> Arc<CameraSession> {
    Arc::new(
        CameraSession::new(
            CameraLocator::Fixed(CameraAddr {
                host: "127.0.0.1".into(),
                port: cam.addr.port(),
            }),
            VERSION,
        )
        .with_min_read_interval_ms(0),
    )
}

fn store(dir: &std::path::Path, root: Arc<dyn RootFs>) -> StateStore {
    StateStore {
        path: dir.join("relay-state.json"),
        root,
        ro_retry: Duration::from_millis(1),
    }
}

fn rig(machine_file: PathBuf) -> RigInfo {
    RigInfo {
        machine_file,
        ..RigInfo::new(VERSION)
    }
}

/// A served router; requests go over a real socket with a peer address (`ConnectInfo`).
struct Served {
    port: u16,
    _rt: tokio::runtime::Runtime,
}

impl Served {
    fn start(api: RelayApi) -> Served {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let port = rt.block_on(async {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            tokio::spawn(async move {
                axum::serve(
                    l,
                    api.router()
                        .into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
                .unwrap()
            });
            port
        });
        Served { port, _rt: rt }
    }

    /// `(status, headers + body)` of one request.
    fn req(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut c = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        c.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        let status = out[9..12].parse().unwrap();
        (status, out)
    }

    fn json(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let (s, out) = self.req(method, path, body);
        let body = out.split("\r\n\r\n").nth(1).unwrap_or("");
        (s, serde_json::from_str(body).unwrap_or(Value::Null))
    }
}

#[test]
fn the_status_names_the_machine_from_the_machine_file_54() {
    let dir = temp_dir("machine");
    let file = dir.join("machine.json");
    std::fs::write(
        &file,
        r#"{"name":"cam3-shading","venue":"snv","addresses":["10.77.9.197"]}"#,
    )
    .unwrap();
    let cam = FakeCamera::start(Cam::default());
    let api = RelayApi::new(session(&cam)).with_rig(RigInfo {
        // The file wins over relay.env.
        machine_config: bkshading_relay::power::machine_from_env(Some("from-env"), None),
        ..rig(file)
    });
    let s = Served::start(api);
    let (code, st) = s.json("GET", "/api/status", "");
    assert_eq!(code, 200, "{st}");
    assert_eq!(st["app"], "bkshading-relay");
    assert_eq!(st["version"], VERSION);
    assert_eq!(st["contract"], 2);
    assert_eq!(st["health"], "ok", "{st}");
    assert_eq!(st["problems"], serde_json::json!([]));
    assert_eq!(st["machine"]["name"], "cam3-shading");
    assert_eq!(
        st["machine"]["addresses"],
        serde_json::json!(["10.77.9.197"])
    );
    assert_eq!(st["state"], "on");
    assert_eq!(
        st["switchable"], false,
        "a router without a store is never switchable"
    );
    assert!(st["run_id"].as_str().is_some_and(|r| !r.is_empty()), "{st}");
    // The status reads no camera.
    assert!(cam.seen().is_empty(), "{:?}", cam.seen());
}

#[test]
fn no_machine_anywhere_is_a_warning_and_no_machine_key_54() {
    let dir = temp_dir("nomachine");
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(session(&cam)).with_rig(rig(dir.join("absent.json"))));
    let (_, st) = s.json("GET", "/api/status", "");
    assert!(st.get("machine").is_none(), "{st}");
    assert_eq!(st["health"], "warn");
    let p = st["problems"][0].as_str().unwrap();
    assert!(p.contains("absent.json") && p.contains("relay.env"), "{p}");

    // relay.env names it: the env machine, healthy.
    let s = Served::start(RelayApi::new(session(&cam)).with_rig(RigInfo {
        machine_config: bkshading_relay::power::machine_from_env(
            Some("cam2"),
            Some("10.77.9.12, 10.10.0.12"),
        ),
        ..rig(dir.join("absent.json"))
    }));
    let (_, st) = s.json("GET", "/api/status", "");
    assert_eq!(st["machine"]["name"], "cam2");
    assert_eq!(
        st["machine"]["addresses"],
        serde_json::json!(["10.77.9.12", "10.10.0.12"])
    );
    assert_eq!(st["health"], "ok", "{st}");
}

/// Off: no camera traffic at all, writes refused, the API up and saying off; the state is on disk
/// (written in a rw window) and a restarted relay comes back off; `on` reads the camera again.
#[test]
fn off_stops_every_camera_read_and_survives_a_restart_54() {
    let dir = temp_dir("off");
    let root = FakeRoot::ro();
    let cam = FakeCamera::start(Cam::default());
    let power = Arc::new(RelayPower::open(store(&dir, root.clone())));
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_power(power.clone())
            .with_rig(rig(dir.join("m.json"))),
    );
    let (code, st) = s.json("GET", "/api/state", "");
    assert_eq!(code, 200);
    assert_eq!(st["online"], true, "{st}");
    assert!(!cam.seen().is_empty());

    let (code, st) = s.json("PUT", "/api/state", r#"{"state":"off"}"#);
    assert_eq!(code, 202, "{st}");
    assert_eq!(st["state"], "off");
    assert_eq!(st["switchable"], true);
    assert_eq!(
        root.calls(),
        vec!["Rw", "Ro"],
        "written inside one rw window"
    );
    assert_eq!(root.now(), Some(RootMode::Ro));
    let saved = std::fs::read_to_string(dir.join("relay-state.json")).unwrap();
    assert_eq!(saved.trim(), r#"{"state":"off"}"#);

    let before = cam.seen().len();
    for _ in 0..3 {
        let (code, st) = s.json("GET", "/api/state", "");
        assert_eq!(code, 200);
        assert_eq!(st["online"], false);
        assert_eq!(st["offlineReason"], "relay-off", "{st}");
        assert_eq!(st["version"], VERSION);
    }
    let (code, det) = s.json("GET", "/api/detect", "");
    assert_eq!(code, 200);
    assert_eq!(det["camera"], Value::Null);
    let (code, out) = s.req("PUT", "/api/params", r#"{"iso":800}"#);
    assert_eq!(code, 502, "{out}");
    assert!(out.contains("x-bkshading-reason: relay-off"), "{out}");
    assert_eq!(
        cam.seen().len(),
        before,
        "no camera request while off: {:?}",
        cam.seen()
    );
    assert_eq!(cam.cam().iso, 400, "nothing written");

    // A restart: a new relay on the same file starts off and still reads nothing.
    drop(s);
    let power = Arc::new(RelayPower::open(store(&dir, FakeRoot::ro())));
    assert!(!power.is_on());
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_power(power)
            .with_rig(rig(dir.join("m.json"))),
    );
    let (_, st) = s.json("GET", "/api/status", "");
    assert_eq!(st["state"], "off");
    let (_, st) = s.json("GET", "/api/state", "");
    assert_eq!(st["offlineReason"], "relay-off");
    assert_eq!(cam.seen().len(), before);

    // On again: the camera is read.
    let (code, st) = s.json("PUT", "/api/state", r#"{"state":"on"}"#);
    assert_eq!(code, 202, "{st}");
    assert_eq!(st["state"], "on");
    let (_, st) = s.json("GET", "/api/state", "");
    assert_eq!(st["online"], true, "{st}");
    assert!(cam.seen().len() > before);
    let saved = std::fs::read_to_string(dir.join("relay-state.json")).unwrap();
    assert_eq!(saved.trim(), r#"{"state":"on"}"#);
}

#[test]
fn a_cambox_relay_is_not_switchable_and_a_bad_body_is_400_54() {
    let dir = temp_dir("cambox");
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_power(Arc::new(RelayPower::fixed(
                bkshading_relay::power::CAMBOX_NOT_SWITCHABLE,
            )))
            .with_rig(rig(dir.join("m.json"))),
    );
    let (code, e) = s.json("PUT", "/api/state", r#"{"state":"off"}"#);
    assert_eq!(code, 400, "{e}");
    assert!(e["error"].as_str().unwrap().contains("cambox"), "{e}");
    let (_, st) = s.json("GET", "/api/status", "");
    assert_eq!(st["state"], "on");
    assert_eq!(st["switchable"], false);

    let switchable = Arc::new(RelayPower::open(store(&dir, FakeRoot::ro())));
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_power(switchable.clone())
            .with_rig(rig(dir.join("m.json"))),
    );
    for bad in [r#"{"state":"standby"}"#, "off", "{}"] {
        let (code, e) = s.json("PUT", "/api/state", bad);
        assert_eq!(code, 400, "{bad}: {e}");
        assert!(e["error"].as_str().is_some(), "{e}");
    }
    assert!(switchable.is_on());
}

#[test]
fn a_root_that_cannot_go_rw_changes_nothing_500_54() {
    let dir = temp_dir("rwfail");
    let root = Arc::new(FakeRoot {
        mode: Mutex::new(Some(RootMode::Ro)),
        rw_fails: true,
        ..Default::default()
    });
    let cam = FakeCamera::start(Cam::default());
    let power = Arc::new(RelayPower::open(store(&dir, root)));
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_power(power.clone())
            .with_rig(rig(dir.join("m.json"))),
    );
    let (code, e) = s.json("PUT", "/api/state", r#"{"state":"off"}"#);
    assert_eq!(code, 500, "{e}");
    assert!(
        e["error"].as_str().unwrap().contains("nothing changed"),
        "{e}"
    );
    assert!(power.is_on());
    assert!(!dir.join("relay-state.json").exists());
}

/// A root whose `remount,rw` waits until released: a change in progress.
struct SlowRoot {
    inner: Arc<FakeRoot>,
    entered: AtomicBool,
    release: AtomicBool,
}

impl RootFs for SlowRoot {
    fn mode(&self) -> Result<RootMode, String> {
        self.inner.mode()
    }
    fn remount(&self, mode: RootMode) -> Result<(), String> {
        if mode == RootMode::Rw {
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.inner.remount(mode)
    }
}

#[test]
fn a_put_during_another_change_is_409_and_nothing_queues_54() {
    let dir = temp_dir("busy");
    let slow = Arc::new(SlowRoot {
        inner: FakeRoot::ro(),
        entered: AtomicBool::new(false),
        release: AtomicBool::new(false),
    });
    let cam = FakeCamera::start(Cam::default());
    let power = Arc::new(RelayPower::open(store(&dir, slow.clone())));
    let s = Arc::new(Served::start(
        RelayApi::new(session(&cam))
            .with_power(power.clone())
            .with_rig(rig(dir.join("m.json"))),
    ));
    let first = {
        let s = s.clone();
        std::thread::spawn(move || s.json("PUT", "/api/state", r#"{"state":"off"}"#))
    };
    while !slow.entered.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (code, e) = s.json("PUT", "/api/state", r#"{"state":"on"}"#);
    assert_eq!(code, 409, "{e}");
    assert!(e["error"].as_str().is_some());
    slow.release.store(true, Ordering::SeqCst);
    let (code, st) = first.join().unwrap();
    assert_eq!(code, 202, "{st}");
    assert_eq!(st["state"], "off");
    assert!(!power.is_on(), "the refused `on` never ran");
}

#[derive(Default)]
struct CountingLink {
    paused: AtomicBool,
    pauses: AtomicUsize,
    resumes: AtomicUsize,
}

impl LinkPause for CountingLink {
    fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
        self.pauses.fetch_add(1, Ordering::SeqCst);
    }
    fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.resumes.fetch_add(1, Ordering::SeqCst);
    }
}

/// The Bluetooth link: released when off (also when the relay starts off, before it connects); a
/// pairing's resume while off leaves it released; `on` brings it back.
#[test]
fn off_releases_the_bluetooth_link_and_a_pairing_cannot_bring_it_back_54() {
    let dir = temp_dir("link");
    std::fs::write(dir.join("relay-state.json"), r#"{"state":"off"}"#).unwrap();
    let power = Arc::new(RelayPower::open(store(&dir, FakeRoot::ro())));
    let link = Arc::new(CountingLink::default());
    power.set_link(link.clone());
    assert!(
        link.paused.load(Ordering::SeqCst),
        "an off relay starts with its link paused"
    );

    let gated = GatedLink {
        inner: link.clone(),
        power: power.clone(),
    };
    gated.pause();
    gated.resume();
    assert!(
        link.paused.load(Ordering::SeqCst),
        "a pairing's resume keeps an off link paused"
    );
    assert_eq!(link.resumes.load(Ordering::SeqCst), 0);

    power
        .change(bkshading_proto::rig::PowerState::On, |_| Ok(()))
        .unwrap();
    assert!(!link.paused.load(Ordering::SeqCst));
    gated.pause();
    gated.resume();
    assert!(
        !link.paused.load(Ordering::SeqCst),
        "on: the pairing resumes it"
    );

    power
        .change(bkshading_proto::rig::PowerState::Off, |_| Ok(()))
        .unwrap();
    assert!(link.paused.load(Ordering::SeqCst));
}

/// The Bluetooth actions that talk to the camera are refused while off (`relay-off`).
#[test]
fn bluetooth_actions_are_refused_while_off_54() {
    use bkshading_proto::bluetooth::RelayTransport;
    let dir = temp_dir("bleoff");
    std::fs::write(dir.join("relay-state.json"), r#"{"state":"off"}"#).unwrap();
    let cam = FakeCamera::start(Cam::default());
    // A relay with a (fake) radio and the configured camera: every action reaches the admin.
    let ble = ble_fakes::rig(RelayTransport::Rest);
    let admin = ble.admin.clone();
    let s = Served::start(
        RelayApi::new(session(&cam))
            .with_admin(admin)
            .with_power(Arc::new(RelayPower::open(store(&dir, FakeRoot::ro()))))
            .with_rig(rig(dir.join("m.json"))),
    );
    for (m, p, b) in [
        ("POST", "/api/ble/pair", "{}"),
        ("POST", "/api/ble/scan", "{}"),
        ("PUT", "/api/transport", r#"{"transport":"ble"}"#),
    ] {
        let (code, a) = s.json(m, p, b);
        assert_eq!(code, 409, "{p}: {a}");
        assert_eq!(a["refusal"], "relay-off", "{p}: {a}");
    }
    assert!(!ble.env.exists(), "no transport switch was written");
    assert_eq!(
        ble.radio.pairs.load(Ordering::SeqCst),
        0,
        "no pairing reached the radio"
    );
}

/// A Bluetooth action that arrives while `off` is being saved waits for it and is then refused:
/// the on-check and the start are one step, so no pairing can start on a relay going off.
#[test]
fn a_bluetooth_action_during_the_switch_off_is_refused_after_it_54() {
    use bkshading_proto::bluetooth::RelayTransport;
    let dir = temp_dir("blerace");
    let slow = Arc::new(SlowRoot {
        inner: FakeRoot::ro(),
        entered: AtomicBool::new(false),
        release: AtomicBool::new(false),
    });
    let cam = FakeCamera::start(Cam::default());
    // A relay with a (fake) radio and the configured camera: every action reaches the admin.
    let ble = ble_fakes::rig(RelayTransport::Rest);
    let admin = ble.admin.clone();
    let s = Arc::new(Served::start(
        RelayApi::new(session(&cam))
            .with_admin(admin)
            .with_power(Arc::new(RelayPower::open(store(&dir, slow.clone()))))
            .with_rig(rig(dir.join("m.json"))),
    ));
    let off = {
        let s = s.clone();
        std::thread::spawn(move || s.json("PUT", "/api/state", r#"{"state":"off"}"#))
    };
    while !slow.entered.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let pair = {
        let s = s.clone();
        std::thread::spawn(move || s.json("POST", "/api/ble/pair", "{}"))
    };
    // The pair request is in the relay, waiting for the switch.
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !pair.is_finished(),
        "the action waits for the running change"
    );
    slow.release.store(true, Ordering::SeqCst);
    let (code, st) = off.join().unwrap();
    assert_eq!(code, 202, "{st}");
    let (code, a) = pair.join().unwrap();
    assert_eq!(code, 409, "{a}");
    assert_eq!(a["refusal"], "relay-off", "{a}");
}

/// While a Bluetooth action runs, `PUT /api/state` is refused 400 (the contract: a pairing or
/// switch in progress), not 409, and a second action answers `busy` at once instead of queueing.
#[test]
fn during_a_bluetooth_action_a_put_is_400_and_a_second_action_is_busy_54() {
    use bkshading_proto::bluetooth::RelayTransport;
    let dir = temp_dir("bleslow");
    let ble = ble_fakes::rig_with(
        RelayTransport::Rest,
        Some(ble_fakes::CAM),
        FakeRoot::ro(),
        |r| {
            r.scan_delay = Duration::from_secs(2);
        },
    );
    let cam = FakeCamera::start(Cam::default());
    let power = Arc::new(RelayPower::open(store(&dir, FakeRoot::ro())));
    let s = Arc::new(Served::start(
        RelayApi::new(session(&cam))
            .with_admin(ble.admin.clone())
            .with_power(power.clone())
            .with_rig(rig(dir.join("m.json"))),
    ));
    let first = {
        let s = s.clone();
        std::thread::spawn(move || s.json("POST", "/api/ble/scan", "{}"))
    };
    // The first scan holds the relay (`busy` is set before the radio is reached).
    while ble.radio.scans_started.load(Ordering::SeqCst) == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let t = std::time::Instant::now();
    let (code, e) = s.json("PUT", "/api/state", r#"{"state":"off"}"#);
    assert_eq!(code, 400, "{e}");
    assert!(e["error"].as_str().unwrap().contains("Bluetooth"), "{e}");
    let (code, a) = s.json("POST", "/api/ble/scan", "{}");
    assert_eq!(code, 409, "{a}");
    assert_eq!(a["refusal"], "busy", "{a}");
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "both answered at once, not after the running scan"
    );
    let (code, a) = first.join().unwrap();
    assert_eq!(code, 200, "{a}");
    assert!(power.is_on());
}

/// The relay stops announcing itself to the shading service while off, and resumes when on.
#[test]
fn an_off_relay_stops_registering_with_strih_54() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicBool::new(true));
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = l.accept().await.unwrap();
                h.fetch_add(1, Ordering::SeqCst);
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        port
    });
    let target = bkshading_relay::register::parse_register_url(&format!(
        "http://127.0.0.1:{port}/api/relays/register"
    ))
    .unwrap();
    let a = active.clone();
    rt.spawn(bkshading_relay::register::run_every(
        target,
        "cam3-shading".into(),
        8771,
        Duration::from_millis(30),
        move || a.load(Ordering::SeqCst),
    ));
    std::thread::sleep(Duration::from_millis(250));
    assert!(hits.load(Ordering::SeqCst) >= 3, "announces while on");
    active.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    let off_at = hits.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        off_at,
        "no announcement while off"
    );
    active.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        hits.load(Ordering::SeqCst) > off_at,
        "announces again when on"
    );
}
