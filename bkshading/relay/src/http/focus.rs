//! `PUT` / `GET /api/focus` and `GET /api/focus-assist` (shading#74): focus for autofocus, which
//! runs on the relay's own box, or on the camera's cambox while the relay runs on the Orange
//! (shading#94).
//!
//! Only for loopback and the one address of `BKSHADING_FOCUS_PEER`. The relay's API has no login on
//! the rig LAN, and no other program may move a live camera's focus. Every error answers JSON
//! `{"error": text}`.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};

use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, State};
use axum::response::{IntoResponse, Json, Response};
use bkshading_proto::rig::rig_ipv4;

use super::{error_json, Backend, Shared};
use crate::transport::focus::{valid_focus, FocusError, FocusLane, FocusPut};

/// The peers refused so far (`None` = one without an address), so a client on another machine is
/// one WARN, not one per command.
pub(super) type Refused = Arc<Mutex<HashSet<Option<IpAddr>>>>;

/// How many refused machines are remembered (and named in the journal) per relay run.
const MAX_REFUSED: usize = 64;

/// The largest `PUT /api/focus` body read; a command is ~30 bytes.
const MAX_BODY: usize = 1024;

/// Whether a request's peer may use the focus routes: this box itself, or the one `allowed`
/// address. A request without a peer address may not. An IPv4 client of an IPv6 socket shows as
/// `::ffff:127.0.0.1`, hence the canonical form. Pure.
pub fn may_use_focus(peer: Option<SocketAddr>, allowed: Option<Ipv4Addr>) -> bool {
    peer.is_some_and(|a| {
        let ip = a.ip().to_canonical();
        ip.is_loopback() || allowed.is_some_and(|own| ip == own)
    })
}

/// The address `--focus-peer` / `BKSHADING_FOCUS_PEER` allows, logged once at the start. Not set, or
/// not a rig address (one WARN), it is none: the routes stay this box's own.
pub fn focus_peer(raw: Option<&str>) -> Option<Ipv4Addr> {
    let raw = raw.filter(|r| !r.trim().is_empty())?;
    match rig_ipv4(raw) {
        Ok(ip) => {
            tracing::info!(peer = %ip, "focus requests are also answered for this address");
            Some(ip)
        }
        Err(e) => {
            tracing::warn!(error = %e, "BKSHADING_FOCUS_PEER ignored: focus requests only from this box itself");
            None
        }
    }
}

/// The value of a `PUT /api/focus` body `{"normalised": 0..1}`, or why there is none. Pure.
pub fn parse_focus(body: &[u8]) -> Result<f64, String> {
    let v: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("the body is not JSON: {e}"))?;
    let n = v
        .get("normalised")
        .ok_or("the body has no \"normalised\"")?
        .as_f64()
        .ok_or("\"normalised\" is not a number")?;
    if valid_focus(n) {
        Ok(n)
    } else {
        Err(format!("\"normalised\" {n} is outside 0..1"))
    }
}

/// The HTTP status of a failed focus request. Pure.
pub fn focus_error_status(e: &FocusError) -> u16 {
    match e {
        FocusError::NoCamera | FocusError::Stale { .. } => 503,
        FocusError::Camera(_) => 502,
        FocusError::NotServed(_) => 501,
        FocusError::Internal(_) => 500,
    }
}

/// The lane to use, or `(status, why)`: another machine (403) before anything else, Bluetooth
/// (501), a relay that is switched off (503).
fn lane(
    s: &Shared,
    peer: Option<ConnectInfo<SocketAddr>>,
) -> Result<Arc<FocusLane>, (u16, &'static str)> {
    let peer = peer.map(|ConnectInfo(a)| a);
    if !may_use_focus(peer, s.focus_peer) {
        let mut refused = s
            .focus_refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if refused.len() < MAX_REFUSED && refused.insert(peer.map(|a| a.ip())) {
            tracing::warn!(caller = ?peer, allowed = ?s.focus_peer, "focus request refused: only this box itself and the allowed address may use it");
        }
        return Err((
            403,
            "focus requests are answered only for this box itself and the address in BKSHADING_FOCUS_PEER",
        ));
    }
    let Backend::Rest(session) = &s.backend else {
        return Err((
            501,
            "this relay drives its camera over Bluetooth, where focus is not available",
        ));
    };
    if !s.power.is_on() {
        return Err((503, "the relay is switched off: nothing sent"));
    }
    Ok(session.focus().clone())
}

fn failed(e: &FocusError) -> Response {
    error_json(focus_error_status(e), &e.to_string())
}

