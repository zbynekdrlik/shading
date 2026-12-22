//! shading#45 (owner ROZHODNUTÉ 14.12.2026): pairing the camera by the PIN typed in the panel and
//! switching the Orange between USB and Bluetooth, with the bond and relay.env written inside a
//! rw window of the read-only root. The seams replaced here (`ble_fakes`): the root (a fake mount
//! table, no root needed), the BlueZ radio (a fake camera that shows a PIN), the relay's own link
//! (records pause / resume) and the restart hook. relay.env is a real file in a temp dir.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading_proto::bluetooth::{
    BleCamera, BlePairRequest, BleRefusal, PairingError, PairingPhase, RelayTransport,
    TransportRequest,
};
use bkshading_relay::admin::rootfs::with_rw_root;
use bkshading_relay::admin::rootfs::RootMode;
use bkshading_relay::admin::{
    admin_allowed, cameras_in_range, pair_outcome, AdminTiming, BleAdmin, BleRadio, PairAttempt,
    PairFailure, ScannedDevice,
};

use crate::ble_fakes;
use ble_fakes::*;

#[test]
fn the_web_pin_pairs_the_camera_inside_a_rw_window_with_the_link_paused_45() {
    let r = rig(RelayTransport::Ble);
    let (status, ans) = r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!((status, ans.ok), (202, true));
    wait_phase(&r, PairingPhase::WaitingForPin);
    // The camera shows its PIN while the root is writable and the relay's own link is paused.
    assert_eq!(r.root.now(), Some(RootMode::Rw));
    assert_eq!(
        *r.radio.during.lock().unwrap(),
        vec![(Some(RootMode::Rw), true)]
    );
    assert_eq!(pin(&r, "123 456"), (202, None));
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
    assert_eq!(r.root.now(), Some(RootMode::Ro), "back to read-only");
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"]);
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
    let v = r.admin.view();
    assert_eq!(v.transport, RelayTransport::Ble);
    assert_eq!(v.address.as_deref(), Some(CAM));
    assert!(v.supported);
    assert_eq!(v.pairing.unwrap().address, CAM);
}

#[test]
fn a_pairing_on_usb_does_not_touch_a_link_it_does_not_run_45() {
    let r = rig(RelayTransport::Rest);
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);
    assert!(r.link.events().is_empty());
}

#[test]
fn a_wrong_pin_fails_as_rejected_and_the_root_goes_back_ro_45() {
    let r = rig(RelayTransport::Ble);
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "111111");
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::Rejected))
    );
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
    // A new attempt is allowed after a failure.
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);
}

#[test]
fn no_pin_in_time_is_pin_timeout_45() {
    let r = rig(RelayTransport::Ble);
    let admin = Arc::try_unwrap(r.admin)
        .ok()
        .unwrap()
        .with_timing(AdminTiming {
            pin_timeout: Duration::from_millis(50),
            ..timing()
        });
    let r = Rig {
        admin: Arc::new(admin),
        ..r
    };
    r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::PinTimeout))
    );
    assert_eq!(r.root.now(), Some(RootMode::Ro));
}

#[test]
fn a_root_that_cannot_go_rw_never_pairs_45() {
    let root = Arc::new(FakeRoot {
        mode: Mutex::new(Some(RootMode::Ro)),
        rw_fails: true,
        ..Default::default()
    });
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::RootNotWritable))
    );
    assert_eq!(r.radio.pairs.load(Ordering::SeqCst), 0, "no PIN spent");
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
}

#[test]
fn an_unreadable_root_never_pairs_45() {
    let root = Arc::new(FakeRoot::default()); // mode None = unreadable
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::RootNotWritable))
    );
    assert_eq!(r.radio.pairs.load(Ordering::SeqCst), 0);
    assert!(r.root.calls().is_empty(), "nothing remounted");
}

#[test]
fn a_root_busy_for_a_moment_still_goes_back_ro_45() {
    let root = FakeRoot::ro();
    root.ro_fails.store(2, Ordering::SeqCst);
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.root.calls(), vec!["Rw", "Ro", "Ro", "Ro"]);
}

