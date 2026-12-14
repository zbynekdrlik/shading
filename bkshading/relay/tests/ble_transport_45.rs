//! shading#45: the relay's Bluetooth LE session against a fake camera on the other side of the
//! `BleLink` trait — the ONLY replaced part. The fake behaves like the live Pocket 4K (shading#45
//! comment 7700327131): a write changes the camera but is NOT echoed; the camera reports its whole
//! state (op 2, one packet per parameter) when asked for a state dump (BlueZ: a re-subscribe).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::ccp::{decode_all, params, Command, Operation, Param, Value};
use bkshading_proto::read::FpsNotSettable;
use bkshading_proto::wire::{NotAppliedReason, OfflineReason, SetRequest};
use bkshading_relay::http::{self, set_error_reason, set_error_status};
use bkshading_relay::transport::ble::{BleLink, BleLinkError, BleSession, BleSink};
use bkshading_relay::transport::ApplyOutcome;

/// The fake body: a lens with its own f-number ladder, and the values it reports.
struct Body {
    ladder: Vec<f64>,
    iris: usize,
    /// The AV the camera reports (differs from the ladder while the iris travels).
    av: f64,
    iso: i32,
    kelvin: i16,
    tint: i16,
    shutter: i32,
    /// Parameters the camera keeps (a write of them changes nothing).
    keeps: BTreeSet<Param>,
    /// How long after a dump request the dump starts, and the pause between its packets.
    delay: Duration,
    gap: Duration,
    /// The camera never sends a dump.
    silent: bool,
    /// The dump request fails (the link is gone by then).
    request_fails: bool,
    fail_writes: bool,
    /// Writes accepted before every later one fails (None = all accepted).
    fail_after: Option<usize>,
    /// The link drops right after the next write.
    drop_on_write: bool,
    /// An iris write first leaves the iris halfway (in AV), landing `travel` later.
    travel: Option<Duration>,
    /// Auto WB moves the white balance only `settle` after the write.
    wb_settle: Option<Duration>,
}

struct FakeCam {
    sink: BleSink,
    body: Arc<Mutex<Body>>,
    written: Mutex<Vec<Vec<u8>>>,
    dumps: AtomicUsize,
}

fn av(f: f64) -> f64 {
    2.0 * f.log2()
}

fn report(p: Param, v: Value) -> Command {
    Command {
        destination: 255,
        param: p,
        operation: Operation::Report,
        value: v,
    }
}

impl Body {
    /// The camera's whole state as its dump sends it (ISO first, as the in-flight test needs).
    fn dump(&self) -> Vec<Command> {
        vec![
            report(params::ISO, Value::I32(vec![self.iso])),
            report(params::APERTURE_FSTOP, Value::Fixed16(vec![self.av])),
            report(
                params::WHITE_BALANCE,
                Value::I16(vec![self.kelvin, self.tint]),
            ),
            report(params::SHUTTER_SPEED, Value::I32(vec![self.shutter])),
            report(
                params::RECORDING_FORMAT,
                Value::I16(vec![25, 0, 3840, 2160, 0]),
            ),
            report(params::FOCUS, Value::Fixed16(vec![0.25])),
        ]
    }

    fn set_iris(body: &Arc<Mutex<Body>>, i: usize) {
        let mut b = body.lock().unwrap();
        let target = av(b.ladder[i]);
        b.iris = i;
        match b.travel {
            None => b.av = target,
            Some(t) => {
                b.av = (b.av + target) / 2.0;
                let body = body.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(t);
                    body.lock().unwrap().av = target;
                });
            }
        }
    }

    /// Applies one written command, like the camera.
    fn apply(body: &Arc<Mutex<Body>>, cmd: &Command) {
        if body.lock().unwrap().keeps.contains(&cmd.param) {
            return;
        }
        match (cmd.param, cmd.operation, &cmd.value) {
            (p, Operation::Assign, Value::Fixed16(v)) if p == params::APERTURE_FSTOP => {
                let want = 2f64.powf(v[0] / 2.0);
                let i = {
                    let b = body.lock().unwrap();
                    b.ladder
                        .iter()
                        .enumerate()
                        .min_by(|a, c| {
                            (a.1 / want)
                                .log2()
                                .abs()
                                .total_cmp(&(c.1 / want).log2().abs())
                        })
                        .unwrap()
                        .0
                };
                Body::set_iris(body, i);
            }
            (p, Operation::Offset, Value::I16(v)) if p == params::APERTURE_ORDINAL => {
                let (cur, n) = {
                    let b = body.lock().unwrap();
                    (b.iris as i64, b.ladder.len() as i64)
                };
                let next = (cur + v[0] as i64).clamp(0, n - 1) as usize;
                if next as i64 != cur {
                    Body::set_iris(body, next);
                }
            }
            (p, Operation::Assign, Value::I32(v)) if p == params::ISO => {
                body.lock().unwrap().iso = v[0]
            }
            (p, Operation::Assign, Value::I32(v)) if p == params::SHUTTER_SPEED => {
                body.lock().unwrap().shutter = v[0]
            }
            (p, Operation::Assign, Value::I16(v)) if p == params::WHITE_BALANCE => {
                let mut b = body.lock().unwrap();
                b.kelvin = v[0];
                if let Some(&t) = v.get(1) {
                    b.tint = t;
                }
            }
            (p, Operation::Assign, _) if p == params::AUTO_WB => {
                let settle = body.lock().unwrap().wb_settle;
                match settle {
                    None => body.lock().unwrap().kelvin = 4800,
                    Some(t) => {
                        let body = body.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(t);
                            body.lock().unwrap().kelvin = 4800;
                        });
                    }
                }
            }
            other => panic!("the fake camera does not model {other:?}"),
        }
    }
}

