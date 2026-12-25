//! NDI preview snapshot mode (shading#44): when a preview receiver exists.
//!
//! camera-box's senders on the closed NDI library serve no low-bandwidth proxy, so a receiver asking
//! `NDIlib_recv_bandwidth_lowest` gets the FULL stream (~60 Mbit/s per 1080p60 camera; strih-pp
//! 18.12.2026: the service's four previews pulled ~235 Mbit/s and the senders blocked). Senders on
//! nstack do serve one, 640x360 at the full rate: 30.7 Mbit/s for each kept receiver, against about
//! 2.5 with one receiver per picture (25.12.2026, shading#112), so this mode stays. A live
//! receiver is sent every frame whatever the decimator keeps. v0.2.36 kept one receiver and
//! switched it off with `NDIlib_recv_connect(recv, NULL)`, but live (IPAccounting, fps 1) the pull
//! ramped back to the continuous level within ~2 min: the NULL connect does not stop the sender.
//! Since v0.2.37 a receiver exists only from a tick's `NDIlib_recv_create_v3` until its one kept
//! frame, then `NDIlib_recv_destroy`; between ticks there is none.
//!
//! Ticks sit on a grid of the process-wide monotonic clock (`k * period + phase`), each source
//! with its own phase ([`stagger_phase`]), so several cameras never create their receivers at
//! the same instant. Pure: the caller passes the time.

use crate::preview::decimate::Decimator;

/// What the source does before its next capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapStep {
    /// A receiver exists: capture.
    Capture,
    /// The next tick is due: create the receiver, then capture.
    Connect,
    /// No receiver and the next tick is this many ms away (bounded by the caller's wait).
    Wait(u64),
}

/// The snapshot cadence of one source.
#[derive(Debug, Clone)]
pub struct SnapshotGate {
    period_ms: u64,
    /// This source's offset on the shared tick grid ([`stagger_phase`]).
    phase_ms: u64,
    /// A receiver exists.
    connected: bool,
    /// When the last receiver was created (`None` before the first).
    last_connect_ms: Option<u64>,
    /// Receivers created by this gate.
    connects: u64,
    /// `[preview] snapshot = false` turns the mode off: one receiver, kept.
    enabled: bool,
}

impl SnapshotGate {
    /// A source with no receiver yet, ticking at `fps` (the worker's decimation period, so a frame
    /// taken at a tick is due) on the grid offset `phase_ms` (reduced into the period).
    pub fn new(fps: f64, phase_ms: u64) -> Self {
        let period_ms = Decimator::new(fps).min_interval_ms();
        Self {
            period_ms,
            phase_ms: phase_ms % period_ms,
            connected: false,
            last_connect_ms: None,
            connects: 0,
            enabled: true,
        }
    }

