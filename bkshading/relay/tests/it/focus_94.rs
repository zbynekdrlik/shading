//! shading#94: focus for autofocus on the camera's cambox, while the relay runs on the Orange. The
//! zoom and HFR state of a camera that serves no display list (the Pocket 6K). Same real router and
//! session as `focus_74.rs`.

use crate::focus_74::{assist, call, found, peaking, session, Served, FORMAT, LIST, ZOOM};
use crate::support::{Cam, FakeCamera};

use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Child, Command, Stdio};

use bkshading_relay::http::RelayApi;
use serde_json::{json, Value};

/// A camera like cam3's Pocket 6K (read 23.12.2026): no display list, a 24 mm lens, HFR off.
fn no_display_list() -> Cam {
    Cam {
        focal_length: Some(24.0),
        ..Cam::default()
    }
}

fn answer(cam: &FakeCamera, path: &str, status: u16, body: &str) {
    cam.cam()
        .get_override
        .insert(path.into(), (status, body.into()));
}

/// Its answer: `"*"` = no display could be read, never "off".
fn unread(focal_length: Value, off_speed: Value) -> (u16, Value) {
    (
        200,
        json!({ "displays": {}, "unread": ["*"], "focalLength": focal_length, "offSpeed": off_speed }),
    )
}

#[test]
fn a_camera_without_a_display_list_still_answers_zoom_and_off_speed_94() {
    let cam = FakeCamera::start(no_display_list());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    assert_eq!(assist(&s), unread(json!(24), json!(false)));
    // Both are read again for every request, the missing list only once.
    cam.cam().focal_length = Some(50.0);
    answer(&cam, FORMAT, 200, r#"{"offSpeedEnabled":true}"#);
    assert_eq!(assist(&s), unread(json!(50), json!(true)));
    assert_eq!((cam.gets_of(LIST), cam.gets_of(ZOOM)), (1, 2));
    // One of the two is enough, whatever the other says.
    for (status, body) in [(404, "no such endpoint"), (500, "busy")] {
        answer(&cam, ZOOM, status, body);
        assert_eq!(assist(&s), unread(Value::Null, json!(true)), "{status}");
    }
    cam.cam().get_override.remove(ZOOM);
    answer(&cam, FORMAT, 404, "no such endpoint");
    assert_eq!(assist(&s), unread(json!(50), Value::Null));
    assert!(cam.puts().is_empty(), "only a read");
}

#[test]
fn only_a_camera_that_serves_none_of_it_is_501_94() {
    let cam = FakeCamera::start(Cam::default());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    answer(&cam, FORMAT, 501, "not implemented");
    for _ in 0..2 {
        let (code, v) = assist(&s);
        assert_eq!(code, 501, "{v}");
    }
    // A failed read is not "not served": nothing is known now, and the answer says so.
    answer(&cam, FORMAT, 500, "busy");
    assert_eq!(assist(&s), unread(Value::Null, Value::Null));
}

#[test]
fn a_list_that_fails_is_an_error_and_is_asked_again_94() {
    let cam = FakeCamera::start(no_display_list());
    let s = Served::start(RelayApi::new(found(&cam, session(&cam))), None);
    answer(&cam, LIST, 500, "busy");
    assert_eq!(assist(&s).0, 502);
    cam.cam().get_override.remove(LIST);
    assert_eq!(assist(&s).0, 200);
    assert_eq!(cam.gets_of(LIST), 2);
}

#[test]
fn a_camera_found_again_is_asked_for_its_display_list_again_94() {
    let cam = FakeCamera::start(no_display_list());
    let session = found(&cam, session(&cam).with_min_read_interval_ms(0));
    let s = Served::start(RelayApi::new(session.clone()), None);
    assert_eq!(assist(&s).1["unread"], json!(["*"]));
    cam.cam().down = true;
    assert!(!session.read_state().online);
    {
        let mut c = cam.cam();
        c.down = false;
        c.displays = peaking().displays;
        c.focus_assist = peaking().focus_assist;
    }
    assert!(session.read_state().online);
    assert_eq!(
        assist(&s).1,
        json!({ "displays": { "Main LCD": true, "HDMI": false }, "unread": [], "focalLength": 24, "offSpeed": false })
    );
}

// ---- the one allowed address ----

/// The status of each of the three focus requests.
fn statuses(s: &Served) -> [u16; 3] {
    [
        s.json("PUT", "/api/focus", r#"{"normalised": 0.5}"#).0,
        s.json("GET", "/api/focus", "").0,
        assist(s).0,
    ]
}

#[test]
fn the_allowed_address_uses_all_three_routes_and_no_other_does_94() {
    let cam = FakeCamera::start(peaking());
    let camera = found(&cam, session(&cam));
    let cambox = Ipv4Addr::new(10, 77, 9, 63);
    let served = |allowed: Option<Ipv4Addr>, client: &str| {
        let client: SocketAddr = client.parse().unwrap();
        let api = RelayApi::new(camera.clone()).with_focus_peer(allowed);
        Served::start(api, Some(client))
    };
    for client in ["10.77.9.64:40000", "[::ffff:10.77.9.64]:40000"] {
        assert_eq!(
            statuses(&served(Some(cambox), client)),
            [403; 3],
            "{client}"
        );
    }
    assert_eq!(statuses(&served(None, "10.77.9.63:40000")), [403; 3]);
    assert!(cam.seen().is_empty(), "{:?}", cam.seen());
    for client in [
        "10.77.9.63:40000",
        "[::ffff:10.77.9.63]:40000",
        "127.0.0.1:40000",
    ] {
        assert_eq!(
            statuses(&served(Some(cambox), client)),
            [200; 3],
            "{client}"
        );
    }
}

#[test]
fn a_header_never_makes_a_client_the_allowed_one_94() {
    let cam = FakeCamera::start(peaking());
    let api = RelayApi::new(found(&cam, session(&cam)))
        .with_focus_peer(Some(Ipv4Addr::new(10, 77, 9, 63)));
    let s = Served::start(api, Some("10.77.9.64:40000".parse().unwrap()));
    for header in ["X-Forwarded-For: 10.77.9.63", "Forwarded: for=127.0.0.1"] {
        // The header rides in the request line's tail: `call` writes the path as it is.
        let path = format!("/api/focus HTTP/1.1\r\n{header}\r\nX-Rest:");
        assert_eq!(s.json("GET", &path, "").0, 403, "{header}");
    }
}

/// The real program, stopped when the test ends.
struct Relay(Child);

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_relay_starts_with_any_setting_and_says_what_it_made_of_it_94() {
    for (value, level, text) in [
        ("cam3", " WARN ", "BKSHADING_FOCUS_PEER ignored"),
        ("10.77.9.63", " INFO ", "also answered for this address"),
    ] {
        // A port nobody listens on now; the camera's is closed too.
        let free = || {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let port = free();
        let mut relay = Relay(
            Command::new(env!("CARGO_BIN_EXE_bkshading-relay"))
                .args(["--bind", &format!("127.0.0.1:{port}")])
                .args(["--camera", &format!("127.0.0.1:{}", free())])
                .args(["--state-file", "/nonexistent/relay-state.json"])
                .env("BKSHADING_FOCUS_PEER", value)
                .env("NO_COLOR", "1")
                .env("RUST_LOG", "info")
                .env_remove("BKSHADING_REGISTER_URL")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut journal = BufReader::new(relay.0.stdout.take().unwrap());
        // It listens before it judges the setting, so the line means it is up. A relay that died
        // ends the journal.
        let line = journal
            .by_ref()
            .lines()
            .map(Result::unwrap)
            .find(|l| l.contains(text))
            .unwrap_or_else(|| panic!("{value}: no such line"));
        assert!(line.contains(level) && line.contains(value), "{line}");
        // Loopback always works: 503 = past the address check, no camera.
        assert_eq!(call(port, "GET", "/api/focus", "").0, 503, "{value}");
    }
}
