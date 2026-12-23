//! shading#14: the service fills each block's `control` status from what its relay answered, so
//! the panel can warn and say what to switch on. Pure `camera_view`, plus the real aggregator
//! polling a relay that is down, too old or reports a reason.

use bkshading::aggregator::{camera_view, Aggregator};
use bkshading::config::ServiceConfig;
use bkshading::preview::store::PreviewStore;
use bkshading_proto::wire::{ControlStatus, OfflineReason, RelayState};

fn config(address: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(&format!(
        "bind = \"127.0.0.1:0\"\n\n[[camera]]\nid = \"cam7\"\nlabel = \"Cam 7\"\ntransport = \"cambox-relay\"\naddress = \"{address}\"\n"
    ))
    .unwrap()
}

fn offline(version: &str, reason: Option<OfflineReason>) -> RelayState {
    RelayState {
        offline_reason: reason,
        ..RelayState::offline(version)
    }
}

#[test]
fn camera_view_derives_the_control_status_14() {
    let cfg = config("127.0.0.1:1");
    let cam = &cfg.cameras[0];
    assert_eq!(
        camera_view(cam, None, false).control,
        ControlStatus::RelayUnreachable
    );
    let mut online = RelayState::offline("0.2.6");
    online.online = true;
    assert_eq!(
        camera_view(cam, Some(online), false).control,
        ControlStatus::Ok
    );
    assert_eq!(
        camera_view(cam, Some(offline("0.1.2", None)), false).control,
        ControlStatus::RelayTooOld
    );
    let v = camera_view(
        cam,
        Some(offline("0.2.6", Some(OfflineReason::RestOff))),
        false,
    );
    assert_eq!(v.control, ControlStatus::RestOff);
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(json["control"], "rest-off", "{json}");
    assert_eq!(json["state"]["offlineReason"], "rest-off", "{json}");
}

