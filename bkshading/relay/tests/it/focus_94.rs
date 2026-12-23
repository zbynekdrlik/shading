//! shading#94: focus for autofocus on the camera's cambox, while the relay runs on the Orange. The
//! zoom and HFR state of a camera that serves no display list (the Pocket 6K). Same real router and
//! session as `focus_74.rs`.

use crate::focus_74::{assist, found, peaking, session, Served, FORMAT, LIST, ZOOM};
use crate::support::{Cam, FakeCamera};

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
