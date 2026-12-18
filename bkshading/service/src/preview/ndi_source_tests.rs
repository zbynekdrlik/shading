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
}

impl NdiRecv for FakeRecv {
    fn capture(&mut self, vf: &mut NDIlibVideoFrameV2RecvT, _timeout_ms: u32) -> c_int {
        self.log.push("capture");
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

    fn connect(&mut self, on: bool) {
        self.log.push(if on { "connect" } else { "disconnect" });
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

// shading#44 snapshot mode: the senders serve no proxy, so a connected receiver pulls the full
// stream; it connects once per tick, takes one frame and disconnects.

fn snaps(recv: &FakeRecv, what: &str) -> usize {
    recv.log.iter().filter(|e| **e == what).count()
}

#[test]
fn a_kept_frame_disconnects_the_receiver_until_the_next_tick_44() {
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0); // created connected, a 333 ms tick
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    clock.store(40, Ordering::SeqCst);
    let got = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true).unwrap();
    assert!(got.is_some());
    assert_eq!(snaps(&recv, "disconnect"), 1, "{:?}", recv.log);
    // Before the tick: no capture, a bounded wait, still disconnected.
    clock.store(50, Ordering::SeqCst);
    let captures = snaps(&recv, "capture");
    let got = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true).unwrap();
    assert!(got.is_none());
    assert_eq!(
        snaps(&recv, "capture"),
        captures,
        "captured while disconnected"
    );
    assert_eq!(recv.waited, vec![Duration::from_millis(283)]);
    // At the tick: connect, then capture one frame and disconnect again.
    clock.store(333, Ordering::SeqCst);
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    let got = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true).unwrap();
    assert!(got.is_some());
    let tail: Vec<_> = recv.log.iter().rev().take(4).rev().copied().collect();
    assert_eq!(tail, vec!["connect", "capture", "free", "disconnect"]);
}

#[test]
fn a_frame_the_worker_does_not_keep_leaves_the_receiver_connected_44() {
    let clock = clock_at(10);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    let got = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || false).unwrap();
    assert!(got.is_none());
    assert_eq!(snaps(&recv, "disconnect"), 0);
    let got = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true).unwrap();
    assert!(got.is_some());
    assert_eq!(snaps(&recv, "disconnect"), 1);
    assert_eq!(snaps(&recv, "connect"), 0, "it never left the source");
}

#[test]
fn a_connect_that_never_brings_video_rebuilds_the_receiver_44() {
    // A reconnect to the kept name + URL that delivers nothing (the sender moved): without a
    // bound the receiver would wait connected forever and the preview stays stale unnoticed.
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    clock.store(40, Ordering::SeqCst);
    assert!(
        snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true)
            .unwrap()
            .is_some()
    );
    // The next tick connects; then only timeouts.
    let mut t = 333;
    let mut failed = None;
    while t < 333 + LOST_REBUILD_AFTER_MS + 1000 {
        clock.store(t, Ordering::SeqCst);
        if let Err(e) = snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true) {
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
}

#[test]
fn snapshot_ticks_with_the_workers_real_decimator_44() {
    // The worker's keep() is its Decimator: the first frame after each tick is due, so every
    // tick takes one frame and disconnects; the receiver is never connected in between.
    use crate::preview::decimate::Decimator;
    let clock = clock_at(0);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::new(3.0, 0);
    let mut decim = Decimator::new(3.0);
    let mut recv = FakeRecv::default();
    let mut kept = 0;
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
        if snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut keep)
            .unwrap()
            .is_some()
        {
            kept += 1;
        }
    }
    assert_eq!(kept, 6, "one frame per 333 ms tick over 2 s");
    assert_eq!(snaps(&recv, "disconnect"), 6);
    assert_eq!(snaps(&recv, "connect"), 5);
    assert!(
        snaps(&recv, "capture") <= 8,
        "captured while it should be disconnected: {}",
        snaps(&recv, "capture")
    );
}

#[test]
fn snapshot_off_is_the_continuous_receiver_44() {
    let clock = clock_at(40);
    let mut st = state(clock.clone());
    let mut gate = SnapshotGate::continuous();
    let mut recv = FakeRecv::default();
    recv.script.push_back((FRAME_TYPE_VIDEO, bgra(4, 2, 16)));
    assert!(
        snapshot_frame(&mut recv, &mut st, &mut gate, 1000, &mut || true)
            .unwrap()
            .is_some()
    );
    assert_eq!(snaps(&recv, "disconnect"), 0);
}
