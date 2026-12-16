//! shading#45, the live test of relay v0.2.20 (comment 7701821769, cam5 Pocket 4K): the camera
//! behaves differently from what v0.2.20 assumed. This fake models what btmon showed:
//!
//! - the camera sends its whole state (op 2) ONLY on a NEW connection; a re-subscribe on a live
//!   link sends nothing, and BlueZ keeps the link up across a relay restart;
//! - a reconnect takes time (connect + services + subscribe), far longer than a write may wait;
//! - the camera does NOT echo the relay's own writes;
//! - it DOES push a change made by another controller (REST, the menu), op 2, unasked.
//!
//! `BleLink::request_state` = a reconnect (the only way to get a dump).

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::ccp::{decode_all, params, Command, Operation, Param, Value};
use bkshading_proto::wire::SetRequest;
use bkshading_relay::transport::ble::{BleLink, BleLinkError, BleSession, BleSink};
use bkshading_relay::transport::ApplyOutcome;

struct Values {
    iso: i32,
    kelvin: i16,
    tint: i16,
    shutter: i32,
    /// Parameters the camera does not take (a write of them changes nothing).
    keeps: BTreeSet<Param>,
}

struct LiveCam {
    sink: BleSink,
    values: Arc<Mutex<Values>>,
    /// How long a reconnect takes until the dump starts.
    reconnect: Duration,
    reconnects: AtomicUsize,
    written: Mutex<Vec<Command>>,
}

fn report(p: Param, v: Value) -> Command {
    Command {
        destination: 255,
        param: p,
        operation: Operation::Report,
        value: v,
    }
}

fn dump(v: &Values) -> Vec<Command> {
    vec![
        report(params::ISO, Value::I32(vec![v.iso])),
        report(params::APERTURE_FSTOP, Value::Fixed16(vec![4.97])),
        report(params::WHITE_BALANCE, Value::I16(vec![v.kelvin, v.tint])),
        report(params::SHUTTER_SPEED, Value::I32(vec![v.shutter])),
        report(
            params::RECORDING_FORMAT,
            Value::I16(vec![25, 0, 3840, 2160, 0]),
        ),
    ]
}

fn send_dump(sink: &BleSink, values: &Arc<Mutex<Values>>) {
    let packets = dump(&values.lock().unwrap());
    for c in packets {
        sink.incoming(&c.encode().unwrap());
    }
}

impl LiveCam {
    fn new(sink: BleSink, reconnect: Duration) -> Arc<Self> {
        Arc::new(LiveCam {
            sink,
            values: Arc::new(Mutex::new(Values {
                iso: 1250,
                kelvin: 5600,
                tint: 0,
                shutter: 100,
                keeps: BTreeSet::new(),
            })),
            reconnect,
            reconnects: AtomicUsize::new(0),
            written: Mutex::new(Vec::new()),
        })
    }

    /// A NEW connection: link up, then the camera's whole state.
    fn new_connection(&self) {
        self.sink.connected(Some("Pocket Cinema Camera 4K".into()));
        send_dump(&self.sink, &self.values);
    }

    /// Another controller (the camera's REST API, its menu) changes ISO: the camera pushes it.
    fn outside_iso(&self, iso: i32) {
        self.values.lock().unwrap().iso = iso;
        self.sink
            .incoming(&report(params::ISO, Value::I32(vec![iso])).encode().unwrap());
    }

    fn reconnects(&self) -> usize {
        self.reconnects.load(Ordering::SeqCst)
    }
}

impl BleLink for LiveCam {
    fn write_control(&self, packet: &[u8]) -> Result<(), BleLinkError> {
        for c in decode_all(packet) {
            let c = c.unwrap();
            let mut v = self.values.lock().unwrap();
            if !v.keeps.contains(&c.param) {
                match (c.param, &c.value) {
                    (p, Value::I32(x)) if p == params::ISO => v.iso = x[0],
                    (p, Value::I32(x)) if p == params::SHUTTER_SPEED => v.shutter = x[0],
                    (p, Value::I16(x)) if p == params::WHITE_BALANCE => {
                        v.kelvin = x[0];
                        if let Some(&t) = x.get(1) {
                            v.tint = t;
                        }
                    }
                    other => panic!("the live fake does not model {other:?}"),
                }
            }
            self.written.lock().unwrap().push(c);
        }
        // No echo (live, comment 7701821769).
        Ok(())
    }

    /// A reconnect: the link goes down and up again, and only then the camera dumps its state.
    fn request_state(&self) -> Result<(), BleLinkError> {
        self.reconnects.fetch_add(1, Ordering::SeqCst);
        let (sink, values, wait) = (self.sink.clone(), self.values.clone(), self.reconnect);
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            sink.connected(Some("Pocket Cinema Camera 4K".into()));
            send_dump(&sink, &values);
        });
        Ok(())
    }
}

