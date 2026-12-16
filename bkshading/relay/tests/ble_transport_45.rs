//! shading#45: the relay's Bluetooth LE session against a fake camera on the other side of the
//! `BleLink` trait — the ONLY replaced part. The fake behaves like the live Pocket 4K (shading#45
//! comments 7700327131, 7701821769): a write changes the camera but is NOT echoed; the camera
//! reports its whole state (op 2, one packet per parameter) only on a NEW connection, so a state
//! dump is a reconnect (`request_state`: link up again, then the dump); a link BlueZ kept up
//! brings no state at all.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::ccp::{decode_all, params, Command, Operation, Param, Value};
use bkshading_proto::read::FpsNotSettable;
use bkshading_proto::wire::{NotAppliedReason, OfflineReason, SetRequest};
use bkshading_relay::http::{self, set_error_reason, set_error_status};
use bkshading_relay::transport::ble::{BleLink, BleLinkError, BleSession, BleSink, BleTiming};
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
    /// A reconnect brings the link up but the camera sends no dump.
    silent: bool,
    /// A reconnect never comes back (the camera went out of range meanwhile).
    reconnect_hangs: bool,
    fail_writes: bool,
    /// Writes accepted before every later one fails (None = all accepted).
    fail_after: Option<usize>,
    /// Writes accepted before the link is gone (every later one is NotConnected).
    gone_after: Option<usize>,
    /// How long one GATT write takes.
    write_delay: Duration,
    /// A packet carrying one of these parameters waits for [`FakeCam::release_writes`] before it
    /// is accepted. Holds a SET mid-write deterministically (one packet per written value, see
    /// `BleSession`'s write loop), never by a guessed delay.
    hold: Vec<Param>,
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
    /// Dumps whose last packet went out.
    done: Arc<AtomicUsize>,
    /// Set by [`FakeCam::release_writes`]: the writes held by `hold` go on.
    released: (Mutex<bool>, std::sync::Condvar),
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
    /// Lets the writes held by `hold` go on.
    fn release_writes(&self) {
        let (lock, cv) = &self.released;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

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
                reconnect_hangs: false,
                fail_writes: false,
                fail_after: None,
                gone_after: None,
                write_delay: Duration::ZERO,
                hold: Vec::new(),
                travel: None,
                wb_settle: None,
            })),
            written: Mutex::new(Vec::new()),
            dumps: AtomicUsize::new(0),
            done: Arc::new(AtomicUsize::new(0)),
            released: (Mutex::new(false), std::sync::Condvar::new()),
        })
    }

    /// A new connection: the link comes up and the camera's state dump arrives.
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

    /// BlueZ kept the link up across a relay restart: link up, and the camera says nothing.
    fn kept_link(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 4K".into()));
    }

    /// The relay asks for a state dump (a reconnect) and pumps its clock until the dump is in.
    fn dump_now(&self, s: &BleSession) {
        let before = self.done.load(Ordering::SeqCst);
        self.request_state().unwrap();
        pump_until(s, || self.done.load(Ordering::SeqCst) > before);
    }
}

impl BleLink for FakeCam {
    fn write_control(&self, packet: &[u8]) -> Result<(), BleLinkError> {
        {
            let b = self.body.lock().unwrap();
            let accepted = self.written.lock().unwrap().len();
            if b.gone_after.is_some_and(|n| accepted >= n) {
                return Err(BleLinkError::NotConnected);
            }
            if b.fail_writes || b.fail_after.is_some_and(|n| accepted >= n) {
                return Err(BleLinkError::Write("GATT write refused".into()));
            }
        }
        let (delay, held) = {
            let b = self.body.lock().unwrap();
            let held = decode_all(packet)
                .iter()
                .any(|c| c.as_ref().is_ok_and(|c| b.hold.contains(&c.param)));
            (b.write_delay, held)
        };
        if held {
            let (lock, cv) = &self.released;
            let mut go = lock.lock().unwrap();
            while !*go {
                go = cv.wait(go).unwrap();
            }
        }
        std::thread::sleep(delay);
        self.written.lock().unwrap().push(packet.to_vec());
        for c in decode_all(packet) {
            Body::apply(&self.body, &c.unwrap());
        }
        // No echo: the camera does not notify a written value (live, comment 7700327131).
        Ok(())
    }

