//! shading#45, the approved connection redesign (owner ROZHODNUTÉ 15.12.2026, mockup
//! `docs/mockups/ble-connection-v1.html`): the panel lists the Blackmagic cameras in range
//! (`POST /api/ble/scan`), connects a paired one at once, pairs an unpaired one and connects it in
//! the same rw window ("Spárovať a pripojiť", `connect: true`), cancels a pairing
//! (`POST /api/ble/cancel`), and names a camera (`PUT /api/ble/name`, a MAC -> name map that
//! survives a reboot). The seams are the shared `ble_fakes`.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_proto::bluetooth::{
    BleCamera, BleNameRequest, BlePairRequest, BleRefusal, PairingError, PairingPhase,
    RelayTransport,
};
use bkshading_relay::admin::rootfs::RootMode;
use bkshading_relay::admin::{decorate_scan, BleAdmin, BleRadio};

use crate::ble_fakes;
use ble_fakes::*;

const OTHER: &str = "7C:9E:BD:00:11:22";

fn seen(address: &str, name: &str, rssi: Option<i16>, paired: bool) -> BleCamera {
    BleCamera {
        address: address.into(),
        name: name.into(),
        rssi,
        paired,
        ..Default::default()
    }
}

fn two_cameras(r: &mut FakeRadio) {
    r.scan = vec![
        seen(OTHER, "Pocket Cinema Camera 6K", Some(-50), false),
        seen(CAM, "Pocket Cinema Camera 4K", Some(-70), true),
    ];
}

fn name(r: &Rig, address: &str, name: &str) -> (u16, Option<BleRefusal>) {
    let (s, a) = r.admin.set_name(&BleNameRequest {
        address: address.into(),
        name: name.into(),
    });
    (s, a.refusal)
}

#[test]
fn a_scan_lists_the_camera_in_use_first_with_signal_pairing_and_names_45() {
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), two_cameras);
    assert_eq!(name(&r, CAM, "cam5"), (200, None));
    let (s, a) = r.admin.scan();
    assert_eq!((s, a.ok), (200, true));
    let got: Vec<_> = a
        .cameras
        .iter()
        .map(|c| {
            (
                c.address.as_str(),
                c.in_use,
                c.paired,
                c.rssi,
                c.custom_name.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (CAM, true, true, Some(-70), Some("cam5")),
            (OTHER, false, false, Some(-50), None),
        ],
        "the camera the relay runs first, the rest in the radio's order"
    );
    // On USB-C no camera is in use, whatever relay.env names.
    let usb = decorate_scan(
        vec![seen(CAM, "x", None, true)],
        RelayTransport::Rest,
        Some(CAM),
        &Default::default(),
    );
    assert!(!usb[0].in_use);
    // A scan never touches the root.
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"], "only the rename's window");
}

#[test]
fn a_scan_while_a_pairing_runs_is_refused_busy_45() {
    let r = rig(RelayTransport::Ble);
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    let (s, a) = r.admin.scan();
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::Busy)));
    r.admin.cancel();
    wait_done(&r);
    assert_eq!(r.admin.scan().0, 200, "free again after the pairing");
}

#[test]
fn pair_and_connect_switches_relay_env_in_the_same_rw_window_and_restarts_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    std::fs::write(
        &r.env,
        "BKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register\n",
    )
    .unwrap();
    let (s, a) = r.admin.start_pairing(&BlePairRequest {
        address: Some(CAM.to_ascii_lowercase()),
        connect: true,
    });
    assert_eq!((s, a.ok), (202, true));
    wait_phase(&r, PairingPhase::WaitingForPin);
    assert_eq!(pin(&r, "123456"), (202, None));
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
    let env = std::fs::read_to_string(&r.env).unwrap();
    assert!(env.contains("BKSHADING_TRANSPORT=ble\n"), "{env}");
    assert!(
        env.contains(&format!("BKSHADING_BLE_ADDRESS={CAM}\n")),
        "{env}"
    );
    assert!(
        env.starts_with("BKSHADING_REGISTER_URL="),
        "other lines kept: {env}"
    );
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"], "ONE rw window for both");
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(
        r.restarts.load(Ordering::SeqCst),
        1,
        "the relay restarts into it"
    );
    // Busy until the exit: nothing may start in the gap.
    assert_eq!(r.admin.scan().1.refusal, Some(BleRefusal::Busy));
}

#[test]
fn pairing_the_camera_already_in_use_does_not_restart_45() {
    let r = rig(RelayTransport::Ble);
    r.admin.start_pairing(&BlePairRequest {
        address: Some(CAM.into()),
        connect: true,
    });
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    assert!(!r.env.exists(), "relay.env untouched");
    assert_eq!(r.admin.scan().0, 200, "not busy");
}