#[test]
fn a_root_left_rw_is_reported_never_silent_45() {
    let root = FakeRoot::ro();
    root.ro_fails.store(u32::MAX, Ordering::SeqCst);
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    // The camera IS paired (the bond is on disk), and the operator learns the root stayed rw.
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Paired, Some(PairingError::RootLeftRw))
    );
    assert_eq!(r.root.now(), Some(RootMode::Rw));
}

#[test]
fn a_root_already_rw_is_not_remounted_45() {
    let root = Arc::new(FakeRoot {
        mode: Mutex::new(Some(RootMode::Rw)),
        ..Default::default()
    });
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |_| {});
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r), (PairingPhase::Paired, None));
    assert!(r.root.calls().is_empty());
}

#[test]
fn a_bond_not_on_disk_and_a_camera_not_seen_are_named_45() {
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), |c| {
        c.bond_on_disk = false
    });
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::BondNotStored))
    );
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), |c| {
        c.seen = false
    });
    r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::CameraNotFound))
    );
}

#[test]
fn one_action_at_a_time_and_a_pin_only_while_one_is_asked_for_45() {
    let r = rig(RelayTransport::Ble);
    assert_eq!(pin(&r, "123456"), (409, Some(BleRefusal::NotWaitingForPin)));
    r.admin.start_pairing(&BlePairRequest::default());
    wait_phase(&r, PairingPhase::WaitingForPin);
    let (s, a) = r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::Busy)));
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Rest,
        ble_address: None,
    });
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::Busy)));
    assert_eq!(pin(&r, "12345"), (400, Some(BleRefusal::BadPin)));
    assert_eq!(pin(&r, "12a456"), (400, Some(BleRefusal::BadPin)));
    pin(&r, "123456");
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_pairing_needs_an_address_and_bluetooth_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    let (s, a) = r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::NoAddress)));
    let (s, a) = r.admin.start_pairing(&BlePairRequest {
        address: Some("B4:E3:F9:4B:12".into()),
        ..Default::default()
    });
    assert_eq!((s, a.refusal), (400, Some(BleRefusal::BadAddress)));
    // An explicit address works without one configured (lower case taken as upper).
    let (s, _) = r.admin.start_pairing(&BlePairRequest {
        address: Some(CAM.to_ascii_lowercase()),
        ..Default::default()
    });
    assert_eq!(s, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    pin(&r, "123456");
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);

    let none = BleAdmin::new(RelayTransport::Rest, Some(CAM.into()), None, FakeRoot::ro());
    assert!(!none.view().supported);
    let (s, a) = none.start_pairing(&BlePairRequest::default());
    assert_eq!((s, a.refusal), (422, Some(BleRefusal::NotSupported)));
    let (s, a) = none.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert_eq!((s, a.refusal), (422, Some(BleRefusal::NotSupported)));
}

const ENV: &str = "# written by camera-box\nBKSHADING_REGISTER_URL=http://strih.lan:8770/api/relays/register\nBKSHADING_RELAY_ID=cam3-shading\n";

#[test]
fn switching_to_bluetooth_writes_relay_env_in_a_rw_window_and_restarts_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    std::fs::write(&r.env, ENV).unwrap();
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.to_ascii_lowercase()),
    });
    assert_eq!((s, a.ok, a.restarting, a.refusal), (200, true, true, None));
    let text = std::fs::read_to_string(&r.env).unwrap();
    assert_eq!(
        text,
        format!("{ENV}BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS={CAM}\n"),
        "every other line byte for byte"
    );
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"]);
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
}

#[test]
fn switching_back_to_usb_keeps_the_camera_address_45() {
    let r = rig(RelayTransport::Ble);
    std::fs::write(
        &r.env,
        format!("{ENV}BKSHADING_TRANSPORT=ble\nBKSHADING_BLE_ADDRESS={CAM}\n"),
    )
    .unwrap();
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Rest,
        ble_address: None,
    });
    assert_eq!((s, a.restarting), (200, true));
    assert_eq!(
        std::fs::read_to_string(&r.env).unwrap(),
        format!("{ENV}BKSHADING_TRANSPORT=rest\nBKSHADING_BLE_ADDRESS={CAM}\n")
    );
    assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
}