    /// A reconnect: the new link comes up after `delay`, then the camera dumps its state.
    fn request_state(&self) -> Result<(), BleLinkError> {
        self.dumps.fetch_add(1, Ordering::SeqCst);
        let body = self.body.clone();
        let sink = self.sink.clone();
        let done = self.done.clone();
        std::thread::spawn(move || {
            let (delay, gap, silent, hangs) = {
                let b = body.lock().unwrap();
                (b.delay, b.gap, b.silent, b.reconnect_hangs)
            };
            if hangs {
                return;
            }
            std::thread::sleep(delay);
            sink.connected(Some("Pocket Cinema Camera 4K".into()));
            if silent {
                return;
            }
            let dump = body.lock().unwrap().dump();
            for c in dump {
                sink.incoming(&c.encode().unwrap());
                std::thread::sleep(gap);
            }
            done.fetch_add(1, Ordering::SeqCst);
        });
        Ok(())
    }
}

/// Short timing for the tests: the dump 60 ms after a write burst, no periodic dump unless a test
/// asks for one.
fn timing() -> BleTiming {
    BleTiming {
        after_write: Duration::from_millis(60),
        periodic: Duration::from_secs(60),
        no_state_retry: Duration::from_millis(100),
        dump_quiet: Duration::from_millis(40),
        dump_absent: Duration::from_millis(80),
        min_reconnect_gap: Duration::ZERO,
        refresh_stale: Duration::from_millis(400),
        write_wait: Duration::from_millis(800),
        pending_max: Duration::from_secs(60),
    }
}