pub(super) async fn put_focus(
    State(s): State<Shared>,
    peer: Option<ConnectInfo<SocketAddr>>,
    body: Body,
) -> Response {
    let lane = match lane(&s, peer) {
        Ok(l) => l,
        Err((status, why)) => return error_json(status, why),
    };
    // Read only now: a stranger's body is never buffered.
    let body = match to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => return error_json(422, &format!("the body cannot be read: {e}")),
    };
    let normalised = match parse_focus(&body) {
        Ok(n) => n,
        Err(why) => return error_json(422, &why),
    };
    match lane.put(normalised).await {
        Ok(FocusPut::Sent {
            normalised,
            waited_ms,
            camera_ms,
        }) => Json(serde_json::json!({
            "superseded": false,
            "normalised": normalised,
            "waitedMs": waited_ms,
            "cameraMs": camera_ms,
        }))
        .into_response(),
        Ok(FocusPut::Superseded) => Json(serde_json::json!({ "superseded": true })).into_response(),
        Err(e) => failed(&e),
    }
}

pub(super) async fn get_focus(
    State(s): State<Shared>,
    peer: Option<ConnectInfo<SocketAddr>>,
) -> Response {
    let lane = match lane(&s, peer) {
        Ok(l) => l,
        Err((status, why)) => return error_json(status, why),
    };
    match lane.read().await {
        Ok(r) => Json(serde_json::json!({
            "normalised": r.normalised,
            "cameraMs": r.camera_ms,
        }))
        .into_response(),
        Err(e) => failed(&e),
    }
}

pub(super) async fn get_focus_assist(
    State(s): State<Shared>,
    peer: Option<ConnectInfo<SocketAddr>>,
) -> Response {
    let lane = match lane(&s, peer) {
        Ok(l) => l,
        Err((status, why)) => return error_json(status, why),
    };
    match lane.read_assist().await {
        Ok(a) => Json(serde_json::json!({
            "displays": a.displays,
            "unread": a.unread,
            "focalLength": a.focal_mm,
            "offSpeed": a.off_speed,
        }))
        .into_response(),
        Err(e) => failed(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::RestError;

    #[test]
    fn only_a_loopback_peer_is_this_box_74() {
        for yes in [
            "127.0.0.1:5",
            "127.8.9.1:5",
            "[::1]:5",
            "[::ffff:127.0.0.1]:5",
        ] {
            assert!(may_use_focus(Some(yes.parse().unwrap()), None), "{yes}");
        }
        for no in [
            "10.77.9.5:5",
            "0.0.0.0:5",
            "[::ffff:10.77.9.5]:5",
            "[fe80::1]:5",
        ] {
            assert!(!may_use_focus(Some(no.parse().unwrap()), None), "{no}");
        }
        assert!(!may_use_focus(None, None), "no peer address fails closed");
    }

    #[test]
    fn one_allowed_address_and_no_other_94() {
        let allowed = Some(Ipv4Addr::new(10, 77, 9, 63));
        for yes in ["10.77.9.63:5", "[::ffff:10.77.9.63]:5", "127.0.0.1:5"] {
            assert!(may_use_focus(Some(yes.parse().unwrap()), allowed), "{yes}");
        }
        for no in ["10.77.9.6:5", "10.77.9.64:5", "[::10.77.9.63]:5"] {
            assert!(!may_use_focus(Some(no.parse().unwrap()), allowed), "{no}");
        }
        assert!(!may_use_focus(None, allowed));
    }

    #[test]
    fn the_setting_is_one_rig_address_or_nothing_94() {
        assert_eq!(
            focus_peer(Some(" 10.77.9.63 ")),
            Some(Ipv4Addr::new(10, 77, 9, 63))
        );
        for none in [
            None,
            Some(""),
            Some(" "),
            Some("cam3"),
            Some("10.77.9"),
            Some("10.77.9.63:80"),
            Some("10.77.9.0/24"),
            Some("10.77.9.63,10.77.9.64"),
            Some("0.0.0.0"),
            Some("127.0.0.1"),
            Some("169.254.1.1"),
            Some("::1"),
        ] {
            assert_eq!(focus_peer(none), None, "{none:?}");
        }
    }

    #[test]
    fn the_body_is_one_number_from_0_to_1_74() {
        assert_eq!(parse_focus(br#"{"normalised":0.25}"#), Ok(0.25));
        assert_eq!(parse_focus(br#"{"normalised":0}"#), Ok(0.0));
        assert_eq!(parse_focus(br#"{"normalised":1}"#), Ok(1.0));
        for bad in [
            "",
            "0.5",
            "{}",
            "[0.5]",
            r#"{"normalised":null}"#,
            r#"{"normalised":"0.5"}"#,
            r#"{"normalised":true}"#,
            r#"{"normalised":-0.01}"#,
            r#"{"normalised":1.01}"#,
            r#"{"normalised":1e999}"#,
            r#"{"normalised":NaN}"#,
        ] {
            assert!(parse_focus(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn each_failure_has_its_agreed_status_74() {
        assert_eq!(focus_error_status(&FocusError::NoCamera), 503);
        assert_eq!(
            focus_error_status(&FocusError::Stale { waited_ms: 301 }),
            503
        );
        assert_eq!(focus_error_status(&FocusError::NotServed("x")), 501);
        for e in [
            RestError::Transport("x".into()),
            RestError::Decode("x".into()),
            RestError::Status {
                status: 400,
                body: String::new(),
            },
        ] {
            assert_eq!(focus_error_status(&FocusError::Camera(e)), 502);
        }
    }
}
