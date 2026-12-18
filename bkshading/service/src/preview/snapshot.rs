//! NDI preview snapshot mode (shading#44, v0.2.36): when to connect the preview receiver.
//!
//! camera-box's NDI senders serve no low-bandwidth proxy, so a receiver asking
//! `NDIlib_recv_bandwidth_lowest` gets the FULL stream (~60 Mbit/s per 1080p60 camera; strih-pp
//! 18.12.2026: the service's four previews pulled ~235 Mbit/s and the senders blocked). A
//! connected receiver is sent every frame whatever the decimator keeps, so the receiver connects
//! once per preview tick, takes ONE frame and disconnects (`NDIlib_recv_connect(recv, NULL)`):
//! the average pull is about `fps` frames a second per camera. Pure: the caller passes the time.

use crate::preview::decimate::Decimator;

/// What the source does before its next capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapStep {
    /// The receiver is connected: capture.
    Capture,
    /// The next tick is due: connect the receiver, then capture.
    Connect,
    /// Disconnected and the next tick is this many ms away (bounded by the caller's wait).
    Wait(u64),
}

/// The snapshot cadence of one receiver.
#[derive(Debug, Clone)]
pub struct SnapshotGate {
    period_ms: u64,
    connected: bool,
    last_connect_ms: u64,
}

impl SnapshotGate {
    /// A receiver just created WITH its source (connected at `now_ms`), ticking at `fps` (the
    /// worker's decimation period, so a frame taken at a tick is due).
    pub fn new(fps: f64, now_ms: u64) -> Self {
        Self {
            period_ms: Decimator::new(fps).min_interval_ms(),
            connected: true,
            last_connect_ms: now_ms,
        }
    }

    /// The step before a capture at `now_ms`; a `Wait` is at most `max_wait_ms`.
    pub fn next(&mut self, now_ms: u64, max_wait_ms: u64) -> SnapStep {
        if self.connected {
            return SnapStep::Capture;
        }
        // The tick follows the last connect; a connect slower than the period makes the next one
        // start at once (never a backlog of ticks).
        let due = self.last_connect_ms.saturating_add(self.period_ms);
        if now_ms >= due {
            self.connected = true;
            self.last_connect_ms = now_ms;
            SnapStep::Connect
        } else {
            SnapStep::Wait((due - now_ms).min(max_wait_ms.max(1)))
        }
    }

    /// The worker kept a frame at `now_ms`: disconnect until the next tick. `Some(ms since the
    /// connect)` when the receiver was connected (the caller disconnects it), else `None`.
    pub fn kept(&mut self, now_ms: u64) -> Option<u64> {
        if !std::mem::replace(&mut self.connected, false) {
            return None;
        }
        Some(now_ms.saturating_sub(self.last_connect_ms))
    }

    pub fn period_ms(&self) -> u64 {
        self.period_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_receiver_is_connected_and_captures() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.next(0, 1000), SnapStep::Capture);
    }

    #[test]
    fn a_kept_frame_disconnects_until_the_next_tick() {
        let mut g = SnapshotGate::new(3.0, 0); // a 333 ms period
        assert_eq!(g.kept(40), Some(40), "connected 40 ms before the frame");
        assert_eq!(g.next(50, 1000), SnapStep::Wait(283));
        assert_eq!(g.next(333, 1000), SnapStep::Connect);
        assert_eq!(g.next(340, 1000), SnapStep::Capture, "connected now");
        assert_eq!(g.kept(380), Some(47));
        assert_eq!(
            g.next(390, 1000),
            SnapStep::Wait(276),
            "from the connect at 333"
        );
    }

    #[test]
    fn the_wait_is_bounded_so_the_worker_still_checks_its_viewer() {
        let mut g = SnapshotGate::new(0.2, 0); // a 5 s period
        g.kept(10);
        assert_eq!(g.next(20, 1000), SnapStep::Wait(1000));
    }

    #[test]
    fn a_connect_slower_than_the_period_reconnects_right_after_its_frame() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.kept(900), Some(900), "a slow first frame");
        assert_eq!(
            g.next(900, 1000),
            SnapStep::Connect,
            "the tick has passed: no pile-up"
        );
    }

    #[test]
    fn a_frame_that_is_not_kept_leaves_the_receiver_connected() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.next(10, 1000), SnapStep::Capture);
        assert_eq!(g.next(30, 1000), SnapStep::Capture);
    }

    #[test]
    fn a_kept_frame_while_disconnected_is_not_a_snapshot() {
        let mut g = SnapshotGate::new(3.0, 0);
        g.kept(40);
        assert_eq!(g.kept(50), None);
    }
}
