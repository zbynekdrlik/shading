//! The snapshot-mode step of the NDI preview source (shading#44, a child of `ndi_source`): the
//! [`SnapshotGate`] decides whether to wait for the next tick, create the receiver or capture;
//! a kept frame destroys the receiver, so none lives between ticks.

use std::time::Duration;

use anyhow::Result;

use super::{capture_frame, NdiRecv, RecvState, LOST_REBUILD_AFTER_MS};
use crate::preview::frame::RawFrame;
use crate::preview::snapshot::{SnapStep, SnapshotGate};

/// One capture of a source: in snapshot mode at most one kept frame per receiver, the receiver
/// destroyed right after it; with `snapshot = false` the one continuous receiver.
pub(super) fn snapshot_frame(
    recv: &mut dyn NdiRecv,
    st: &mut RecvState,
    gate: &mut SnapshotGate,
    timeout_ms: u32,
    keep: &mut dyn FnMut() -> bool,
) -> Result<Option<RawFrame>> {
    let now_ms = (st.clock)();
    if gate.enabled() {
        if let Some(r) = st.minute.tick(now_ms) {
            tracing::info!(
                source = %st.name, receivers_created = r.created, frames_kept = r.kept,
                receivers_alive_ms = r.alive_ms, duty_pct = r.duty_pct(), span_ms = r.span_ms,
                period_ms = gate.period_ms(),
                "NDI preview snapshot minute (duty = share of the minute a receiver pulled the stream)"
            );
        }
    }
    match gate.next(now_ms, u64::from(timeout_ms)) {
        SnapStep::Wait(ms) => {
            // Back to the worker after it: it checks its viewer between calls (shading#19).
            recv.wait(Duration::from_millis(ms));
            return Ok(None);
        }
        SnapStep::Connect => {
            if let Err(e) = recv.open() {
                gate.closed(now_ms);
                return Err(e.context(format!("NDI preview receiver for '{}'", st.name)));
            }
            st.minute.created();
        }
        SnapStep::Capture => {}
    }
    // Snapshot mode: the tick grid is the cadence. keep() is still asked (the worker stamps the
    // frame's arrival) but its answer is ignored: the worker's decimator measures from ARRIVAL,
    // so a tick whose receiver answered a few ms faster than the last one's reads "not due" and
    // would keep this receiver (and the full stream) alive for another frame.
    let snapshot = gate.enabled();
    let mut tick_keep = || {
        let due = keep();
        snapshot || due
    };
    let got = match capture_frame(recv, st, timeout_ms, &mut tick_keep) {
        Ok(got) => got,
        Err(e) => {
            recv.close();
            if let Some(alive) = gate.closed((st.clock)()) {
                st.minute.ended(alive);
            }
            return Err(e);
        }
    };
    let now_ms = (st.clock)();
    if got.is_none() {
        // A receiver that brings no video: rebuild (a fresh find), never wait forever.
        if gate.enabled() && gate.stalled(now_ms, LOST_REBUILD_AFTER_MS) {
            recv.close();
            if let Some(alive) = gate.closed(now_ms) {
                st.minute.ended(alive);
            }
            anyhow::bail!(
                "NDI preview snapshot: no video from '{}' {LOST_REBUILD_AFTER_MS} ms after creating the receiver",
                st.name
            );
        }
        return Ok(None);
    }
    let reconnect = gate.reconnected();
    if let Some(ms) = gate.kept(now_ms) {
        // The SDK frame was freed (capture_frame), then the receiver ends: the sender stops
        // sending to it until the next tick.
        recv.close();
        st.minute.kept(ms);
        if ms >= gate.period_ms() && !std::mem::replace(&mut st.slow_warned, true) {
            // Receivers back to back: the stream is pulled almost all the time.
            tracing::warn!(
                source = %st.name, connect_to_frame_ms = ms, period_ms = gate.period_ms(),
                "NDI preview receiver took a tick period or longer to its first frame: receivers run back to back (lower [preview] fps)"
            );
        }
        // The first snapshot of a later tick at INFO: the live check of the create latency.
        if reconnect && !std::mem::replace(&mut st.snapshot_logged, true) {
            tracing::info!(source = %st.name, connect_to_frame_ms = ms, period_ms = gate.period_ms(), "first NDI preview snapshot after a reconnect (receiver created at the tick)");
        } else {
            tracing::debug!(source = %st.name, connect_to_frame_ms = ms, "NDI preview snapshot");
        }
    }
    Ok(got)
}

/// Ends the live receiver, if there is one: the next capture creates another (shading#86, when the
/// size of the picture changes).
pub(super) fn end_receiver(recv: &mut dyn NdiRecv, st: &mut RecvState, gate: &mut SnapshotGate) {
    recv.close();
    if let Some(alive) = gate.closed((st.clock)()) {
        st.minute.ended(alive);
    }
}
