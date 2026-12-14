//! shading#45: the relay's Bluetooth LE session against a fake camera on the other side of the
//! `BleLink` trait — the ONLY replaced part. The fake answers each written Camera Control packet
//! the way the protocol says a camera does: it notifies the value it now holds (snapped to its own
//! lens step for the iris), or nothing when it keeps its value.

use std::collections::BTreeSet;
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
    tint: i16,
    /// Parameters the camera keeps (never applies, never notifies).
    keeps: BTreeSet<Param>,
    /// How long after a write the camera notifies.
    delay: Duration,
    fail_writes: bool,
    /// Writes accepted before every later one fails (None = all accepted).
    fail_after: Option<usize>,
    /// The link drops on the next write (after the packet went out).
    drop_on_write: bool,
    /// An iris write first passes the f-number halfway (in AV), then lands `travel` later.
    travel: Option<Duration>,
    /// Auto WB: the camera first sends an unrelated packet, then its new WB `settle` later.
    wb_settle: Option<Duration>,
}

struct FakeCam {
    sink: BleSink,
    body: Arc<Mutex<Body>>,
    written: Mutex<Vec<Vec<u8>>>,
}

fn av(f: f64) -> f64 {
    2.0 * f.log2()
}

fn notify(sink: &BleSink, cmd: Command) {
    sink.incoming(&cmd.encode().unwrap());
}

impl FakeCam {
    fn new(sink: BleSink) -> Arc<Self> {
        Arc::new(FakeCam {
            sink,
            body: Arc::new(Mutex::new(Body {
                // The live cam5 ladder at 108 mm (shading#6).
                ladder: vec![4.4, 5.2, 5.6, 6.2, 6.7, 7.3, 8.0],
                iris: 2,
                tint: 0,
                keeps: BTreeSet::new(),
                delay: Duration::from_millis(5),
                fail_writes: false,
                fail_after: None,
                drop_on_write: false,
                travel: None,
                wb_settle: None,
            })),
            written: Mutex::new(Vec::new()),
        })
    }