    /// Snapshot mode off (`[preview] snapshot = false`): the first call creates the receiver and
    /// it stays for the source's life (the v0.2.35 continuous receiver).
    pub fn continuous() -> Self {
        Self {
            enabled: false,
            ..Self::new(1.0, 0)
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The first grid point at or after `t`.
    fn grid_at_or_after(&self, t: u64) -> u64 {
        if t <= self.phase_ms {
            return self.phase_ms;
        }
        let k = (t - self.phase_ms).div_ceil(self.period_ms);
        self.phase_ms
            .saturating_add(k.saturating_mul(self.period_ms))
    }

    /// The step before a capture at `now_ms`; a `Wait` is at most `max_wait_ms`.
    pub fn next(&mut self, now_ms: u64, max_wait_ms: u64) -> SnapStep {
        if self.connected {
            return SnapStep::Capture;
        }
        // The first tick at or after now; later ones the first grid point after the last create,
        // so a receiver slower than the period is followed by the next one at once (never a
        // backlog of ticks).
        let due = match self.last_connect_ms {
            _ if !self.enabled => now_ms,
            None => self.grid_at_or_after(now_ms),
            Some(last) => self.grid_at_or_after(last.saturating_add(1)),
        };
        if now_ms >= due {
            self.connected = true;
            self.last_connect_ms = Some(now_ms);
            self.connects += 1;
            SnapStep::Connect
        } else {
            SnapStep::Wait((due - now_ms).min(max_wait_ms.max(1)))
        }
    }

    /// The worker kept a frame at `now_ms`: in snapshot mode the receiver ends until the next
    /// tick. `Some(ms since its create)` when the caller must destroy it, else `None`.
    pub fn kept(&mut self, now_ms: u64) -> Option<u64> {
        if !self.enabled || !std::mem::replace(&mut self.connected, false) {
            return None;
        }
        Some(now_ms.saturating_sub(self.last_connect_ms.unwrap_or(now_ms)))
    }

    /// The receiver was destroyed without a kept frame (an error path): none exists now.
    /// `Some(ms it was alive)` when one existed.
    pub fn closed(&mut self, now_ms: u64) -> Option<u64> {
        if !std::mem::replace(&mut self.connected, false) {
            return None;
        }
        Some(now_ms.saturating_sub(self.last_connect_ms.unwrap_or(now_ms)))
    }

    /// A receiver exists.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// A receiver alive for `limit_ms` with no kept frame: it brings no video (the sender moved,
    /// its URL is stale). The caller rebuilds the source (a fresh find).
    pub fn stalled(&self, now_ms: u64, limit_ms: u64) -> bool {
        self.connected
            && self
                .last_connect_ms
                .is_some_and(|at| now_ms.saturating_sub(at) >= limit_ms)
    }

    /// More than one receiver was created: a kept frame now measures a later tick's create
    /// latency (the first tick may still carry the SDK's own first-connection setup).
    pub fn reconnected(&self) -> bool {
        self.connects >= 2
    }

    pub fn period_ms(&self) -> u64 {
        self.period_ms
    }

    pub fn phase_ms(&self) -> u64 {
        self.phase_ms
    }
}

/// The tick phase of the `k`-th source (by first build), in `0..period_ms`: the golden-ratio
/// sequence, so any number of cameras spreads over the period (4 at 1 s: 0, 618, 236, 854 ms)
/// and their receivers are never created at the same instant. Pure.
pub fn stagger_phase(k: u64, period_ms: u64) -> u64 {
    if period_ms == 0 {
        return 0;
    }
    const GOLDEN_FRACTION: f64 = 0.618_033_988_749_895;
    let f = (k as f64 * GOLDEN_FRACTION).fract();
    ((f * period_ms as f64) as u64).min(period_ms - 1)
}

/// How long one receiver report covers.
pub const MINUTE_MS: u64 = 60_000;

/// One minute of a source's receivers (shading#44): the live check that a receiver lives only
/// for its tick. Equal counts say one receiver per kept frame; `alive_ms` says how long they
/// pulled the stream, which is what the sender's bandwidth follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MinuteReport {
    /// Receivers created.
    pub created: u64,
    /// Frames kept (each ended its receiver).
    pub kept: u64,
    /// Summed create-to-kept-frame time of those receivers.
    pub alive_ms: u64,
    /// The span the report covers (>= [`MINUTE_MS`]).
    pub span_ms: u64,
}

impl MinuteReport {
    /// The share of the span some receiver was alive, in percent (100 = the continuous pull). A
    /// receiver is counted in the minute it ended, so a minute can read slightly above 100.
    pub fn duty_pct(&self) -> u64 {
        self.alive_ms.saturating_mul(100) / self.span_ms.max(1)
    }
}

/// Counts a source's receivers for its once-a-minute [`MinuteReport`]. Pure: the caller passes
/// the time.
#[derive(Debug, Default, Clone)]
pub struct MinuteStats {
    start_ms: Option<u64>,
    created: u64,
    kept: u64,
    alive_ms: u64,
}

impl MinuteStats {
    pub fn created(&mut self) {
        self.created += 1;
    }

    /// A frame was kept from a receiver alive `alive_ms` (create to frame); it ends now.
    pub fn kept(&mut self, alive_ms: u64) {
        self.kept += 1;
        self.alive_ms = self.alive_ms.saturating_add(alive_ms);
    }

    /// A receiver alive `alive_ms` ended with no kept frame (a lost link, a stall): it pulled
    /// the stream all the same.
    pub fn ended(&mut self, alive_ms: u64) {
        self.alive_ms = self.alive_ms.saturating_add(alive_ms);
    }

