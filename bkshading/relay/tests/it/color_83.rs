//! shading#83: the relay reads and writes the camera's colour corrector over REST
//! (`colorCorrection/*`) in a lane of its own, and switches the codec to Blackmagic RAW only when
//! asked. Against the fake camera (the only replaced part).

use crate::support;

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_proto::color::{ColorResource, RawCodecAnswer, RawCodecRefusal, Wheel};
use bkshading_proto::wire::{NotAppliedReason, RelayState, SetRequest};
use bkshading_relay::http::router;
use bkshading_relay::transport::{ApplyOutcome, CameraAddr, CameraLocator, CameraSession};
use serde_json::{json, Value};
use support::{pocket_4k_color, Cam, FakeCamera};

fn session_with_floor(cam: &FakeCamera, floor_ms: u64) -> Arc<CameraSession> {
    Arc::new(
        CameraSession::new(
            CameraLocator::Fixed(CameraAddr {
                host: "127.0.0.1".into(),
                port: cam.addr.port(),
            }),
            "0.2.44-test",
        )
        .with_min_read_interval_ms(floor_ms)
        .with_aperture_readback_delay_ms(0),
    )
}

/// A session whose every `/api/state` is a real read (a 1 ms floor).
fn session(cam: &FakeCamera) -> Arc<CameraSession> {
    session_with_floor(cam, 1)
}

fn read(s: &CameraSession) -> RelayState {
    std::thread::sleep(Duration::from_millis(5));
    s.read_state()
}

fn req(v: Value) -> SetRequest {
    serde_json::from_value(v).unwrap()
}

fn applied(out: ApplyOutcome) -> (usize, RelayState) {
    match out {
        ApplyOutcome::Applied { count, state } => (count, *state),
        ApplyOutcome::Queued => panic!("queued"),
    }
}

fn color_gets(cam: &FakeCamera) -> usize {
    ColorResource::ALL
        .iter()
        .map(|r| cam.gets_of(r.path()))
        .sum()
}

fn color_puts(cam: &FakeCamera) -> Vec<(String, Value)> {
    cam.puts()
        .into_iter()
        .filter(|(p, _)| p.starts_with("/colorCorrection/"))
        .map(|(p, b)| (p, b.unwrap()))
        .collect()
}

#[test]
fn the_state_carries_the_corrector_and_whether_the_codec_lets_it_act() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    let c = read(&s).color.expect("a corrector");
    assert_eq!(c.lift, Some(Wheel::all(0.0)));
    assert_eq!(c.gain, Some(Wheel::all(1.0)));
    assert_eq!(
        (c.hue, c.saturation, c.luma_mix),
        (Some(0.0), Some(1.0), Some(1.0))
    );
    assert_eq!(c.active, Some(false), "ProRes ignores the corrector");
    cam.cam().codec = "BRaw:Q0".into();
    assert_eq!(read(&s).color.unwrap().active, Some(true));
    cam.cam()
        .get_override
        .insert("/system/format".into(), (500, "busy".into()));
    assert_eq!(
        read(&s).color.unwrap().active,
        None,
        "the codec was not read"
    );
}

#[test]
fn a_camera_without_the_corrector_reports_none_and_is_asked_once_per_link() {
    for status in [404, 501] {
        let mut c = Cam::default();
        if status == 501 {
            c.not_implemented = ColorResource::ALL.map(|r| r.path().to_string()).to_vec();
        }
        let cam = FakeCamera::start(c);
        let s = session(&cam);
        assert_eq!(read(&s).color, None, "{status}");
        assert_eq!(color_gets(&cam), 7);
        let st = read(&s);
        assert!(st.online);
        assert_eq!(st.color, None);
        assert_eq!(
            color_gets(&cam),
            7,
            "{status}: not asked again on this link"
        );
    }
}

#[test]
fn a_firmware_with_part_of_the_corrector_reports_that_part() {
    let mut c = pocket_4k_color();
    c.color.remove("lumaContribution");
    c.color.remove("offset");
    let cam = FakeCamera::start(c);
    let s = session(&cam);
    let got = read(&s).color.unwrap();
    assert_eq!((got.offset, got.luma_mix), (None, None));
    assert!(got.lift.is_some());
    cam.clear_seen();
    let (n, _) = applied(s.submit(&req(json!({"color": {"reset": true}}))).unwrap());
    assert_eq!(n, 5, "a reset skips what the camera does not have");
}