    /// The initial payload a camera sends once the link is up.
    fn power_up(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 6K".into()));
        let b = self.body.lock().unwrap();
        let f = b.ladder[b.iris];
        drop(b);
        for c in [
            Command::assign(params::APERTURE_FSTOP, Value::Fixed16(vec![av(f)])),
            Command::assign(params::ISO, Value::I32(vec![1250])),
            Command::assign(params::WHITE_BALANCE, Value::I16(vec![5600, 0])),
            Command::assign(params::SHUTTER_SPEED, Value::I32(vec![100])),
            Command::assign(
                params::RECORDING_FORMAT,
                Value::I16(vec![25, 0, 3840, 2160, 0]),
            ),
            Command::assign(params::FOCUS, Value::Fixed16(vec![0.25])),
        ] {
            notify(&self.sink, c);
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

    /// What the camera notifies for a written command (None = it keeps its value, says nothing).
    fn answer(body: &mut Body, cmd: &Command) -> Option<Command> {
        if body.keeps.contains(&cmd.param) {
            return None;
        }
        match (cmd.param, cmd.operation, &cmd.value) {
            (p, Operation::Assign, Value::Fixed16(v)) if p == params::APERTURE_FSTOP => {
                let want = 2f64.powf(v[0] / 2.0);
                let (i, _) = body
                    .ladder
                    .iter()
                    .enumerate()
                    .min_by(|a, b| {
                        (a.1 / want)
                            .log2()
                            .abs()
                            .total_cmp(&(b.1 / want).log2().abs())
                    })
                    .unwrap();
                body.iris = i;
                Some(Command::assign(
                    params::APERTURE_FSTOP,
                    Value::Fixed16(vec![av(body.ladder[i])]),
                ))
            }
            (p, Operation::Offset, Value::I16(v)) if p == params::APERTURE_ORDINAL => {
                let next = (body.iris as i64 + v[0] as i64).clamp(0, body.ladder.len() as i64 - 1);
                if next as usize == body.iris {
                    return None;
                }
                body.iris = next as usize;
                Some(Command::assign(
                    params::APERTURE_FSTOP,
                    Value::Fixed16(vec![av(body.ladder[body.iris])]),
                ))
            }
            (p, Operation::Assign, Value::I16(v)) if p == params::WHITE_BALANCE => {
                if let Some(&t) = v.get(1) {
                    body.tint = t;
                }
                Some(Command::assign(
                    params::WHITE_BALANCE,
                    Value::I16(vec![v[0], body.tint]),
                ))
            }
            (p, Operation::Assign, _) if p == params::AUTO_WB => Some(Command::assign(
                params::WHITE_BALANCE,
                Value::I16(vec![4800, body.tint]),
            )),
            (_, Operation::Assign, _) => Some(cmd.clone()),
            _ => None,
        }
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
        if self.body.lock().unwrap().drop_on_write {
            let sink = self.sink.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                sink.disconnected("test: the link dropped");
            });
            return Ok(());
        }
        let cmds: Vec<Command> = decode_all(packet).into_iter().map(|r| r.unwrap()).collect();
        let body = self.body.clone();
        let sink = self.sink.clone();
        std::thread::spawn(move || {
            let delay = body.lock().unwrap().delay;
            std::thread::sleep(delay);
            for c in cmds {
                let before = {
                    let b = body.lock().unwrap();
                    b.ladder[b.iris]
                };
                let answer = FakeCam::answer(&mut body.lock().unwrap(), &c);
                let Some(a) = answer else { continue };
                let (travel, wb_settle) = {
                    let b = body.lock().unwrap();
                    (b.travel, b.wb_settle)
                };
                if let (Some(t), true) = (travel, a.param == params::APERTURE_FSTOP) {
                    let Value::Fixed16(v) = &a.value else {
                        unreachable!()
                    };
                    let mid = (av(before) + v[0]) / 2.0;
                    notify(
                        &sink,
                        Command::assign(params::APERTURE_FSTOP, Value::Fixed16(vec![mid])),
                    );
                    std::thread::sleep(t);
                }
                if let (Some(t), true) = (wb_settle, c.param == params::AUTO_WB) {
                    // Something else first (the gimbal's focus), the settled WB later.
                    notify(
                        &sink,
                        Command::assign(params::FOCUS, Value::Fixed16(vec![0.25])),
                    );
                    std::thread::sleep(t);
                }
                notify(&sink, a);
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
fn the_notified_values_are_the_relay_state_45() {
    let (s, _cam) = online();
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.offline_reason, None);
    assert_eq!(st.camera.as_deref(), Some("Pocket Cinema Camera 6K"));
    assert_eq!(s.detect().as_deref(), Some("Pocket Cinema Camera 6K"));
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
fn a_write_is_the_packet_and_is_confirmed_by_the_cameras_notification_45() {
    let (s, cam) = online();
    let t0 = Instant::now();
    let (count, st) = applied(
        s.submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap(),
    );
    // Confirmed by the notifications, long before the 400 ms read-back bound.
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
    notify(
        &cam.sink,
        Command::assign(params::ISO, Value::I32(vec![1000])),
    );
    let st = s.read_state();
    assert_eq!(st.outside_changes.len(), 1);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("iso", 1250.0, 1000.0));
    assert!(c.age_ms.is_some());
}

#[test]
fn a_late_confirmation_of_the_relays_own_write_is_not_an_outside_change_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    cam.body.lock().unwrap().delay = Duration::from_millis(700); // past the 400 ms read-back
    let (_, st) = applied(
        s.submit(&SetRequest {
            iso: Some(3200),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(st.not_applied, vec!["iso".to_string()]);
    std::thread::sleep(Duration::from_millis(600));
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
                    // ISO lands at once; the camera keeps Kelvin, so the write waits out its read-back bound.
    cam.body.lock().unwrap().keeps.insert(params::WHITE_BALANCE);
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
    std::thread::sleep(Duration::from_millis(100)); // the camera confirms the ISO it got
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_link_that_drops_during_a_write_is_camera_offline_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().drop_on_write = true;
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
