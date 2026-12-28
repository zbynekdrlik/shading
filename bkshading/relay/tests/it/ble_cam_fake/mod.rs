//! The fake Bluetooth camera of the BLE session tests (shading#45), shared by
//! `ble_transport_45.rs` and `ble_iris_end_45.rs`: a fake camera on the other side of the
//! `BleLink` trait — the ONLY replaced part. It behaves like the live Pocket 4K (shading#45
//! comments 7700327131, 7701821769): a write changes the camera but is NOT echoed; the camera
//! reports its whole state (op 2, one packet per parameter) only on a NEW connection, so a state
//! dump is a reconnect (`request_state`: link up again, then the dump); a link BlueZ kept up
//! brings no state at all. BlueZ in between refuses a write while another one runs.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::ccp::{decode_all, params, Command, Operation, Param, Value};
use bkshading_relay::transport::ble::{BleLink, BleLinkError, BleSession, BleSink, BleTiming};
use bkshading_relay::transport::ApplyOutcome;

/// The fake body: a lens with its own f-number ladder, and the values it reports.
pub struct Body {
    pub ladder: Vec<f64>,
    pub iris: usize,
    /// The AV the camera reports (differs from the ladder while the iris travels).
    pub av: f64,
    pub iso: i32,
    pub kelvin: i16,
    pub tint: i16,
    pub shutter: i32,
    /// Parameters the camera keeps (a write of them changes nothing).
    pub keeps: BTreeSet<Param>,
    /// How long after a dump request the dump starts, and the pause between its packets.
    pub delay: Duration,
    pub gap: Duration,
    /// A reconnect brings the link up but the camera sends no dump.
    pub silent: bool,
    /// A reconnect never comes back (the camera went out of range meanwhile).
    pub reconnect_hangs: bool,
    pub fail_writes: bool,
    /// Writes accepted before every later one fails (None = all accepted).
    pub fail_after: Option<usize>,
    /// Writes accepted before the link is gone (every later one is NotConnected).
    pub gone_after: Option<usize>,
    /// How long one GATT write takes.
    pub write_delay: Duration,
    /// A packet carrying one of these parameters waits for [`FakeCam::release_writes`] before it
    /// is accepted. Holds a SET mid-write deterministically (one packet per written value, see
    /// `BleSession`'s write loop), never by a guessed delay.
    pub hold: Vec<Param>,
    /// An iris write first leaves the iris halfway (in AV), landing `travel` later.
    pub travel: Option<Duration>,
    /// Auto WB moves the white balance only `settle` after the write.
    pub wb_settle: Option<Duration>,
    /// Packets the camera keeps sending after its dump (live: the dump is followed by more
    /// traffic, so 150 ms of quiet rarely comes): this many repeats of the focus report.
    pub chatter: usize,
    /// Group 8, the colour corrector, in the packets' order. Empty = a camera that reports none of it
    /// (shading#83: whether a Pocket does is not known).
    pub color: BTreeMap<Param, Vec<f64>>,
    /// 10.0 Codec `[basic codec, variant]`, when the camera reports it.
    pub codec: Option<[i8; 2]>,
}

/// The corrector at rest, as a camera that reports all of group 8 has it.
pub fn color_at_rest() -> BTreeMap<Param, Vec<f64>> {
    [
        vec![0.0; 4],
        vec![0.0; 4],
        vec![1.0; 4],
        vec![0.0; 4],
        vec![0.5, 1.0],
        vec![1.0],
        vec![0.0, 1.0],
    ]
    .into_iter()
    .enumerate()
    .map(|(i, v)| (Param::new(8, i as u8), v))
    .collect()
}

pub struct FakeCam {
    pub sink: BleSink,
    pub body: Arc<Mutex<Body>>,
    pub written: Mutex<Vec<Vec<u8>>>,
    pub dumps: AtomicUsize,
    /// Dumps whose last packet went out.
    pub done: Arc<AtomicUsize>,
    /// Set by [`FakeCam::release_writes`]: the writes held by `hold` go on.
    pub released: (Mutex<bool>, std::sync::Condvar),
    /// A GATT write is running.
    pub busy: AtomicBool,
}

pub fn av(f: f64) -> f64 {
    2.0 * f.log2()
}

pub fn report(p: Param, v: Value) -> Command {
    Command {
        destination: 255,
        param: p,
        operation: Operation::Report,
        value: v,
    }
}

impl Body {
    /// The camera's whole state as its dump sends it (ISO first, as the in-flight test needs).
    pub fn dump(&self) -> Vec<Command> {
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
        .into_iter()
        .chain(
            self.color
                .iter()
                .map(|(p, v)| report(*p, Value::Fixed16(v.clone()))),
        )
        .chain(
            self.codec
                .map(|c| report(Param::new(10, 0), Value::I8(c.to_vec()))),
        )
        .chain(std::iter::repeat_n(
            report(params::FOCUS, Value::Fixed16(vec![0.25])),
            self.chatter,
        ))
        .collect()
    }