#[test]
fn a_wheel_write_puts_the_given_fields_and_reads_only_that_resource_back() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session_with_floor(&cam, 60_000);
    s.read_state();
    cam.clear_seen();
    let (n, st) = applied(
        s.submit(&req(json!({"color": {"lift": {"red": 0.15}}})))
            .unwrap(),
    );
    assert_eq!(n, 1);
    let seen: Vec<_> = cam
        .seen()
        .into_iter()
        .map(|s| (s.method, s.path, s.body))
        .collect();
    assert_eq!(
        seen,
        [
            (
                "PUT".to_string(),
                "/colorCorrection/lift".to_string(),
                Some(json!({"red": 0.15}))
            ),
            ("GET".to_string(), "/colorCorrection/lift".to_string(), None),
        ],
        "no exposure read, no other resource"
    );
    let lift = st.color.unwrap().lift.unwrap();
    assert_eq!((lift.red, lift.green), (0.15, 0.0));
    assert!(st.not_applied.is_empty());
    // The next poll inside the read floor carries it too.
    assert_eq!(s.read_state().color.unwrap().lift.unwrap().red, 0.15);
    assert_eq!(s.read_state().params.iso, Some(400));
}

#[test]
fn a_wheel_write_never_touches_the_codec_and_is_no_outside_change() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    read(&s);
    for i in 1..=5 {
        s.submit(&req(
            json!({"color": {"gain": {"luma": 1.0 + f64::from(i) / 10.0}}}),
        ))
        .unwrap();
        assert!(read(&s).outside_changes.is_empty());
    }
    assert_eq!(cam.cam().codec, "ProRes:Proxy");
    assert!(cam.puts().iter().all(|(p, _)| p == "/colorCorrection/gain"));
    // The detection itself still works.
    cam.cam().iso = 800;
    assert_eq!(read(&s).outside_changes.len(), 1);
}

#[test]
fn a_value_the_camera_kept_is_not_applied_until_the_next_read() {
    let mut c = pocket_4k_color();
    c.color_ignores_writes = true;
    let cam = FakeCamera::start(c);
    let s = session(&cam);
    read(&s);
    let (_, st) = applied(s.submit(&req(json!({"color": {"hue": 0.5}}))).unwrap());
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::CameraKeptValue
    );
    assert_eq!(st.color.unwrap().hue, Some(0.0), "the camera's own value");
    assert!(read(&s).not_applied.is_empty());
}

#[test]
fn a_refused_colour_write_keeps_what_was_written_before_it() {
    let mut c = pocket_4k_color();
    c.refuse
        .insert("/colorCorrection/gamma".into(), (400, "bad".into()));
    let cam = FakeCamera::start(c);
    let s = session_with_floor(&cam, 60_000);
    s.read_state();
    let e = s
        .submit(&req(
            json!({"color": {"lift": {"red": 0.1}, "gamma": {"red": 0.1}}}),
        ))
        .unwrap_err();
    assert!(e.to_string().contains("/colorCorrection/gamma"), "{e}");
    let c = s.read_state().color.unwrap();
    assert_eq!(c.lift.unwrap().red, 0.1);
    assert_eq!(c.gamma.unwrap().red, 0.0);
}

#[test]
fn a_mixed_write_puts_the_params_and_the_colour() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    read(&s);
    let set = json!({"iso": 800, "color": {"saturation": 0.5}});
    let (n, st) = applied(s.submit(&req(set)).unwrap());
    assert_eq!(n, 2);
    assert_eq!(st.params.iso, Some(800));
    assert_eq!(st.color.unwrap().saturation, Some(0.5));
    // The colour half refused: the written ISO is still an applied write.
    cam.cam()
        .refuse
        .insert("/colorCorrection/color".into(), (500, "no".into()));
    let set = json!({"iso": 400, "color": {"saturation": 0.7}});
    let (_, st) = applied(s.submit(&req(set)).unwrap());
    assert_eq!(st.params.iso, Some(400));
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::CameraRefused
    );
}

/// The colour half of a mixed write that gets no answer, or that the camera has no endpoint for,
/// is named: the exposure half alone must not read as "all applied".
#[test]
fn a_mixed_write_names_a_colour_that_got_no_answer_or_has_no_corrector() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session_with_floor(&cam, 60_000);
    s.read_state();
    cam.cam()
        .put_delay
        .insert("/colorCorrection/color".into(), Duration::from_secs(3));
    let set = json!({"iso": 800, "color": {"saturation": 0.5}});
    let (_, st) = applied(s.submit(&req(set.clone())).unwrap());
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(
        st.not_applied_reason["color"],
        NotAppliedReason::CameraNotAnswering
    );
    // The next state is a real read even inside the floor: the wheels do not stay away with it.
    cam.cam().put_delay.clear();
    let st = s.read_state();
    assert!(st.online && st.color.is_some_and(|c| c.active.is_some()));

    let mut none = pocket_4k_color();
    none.color.clear();
    let cam = FakeCamera::start(none);
    let s = session(&cam);
    assert_eq!(read(&s).color, None);
    let (_, st) = applied(s.submit(&req(set)).unwrap());
    assert_eq!(st.not_applied, ["color"]);
    assert_eq!(st.color, None);
}