impl FakeCam {
    fn new(sink: BleSink) -> Arc<Self> {
        let ladder = vec![4.4, 5.2, 5.6, 6.2, 6.7, 7.3, 8.0]; // the live cam5 ladder at 108 mm
        let av0 = av(ladder[2]);
        Arc::new(FakeCam {
            sink,
            body: Arc::new(Mutex::new(Body {
                ladder,
                iris: 2,
                av: av0,
                iso: 1250,
                kelvin: 5600,
                tint: 0,
                shutter: 100,
                keeps: BTreeSet::new(),
                delay: Duration::from_millis(5),
                gap: Duration::from_millis(1),
                silent: false,
                request_fails: false,
                fail_writes: false,
                fail_after: None,
                drop_on_write: false,
                travel: None,
                wb_settle: None,
            })),
            written: Mutex::new(Vec::new()),
            dumps: AtomicUsize::new(0),
        })
    }

    /// The link comes up and the subscribe's state dump arrives.
    fn power_up(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 4K".into()));
        let dump = self.body.lock().unwrap().dump();
        for c in dump {
            self.sink.incoming(&c.encode().unwrap());
        }
    }

    fn written(&self) -> Vec<Command> {
        self.written
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| decode_all(b).into_iter().map(|r| r.unwrap()))
            .collect()
    }

    fn dumps(&self) -> usize {
        self.dumps.load(Ordering::SeqCst)
    }

    /// A state dump, as the BlueZ link's periodic re-subscribe asks for it; waits until it is in.
    fn dump_now(&self) {
        self.request_state().unwrap();
        let wait = {
            let b = self.body.lock().unwrap();
            b.delay + b.gap * 8 + Duration::from_millis(50)
        };
        std::thread::sleep(wait);
    }
}

impl BleLink for FakeCam {
    fn write_control(&self, packet: &[u8]) -> Result<(), BleLinkError> {
        {
            let b = self.body.lock().unwrap();
            let accepted = self.written.lock().unwrap().len();
            if b.fail_writes || b.fail_after.is_some_and(|n| accepted >= n) {
                return Err(BleLinkError::Write("GATT write refused".into()));
            }
        }
        self.written.lock().unwrap().push(packet.to_vec());
        for c in decode_all(packet) {
            Body::apply(&self.body, &c.unwrap());
        }
        if self.body.lock().unwrap().drop_on_write {
            let sink = self.sink.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                sink.disconnected("test: the link dropped");
            });
        }
        // No echo: the camera does not notify a written value (live, comment 7700327131).
        Ok(())
    }

    fn request_state(&self) -> Result<(), BleLinkError> {
        if self.body.lock().unwrap().request_fails {
            return Err(BleLinkError::NotConnected);
        }
        self.dumps.fetch_add(1, Ordering::SeqCst);
        let body = self.body.clone();
        let sink = self.sink.clone();
        std::thread::spawn(move || {
            let (delay, gap, silent) = {
                let b = body.lock().unwrap();
                (b.delay, b.gap, b.silent)
            };
            if silent {
                return;
            }
            std::thread::sleep(delay);
            let dump = body.lock().unwrap().dump();
            for c in dump {
                sink.incoming(&c.encode().unwrap());
                std::thread::sleep(gap);
            }
        });
        Ok(())
    }
}

fn setup() -> (Arc<BleSession>, Arc<FakeCam>) {
    let s = Arc::new(BleSession::new("0.2.20-test").with_readback_wait_ms(400));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    (s, cam)
}

