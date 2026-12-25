//! The NDI capture glue driven by a fake SDK receiver (shading#3): the order of the lost-link
//! window, the usable check, keep, the copy and the free, with no libndi.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::*;

/// One scripted SDK return: a frame type and, for video, (fourcc, width, height, stride, data).
type Scripted = (c_int, Option<(u32, i32, i32, i32, Vec<u8>)>);

#[derive(Default)]
struct FakeRecv {
    script: VecDeque<Scripted>,
    /// Buffers handed out, kept alive until the fake drops (the SDK owns its buffers too).
    held: Vec<Vec<u8>>,
    log: Vec<&'static str>,
    waits: u32,
    waited: Vec<Duration>,
    /// A receiver exists (between `open` and `close`).
    open: bool,
    /// The next `open` fails (`NDIlib_recv_create_v3` returned null).
    fail_open: bool,
    /// A capture ran with no receiver (the SDK would get a null instance).
    captured_closed: u32,
}

impl NdiRecv for FakeRecv {
    fn capture(&mut self, vf: &mut NDIlibVideoFrameV2RecvT, _timeout_ms: u32) -> c_int {
        self.log.push("capture");
        if !self.open {
            self.captured_closed += 1;
        }
        let (kind, frame) = self.script.pop_front().unwrap_or((FRAME_TYPE_NONE, None));
        if let Some((fourcc, w, h, stride, mut data)) = frame {
            vf.fourcc = fourcc;
            vf.xres = w;
            vf.yres = h;
            vf.line_stride_in_bytes = stride;
            vf.p_data = if data.is_empty() {
                ptr::null_mut()
            } else {
                data.as_mut_ptr()
            };
            self.held.push(data);
        }
        kind
    }

    fn free(&mut self, _vf: &NDIlibVideoFrameV2RecvT) {
        self.log.push("free");
        // The SDK reuses a freed buffer: poison it, so a build that reads after the free
        // produces wrong pixels and fails the test.
        if let Some(buf) = self.held.last_mut() {
            buf.fill(0xEE);
        }
    }

    fn wait(&mut self, d: Duration) {
        self.waits += 1;
        self.waited.push(d);
    }

    fn open(&mut self) -> Result<()> {
        if std::mem::take(&mut self.fail_open) {
            anyhow::bail!("NDIlib_recv_create_v3 returned null");
        }
        assert!(!self.open, "a second receiver created over a live one");
        self.open = true;
        self.log.push("create");
        Ok(())
    }

    fn close(&mut self) {
        if std::mem::replace(&mut self.open, false) {
            self.log.push("destroy");
        }
    }
}

fn state(clock: Arc<AtomicU64>) -> RecvState {
    RecvState::new("CAM1 (usb)", Box::new(move || clock.load(Ordering::SeqCst)))
}

fn clock_at(ms: u64) -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(ms))
}

fn bgra(w: i32, h: i32, stride: i32) -> Option<(u32, i32, i32, i32, Vec<u8>)> {
    let data = (0..(stride * h) as usize).map(|i| i as u8).collect();
    Some((FOURCC_BGRA, w, h, stride, data))
}

fn frees(recv: &FakeRecv) -> usize {
    recv.log.iter().filter(|e| **e == "free").count()
}

#[test]
fn an_unwanted_video_frame_is_freed_once_and_never_built() {
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    let mut st = state(clock_at(0));
    let mut asked = 0;
    let got = capture_frame(&mut recv, &mut st, 100, &mut || {
        asked += 1;
        false
    })
    .expect("no error");
    assert!(got.is_none());
    assert_eq!(asked, 1);
    assert_eq!(recv.log, ["capture", "free"]);
}

#[test]
fn a_kept_padded_frame_is_packed_converted_then_freed() {
    let mut recv = FakeRecv::default();
    // 2x1 BGRA with 4 bytes of row padding: stride 12 for 8 bytes of pixels.
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(2, 1, 12)));
    let mut st = state(clock_at(0));
    let frame = capture_frame(&mut recv, &mut st, 100, &mut || true)
        .expect("no error")
        .expect("a frame");
    assert!(frame.is_valid());
    // BGRA bytes 0..8 = B0 G1 R2 A3 | B4 G5 R6 A7 -> RGB 2,1,0 | 6,5,4.
    assert_eq!(frame.rgb, [2, 1, 0, 6, 5, 4]);
    assert_eq!(
        recv.log,
        ["capture", "free"],
        "copy before the free, freed once"
    );
}