#[test]
fn an_unanswered_colour_write_does_not_hide_the_corrector_until_the_read_floor() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session_with_floor(&cam, 60_000);
    s.read_state();
    cam.cam()
        .put_delay
        .insert("/colorCorrection/lift".into(), Duration::from_secs(3));
    assert!(s
        .submit(&req(json!({"color": {"lift": {"red": 0.1}}})))
        .is_err());
    cam.cam().put_delay.clear();
    // Another wheel's write is the first exchange on the new link: the whole corrector is there.
    let (_, st) = applied(s.submit(&req(json!({"color": {"hue": 0.2}}))).unwrap());
    let color = st.color.unwrap();
    assert_eq!(color.hue, Some(0.2));
    assert!(color.lift.is_some() && color.gain.is_some() && color.active.is_some());
}

#[test]
fn a_failed_read_back_is_not_a_value_the_camera_kept() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    read(&s);
    cam.cam()
        .get_override
        .insert("/colorCorrection/color".into(), (500, "busy".into()));
    let (n, st) = applied(s.submit(&req(json!({"color": {"hue": 0.5}}))).unwrap());
    assert_eq!(n, 1);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    cam.cam().get_override.clear();
    assert_eq!(read(&s).color.unwrap().hue, Some(0.5));
}

/// Inside the read floor: a write that finds the camera again caches a state without a corrector
/// read, and a value that could not be read back is not the old one until the floor.
#[test]
fn an_unread_corrector_does_not_wait_for_the_read_floor() {
    let lose_and_find = || {
        let cam = FakeCamera::start(pocket_4k_color());
        let s = session_with_floor(&cam, 60_000);
        s.read_state();
        cam.cam()
            .put_delay
            .insert("/video/iso".into(), Duration::from_secs(3));
        assert!(s.submit(&req(json!({"iso": 800}))).is_err());
        cam.cam().put_delay.clear();
        applied(s.submit(&req(json!({"iso": 800}))).unwrap());
        (cam, s)
    };
    let (_cam, s) = lose_and_find();
    assert!(s.read_state().color.is_some_and(|c| c.lift.is_some()));

    // A wheel write as the first exchange of the lane: the whole corrector, not one part of it.
    let (cam, s) = lose_and_find();
    let (_, st) = applied(s.submit(&req(json!({"color": {"hue": 0.2}}))).unwrap());
    let color = st.color.unwrap();
    assert!(color.lift.is_some() && color.hue == Some(0.2));

    cam.cam()
        .get_override
        .insert("/colorCorrection/color".into(), (500, "busy".into()));
    applied(s.submit(&req(json!({"color": {"hue": 0.5}}))).unwrap());
    cam.cam().get_override.clear();
    assert_eq!(s.read_state().color.unwrap().hue, Some(0.5));
    // Read once, then the floor again.
    let gets = color_gets(&cam);
    s.read_state();
    assert_eq!(color_gets(&cam), gets);
}

#[test]
fn a_colour_write_does_not_wait_for_an_exposure_write_in_progress() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session_with_floor(&cam, 60_000);
    s.read_state();
    cam.cam().hold.insert("PUT /video/iso".into());
    let slow = {
        let s = s.clone();
        std::thread::spawn(move || s.submit(&req(json!({"iso": 800}))).map(|_| ()))
    };
    let until = Instant::now() + Duration::from_secs(1);
    while cam.puts().is_empty() {
        assert!(Instant::now() < until, "the ISO write never arrived");
        std::thread::sleep(Duration::from_millis(2));
    }
    let (_, st) = applied(s.submit(&req(json!({"color": {"hue": 0.2}}))).unwrap());
    assert_eq!(st.color.unwrap().hue, Some(0.2));
    assert!(!slow.is_finished(), "the ISO write is still held");
    cam.cam().hold.clear();
    // The held PUT may have run past its own deadline: only the order matters here.
    let _ = slow.join().unwrap();
}