/// Runs the session's clock until `done` (bounded at 2 s, then the caller's asserts tell), plus
/// one dump-quiet so the session closes the dump.
fn pump_until(s: &BleSession, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(2);
    while !done() && Instant::now() < end {
        s.maintain();
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(s, Duration::from_millis(60));
}

/// Runs the session's clock until the camera's next state dump is in.
fn confirm(s: &BleSession, cam: &FakeCam) {
    let before = cam.done.load(Ordering::SeqCst);
    pump_until(s, || cam.done.load(Ordering::SeqCst) > before);
}

/// Runs the session's clock (main.rs calls `maintain` every 250 ms) for `d`.
fn pump(s: &BleSession, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        s.maintain();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn setup() -> (Arc<BleSession>, Arc<FakeCam>) {
    let s = Arc::new(BleSession::new("0.2.21-test").with_timing(timing()));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    (s, cam)
}

fn online() -> (Arc<BleSession>, Arc<FakeCam>) {
    let (s, cam) = setup();
    cam.power_up();
    pump(&s, Duration::from_millis(40)); // the dump is complete (quiet)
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
fn a_relay_started_on_a_link_bluez_kept_up_gets_its_state_by_reconnecting_45() {
    let (s, cam) = setup();
    cam.kept_link(); // the old link: no dump
    pump(&s, Duration::from_millis(50));
    let st = s.read_state();
    assert!(!st.online, "no values yet: {st:?}");
    assert_eq!(st.params, Default::default());
    assert_eq!(cam.dumps(), 0, "not before no_state_retry");
    confirm(&s, &cam); // past no_state_retry: reconnect, dump
    assert_eq!(cam.dumps(), 1);
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.params.iso, Some(1250));
}

#[test]
fn a_write_is_the_packet_answered_at_once_then_confirmed_by_a_reconnect_dump_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    let t0 = Instant::now();
    let (count, st) = applied(
        s.submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(cam.dumps(), 0, "the answer does not wait for a dump");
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
    pump(&s, Duration::from_millis(30));
    assert_eq!(cam.dumps(), 0, "not before the burst settled");
    confirm(&s, &cam);
    assert_eq!(cam.dumps(), 1, "one reconnect-dump after the burst");
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_burst_of_writes_gets_one_reconnect_dump_after_it_settles_45() {
    let (s, cam) = online();
    for iso in [400, 500, 640, 800] {
        s.submit(&SetRequest {
            iso: Some(iso),
            ..Default::default()
        })
        .unwrap();
        pump(&s, Duration::from_millis(30)); // < after_write between presses
    }
    assert_eq!(cam.dumps(), 0);
    confirm(&s, &cam);
    assert_eq!(cam.dumps(), 1);
    assert_eq!(s.read_state().params.iso, Some(800));
}

#[test]
fn a_value_the_camera_keeps_shows_at_the_dump_as_a_change_from_the_written_value_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
    cam.body.lock().unwrap().keeps.insert(params::WHITE_BALANCE);
    let (_, st) = applied(
        s.submit(&SetRequest {
            kelvin: Some(3200),
            iso: Some(400),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(st.params.kelvin, Some(3200), "written, unconfirmed");
    assert!(st.not_applied.is_empty());
    confirm(&s, &cam); // the reconnect-dump
    let st = s.read_state();
    assert_eq!(st.params.kelvin, Some(5600));
    assert_eq!(st.params.iso, Some(400));
    assert_eq!(st.outside_changes.len(), 1, "{:?}", st.outside_changes);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("kelvin", 3200.0, 5600.0));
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
fn aperture_plus_minus_walks_the_lenss_own_steps_shown_at_the_dump_45() {
    let (s, cam) = online(); // f/5.6 on a 4.4 5.2 5.6 6.2 .. ladder
    s.read_state(); // the baseline
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        })
        .unwrap(),
    );
    // A step's result is unknown until the camera reports it; nothing is refused.
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert!((st.params.aperture_av.unwrap() - av(5.6)).abs() < 1e-3);
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((st.params.aperture_av.unwrap() - av(6.2)).abs() < 1e-3);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    s.submit(&SetRequest {
        aperture_step: Some(-1),
        ..Default::default()
    })
    .unwrap();
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((st.params.aperture_av.unwrap() - av(5.6)).abs() < 1e-3);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    assert_eq!(
        cam.written(),
        vec![
            Command::offset(params::APERTURE_ORDINAL, Value::I16(vec![1])),
            Command::offset(params::APERTURE_ORDINAL, Value::I16(vec![-1])),
        ]
    );
}

#[test]
fn an_absolute_aperture_lands_on_the_lenss_step_without_an_outside_change_45() {
    let (s, cam) = online();
    s.read_state(); // the baseline
                    // Grid 2.8 .. 22: norm 1.0 = f/22; the lens snaps to its own end, f/8.0.
    let (_, st) = applied(
        s.submit(&SetRequest {
            aperture_norm: Some(1.0),
            ..Default::default()
        })
        .unwrap(),
    );
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert!(
        (st.params.aperture_av.unwrap() - av(22.0)).abs() < 1e-2,
        "as written"
    );
    confirm(&s, &cam);
    let st = s.read_state();
    assert!((st.params.aperture_av.unwrap() - av(8.0)).abs() < 1e-3);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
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
fn a_change_on_the_camera_body_shows_at_the_next_dump_as_an_outside_change_45() {
    let (s, cam) = online();
    assert!(s.read_state().outside_changes.is_empty()); // the baseline
    cam.body.lock().unwrap().iso = 1000; // changed, not pushed
    cam.dump_now(&s);
    let st = s.read_state();
    assert_eq!(st.outside_changes.len(), 1);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("iso", 1250.0, 1000.0));
    assert!(c.age_ms.is_some());
}

#[test]
fn a_periodic_reconnect_dump_rereads_everything_and_keeps_the_panel_online_45() {
    let s = Arc::new(BleSession::new("0.2.21-test").with_timing(BleTiming {
        periodic: Duration::from_millis(100),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    cam.body.lock().unwrap().delay = Duration::from_millis(60);
    let end = Instant::now() + Duration::from_millis(400);
    while Instant::now() < end {
        s.maintain();
        // Online with the last values the whole time, the reconnect included.
        assert!(s.read_state().online);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(cam.dumps() >= 2, "{}", cam.dumps());
}

#[test]
fn a_set_during_a_reconnect_waits_for_the_link_and_its_dump_45() {
    let s = Arc::new(BleSession::new("0.2.21-test").with_timing(BleTiming {
        periodic: Duration::from_millis(50),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(30));
    s.read_state(); // the baseline
    {
        let mut b = cam.body.lock().unwrap();
        b.delay = Duration::from_millis(100);
        b.gap = Duration::from_millis(10);
    }
    let s2 = s.clone();
    let clock = std::thread::spawn(move || pump(&s2, Duration::from_millis(600)));
    while cam.dumps() == 0 {
        std::thread::sleep(Duration::from_millis(2)); // the periodic reconnect started
    }
    let t0 = Instant::now();
    let (_, st) = applied(
        s.submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap(),
    );
    let waited = t0.elapsed();
    // The link came back after ~100 ms and its ~60 ms dump went quiet before the write.
    // Without the wait the write would go out at once (~0 ms).
    assert!(waited >= Duration::from_millis(50), "{waited:?}");
    assert!(waited < Duration::from_millis(800), "{waited:?}");
    assert_eq!(st.params.iso, Some(800));
    clock.join().unwrap();
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_reconnect_that_never_comes_back_is_offline_45() {
    let (s, cam) = online();
    s.submit(&SetRequest {
        iso: Some(800),
        ..Default::default()
    })
    .unwrap();
    cam.body.lock().unwrap().reconnect_hangs = true;
    pump(&s, Duration::from_millis(150)); // the after-write reconnect starts, never returns
    assert_eq!(cam.dumps(), 1);
    assert!(
        s.read_state().online,
        "the last values stay during a reconnect"
    );
    pump(&s, Duration::from_millis(450)); // past refresh_stale
    let st = s.read_state();
    assert!(!st.online);
    assert_eq!(st.offline_reason, Some(OfflineReason::NoCameraLink));
    let err = s
        .submit(&SetRequest {
            iso: Some(400),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraOffline, None))
    );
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
                    // The shutter packet is held until the read below has run: on a loaded runner an 80 ms delay
                    // let it finish first (the read then saw two writes). The SET writes one packet per value,
                    // ISO (1.14) first, then the shutter (1.12 speed or 1.11 angle, whichever the camera reports).
    cam.body.lock().unwrap().hold = vec![params::SHUTTER_SPEED, params::SHUTTER_ANGLE];
    // Released even when an assertion below panics: the writer thread must never stay blocked.
    let _release = ReleaseOnDrop(cam.clone());
    let s2 = s.clone();
    let w = std::thread::spawn(move || {
        s2.submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap()
    });
    while cam.written().is_empty() {
        std::thread::sleep(Duration::from_millis(1)); // ISO written, the shutter write in flight
    }
    let mid = s.read_state();
    let written = cam.written();
    assert_eq!(written.len(), 1, "the read ran while the SET was writing");
    assert_eq!(
        written[0].param,
        params::ISO,
        "the packet that went out is the ISO one"
    );
    assert_eq!(mid.params.iso, Some(800), "the write's ISO already landed");
    assert!(mid.outside_changes.is_empty(), "{:?}", mid.outside_changes);
    cam.release_writes();
    w.join().unwrap();
    assert_eq!(cam.written().len(), 2, "ISO + the held shutter");
    assert!(s.read_state().outside_changes.is_empty());
}

/// Releases the fake's held writes when dropped (a panicking test included).
struct ReleaseOnDrop(Arc<FakeCam>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_writes();
    }
}

#[test]
fn auto_white_balance_settling_is_not_an_outside_change_45() {
    let (s, cam) = online(); // 5600 K
    s.read_state(); // the baseline
    cam.body.lock().unwrap().wb_settle = Some(Duration::from_millis(30));
    s.submit(&SetRequest {
        auto_wb: Some(true),
        ..Default::default()
    })
    .unwrap();
    confirm(&s, &cam); // the camera settled before the reconnect-dump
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
    confirm(&s, &cam); // the reconnect-dump: the camera took the ISO
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(800));
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
}

#[test]
fn a_link_gone_after_part_of_a_write_is_offline_but_not_nothing_written_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().gone_after = Some(1);
    let err = s
        .submit(&SetRequest {
            iso: Some(800),
            shutter: Some(50),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(
        set_error_reason(&err),
        Some((NotAppliedReason::CameraOffline, None))
    );
    assert_eq!(set_error_status(&err), axum::http::StatusCode::BAD_GATEWAY);
    assert!(
        !err.to_string().contains("nothing written"),
        "the ISO went out: {err}"
    );
    assert_eq!(cam.written().len(), 1);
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
fn a_reconnect_with_no_dump_keeps_the_written_values_and_tries_again_45() {
    let (s, cam) = online();
    cam.body.lock().unwrap().silent = true;
    s.submit(&SetRequest {
        kelvin: Some(3200),
        ..Default::default()
    })
    .unwrap();
    pump(&s, Duration::from_millis(450)); // reconnect-dump: link up, no packets
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.params.kelvin, Some(3200), "still written, unconfirmed");
    assert!(st.outside_changes.is_empty());
    assert_eq!(cam.written().len(), 1);
}

/// The service reads the relay every ~2 s, so reads land between a SET and its confirming dump.
#[test]
fn a_read_between_an_aperture_or_auto_wb_write_and_its_dump_is_no_outside_change_45() {
    for req in [
        SetRequest {
            aperture_step: Some(1),
            ..Default::default()
        },
        SetRequest {
            aperture_norm: Some(1.0),
            ..Default::default()
        },
        SetRequest {
            auto_wb: Some(true),
            ..Default::default()
        },
    ] {
        let (s, cam) = online(); // f/5.6, 5600 K
        s.read_state(); // the baseline
        s.submit(&req).unwrap();
        let mid = s.read_state(); // before the dump: the step / auto WB result is not known yet
        assert!(
            mid.outside_changes.is_empty(),
            "{req:?}: {:?}",
            mid.outside_changes
        );
        // A later unrelated write must not re-arm the stale aperture / WB as a baseline either.
        s.submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .unwrap();
        s.read_state();
        confirm(&s, &cam); // the reconnect-dump shows where it landed
        let st = s.read_state();
        assert!(
            st.outside_changes.is_empty(),
            "{req:?}: {:?}",
            st.outside_changes
        );
    }
}

#[test]
fn a_new_link_that_brings_only_battery_packets_is_not_online_and_is_redone_45() {
    let (s, cam) = setup();
    cam.kept_link();
    // The camera's periodic battery packet (9.0) arrives even on a link with no dump.
    s.sink().incoming(
        &report(Param::new(9, 0), Value::I16(vec![7400, 80, 0]))
            .encode()
            .unwrap(),
    );
    let st = s.read_state();
    assert!(!st.online, "no shading value yet: {st:?}");
    confirm(&s, &cam);
    assert!(cam.dumps() >= 1, "redone for a dump");
    let st = s.read_state();
    assert!(st.online);
    assert_eq!(st.params.iso, Some(1250));
}

#[test]
fn the_after_write_reconnect_comes_at_most_once_per_min_gap_45() {
    let s = Arc::new(BleSession::new("0.2.21-test").with_timing(BleTiming {
        min_reconnect_gap: Duration::from_millis(1000),
        ..timing()
    }));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    cam.power_up();
    pump(&s, Duration::from_millis(60));
    let press = |iso| {
        s.submit(&SetRequest {
            iso: Some(iso),
            ..Default::default()
        })
        .unwrap()
    };
    press(400);
    pump_until(&s, || cam.dumps() == 1); // the first burst: its reconnect-dump
    press(500); // a second burst right after
    pump(&s, Duration::from_millis(150)); // past after_write, inside the gap
    assert_eq!(cam.dumps(), 1, "no second reconnect inside the gap");
    pump_until(&s, || cam.dumps() == 2);
    assert_eq!(
        cam.dumps(),
        2,
        "the second burst is confirmed after the gap"
    );
    assert_eq!(s.read_state().params.iso, Some(500));
}