#[test]
fn a_switch_to_what_runs_changes_nothing_45() {
    let r = rig(RelayTransport::Ble);
    std::fs::write(&r.env, ENV).unwrap();
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert_eq!((s, a.ok, a.restarting), (200, true, false));
    assert_eq!(std::fs::read_to_string(&r.env).unwrap(), ENV);
    assert!(r.root.calls().is_empty());
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_switch_without_an_address_takes_the_one_camera_found_or_offers_the_choice_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    let req = TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: None,
    };
    let (s, a) = r.admin.switch_transport(&req);
    assert_eq!((s, a.restarting), (200, true));
    assert!(std::fs::read_to_string(&r.env)
        .unwrap()
        .contains(&format!("BKSHADING_BLE_ADDRESS={CAM}\n")));

    let two = vec![cam(CAM, "Pocket 4K"), cam("AA:BB:CC:DD:EE:FF", "Pocket 6K")];
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |c| {
        c.scan = two.clone()
    });
    let (s, a) = r.admin.switch_transport(&req);
    assert_eq!(
        (s, a.ok, a.refusal, a.cameras.clone(), a.restarting),
        (200, false, Some(BleRefusal::SeveralCameras), two, false)
    );
    assert!(!r.env.exists(), "nothing written");
    assert!(r.root.calls().is_empty());

    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |c| {
        c.scan.clear()
    });
    let (s, a) = r.admin.switch_transport(&req);
    assert_eq!(
        (s, a.ok, a.refusal),
        (200, false, Some(BleRefusal::NoCameraFound))
    );
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_switch_on_a_root_that_cannot_go_rw_writes_nothing_and_stays_45() {
    let root = Arc::new(FakeRoot {
        mode: Mutex::new(Some(RootMode::Ro)),
        rw_fails: true,
        ..Default::default()
    });
    let r = rig_with(RelayTransport::Rest, None, root, |_| {});
    std::fs::write(&r.env, ENV).unwrap();
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert_eq!(
        (s, a.refusal, a.restarting),
        (500, Some(BleRefusal::RootNotWritable), false)
    );
    assert_eq!(std::fs::read_to_string(&r.env).unwrap(), ENV);
    assert_eq!(r.restarts.load(Ordering::SeqCst), 0);
    // A pairing may follow (busy was released).
    assert_eq!(
        r.admin
            .start_pairing(&BlePairRequest {
                address: Some(CAM.into()),
                ..Default::default()
            })
            .0,
        202
    );
}

#[test]
fn a_switch_written_with_the_root_left_rw_restarts_and_says_so_45() {
    let root = FakeRoot::ro();
    root.ro_fails.store(u32::MAX, Ordering::SeqCst);
    let r = rig_with(RelayTransport::Rest, None, root, |_| {});
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert_eq!(
        (s, a.ok, a.refusal, a.restarting),
        (200, true, Some(BleRefusal::RootLeftRw), true)
    );
    assert_eq!(r.restarts.load(Ordering::SeqCst), 1);
}