#[test]
fn an_exposure_write_does_not_wait_for_the_corrector_read() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    read(&s);
    cam.clear_seen();
    cam.cam().hold.insert("GET /colorCorrection/lift".into());
    let reader = {
        let s = s.clone();
        std::thread::spawn(move || read(&s))
    };
    let until = Instant::now() + Duration::from_secs(1);
    while cam.gets_of("/colorCorrection/lift") == 0 {
        assert!(Instant::now() < until, "the corrector read never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (_, st) = applied(s.submit(&req(json!({"iso": 800}))).unwrap());
    assert_eq!(st.params.iso, Some(800));
    assert!(!reader.is_finished(), "the corrector read is still held");
    // A camera that stops answering costs one short timeout, not seven, and stays online.
    let st = reader.join().unwrap();
    assert!(st.online);
    assert_eq!(color_gets(&cam), 1);
    assert_eq!(st.color.unwrap().lift, Some(Wheel::all(0.0)), "last value");
    cam.cam().hold.clear();
}

#[test]
fn another_camera_on_the_link_never_shows_the_last_ones_colour() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    assert!(read(&s).color.is_some());
    cam.cam().down = true;
    let st = read(&s);
    assert!(!st.online);
    assert_eq!(st.color, None);
    {
        let mut c = cam.cam();
        c.down = false;
        c.color.clear();
    }
    let st = read(&s);
    assert!(st.online);
    assert_eq!(st.color, None);
}

#[test]
fn the_codec_switch_changes_only_the_codec() {
    let mut c = pocket_4k_color();
    c.frame_rate = "60".into();
    let cam = FakeCamera::start(c);
    let s = session(&cam);
    read(&s);
    cam.clear_seen();
    let a = s.switch_to_raw();
    assert!(a.ok, "{a:?}");
    assert_eq!(a.codec.as_deref(), Some("BRaw:12_1"));
    assert_eq!(a.state.unwrap().color.unwrap().active, Some(true));
    assert_eq!(
        cam.puts(),
        [(
            "/system/format".to_string(),
            Some(json!({
                "codec": "BRaw:12_1",
                "frameRate": "60",
                "recordResolution": {"width": 3840, "height": 2160},
                "sensorResolution": {"width": 4096, "height": 2160}
            }))
        )]
    );
    // Already there: nothing is written again.
    cam.clear_seen();
    let a = s.switch_to_raw();
    assert!(a.ok);
    assert!(cam.puts().is_empty());
}

#[test]
fn a_camera_that_moves_a_value_with_the_codec_is_no_outside_change() {
    let cam = FakeCamera::start(pocket_4k_color());
    let s = session(&cam);
    read(&s);
    cam.cam().hold.insert("PUT /system/format".into());
    let switching = {
        let s = s.clone();
        std::thread::spawn(move || s.switch_to_raw())
    };
    let until = Instant::now() + Duration::from_millis(800);
    while cam.puts().is_empty() {
        assert!(Instant::now() < until, "the format write never arrived");
        std::thread::sleep(Duration::from_millis(1));
    }
    {
        let mut c = cam.cam();
        c.shutter_speed = Some(60);
        c.hold.clear();
    }
    let a = switching.join().unwrap();
    assert!(a.ok, "{a:?}");
    assert_eq!(a.state.unwrap().params.shutter, Some(60));
    assert!(read(&s).outside_changes.is_empty());
}

#[test]
fn the_codec_switch_is_refused_with_its_reason_and_writes_nothing() {
    type Change = fn(&mut Cam);
    let cases: [(RawCodecRefusal, Change); 5] = [
        (RawCodecRefusal::Recording, |c| c.recording = Some(true)),
        (RawCodecRefusal::RecordingUnknown, |c| c.recording = None),
        (RawCodecRefusal::RecordingUnknown, |c| {
            c.get_override
                .insert("/transports/0/record".into(), (200, "{}".into()));
        }),
        (RawCodecRefusal::NoRawCodec, |c| {
            c.codecs = vec!["ProRes:HQ".into(), "ProRes:Proxy".into()]
        }),
        (RawCodecRefusal::CameraRefused, |c| {
            c.get_override
                .insert("/system/format".into(), (500, "busy".into()));
        }),
    ];
    for (want, change) in cases {
        let mut c = pocket_4k_color();
        change(&mut c);
        let cam = FakeCamera::start(c);
        let s = session(&cam);
        let a = s.switch_to_raw();
        assert_eq!((a.ok, a.refusal), (false, Some(want)));
        assert!(cam.puts().is_empty(), "{want:?}");
        assert_eq!(cam.cam().codec, "ProRes:Proxy");
    }
}