#[test]
fn an_unusable_frame_is_freed_without_asking_keep() {
    let mut recv = FakeRecv::default();
    let nv12 = u32::from_le_bytes(*b"NV12");
    recv.script
        .push_back((FRAME_TYPE_VIDEO, Some((nv12, 4, 2, 4, vec![0; 12]))));
    recv.script
        .push_back((FRAME_TYPE_VIDEO, Some((FOURCC_BGRA, 4, 2, 16, Vec::new()))));
    let mut st = state(clock_at(0));
    for _ in 0..2 {
        let got =
            capture_frame(&mut recv, &mut st, 100, &mut || panic!("keep asked")).expect("no error");
        assert!(got.is_none());
    }
    assert_eq!(frees(&recv), 2);
}

#[test]
fn a_timeout_or_an_event_frees_nothing() {
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_NONE, None));
    recv.script.push_back((100, None));
    let mut st = state(clock_at(0));
    for _ in 0..2 {
        assert!(
            capture_frame(&mut recv, &mut st, 100, &mut || panic!("keep asked"))
                .expect("no error")
                .is_none()
        );
    }
    assert_eq!(frees(&recv), 0);
}

#[test]
fn a_lost_link_waits_then_timeouts_end_it_in_a_rebuild() {
    let mut recv = FakeRecv::default();
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    recv.script.push_back((FRAME_TYPE_ERROR, None));
    assert!(capture_frame(&mut recv, &mut st, 100, &mut || true)
        .expect("first error waits")
        .is_none());
    assert_eq!(recv.waits, 1, "a lost link never spins");
    clock.store(LOST_REBUILD_AFTER_MS - 1, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_NONE, None));
    assert!(capture_frame(&mut recv, &mut st, 100, &mut || true).is_ok());
    clock.store(LOST_REBUILD_AFTER_MS, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_NONE, None));
    assert!(
        capture_frame(&mut recv, &mut st, 100, &mut || true).is_err(),
        "rebuild"
    );
    assert_eq!(frees(&recv), 0);
}

#[test]
fn a_video_frame_closes_the_lost_window() {
    let mut recv = FakeRecv::default();
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    recv.script.push_back((FRAME_TYPE_ERROR, None));
    capture_frame(&mut recv, &mut st, 100, &mut || false).expect("waits");
    clock.store(100, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    capture_frame(&mut recv, &mut st, 100, &mut || false).expect("video");
    clock.store(10 * LOST_REBUILD_AFTER_MS, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_NONE, None));
    assert!(capture_frame(&mut recv, &mut st, 100, &mut || false).is_ok());
}

#[test]
fn an_unusable_video_frame_also_closes_the_lost_window() {
    // Any video frame proves the link is alive, even one the preview cannot use.
    let mut recv = FakeRecv::default();
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    recv.script.push_back((FRAME_TYPE_ERROR, None));
    capture_frame(&mut recv, &mut st, 100, &mut || false).expect("waits");
    clock.store(100, Ordering::SeqCst);
    let nv12 = u32::from_le_bytes(*b"NV12");
    recv.script
        .push_back((FRAME_TYPE_VIDEO, Some((nv12, 4, 2, 4, vec![0; 12]))));
    capture_frame(&mut recv, &mut st, 100, &mut || false).expect("unusable video");
    clock.store(10 * LOST_REBUILD_AFTER_MS, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_NONE, None));
    assert!(capture_frame(&mut recv, &mut st, 100, &mut || false).is_ok());
}

#[test]
fn an_unusable_shape_warns_once_per_source() {
    // The source names here are reserved for this test: WARNED_UNUSABLE is process-global.
    let key = |src: &str| unusable_key(src, 0, 4, 2, 4, true);
    assert_ne!(
        key("TEST-A (gate)"),
        key("TEST-B (gate)"),
        "the source is part of the key"
    );
    assert_ne!(
        key("TEST-A (gate)"),
        unusable_key("TEST-A (gate)", 0, 4, 2, 4, false)
    );
    assert!(first_unusable(key("TEST-A (gate)")));
    assert!(
        !first_unusable(key("TEST-A (gate)")),
        "the same shape again is quiet"
    );
    assert!(
        first_unusable(key("TEST-B (gate)")),
        "another source warns on its own"
    );
}