    pub fn set_iris(body: &Arc<Mutex<Body>>, i: usize) {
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
    pub fn apply(body: &Arc<Mutex<Body>>, cmd: &Command) {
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
            (p, Operation::Assign, Value::Fixed16(v)) if p.category == 8 => {
                let mut b = body.lock().unwrap();
                let have = b.color.get_mut(&p).expect("a part it never reported");
                assert_eq!(have.len(), v.len(), "{p} is written whole");
                have.clone_from(v);
            }
            other => panic!("the fake camera does not model {other:?}"),
        }
    }
}

impl FakeCam {
    /// Lets the writes held by `hold` go on.
    pub fn release_writes(&self) {
        let (lock, cv) = &self.released;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    pub fn new(sink: BleSink) -> Arc<Self> {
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
                chatter: 0,
                color: BTreeMap::new(),
                codec: None,
            })),
            written: Mutex::new(Vec::new()),
            dumps: AtomicUsize::new(0),
            done: Arc::new(AtomicUsize::new(0)),
            released: (Mutex::new(false), std::sync::Condvar::new()),
            busy: AtomicBool::new(false),
        })
    }

    /// A new connection: the link comes up and the camera's state dump arrives.
    pub fn power_up(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 4K".into()));
        let dump = self.body.lock().unwrap().dump();
        for c in dump {
            self.sink.incoming(&c.encode().unwrap());
        }
    }

    pub fn written(&self) -> Vec<Command> {
        self.written
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| decode_all(b).into_iter().map(|r| r.unwrap()))
            .collect()
    }

    pub fn dumps(&self) -> usize {
        self.dumps.load(Ordering::SeqCst)
    }

    /// The camera reports an f-number over the open link, unasked (live cam4 18.12.2026: after an
    /// aperture write it reports 0.2 within 46-225 ms, the first report sometimes still the
    /// f-number from before the move, the landed one after it).
    pub fn report_fnumber(&self, f: f64) {
        self.sink.incoming(
            &report(params::APERTURE_FSTOP, Value::Fixed16(vec![av(f)]))
                .encode()
                .unwrap(),
        );
    }

    /// BlueZ kept the link up across a relay restart: link up, and the camera says nothing.
    pub fn kept_link(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 4K".into()));
    }

    /// The relay asks for a state dump (a reconnect) and pumps its clock until the dump is in.
    pub fn dump_now(&self, s: &BleSession) {
        let before = self.done.load(Ordering::SeqCst);
        self.request_state().unwrap();
        pump_until(s, || self.done.load(Ordering::SeqCst) > before);
    }
}

struct Idle<'a>(&'a AtomicBool);

impl Drop for Idle<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl BleLink for FakeCam {
    fn write_control(&self, packet: &[u8]) -> Result<(), BleLinkError> {
        // BlueZ: org.bluez.Error.InProgress.
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(BleLinkError::Write("In Progress".into()));
        }
        let _done = Idle(&self.busy);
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
pub fn timing() -> BleTiming {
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
        dump_max: Duration::from_millis(300),
        ..BleTiming::default()
    }
}

/// Runs the session's clock until `done` (bounded at 2 s, then the caller's asserts tell), plus
/// one dump-quiet so the session closes the dump.
pub fn pump_until(s: &BleSession, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(2);
    while !done() && Instant::now() < end {
        s.maintain();
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(s, Duration::from_millis(60));
}

/// Runs the session's clock until the camera's next state dump is in.
pub fn confirm(s: &BleSession, cam: &FakeCam) {
    let before = cam.done.load(Ordering::SeqCst);
    pump_until(s, || cam.done.load(Ordering::SeqCst) > before);
}

/// Runs the session's clock (main.rs calls `maintain` every 250 ms) for `d`.
pub fn pump(s: &BleSession, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        s.maintain();
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn setup() -> (Arc<BleSession>, Arc<FakeCam>) {
    let s = Arc::new(BleSession::new("0.2.21-test").with_timing(timing()));
    let cam = FakeCam::new(s.sink());
    s.set_link(cam.clone());
    (s, cam)
}

pub fn online() -> (Arc<BleSession>, Arc<FakeCam>) {
    let (s, cam) = setup();
    cam.power_up();
    pump(&s, Duration::from_millis(40)); // the dump is complete (quiet)
    (s, cam)
}

pub fn applied(o: ApplyOutcome) -> (usize, bkshading_proto::wire::RelayState) {
    match o {
        ApplyOutcome::Applied { count, state } => (count, *state),
        ApplyOutcome::Queued => panic!("BLE never queues"),
    }
}