#[test]
fn a_camera_that_keeps_or_refuses_the_codec_says_so() {
    let mut c = pocket_4k_color();
    c.codec_sticks = true;
    let cam = FakeCamera::start(c);
    let a = session(&cam).switch_to_raw();
    assert_eq!(a.refusal, Some(RawCodecRefusal::CameraKeptCodec));

    let mut c = pocket_4k_color();
    c.refuse
        .insert("/system/format".into(), (400, "Invalid format".into()));
    let cam = FakeCamera::start(c);
    let a = session(&cam).switch_to_raw();
    assert_eq!(a.refusal, Some(RawCodecRefusal::CameraRefused));

    let mut c = pocket_4k_color();
    c.down = true;
    let cam = FakeCamera::start(c);
    let a = session(&cam).switch_to_raw();
    assert_eq!(a.refusal, Some(RawCodecRefusal::CameraOffline));
}

/// The relay's router on a real port; the runtime lives as long as the value.
struct Served {
    port: u16,
    _rt: tokio::runtime::Runtime,
}

impl Served {
    fn start(s: Arc<CameraSession>) -> Self {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let l = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = l.local_addr().unwrap().port();
        rt.spawn(async move { axum::serve(l, router(s)).await.unwrap() });
        Served { port, _rt: rt }
    }

    /// Status, `x-bkshading-reason`, body (JSON, else the text).
    fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Option<String>, Value) {
        let body = body.to_string();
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
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        let reason = head
            .lines()
            .find_map(|l| l.strip_prefix("x-bkshading-reason: "))
            .map(String::from);
        let body = serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.into()));
        (out[9..12].parse().unwrap(), reason, body)
    }
}

#[test]
fn an_out_of_range_colour_is_422_and_nothing_is_written() {
    let cam = FakeCamera::start(pocket_4k_color());
    let app = Served::start(session(&cam));
    let body = json!({"iso": 800, "color": {"lift": {"red": 0.1}, "gain": {"red": 16.5}}});
    let (status, reason, text) = app.call("PUT", "/api/params", &body);
    assert_eq!(status, 422);
    assert_eq!(reason.as_deref(), Some("not-in-choices"));
    assert!(text.as_str().unwrap().contains("gain.red"), "{text}");
    assert!(cam.puts().is_empty());

    let (status, _, body) = app.call(
        "PUT",
        "/api/params",
        &json!({"color": {"reset": true, "gain": {"red": 2.0}}}),
    );
    assert_eq!(status, 200);
    assert_eq!(body["applied"], 7);
    assert_eq!(body["state"]["color"]["gain"]["red"], 2.0);
    assert_eq!(color_puts(&cam).len(), 7);
}

#[test]
fn the_raw_codec_route_answers_200_with_a_word() {
    let mut c = pocket_4k_color();
    c.recording = Some(true);
    let cam = FakeCamera::start(c);
    let app = Served::start(session(&cam));
    let (status, _, body) = app.call("POST", "/api/color/raw-codec", &json!({}));
    assert_eq!(status, 200);
    assert_eq!(body, json!({"ok": false, "refusal": "recording"}));
    cam.cam().recording = Some(false);
    let (_, _, body) = app.call("POST", "/api/color/raw-codec", &json!({}));
    let a: RawCodecAnswer = serde_json::from_value(body).unwrap();
    assert!(a.ok);
    assert!(a.state.unwrap().online);
}

#[test]
fn a_bluetooth_camera_takes_the_params_and_names_the_colour() {
    use bkshading_relay::transport::color::without_color;
    let ok = |r: &SetRequest| {
        assert_eq!(r.color, None);
        Ok(ApplyOutcome::Applied {
            count: 1,
            state: Box::new(RelayState::offline("t")),
        })
    };
    let (_, st) =
        applied(without_color(&req(json!({"iso": 400, "color": {"hue": 0.1}})), ok).unwrap());
    assert_eq!(st.not_applied, ["color"]);
    let e = without_color(&req(json!({"color": {"hue": 0.1}})), |_| {
        panic!("nothing to write")
    })
    .unwrap_err();
    assert_eq!(bkshading_relay::http::set_error_status(&e), 422);
    // Out of range refuses the whole request here too.
    let set = req(json!({"iso": 400, "color": {"hue": 9}}));
    let e = without_color(&set, |_| panic!("nothing may be written")).unwrap_err();
    assert_eq!(bkshading_relay::http::set_error_status(&e), 422);
}