/// shading#34: the receiver asks the SDK for UYVY (no per-frame BGRX conversion in the SDK).
#[test]
fn the_receiver_requests_uyvy_bgra_34() {
    assert_eq!(
        REQUESTED_COLOR_FORMAT, 1,
        "NDIlib_recv_color_format_UYVY_BGRA"
    );
}

/// shading#34: a captured UYVY frame is converted video-range BT.709 (Y 16 -> 0, Y 235 -> 255),
/// through the same capture glue a real frame takes (padded stride, copy before the free).
#[test]
fn a_kept_uyvy_frame_converts_video_range_34() {
    let mut recv = FakeRecv::default();
    // 2x1 UYVY (4 bytes of pixels) with 4 bytes of row padding: U Y0 V Y1 = black, white.
    let data = vec![128, 16, 128, 235, 9, 9, 9, 9];
    recv.script
        .push_back((FRAME_TYPE_VIDEO, Some((FOURCC_UYVY, 2, 1, 8, data))));
    let mut st = state(clock_at(0));
    let frame = capture_frame(&mut recv, &mut st, 100, &mut || true)
        .expect("no error")
        .expect("a frame");
    assert!(frame.is_valid());
    assert_eq!(frame.rgb, [0, 0, 0, 255, 255, 255]);
    assert_eq!(recv.log, ["capture", "free"]);
}

// shading#44 snapshot mode: a live receiver is sent every frame, of the full stream where a sender serves no proxy
// (live 18.12.2026: `NDIlib_recv_connect(recv, NULL)` did NOT stop it, the pull ramped back to the
// continuous level in 2 min). So a receiver exists only from a tick's `recv_create_v3` until its
// one kept frame, then `recv_destroy`; between ticks there is no receiver at all.

fn snaps(recv: &FakeRecv, what: &str) -> usize {
    recv.log.iter().filter(|e| **e == what).count()
}

fn snap(
    recv: &mut FakeRecv,
    st: &mut RecvState,
    gate: &mut SnapshotGate,
    keep: &mut dyn FnMut() -> bool,
) -> Result<Option<RawFrame>> {
    snapshot_frame(recv, st, gate, 1000, keep)
}

#[test]
fn the_receiver_is_destroyed_between_ticks_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0); // a 333 ms tick, phase 0
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    assert_eq!(recv.log, ["create", "capture", "free", "destroy"]);
    assert!(!recv.open, "a receiver left alive after its kept frame");
    // Before the tick: no receiver, no capture, a bounded wait.
    clock.store(50, Ordering::SeqCst);
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_none());
    assert_eq!(
        recv.log.len(),
        4,
        "touched the SDK between ticks: {:?}",
        recv.log
    );
    assert_eq!(recv.waited, vec![Duration::from_millis(283)]);
    assert!(!recv.open);
    // At the tick: a NEW receiver, one frame, destroyed again.
    clock.store(333, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    let tail: Vec<_> = recv.log.iter().rev().take(4).rev().copied().collect();
    assert_eq!(tail, vec!["create", "capture", "free", "destroy"]);
    assert!(!recv.open);
    assert_eq!(recv.captured_closed, 0);
}

#[test]
fn a_ticks_first_frame_is_kept_whatever_the_decimator_says_44() {
    // The tick grid already spaces the frames one period apart. The worker's decimator measures
    // from frame ARRIVAL, so a tick whose receiver answered faster than the last one's reads
    // "not due" by a few ms; obeying it kept that receiver alive (pulling the full stream) for
    // another frame. keep() is still asked (the worker stamps the arrival), its answer ignored.
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    let mut asked = 0;
    let got = snap(&mut recv, &mut st, &mut gate, &mut || {
        asked += 1;
        false
    })
    .unwrap();
    assert!(got.is_some());
    assert_eq!(asked, 1, "the worker's arrival stamp");
    assert_eq!(recv.log, ["create", "capture", "free", "destroy"]);
    assert!(!recv.open);
}

#[test]
fn an_unusable_frame_leaves_the_ticks_receiver_alive_for_the_next_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    let nv12 = u32::from_le_bytes(*b"NV12");
    recv.script
        .push_back((FRAME_TYPE_VIDEO, Some((nv12, 4, 2, 4, vec![0; 12]))));
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_none());
    assert!(recv.open, "destroyed before a kept frame");
    clock.store(20, Ordering::SeqCst);
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    assert_eq!(snaps(&recv, "create"), 1, "one receiver for the tick");
    assert_eq!(snaps(&recv, "destroy"), 1);
    assert!(!recv.open);
}