#[test]
fn a_wrong_pin_with_connect_switches_nothing_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    r.admin.start_pairing(&BlePairRequest {
        address: Some(CAM.into()),
        connect: true,
    });
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "654321");
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::Rejected))
    );
    assert!(!r.env.exists());
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
}

#[test]
fn cancel_ends_the_pin_wait_at_once_and_closes_the_window_45() {
    // A long PIN wait: the cancel must not wait it out.
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), |_| {});
    let r = Rig {
        admin: Arc::new(
            BleAdmin::new(
                RelayTransport::Ble,
                Some(CAM.into()),
                Some(r.radio.clone() as Arc<dyn BleRadio>),
                r.root.clone(),
            )
            .with_env_file(&r.env)
            .with_names_file(&r.names)
            .with_timing(bkshading_relay::admin::AdminTiming {
                pin_timeout: Duration::from_secs(60),
                ..timing()
            }),
        ),
        ..r
    };
    r.admin.set_link(r.link.clone());
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    let t0 = Instant::now();
    let (s, a) = r.admin.cancel();
    assert_eq!((s, a.ok), (200, true));
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::Canceled))
    );
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
    // Nothing running: a cancel is a plain ok and a new pairing starts normally.
    assert_eq!(r.admin.cancel().0, 200);
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
}

#[test]
fn a_custom_name_is_written_in_a_rw_window_and_survives_a_restart_45() {
    let r = rig(RelayTransport::Ble);
    assert_eq!(r.admin.view().custom_name, None);
    assert_eq!(name(&r, &CAM.to_ascii_lowercase(), "  cam5 "), (200, None));
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"]);
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.admin.view().custom_name.as_deref(), Some("cam5"));
    let text = std::fs::read_to_string(&r.names).unwrap();
    assert!(text.contains(&format!("\"{CAM}\": \"cam5\"")), "{text}");
    // A new process (a reboot) reads the same name.
    let again = BleAdmin::new(
        RelayTransport::Ble,
        Some(CAM.into()),
        Some(r.radio.clone() as Arc<dyn BleRadio>),
        r.root.clone(),
    )
    .with_names_file(&r.names);
    assert_eq!(again.view().custom_name.as_deref(), Some("cam5"));
    // An empty name removes it.
    assert_eq!(name(&r, CAM, ""), (200, None));
    assert_eq!(r.admin.view().custom_name, None);
    assert!(!std::fs::read_to_string(&r.names).unwrap().contains(CAM));
}

#[test]
fn a_bad_name_or_address_is_refused_untouched_45() {
    let r = rig(RelayTransport::Ble);
    let long = "x".repeat(bkshading_proto::bluetooth::NAME_MAX_CHARS + 1);
    assert_eq!(name(&r, CAM, &long), (400, Some(BleRefusal::BadName)));
    assert_eq!(name(&r, CAM, "cam\u{7}5"), (400, Some(BleRefusal::BadName)));
    assert_eq!(
        name(&r, "B4:E3", "cam5"),
        (400, Some(BleRefusal::BadAddress))
    );
    assert!(r.root.calls().is_empty(), "nothing remounted");
    assert!(!r.names.exists());
    let exact = "y".repeat(bkshading_proto::bluetooth::NAME_MAX_CHARS);
    assert_eq!(name(&r, CAM, &exact), (200, None));
}

#[test]
fn a_name_on_an_unwritable_root_is_refused_and_not_kept_45() {
    let root = Arc::new(FakeRoot {
        mode: std::sync::Mutex::new(Some(RootMode::Ro)),
        rw_fails: true,
        ..Default::default()
    });
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    assert_eq!(
        name(&r, CAM, "cam5"),
        (500, Some(BleRefusal::RootNotWritable))
    );
    assert_eq!(r.admin.view().custom_name, None, "not shown as saved");
}

#[test]
fn the_configured_cameras_advertised_name_is_reported_45() {
    let r = rig(RelayTransport::Ble);
    assert_eq!(r.admin.view().advertised_name, None);
    r.admin.learn_advertised_name();
    assert_eq!(
        r.admin.view().advertised_name.as_deref(),
        Some("Pocket Cinema Camera 4K")
    );
}