fn state(o: ApplyOutcome) -> bkshading_proto::wire::RelayState {
    match o {
        ApplyOutcome::Applied { state, .. } => *state,
        ApplyOutcome::Queued => panic!("BLE never queues"),
    }
}

#[test]
fn a_set_answers_at_once_with_the_written_values_without_waiting_for_a_dump_45() {
    let s = Arc::new(BleSession::new("0.2.21-test"));
    let cam = LiveCam::new(s.sink(), Duration::from_secs(3));
    s.set_link(cam.clone());
    cam.new_connection();
    let t0 = Instant::now();
    let st = state(
        s.submit(&SetRequest {
            iso: Some(800),
            kelvin: Some(4700),
            ..Default::default()
        })
        .expect("the camera never echoes a write; the SET must not depend on a dump"),
    );
    assert!(
        t0.elapsed() < Duration::from_millis(300),
        "an operator step never waits for a reconnect: {:?}",
        t0.elapsed()
    );
    assert_eq!(st.params.iso, Some(800));
    assert_eq!(st.params.kelvin, Some(4700));
    assert!(st.not_applied.is_empty(), "{:?}", st.not_applied);
    assert!(st.outside_changes.is_empty(), "{:?}", st.outside_changes);
    assert_eq!(
        *cam.written.lock().unwrap(),
        vec![
            Command::assign(params::ISO, Value::I32(vec![800])),
            Command::assign(params::WHITE_BALANCE, Value::I16(vec![4700, 0])),
        ]
    );
    // The relay's own write is never an outside change.
    assert!(s.read_state().outside_changes.is_empty());
}

#[test]
fn a_write_the_camera_did_not_take_shows_at_the_next_dump_as_a_change_from_the_written_value_45() {
    let s = Arc::new(BleSession::new("0.2.21-test"));
    let cam = LiveCam::new(s.sink(), Duration::from_millis(20));
    s.set_link(cam.clone());
    cam.new_connection();
    s.read_state(); // the baseline
    cam.values.lock().unwrap().keeps.insert(params::ISO);
    let before = cam.reconnects();
    let st = state(
        s.submit(&SetRequest {
            iso: Some(800),
            ..Default::default()
        })
        .expect("written; judged at the next dump"),
    );
    assert_eq!(st.params.iso, Some(800), "written, not confirmed yet");
    // The next reconnect-dump shows what the camera really holds.
    cam.request_state().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(cam.reconnects() > before);
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(1250));
    assert_eq!(st.outside_changes.len(), 1, "{:?}", st.outside_changes);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("iso", 800.0, 1250.0));
}

#[test]
fn a_change_by_another_controller_is_pushed_and_is_an_outside_change_45() {
    let s = Arc::new(BleSession::new("0.2.21-test"));
    let cam = LiveCam::new(s.sink(), Duration::from_millis(20));
    s.set_link(cam.clone());
    cam.new_connection();
    assert!(s.read_state().outside_changes.is_empty()); // the baseline
    cam.outside_iso(1000);
    let st = s.read_state();
    assert_eq!(st.params.iso, Some(1000));
    assert_eq!(st.outside_changes.len(), 1);
    let c = &st.outside_changes[0];
    assert_eq!((c.key.as_str(), c.from, c.to), ("iso", 1250.0, 1000.0));
    assert_eq!(cam.reconnects(), 0, "a push needs no dump");
}

/// shading#47: the dump carries 1.15 Display LUT `[selected, enabled]` (live cam5: `01 01`); the
/// relay's state reports it as the display `ble`, and a LUT switched off on the camera's menu
/// (pushed, op 2) shows at the next read.
#[test]
fn the_display_lut_of_the_dump_and_its_pushed_change_reach_the_state_47() {
    use bkshading_proto::lut::{display_enabled, BLE_DISPLAY};
    let s = Arc::new(BleSession::new("0.2.31-test"));
    let cam = LiveCam::new(s.sink(), Duration::from_secs(3));
    s.set_link(cam.clone());
    cam.new_connection();
    assert_eq!(
        s.read_state().lut,
        None,
        "no LUT before the camera reported it"
    );
    let lut = |sel: i8, en: i8| report(params::DISPLAY_LUT, Value::I8(vec![sel, en]));
    s.sink().incoming(&lut(1, 1).encode().unwrap());
    let st = s.read_state();
    let l = st.lut.expect("1.15 reported");
    assert_eq!(display_enabled(&l, BLE_DISPLAY), Some(true));
    assert_eq!(l.selected, Some(1));
    s.sink().incoming(&lut(1, 0).encode().unwrap());
    let l = s.read_state().lut.unwrap();
    assert_eq!(display_enabled(&l, BLE_DISPLAY), Some(false));
}