#[test]
fn a_receiver_that_never_brings_video_is_destroyed_and_rebuilt_44() {
    // A receiver made from the kept name + URL that delivers nothing (the sender moved): without
    // a bound it would wait forever and the preview stays stale unnoticed.
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    // The next tick creates; then only timeouts.
    let mut t = 333;
    let mut failed = None;
    while t < 333 + LOST_REBUILD_AFTER_MS + 1000 {
        clock.store(t, Ordering::SeqCst);
        if let Err(e) = snap(&mut recv, &mut st, &mut gate, &mut || true) {
            failed = Some((t, e));
            break;
        }
        t += 100;
    }
    let (at, e) = failed.expect("never rebuilt");
    assert!(
        at >= 333 + LOST_REBUILD_AFTER_MS,
        "rebuilt too early at {at}"
    );
    assert!(format!("{e:#}").contains("no video"), "{e:#}");
    assert!(!recv.open, "the stalled receiver was left alive");
}

#[test]
fn a_failed_receiver_create_ends_the_source_44() {
    let clock = clock_at(0);
    let mut st = state(clock);
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv {
        fail_open: true,
        ..Default::default()
    };
    let e = snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap_err();
    assert!(format!("{e:#}").contains("recv_create_v3"), "{e:#}");
    assert_eq!(snaps(&recv, "capture"), 0);
}

#[test]
fn snapshot_ticks_with_the_workers_real_decimator_44() {
    // The worker's keep() is its Decimator: the first frame after each tick is due, so every
    // tick creates one receiver, takes one frame and destroys it; none lives in between.
    use crate::preview::decimate::Decimator;
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut decim = Decimator::new(3.0);
    let mut recv = FakeRecv::default();
    let mut kept = 0;
    let mut open_samples = 0;
    for t in (0..2000).step_by(17) {
        clock.store(t, Ordering::SeqCst);
        recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
        let mut keep = || {
            let due = decim.is_due(t);
            if due {
                decim.mark_emitted(t);
            }
            due
        };
        if snap(&mut recv, &mut st, &mut gate, &mut keep)
            .unwrap()
            .is_some()
        {
            kept += 1;
        }
        if recv.open {
            open_samples += 1;
        }
    }
    assert_eq!(kept, 6, "one frame per 333 ms tick over 2 s");
    assert_eq!(snaps(&recv, "create"), 6);
    assert_eq!(snaps(&recv, "destroy"), 6);
    assert_eq!(open_samples, 0, "a receiver lived between ticks");
    assert_eq!(recv.captured_closed, 0);
}

#[test]
fn the_first_tick_waits_for_the_sources_stagger_phase_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(1.0, 618); // a 1 s tick at phase 618 ms
    let mut recv = FakeRecv::default();
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_none());
    assert_eq!(recv.waited, vec![Duration::from_millis(618)]);
    assert!(recv.log.is_empty(), "{:?}", recv.log);
    clock.store(618, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    assert_eq!(recv.log, ["create", "capture", "free", "destroy"]);
}

#[test]
fn the_minute_report_counts_receivers_and_kept_frames_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(1.0, 0);
    let mut recv = FakeRecv::default();
    for t in (0..=60_000).step_by(1000) {
        clock.store(t, Ordering::SeqCst);
        recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
        snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
    }
    // Each frame arrives at its create (0 ms alive): created == kept, no alive time.
    clock.store(120_000, Ordering::SeqCst);
    let r = st.minute.tick(120_000).expect("the second minute");
    assert_eq!(
        (r.created, r.kept),
        (1, 1),
        "the call at 60 s opened the 2nd minute"
    );
    assert_eq!(r.alive_ms, 0, "each frame came at its create");
}

#[test]
fn the_minute_report_counts_receivers_and_kept_frames_and_their_time_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(1.0, 0);
    let mut recv = FakeRecv::default();
    for t in (0..60_000).step_by(1000) {
        // A frame 300 ms after the create: the tick timeouts first, then the frame.
        clock.store(t, Ordering::SeqCst);
        snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
        clock.store(t + 300, Ordering::SeqCst);
        recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
        snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
    }
    let r = st.minute.tick(60_000).expect("a minute");
    assert_eq!((r.created, r.kept, r.alive_ms), (60, 60, 60 * 300));
    assert_eq!(r.duty_pct(), 30);
}