/// The routes over a real socket: `RelayState.bluetooth` in `/api/state`, the three actions.
#[test]
fn the_http_api_serves_the_bluetooth_controls_45() {
    use bkshading_relay::http;
    use bkshading_relay::transport::ble::BleSession;
    let r = rig(RelayTransport::Ble);
    let session = Arc::new(BleSession::new("0.2.24"));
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
    let st = req("GET", "/api/state", "");
    assert!(st.starts_with("HTTP/1.1 200"), "{st}");
    assert!(
        st.contains(&format!(
            r#""bluetooth":{{"transport":"ble","address":"{CAM}","supported":true,"pairing":null,"customName":null,"advertisedName":null}}"#
        )),
        "{st}"
    );
    let a = req("POST", "/api/ble/pin", r#"{"pin":"123456"}"#);
    assert!(a.starts_with("HTTP/1.1 409"), "{a}");
    assert!(a.contains(r#""refusal":"not-waiting-for-pin""#), "{a}");
    let a = req("POST", "/api/ble/pair", "{}");
    assert!(a.starts_with("HTTP/1.1 202"), "{a}");
    wait_phase(&r, PairingPhase::WaitingForPin);
    let st = req("GET", "/api/state", "");
    assert!(st.contains(r#""phase":"waiting-for-pin""#), "{st}");
    let a = req("POST", "/api/ble/pin", r#"{"pin":"123456"}"#);
    assert!(a.starts_with("HTTP/1.1 202"), "{a}");
    wait_done(&r);
    let st = req("GET", "/api/state", "");
    assert!(st.contains(r#""phase":"paired""#), "{st}");
    let a = req("PUT", "/api/transport", r#"{"transport":"rest"}"#);
    assert!(a.starts_with("HTTP/1.1 200"), "{a}");
    assert!(a.contains(r#""restarting":true"#), "{a}");
    drop(rt);
}

#[test]
fn a_router_without_the_controls_reports_no_bluetooth_45() {
    use bkshading_relay::http;
    use bkshading_relay::transport::ble::BleSession;
    let session = Arc::new(BleSession::new("0.2.24"));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, http::router(session)).await.unwrap() });
        port
    });
    use std::io::{Read, Write};
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.write_all(b"GET /api/state HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    assert!(out.contains(r#""bluetooth":null"#), "{out}");
    drop(rt);
}

/// Review finding 1: a switch that restarts the relay keeps it busy until the exit, so a pairing
/// started in the ~700 ms before it is never killed inside its rw window.
#[test]
fn nothing_starts_after_a_switch_that_restarts_the_relay_45() {
    let r = rig_with(RelayTransport::Rest, None, FakeRoot::ro(), |_| {});
    std::fs::write(&r.env, ENV).unwrap();
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert_eq!((s, a.restarting), (200, true));
    let (s, a) = r.admin.start_pairing(&BlePairRequest {
        address: Some(CAM.into()),
        ..Default::default()
    });
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::Busy)));
    let (s, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Rest,
        ble_address: None,
    });
    assert_eq!((s, a.refusal), (409, Some(BleRefusal::Busy)));
    assert_eq!(r.radio.pairs.load(Ordering::SeqCst), 0);
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"], "one window, the switch's");
}

/// A switch that changes nothing (no restart) leaves the relay free for the next action.
#[test]
fn a_switch_without_a_restart_frees_the_relay_45() {
    let r = rig(RelayTransport::Ble);
    let (_, a) = r.admin.switch_transport(&TransportRequest {
        transport: RelayTransport::Ble,
        ble_address: Some(CAM.into()),
    });
    assert!(!a.restarting);
    let (s, _) = r.admin.start_pairing(&BlePairRequest::default());
    assert_eq!(s, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    assert_eq!(pin(&r, "123456").0, 202);
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);
}

/// Review finding 2: a panic in the radio glue leaves no rw root, no paused link and no relay
/// stuck busy; the pairing reads failed.
#[test]
fn a_panicking_radio_leaves_the_root_ro_the_link_running_and_the_relay_free_45() {
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), |c| {
        c.panics = true
    });
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::Other))
    );
    assert_eq!(r.root.now(), Some(RootMode::Ro));
    assert_eq!(r.root.calls(), vec!["Rw", "Ro"]);
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
    // Free again: a second pairing starts.
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    wait_done(&r);
}

#[test]
fn a_panic_inside_the_rw_window_still_closes_it_45() {
    let root = FakeRoot::ro();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_rw_root(&*root, "test", Duration::from_millis(1), || -> () {
            panic!("inside the window (test)")
        })
    }));
    assert!(
        caught.is_err(),
        "the panic goes on after the window is closed"
    );
    assert_eq!(root.calls(), vec!["Rw", "Ro"]);
    assert_eq!(root.now(), Some(RootMode::Ro));
}

/// Review finding 8: what BlueZ's pairing result means for the panel.
#[test]
fn a_withheld_pin_reads_as_a_timeout_never_as_a_refused_pin_45() {
    assert_eq!(pair_outcome(PairAttempt::Done, false), Ok(()));
    assert_eq!(
        pair_outcome(
            PairAttempt::Failed("org.bluez.Error.AuthenticationCanceled".into()),
            true
        ),
        Err(PairFailure::PinTimeout)
    );
    assert!(matches!(
        pair_outcome(PairAttempt::Failed("org.bluez.Error.AuthenticationFailed".into()), false),
        Err(PairFailure::Rejected(e)) if e.contains("AuthenticationFailed")
    ));
    assert!(matches!(
        pair_outcome(PairAttempt::TimedOut(140), true),
        Err(PairFailure::Other(e)) if e.contains("140 s")
    ));
}