    /// At `now_ms`: the report once a minute (then counted from zero again); the first call
    /// starts the minute.
    pub fn tick(&mut self, now_ms: u64) -> Option<MinuteReport> {
        let start = *self.start_ms.get_or_insert(now_ms);
        let span_ms = now_ms.saturating_sub(start);
        if span_ms < MINUTE_MS {
            return None;
        }
        self.start_ms = Some(now_ms);
        Some(MinuteReport {
            created: std::mem::take(&mut self.created),
            kept: std::mem::take(&mut self.kept),
            alive_ms: std::mem::take(&mut self.alive_ms),
            span_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_gate_has_no_receiver_and_creates_at_its_first_tick() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        assert_eq!(g.next(5, 1000), SnapStep::Capture, "created now");
    }

    #[test]
    fn a_kept_frame_ends_the_receiver_until_the_next_tick() {
        let mut g = SnapshotGate::new(3.0, 0); // a 333 ms period
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        assert_eq!(g.kept(40), Some(40), "created 40 ms before the frame");
        assert_eq!(g.next(50, 1000), SnapStep::Wait(283));
        assert_eq!(g.next(333, 1000), SnapStep::Connect);
        assert_eq!(g.next(340, 1000), SnapStep::Capture);
        assert_eq!(g.kept(380), Some(47));
        assert_eq!(g.next(390, 1000), SnapStep::Wait(276), "the tick at 666");
    }

    #[test]
    fn ticks_sit_on_the_phase_of_the_shared_clock() {
        let mut g = SnapshotGate::new(1.0, 250); // 1 s period, phase 250 ms
        assert_eq!(g.next(4100, 5000), SnapStep::Wait(150), "the tick at 4250");
        assert_eq!(g.next(4250, 5000), SnapStep::Connect);
        g.kept(4300);
        assert_eq!(g.next(4300, 5000), SnapStep::Wait(950), "the tick at 5250");
    }

    #[test]
    fn the_wait_is_bounded_so_the_worker_still_checks_its_viewer() {
        let mut g = SnapshotGate::new(0.2, 0); // a 5 s period
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        g.kept(10);
        assert_eq!(g.next(20, 1000), SnapStep::Wait(1000));
    }

    #[test]
    fn a_frame_slower_than_the_period_creates_the_next_receiver_at_once() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        assert_eq!(g.kept(900), Some(900), "a slow first frame");
        assert_eq!(g.next(900, 1000), SnapStep::Connect, "no backlog of ticks");
        g.kept(950);
        assert_eq!(
            g.next(960, 1000),
            SnapStep::Wait(39),
            "back on the grid at 999"
        );
    }

    #[test]
    fn a_receiver_with_no_kept_frame_stalls_after_the_limit() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert!(!g.stalled(0, 3000), "no receiver yet");
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        assert!(!g.stalled(2999, 3000));
        assert!(g.stalled(3000, 3000));
        g.kept(100);
        assert!(!g.stalled(9000, 3000), "no receiver: nothing to stall");
        assert!(!g.reconnected(), "one receiver so far");
        assert_eq!(g.next(9000, 1000), SnapStep::Connect);
        assert!(g.reconnected());
        assert!(g.stalled(12_000, 3000));
    }

    #[test]
    fn a_kept_frame_with_no_receiver_is_not_a_snapshot() {
        let mut g = SnapshotGate::new(3.0, 0);
        assert_eq!(g.kept(40), None);
    }

    #[test]
    fn continuous_creates_one_receiver_and_keeps_it() {
        let mut g = SnapshotGate::continuous();
        assert!(!g.enabled());
        assert_eq!(g.next(0, 1000), SnapStep::Connect);
        assert_eq!(g.kept(10), None, "a kept frame never ends it");
        assert_eq!(g.next(20, 1000), SnapStep::Capture);
    }

    #[test]
    fn stagger_phases_spread_the_sources_over_the_period() {
        let phases: Vec<u64> = (0..4).map(|k| stagger_phase(k, 1000)).collect();
        assert_eq!(phases, vec![0, 618, 236, 854]);
        assert!((0..50).all(|k| stagger_phase(k, 333) < 333));
        assert_eq!(stagger_phase(3, 0), 0);
    }

    #[test]
    fn the_minute_report_comes_once_a_minute_and_restarts() {
        let mut m = MinuteStats::default();
        assert_eq!(m.tick(0), None, "starts the minute");
        m.created();
        m.kept(40);
        m.created();
        assert_eq!(m.tick(59_999), None);
        let r = m.tick(60_000).expect("a report");
        assert_eq!(
            (r.created, r.kept, r.alive_ms, r.span_ms),
            (2, 1, 40, 60_000)
        );
        m.created();
        assert_eq!(m.tick(119_999), None);
        let r = m.tick(120_000).expect("a report");
        assert_eq!((r.created, r.kept, r.alive_ms), (1, 0, 0));
    }

    #[test]
    fn the_duty_shows_receivers_that_live_most_of_the_tick() {
        let short = MinuteReport {
            created: 180,
            kept: 180,
            alive_ms: 180 * 30,
            span_ms: 60_000,
        };
        assert_eq!(short.duty_pct(), 9);
        let long = MinuteReport {
            alive_ms: 180 * 300,
            ..short
        };
        assert_eq!(
            long.duty_pct(),
            90,
            "equal counts, yet almost the continuous pull"
        );
    }
}