fn online() -> (Arc<BleSession>, Arc<FakeCam>) {
    let (s, cam) = setup();
    cam.power_up();
    (s, cam)
}

fn applied(o: ApplyOutcome) -> (usize, bkshading_proto::wire::RelayState) {
    match o {
        ApplyOutcome::Applied { count, state } => (count, *state),
        ApplyOutcome::Queued => panic!("BLE never queues"),
    }
}

#[test]
fn no_link_is_offline_with_no_camera_link_and_writes_nothing_45() {
    let (s, cam) = setup();
    let st = s.read_state();
    assert!(!st.online);
    assert_eq!(st.offline_reason, Some(OfflineReason::NoCameraLink));
    assert_eq!(s.detect(), None);
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraOffline, None))
    );
    assert_eq!(set_error_status(&err), axum::http::StatusCode::BAD_GATEWAY);
    assert!(cam.written().is_empty());
}

#[test]
fn the_state_dump_is_the_relay_state_45() {
    let (s, _cam) = online();
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.offline_reason, None);
    assert_eq!(st.camera.as_deref(), Some("Pocket Cinema Camera 4K"));
    assert_eq!(s.detect().as_deref(), Some("Pocket Cinema Camera 4K"));
    assert!((st.params.aperture_av.unwrap() - av(5.6)).abs() < 1e-3);
    assert_eq!(st.params.iso, Some(1250));
    assert_eq!(st.params.kelvin, Some(5600));
    assert_eq!(st.params.tint, Some(0));
    assert_eq!(st.params.shutter, Some(100));
    assert_eq!(st.params.fps100, Some(2500));
    assert_eq!(st.params.focus_norm, Some(0.25));
    assert!(st.fps_supported);
    assert!(st.not_applied.is_empty());
    assert!(st.outside_changes.is_empty());
}

#[test]
fn a_write_is_the_packet_and_is_confirmed_by_a_fresh_state_dump_45() {
    let (s, cam) = online();
    assert_eq!(cam.dumps(), 0);
    let t0 = Instant::now();
    let (count, st) = applied(
        s.submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap(),
    );
    // The camera echoes nothing: the relay asked for a state dump and judged the write from it,
    // long before the 400 ms read-back bound.
    assert_eq!(cam.dumps(), 1);
    assert!(
        t0.elapsed() < Duration::from_millis(300),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(count, 2);
    assert_eq!(st.params.iso, Some(800));
    assert_eq!(st.params.shutter, Some(50));
    assert!(st.not_applied.is_empty());
    let w = cam.written();
    assert_eq!(w[0], Command::assign(params::ISO, Value::I32(vec![800])));
    assert_eq!(
        w[1],
        Command::assign(params::SHUTTER_SPEED, Value::I32(vec![50]))
    );
    // The relay's own write is never an outside change.
    assert!(s.read_state().outside_changes.is_empty());
}

#[test]
fn a_value_the_camera_keeps_is_not_applied_camera_kept_value_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().keeps.insert(params::WHITE_BALANCE);
    let (_, st) = applied(
        s.submit(&SetRequest {
            kelvin: Some(3200),
            iso: Some(400),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(st.not_applied, vec!["kelvin".to_string()]);
    assert_eq!(
        st.not_applied_reason.get("kelvin"),
        Some(&NotAppliedReason::CameraKeptValue)
    );
    assert_eq!(st.params.kelvin, Some(5600));
    assert_eq!(st.params.iso, Some(400));
}

#[test]
fn tint_alone_repeats_the_cameras_kelvin_in_one_packet_45() {
    let (s, cam) = online();
    let (_, st) = applied(
        s.submit(&SetRequest {
            tint: Some(-12),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(st.params.tint, Some(-12));
    assert_eq!(st.params.kelvin, Some(5600));
    assert_eq!(
        cam.written(),
        vec![Command::assign(
            params::WHITE_BALANCE,
            Value::I16(vec![5600, -12])
        )]
    );
}

#[test]
fn aperture_plus_minus_walks_the_lenss_own_steps_45() {
    let (s, cam) = online(); // f/5.6 on a 4.4 5.2 5.6 6.2 .. ladder
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert!((st.params.aperture_av.unwrap() - av(6.2)).abs() < 1e-3);
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(-1),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!((st.params.aperture_av.unwrap() - av(5.6)).abs() < 1e-3);
    assert_eq!(
        cam.written(),
        vec![
            Command::offset(params::APERTURE_ORDINAL, Value::I16(vec![1])),
            Command::offset(params::APERTURE_ORDINAL, Value::I16(vec![-1])),
        ]
    );
}

#[test]
fn a_press_at_the_lens_end_is_not_applied_lens_end_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().iris = 0;
    s.submit(&SetRequest {
        aperture_norm: Some(0.0),
        ..Default::default()
    })
    .unwrap();
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(-1),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(st.not_applied, vec!["apertureStep".to_string()]);
    assert_eq!(
        st.not_applied_reason.get("apertureStep"),
        Some(&NotAppliedReason::LensEnd)
    );
}

#[test]
fn an_absolute_aperture_that_lands_on_the_lenss_step_is_applied_45() {
    let (s, _cam) = online();
    // Grid 2.8 .. 22: norm 1.0 = f/22; the lens snaps to its own end, f/8.0.
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_norm: Some(1.0),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!((st.params.aperture_av.unwrap() - av(8.0)).abs() < 1e-3);
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
}

#[test]
fn an_fps_write_is_refused_whole_422_and_nothing_is_written_45() {
    let (s, cam) = online();
    let err = s
        .submit(&SetRequest {
            fps: Some(25),
            iso: Some(800),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.is::<FpsNotSettable>());
    assert_eq!(
        set_error_status(&err),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(cam.written().is_empty());
}

#[test]
fn a_failed_gatt_write_is_camera_not_answering_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().fail_writes = true;
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraNotAnswering, None))
    );
}

#[test]
fn a_change_on_the_camera_body_is_an_outside_change_45() {
    let (s, cam) = online();
    assert!(s.read_state().outside_changes.is_empty()); // the baseline
    cam.body.lock().unwrap().iso = 1000; // turned on the camera body
    cam.dump_now(); // the link's periodic state dump
    let st = s.read_state();
    assert_eq!(st.outside_changes.len(), 1);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("iso", 1250.0, 1000.0));
    assert!(c.age_ms.is_some());
}

#[test]
fn a_dump_after_the_read_back_bound_is_camera_not_answering_then_no_outside_change_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    cam.body.lock().unwrap().delay = Duration::from_millis(700); // past the 400 ms read-back
    let err = s
        .submit(&SetRequest {
            iso: Some(3200),
            ..Default::default()
        })
        .unwrap_err();
    // No state to judge by: never "the camera kept its value" (it did take it).
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraNotAnswering, None))
    );
    std::thread::sleep(Duration::from_millis(600)); // the late dump arrives
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(3200));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_dropped_link_is_offline_and_forgets_the_values_45() {
    let (s, cam) = online();
    assert!(s.read_state().online);
    cam.sink.disconnected("test");
    let st = s.read_state();
    assert!(!st.online);
    assert_eq!(st.params, Default::default());
    assert_eq!(st.offline_reason, Some(OfflineReason::NoCameraLink));
}