#[test]
fn the_routes_scan_name_and_cancel_answer_over_http_45() {
    use bkshading_relay::http;
    use bkshading_relay::transport::ble::BleSession;
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), two_cameras);
    let session = Arc::new(BleSession::new("0.2.25"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let admin = r.admin.clone();
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(l, http::router_with_admin(session, admin))
                .await
                .unwrap()
        });
        port
    });
    let req = |method: &str, path: &str, body: &str| -> String {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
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
        out
    };
    let a = req(
        "PUT",
        "/api/ble/name",
        &format!(r#"{{"address":"{CAM}","name":"cam5"}}"#),
    );
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    let a = req("POST", "/api/ble/scan", "");
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    assert!(
        a.contains(&format!(
            r#"{{"address":"{CAM}","name":"Pocket Cinema Camera 4K","rssi":-70,"paired":true,"connected":false,"inUse":true,"customName":"cam5"}}"#
        )),
        "{a}"
    );
    let st = req("GET", "/api/state", "");
    assert!(st.contains(r#""customName":"cam5""#), "{st}");
    let a = req("POST", "/api/ble/cancel", "");
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    drop(rt);
}

#[test]
fn a_cancel_while_the_code_is_checked_keeps_the_bond_but_never_switches_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |radio| {
        radio.check_delay = Duration::from_millis(400);
    });
    let req = BlePairRequest {
        address: Some(CAM.into()),
        connect: true,
    };
    assert_eq!(r.admin.start_pairing(&req).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    wait_phase(&r, PairingPhase::Checking);
    assert_eq!(r.admin.cancel().0, 200);
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Paired, Some(PairingError::Canceled))
    );
    assert!(
        !r.env.exists(),
        "a canceled pair-and-connect wrote relay.env"
    );
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    // The relay takes actions again.
    assert_eq!(r.admin.scan().0, 200);
}

#[test]
fn paired_but_relay_env_unwritable_says_not_switched_and_never_restarts_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    // relay.env's directory is a file: the write fails.
    let blocker = r.env.parent().unwrap().join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let admin = BleAdmin::new(
        RelayTransport::Rest,
        None,
        Some(r.radio.clone() as Arc<dyn BleRadio>),
        r.root.clone(),
    )
    .with_env_file(blocker.join("relay.env"))
    .with_names_file(&r.names)
    .with_restart({
        let n = r.restarts.clone();
        Arc::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
        })
    })
    .with_timing(timing());
    let r = Rig {
        admin: Arc::new(admin),
        ..r
    };
    let req = BlePairRequest {
        address: Some(CAM.into()),
        connect: true,
    };
    assert_eq!(r.admin.start_pairing(&req).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Paired, Some(PairingError::NotSwitched))
    );
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.admin.scan().0, 200, "busy left set after a failed switch");
}

#[test]
fn a_failed_scan_is_not_no_bluetooth_and_frees_the_relay_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |radio| {
        radio.scan_fails = true;
    });
    let (s, a) = r.admin.scan();
    assert_eq!(
        (s, a.ok, a.refusal),
        (500, false, Some(BleRefusal::ScanFailed))
    );
    assert_eq!(name(&r, CAM, "cam5"), (200, None), "busy left set");
}

#[test]
fn a_panic_inside_the_name_window_frees_the_relay_45() {
    let root = Arc::new(FakeRoot {
        mode: std::sync::Mutex::new(Some(RootMode::Ro)),
        rw_panics: true,
        ..Default::default()
    });
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    let admin = r.admin.clone();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        admin.set_name(&BleNameRequest {
            address: CAM.into(),
            name: "cam5".into(),
        })
    }));
    assert!(caught.is_err(), "the fake root did not panic");
    assert_eq!(r.admin.scan().0, 200, "busy stayed set after the panic");
}

#[test]
fn a_switch_whose_scan_fails_says_scan_failed_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |radio| {
        radio.scan_fails = true;
    });
    let (s, a) = r
        .admin
        .switch_transport(&bkshading_proto::bluetooth::TransportRequest {
            transport: RelayTransport::Ble,
            ble_address: None,
        });
    assert_eq!((s, a.refusal), (500, Some(BleRefusal::ScanFailed)));
    assert!(!r.env.exists());
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_pin_after_a_cancel_is_refused_not_dropped_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |radio| {
        // The fake's PIN wait returns at the cancel; the job ends a moment later.
        radio.after_timeout = Duration::from_millis(300);
    });
    let req = BlePairRequest {
        address: Some(CAM.into()),
        connect: true,
    };
    assert_eq!(r.admin.start_pairing(&req).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    assert_eq!(r.admin.cancel().0, 200);
    assert_eq!(pin(&r, "123456"), (409, Some(BleRefusal::NotWaitingForPin)));
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::Canceled))
    );
}