#[test]
fn snapshot_off_keeps_one_receiver_44() {
    let clock = clock_at(40);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::continuous();
    let mut recv = FakeRecv::default();
    for _ in 0..3 {
        recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
        assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
            .unwrap()
            .is_some());
    }
    assert_eq!(snaps(&recv, "create"), 1);
    assert_eq!(snaps(&recv, "destroy"), 0);
    assert!(recv.open);
}

#[test]
fn a_source_keeps_its_stagger_slot_across_rebuilds_44() {
    let a = stagger_slot("TEST-44 stagger A");
    let b = stagger_slot("TEST-44 stagger B");
    assert_ne!(a, b);
    assert_eq!(
        stagger_slot("TEST-44 stagger A"),
        a,
        "a rebuild keeps the phase"
    );
}

#[test]
fn a_lost_link_after_the_create_destroys_the_receiver_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    let mut t = 0;
    let e = loop {
        clock.store(t, Ordering::SeqCst);
        recv.script.push_back((FRAME_TYPE_ERROR, None));
        if let Err(e) = snap(&mut recv, &mut st, &mut gate, &mut || true) {
            break e;
        }
        assert!(t < 10_000, "never rebuilt");
        t += 200;
    };
    assert!(format!("{e:#}").contains("lost"), "{e:#}");
    assert!(!recv.open, "the lost receiver was left alive");
    assert!(!gate.connected(), "the gate still counts a receiver");
    assert!(
        st.minute.tick(60_000).expect("a minute").alive_ms >= LOST_REBUILD_AFTER_MS,
        "the lost receiver's time is counted"
    );
    assert_eq!(snaps(&recv, "create"), 1);
    assert_eq!(snaps(&recv, "destroy"), 1);
}

#[test]
fn after_a_failed_create_no_capture_runs_without_a_receiver_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv {
        fail_open: true,
        ..Default::default()
    };
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true).is_err());
    // Before the next tick: no receiver, so no capture.
    clock.store(10, Ordering::SeqCst);
    snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
    assert!(recv.log.is_empty(), "{:?}", recv.log);
    // At the next tick: a create first, then the capture.
    clock.store(333, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(snap(&mut recv, &mut st, &mut gate, &mut || true)
        .unwrap()
        .is_some());
    assert_eq!(recv.captured_closed, 0, "{:?}", recv.log);
    assert_eq!(recv.log.first(), Some(&"create"), "{:?}", recv.log);
}

#[test]
fn a_receiver_as_slow_as_the_tick_warns_once_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(1.0, 0); // a 1 s tick
    let mut recv = FakeRecv::default();
    let mut frame_after = |t0: u64, ms: u64, st: &mut RecvState| {
        clock.store(t0, Ordering::SeqCst);
        snap(&mut recv, st, &mut gate, &mut || true).unwrap();
        clock.store(t0 + ms, Ordering::SeqCst);
        recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
        assert!(snap(&mut recv, st, &mut gate, &mut || true)
            .unwrap()
            .is_some());
    };
    frame_after(0, 300, &mut st);
    assert!(!st.slow_warned, "300 ms of a 1000 ms tick is not slow");
    frame_after(1000, 999, &mut st);
    assert!(!st.slow_warned, "999 ms is still inside the tick");
    frame_after(2000, 1000, &mut st);
    assert!(st.slow_warned, "a whole tick period to the frame");
    frame_after(3000, 200, &mut st);
    assert!(st.slow_warned, "warned once per source, never reset");
}

/// shading#86: a change of the picture's size ends the live receiver, and the next call creates
/// one; without a live receiver nothing is closed twice.
#[test]
fn another_size_ends_the_receiver_and_the_next_capture_creates_one_86() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::continuous();
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
    assert!(recv.open);
    end_receiver(&mut recv, &mut st, &mut gate);
    assert!(!recv.open && !gate.connected());
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    let again = snap(&mut recv, &mut st, &mut gate, &mut || true).unwrap();
    assert!(again.is_some() && recv.open);
    assert_eq!(snaps(&recv, "create"), 2);
    assert_eq!(recv.captured_closed, 0);
    assert_eq!((BANDWIDTH_LOWEST, BANDWIDTH_HIGHEST), (0, 100));
}