#[test]
fn the_http_api_serves_a_ble_camera_like_a_rest_one_45() {
    let (s, _cam) = online();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let port = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, http::router(s)).await.unwrap() });
        port
    });
    let req = |raw: String| -> String {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).unwrap();
        out
    };
    let state = req("GET /api/state HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".into());
    assert!(state.starts_with("HTTP/1.1 200"), "{state}");
    assert!(state.contains("\"iso\":1250"), "{state}");
    let body = r#"{"iso":640}"#;
    let put = req(format!(
        "PUT /api/params HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    assert!(put.starts_with("HTTP/1.1 200"), "{put}");
    assert!(put.contains("\"applied\":1"), "{put}");
    assert!(put.contains("\"iso\":640"), "{put}");
    drop(rt);
}

#[test]
fn a_read_during_the_relays_own_write_is_not_compared_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
                    // ISO is the dump's first packet; the camera keeps Kelvin, so the write waits out its bound.
    {
        let mut b = cam.body.lock().unwrap();
        b.keeps.insert(params::WHITE_BALANCE);
        b.gap = Duration::from_millis(60);
    }
    let s2 = s.clone();
    let w = std::thread::spawn(move || {
        s2.submit(&SetRequest {
            iso: Some(800),
            kelvin: Some(3200),
            ..Default::default()
        })
        .unwrap()
    });
    std::thread::sleep(Duration::from_millis(150));
    let mid = s.read_state();
    assert_eq!(mid.params.iso, Some(800), "the write's ISO already landed");
    assert!(mid.outside_changes.is_empty(), "{:?}", mid.outside_changes);
    w.join().unwrap();
    assert!(s.read_state().outside_changes.is_empty());
}