/// A one-shot fake relay: answers every `GET /api/state` with `body`.
async fn fake_relay(body: String) -> String {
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

#[tokio::test]
async fn the_aggregator_reports_each_relay_case_14() {
    let previews = PreviewStore::default();
    let agg = Aggregator::new("0.2.6-test").unwrap();

    // The host is on but refuses the relay port: its relay is not running (shading#39; a stopped
    // relay on a running cambox used to read as "the cambox is not online").
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let snap = agg.snapshot(&config(&dead), &previews).await;
    // `control` keeps a value every released panel knows: an open 0.2.16 page drops the WHOLE
    // push on an unknown one. The refusal is its own additive field.
    let json = serde_json::to_value(&snap.cameras[0]).unwrap();
    assert_eq!(json["control"], "relay-unreachable", "{json}");
    assert_eq!(json["relayRefused"], true, "{json}");
    assert!(!snap.cameras[0].reachable);

    // No fresh registration and no fallback: nothing to dial, so still unreachable.
    let snap = agg.snapshot(&config("register:cam7"), &previews).await;
    assert_eq!(snap.cameras[0].control, ControlStatus::RelayUnreachable);
    let json = serde_json::to_value(&snap.cameras[0]).unwrap();
    assert_eq!(json["relayRefused"], false, "{json}");

    // A name that does not resolve says nothing about the box either.
    let snap = agg
        .snapshot(&config("no-such-box.invalid:8771"), &previews)
        .await;
    assert_eq!(snap.cameras[0].control, ControlStatus::RelayUnreachable);
    let json = serde_json::to_value(&snap.cameras[0]).unwrap();
    assert_eq!(json["relayRefused"], false, "{json}");

    // pp-cam4: a 0.1.2 relay (no offlineReason, gphoto2 era) with its camera offline.
    let old = fake_relay(
        r#"{"online":false,"camera":null,"params":{},"caps":null,"fpsSupported":false,"version":"0.1.2"}"#
            .to_string(),
    )
    .await;
    let snap = agg.snapshot(&config(&old), &previews).await;
    assert_eq!(snap.cameras[0].control, ControlStatus::RelayTooOld);

    // A current relay whose camera has Web media manager off.
    let rest_off =
        fake_relay(serde_json::to_string(&offline("0.2.6", Some(OfflineReason::RestOff))).unwrap())
            .await;
    let snap = agg.snapshot(&config(&rest_off), &previews).await;
    assert_eq!(snap.cameras[0].control, ControlStatus::RestOff);

    // A current relay with no camera on USB.
    let no_link = fake_relay(
        serde_json::to_string(&offline("0.2.6", Some(OfflineReason::NoCameraLink))).unwrap(),
    )
    .await;
    let snap = agg.snapshot(&config(&no_link), &previews).await;
    assert_eq!(snap.cameras[0].control, ControlStatus::NoCameraLink);
}

#[test]
fn a_refused_relay_port_is_logged_once_per_change_with_its_address_39() {
    use bkshading::monitor::refusal_transitions;
    let cfg = config("10.77.9.62:8771");
    let mut view = camera_view(&cfg.cameras[0], None, false);
    let mut prev = std::collections::HashSet::new();
    assert!(refusal_transitions(&mut prev, std::slice::from_ref(&view)).is_empty());
    view.relay_refused = true;
    let lines = refusal_transitions(&mut prev, std::slice::from_ref(&view));
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("cam7") && lines[0].contains("10.77.9.62:8771"));
    assert!(refusal_transitions(&mut prev, std::slice::from_ref(&view)).is_empty());
    // Still unreachable (a timeout, or the registration expired and nothing is dialled): the log
    // must not read like a recovery.
    view.relay_refused = false;
    assert_eq!(
        refusal_transitions(&mut prev, std::slice::from_ref(&view)),
        ["relay cam7: refusal no longer observed (still unreachable: timeout or no address to dial)"]
    );
    // Refused again, then it really answers.
    view.relay_refused = true;
    assert_eq!(
        refusal_transitions(&mut prev, std::slice::from_ref(&view)).len(),
        1
    );
    view.relay_refused = false;
    view.reachable = true;
    assert_eq!(
        refusal_transitions(&mut prev, std::slice::from_ref(&view)),
        ["relay cam7 answers again after refusing"]
    );
}

#[test]
fn the_refusal_log_names_the_fresh_registered_address_39() {
    use bkshading_proto::wire::RegistrationView;
    let cfg = config("register:cam7");
    let mut view = camera_view(&cfg.cameras[0], None, false);
    view.relay_refused = true;
    view.registration = Some(RegistrationView {
        relay_id: "cam7".into(),
        address: "10.77.9.165:8771".into(),
        age_s: 5,
        announcing_s: 60,
        fresh: true,
    });
    let lines = bkshading::monitor::refusal_transitions(
        &mut std::collections::HashSet::new(),
        std::slice::from_ref(&view),
    );
    assert!(lines[0].contains("10.77.9.165:8771"), "{lines:?}");
}

#[test]
fn a_refused_poll_older_than_a_write_does_not_mark_the_confirmed_view_refused_39() {
    use bkshading::aggregator::merge_fresher;
    use bkshading_proto::wire::Aggregate;
    use std::time::{Duration, Instant};
    let cfg = config("127.0.0.1:1");
    let mut online = RelayState::offline("0.2.17");
    online.online = true;
    let agg = |v| Aggregate {
        version: "test".into(),
        tls: None,
        off: false,
        view: None,
        cameras: vec![v],
    };
    let current = agg(camera_view(&cfg.cameras[0], Some(online), false));
    let mut refused = camera_view(&cfg.cameras[0], None, false);
    refused.relay_refused = true;
    let polled_from = Instant::now();
    let written = [("cam7".to_string(), polled_from + Duration::from_millis(5))].into();
    let merged = merge_fresher(&current, agg(refused), polled_from, &written);
    assert_eq!(merged.cameras[0].control, ControlStatus::Ok);
    assert!(!merged.cameras[0].relay_refused);
}