/// Review finding 11: a scan offers only cameras heard now, strongest first.
#[test]
fn a_scan_offers_only_cameras_heard_now_strongest_first_45() {
    let dev = |a: &str, svc: bool, rssi: Option<i16>| ScannedDevice {
        address: a.into(),
        name: format!("n{a}"),
        camera_service: svc,
        rssi,
        connected: false,
        paired: false,
    };
    // Since 0.2.25 a camera also carries its RSSI / paired / connected: compare who and in which
    // order.
    let who = |v: Vec<BleCamera>| -> Vec<(String, String)> {
        v.into_iter().map(|c| (c.address, c.name)).collect()
    };
    let pair = |a: &str| (a.to_string(), format!("n{a}"));
    let got = cameras_in_range(vec![
        dev("A", true, Some(-80)),
        dev("B", true, None),
        dev("C", false, Some(-40)),
        dev("D", true, Some(-55)),
    ]);
    assert_eq!(got[0].rssi, Some(-55));
    assert_eq!(who(got), vec![pair("D"), pair("A")]);
    assert!(cameras_in_range(vec![dev("B", true, None)]).is_empty());
    // A camera BlueZ still holds a link to (after the relay's restart) no longer advertises: it has
    // no RSSI, yet it is the camera right here, offered first.
    let held = ScannedDevice {
        connected: true,
        ..dev("E", true, None)
    };
    let got = cameras_in_range(vec![dev("A", true, Some(-50)), held]);
    assert!(got[0].connected);
    assert_eq!(who(got), vec![pair("E"), pair("A")]);
}

/// Re-review: a PIN sent after the wait ran out (while BlueZ still gives up) is refused, never
/// accepted and dropped.
#[test]
fn a_pin_after_the_wait_ran_out_is_refused_45() {
    let r = rig_with(RelayTransport::Ble, Some(CAM), FakeRoot::ro(), |c| {
        c.after_timeout = Duration::from_millis(300)
    });
    let r = Rig {
        admin: Arc::new(
            BleAdmin::new(
                RelayTransport::Ble,
                Some(CAM.into()),
                Some(r.radio.clone() as Arc<dyn BleRadio>),
                r.root.clone(),
            )
            .with_env_file(&r.env)
            .with_timing(AdminTiming {
                pin_timeout: Duration::from_millis(50),
                ..timing()
            }),
        ),
        ..r
    };
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    wait_phase(&r, PairingPhase::Checking);
    assert_eq!(pin(&r, "123456"), (409, Some(BleRefusal::NotWaitingForPin)));
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::PinTimeout))
    );
}

/// Re-review: a panicking scan does not leave the relay busy for good.
#[test]
fn a_panicking_switch_frees_the_relay_45() {
    let r = rig_with(RelayTransport::Rest, Some(CAM), FakeRoot::ro(), |c| {
        c.scan_panics = true
    });
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        r.admin.switch_transport(&TransportRequest {
            transport: RelayTransport::Ble,
            ble_address: None,
        })
    }));
    assert!(caught.is_err());
    // Free again: a pairing starts.
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    wait_phase(&r, PairingPhase::WaitingForPin);
    assert_eq!(pin(&r, "123456").0, 202);
    assert_eq!(wait_done(&r).0, PairingPhase::Paired);
}

/// Re-review: a panicked pairing whose root stayed rw says so.
#[test]
fn a_panicked_pairing_that_left_the_root_rw_names_it_45() {
    let root = FakeRoot::ro();
    root.ro_fails.store(u32::MAX, Ordering::SeqCst);
    let r = rig_with(RelayTransport::Ble, Some(CAM), root, |c| c.panics = true);
    assert_eq!(r.admin.start_pairing(&BlePairRequest::default()).0, 202);
    assert_eq!(
        wait_done(&r),
        (PairingPhase::Failed, Some(PairingError::RootLeftRw))
    );
    assert_eq!(r.link.events(), vec!["pause", "resume"]);
}

/// Review finding 7: a cambox serves no Bluetooth controls.
#[test]
fn only_a_box_without_camera_box_serves_the_controls_45() {
    let d = env_dir();
    let marker = d.join("camera-box");
    assert!(admin_allowed(&marker));
    std::fs::write(&marker, b"").unwrap();
    assert!(!admin_allowed(&marker));
}