#[test]
fn an_iris_confirmed_mid_travel_is_not_an_outside_change_when_it_lands_45() {
    let (s, cam) = online(); // f/5.6
    s.read_state(); // the baseline
    cam.body.lock().unwrap().travel = Some(Duration::from_millis(250));
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        })
        .unwrap(),
    );
    // Confirmed on the halfway value (it moved more than the 0.05 f-number tolerance).
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    std::thread::sleep(Duration::from_millis(400)); // the iris lands on f/6.2
    cam.dump_now();
    let st = s.read_state();
    assert!((st.params.aperture_av.unwrap() - av(6.2)).abs() < 1e-3);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn auto_white_balance_settling_after_the_answer_is_not_an_outside_change_45() {
    let (s, cam) = online(); // 5600 K
    s.read_state(); // the baseline
    cam.body.lock().unwrap().wb_settle = Some(Duration::from_millis(200));
    s.submit(&SetRequest {
        auto_wb: Some(true),
        ..Default::default()
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(350)); // the camera settles on 4800 K
    cam.dump_now();
    let st = s.read_state();
    assert_eq!(st.params.kelvin, Some(4800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    assert_eq!(
        cam.written(),
        vec![Command::assign(params::AUTO_WB, Value::void())]
    );
}

#[test]
fn a_write_that_fails_halfway_is_not_an_outside_change_later_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    cam.body.lock().unwrap().fail_after = Some(1); // ISO goes out, the shutter write fails
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraNotAnswering, None))
    );
    cam.dump_now(); // the camera took the ISO
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_link_that_drops_during_a_write_is_camera_offline_45() {
    let (s, cam) = online();
    {
        let mut b = cam.body.lock().unwrap();
        b.drop_on_write = true;
        b.silent = true; // the dump never comes: the link is gone
    }
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraOffline, None))
    );
    assert_eq!(set_error_status(&err), axum::http::StatusCode::BAD_GATEWAY);
}

#[test]
fn a_link_before_the_cameras_first_values_is_not_online_45() {
    let (s, _cam) = setup();
    s.sink().connected(Some("Pocket Cinema Camera 6K".into()));
    let st = s.read_state();
    assert!(!st.online);
    assert_eq!(st.offline_reason, Some(OfflineReason::NoCameraLink));
}

#[test]
fn a_camera_that_sends_no_state_is_camera_not_answering_never_kept_value_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().silent = true;
    let err = s
        .submit(&SetRequest {
            kelvin: Some(3200),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraNotAnswering, None))
    );
    assert_eq!(set_error_status(&err), axum::http::StatusCode::BAD_GATEWAY);
    // The packet went out (the camera may well hold it).
    assert_eq!(cam.written().len(), 1);
}

#[test]
fn a_dump_that_misses_the_travelling_iris_is_asked_again_45() {
    // The real read-back bound (1.5 s): room for a second dump after the first one's quiet gap.
    let s = Arc::new(BleSession::new("0.2.20-test"));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up(); // f/5.6
                    // The iris starts moving only after the first dump (~5-160 ms): the write itself is a no-op
                    // in the fake, and the iris lands 200 ms after the press.
    cam.body
        .lock()
        .unwrap()
        .keeps
        .insert(params::APERTURE_ORDINAL);
    let body = cam.body.clone();
    let lands = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        body.lock().unwrap().av = av(6.2);
    });
    let t0 = Instant::now();
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        })
        .unwrap(),
    );
    lands.join().unwrap();
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert!((st.params.aperture_av.unwrap() - av(6.2)).abs() < 1e-3);
    assert_eq!(cam.dumps(), 2);
    assert!(
        t0.elapsed() < Duration::from_millis(1000),
        "{:?}",
        t0.elapsed()
    );
}

#[test]
fn a_link_gone_before_the_dump_request_is_offline_but_not_nothing_written_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().request_fails = true;
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraOffline, None))
    );
    assert!(
        !err.to_string().contains("nothing written"),
        "the packet went out: {err}"
    );
    assert_eq!(cam.written().len(), 1);
}

#[test]
fn an_unrelated_packet_never_confirms_a_value_the_model_already_held_45() {
    let (s, cam) = online(); // ISO 1250
    cam.body.lock().unwrap().silent = true; // the asked-for dump never comes
    let sink = s.sink();
    let other = std::thread::spawn(move || {
        // The tail of an earlier dump / an unrelated report, arriving after the write.
        std::thread::sleep(Duration::from_millis(30));
        sink.incoming(
            &report(params::FOCUS, Value::Fixed16(vec![0.3]))
                .encode()
                .unwrap(),
        );
    });
    let err = s
        .submit(&SetRequest {
            iso: Some(1250), // what the model already shows
            ..Default::default()
        })
        .unwrap_err();
    other.join().unwrap();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraNotAnswering, None))
    );
}
