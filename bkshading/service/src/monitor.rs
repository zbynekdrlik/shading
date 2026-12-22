//! FPS-sync telemetry (issue 809, remainder item 1).
//!
//! The aggregator computes each camera's [`FpsSync`] verdict and a config-vs-capture
//! `grab_fps_desync` flag, but on its own it only SETS those fields — nothing surfaces a
//! mismatch to the operator's log. This module turns those verdicts into log lines, gated on a
//! STATE TRANSITION so a chronic mismatch is logged ONCE (when it starts), not on every ~2 s
//! pump cycle — a per-cycle WARN would be exactly the repeated-chronic-state noise the fleet
//! notification discipline forbids.
//!
//! The transition decision is pure (this function), so it is unit-testable without the pump or a
//! running service; the pump task owns the `prev` map and does the actual `tracing::warn!`.
//! The mismatch note itself cross-references the appliance's grabber-side capture-rate health
//! (`capture_rate_health`, issues 656/685) + duplicate-frame analysis (issue 674) — the SAME
//! source beat, seen downstream on `/dev/videoN` — see [`bkshading_proto::wire::fps_mismatch_note`].

use std::collections::HashMap;

use bkshading_proto::record::RecordAlarm;
use bkshading_proto::wire::{fps_mismatch_note, grab_desync_note, CameraView, FpsSync};

/// Per-camera alert state tracked across pump cycles: `(last fps-sync verdict, last desync flag)`.
type AlertState = (FpsSync, bool);

/// Given the previous per-camera alert state and the current views, returns the log lines to
/// emit THIS cycle — one for a camera that just ENTERED [`FpsSync::Mismatch`], and one for a
/// camera whose config just went out of sync with the box's live capture rate. Updates `prev`
/// in place so a state that persists is not re-logged. Cameras that dropped out of the config
/// are pruned from `prev` (so re-appearing later logs afresh).
pub fn fps_alert_transitions(
    prev: &mut HashMap<String, AlertState>,
    views: &[CameraView],
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for v in views {
        seen.insert(v.id.clone());
        let (was_sync, was_desync) = prev
            .get(&v.id)
            .copied()
            .unwrap_or((FpsSync::Unknown, false));
        // Log the mismatch note only on the transition INTO Mismatch (chronic = logged once).
        if v.fps_sync == FpsSync::Mismatch && was_sync != FpsSync::Mismatch {
            let cam_fps100 = v.state.as_ref().and_then(|s| s.params.fps100);
            lines.push(fps_mismatch_note(&v.id, cam_fps100, v.grab_fps));
        }
        // Log the config-vs-capture desync only on the transition INTO desync.
        if v.grab_fps_desync && !was_desync {
            lines.push(grab_desync_note(&v.id, v.grab_fps));
        }
        prev.insert(v.id.clone(), (v.fps_sync, v.grab_fps_desync));
    }
    // Prune cameras no longer present so a later reappearance is treated as a fresh transition.
    prev.retain(|id, _| seen.contains(id));
    lines
}

/// Shutter-alert TRANSITION tracker (shading#47), the sibling of [`fps_alert_transitions`]: ONE
/// line when a camera's read shutter starts to differ from its configured `expected_shutter`
/// (`(true, line)`, logged at WARN) and one when it matches again (`(false, line)`, INFO). A
/// chronic mismatch is logged once, never every pump cycle. `prev` holds the mismatching ids; a
/// camera that left the config is pruned.
pub fn shutter_alert_transitions(
    prev: &mut std::collections::HashSet<String>,
    views: &[CameraView],
) -> Vec<(bool, String)> {
    let mut lines = Vec::new();
    for v in views {
        let read = v.state.as_ref().and_then(|s| s.params.shutter);
        if v.shutter_mismatch && prev.insert(v.id.clone()) {
            lines.push((
                true,
                format!(
                    "camera {} shutter 1/{} differs from the expected 1/{} (expected_shutter)",
                    v.id,
                    read.map_or("?".to_string(), |r| r.to_string()),
                    v.expected_shutter
                        .map_or("?".to_string(), |e| e.to_string()),
                ),
            ));
        } else if !v.shutter_mismatch && prev.remove(&v.id) {
            lines.push((
                false,
                match (read, v.expected_shutter) {
                    (Some(r), Some(e)) if r == e => {
                        format!("camera {} shutter is the expected 1/{e} again", v.id)
                    }
                    _ => format!(
                        "camera {}: shutter alert ended (shutter or expectation no longer known)",
                        v.id
                    ),
                },
            ));
        }
    }
    prev.retain(|id| views.iter().any(|v| &v.id == id));
    lines
}

/// Recording-alarm TRANSITION tracker (shading#87): one line when a camera's alarm starts, changes
/// (`(true, line)`, WARN) or ends (`(false, line)`, INFO). `prev` holds the alarms under way.
pub fn record_transitions(
    prev: &mut HashMap<String, RecordAlarm>,
    views: &[CameraView],
) -> Vec<(bool, String)> {
    let mut lines = Vec::new();
    for v in views {
        let alarm = v.record.as_ref().and_then(|r| r.alarm);
        if prev.get(&v.id).copied() == alarm {
            continue;
        }
        lines.push(match alarm {
            Some(a) => {
                prev.insert(v.id.clone(), a);
                (true, format!("camera {} recording alarm: {a:?}", v.id))
            }
            None => {
                prev.remove(&v.id);
                (false, format!("camera {} recording alarm ended", v.id))
            }
        });
    }
    prev.retain(|id, _| views.iter().any(|v| &v.id == id));
    lines
}

/// LUT-alert TRANSITION tracker (shading#47), the sibling of [`shutter_alert_transitions`]: ONE
/// WARN line when a camera's display LUT state starts to differ from its `expected_display_lut`
/// (`(true, line)`) and one INFO line when it matches again (`(false, line)`). A chronic mismatch
/// is logged once. `prev` holds the mismatching ids; a camera that left the config is pruned.
pub fn lut_alert_transitions(prev: &mut LutAlerts, views: &[CameraView]) -> Vec<(bool, String)> {
    let on_off = |b: bool| if b { "on" } else { "off" };
    let mut lines = Vec::new();
    for v in views {
        let lut = v.state.as_ref().and_then(|s| s.lut.as_ref());
        lines.extend(missing_display_transition(prev, v, lut));
        let prev = &mut prev.alerting;
        if v.lut_mismatch && prev.insert(v.id.clone()) {
            let lut = v.state.as_ref().and_then(|s| s.lut.as_ref());
            let what = bkshading_proto::lut::lut_mismatches(&v.expected_display_lut, lut)
                .iter()
                .map(|m| {
                    format!(
                        "{} {}, expected {}",
                        m.display,
                        on_off(m.enabled),
                        on_off(m.expected)
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            lines.push((
                true,
                format!(
                    "camera {} display LUT differs from the expected one: {what} (expected_display_lut)",
                    v.id
                ),
            ));
        } else if !v.lut_mismatch && prev.remove(&v.id) {
            // "As expected" only when every expected display read its expected state: a display
            // whose read failed this cycle is no proof the LUT is right (review, shading#47).
            let known = bkshading_proto::lut::lut_matches(&v.expected_display_lut, lut);
            lines.push((
                false,
                if known {
                    format!("camera {} display LUT is as expected again", v.id)
                } else {
                    format!(
                        "camera {}: LUT alert ended (LUT state no longer known)",
                        v.id
                    )
                },
            ));
        }
    }
    prev.alerting.retain(|id| views.iter().any(|v| &v.id == id));
    prev.missing
        .retain(|id, _| views.iter().any(|v| &v.id == id));
    lines
}

/// The display LUT alert state of the pump (shading#47): the cameras in the alert, and per camera
/// the expected displays it does not have (each change logged once).
#[derive(Debug, Default)]
pub struct LutAlerts {
    alerting: std::collections::HashSet<String>,
    missing: std::collections::HashMap<String, Vec<String>>,
}

/// One WARN when an expected display is one the camera does not have at all (a misspelt `HMDI`,
/// `HDMI` on a Bluetooth relay): that display is never checked, so the configured check would be
/// silently dead. One INFO when every expected display is reported again. Unknown state = no line.
fn missing_display_transition(
    prev: &mut LutAlerts,
    v: &CameraView,
    lut: Option<&bkshading_proto::lut::LutState>,
) -> Option<(bool, String)> {
    let lut = lut?;
    let missing = bkshading_proto::lut::missing_displays(&v.expected_display_lut, Some(lut));
    let before = prev.missing.get(&v.id).cloned().unwrap_or_default();
    if missing == before {
        return None;
    }
    prev.missing.insert(v.id.clone(), missing.clone());
    if missing.is_empty() {
        return Some((
            false,
            format!("camera {}: every expected display is reported again", v.id),
        ));
    }
    let reports: Vec<&str> = lut
        .displays
        .keys()
        .chain(lut.unread.iter())
        .map(String::as_str)
        .collect();
    Some((
        true,
        format!(
            "camera {}: expected display {} is not one the camera reports (it reports: {}); not checked (expected_display_lut)",
            v.id,
            missing.join(", "),
            if reports.is_empty() { "none".to_string() } else { reports.join(", ") }
        ),
    ))
}

/// Per-camera reachability, tracked across pump cycles (issue 1309): `true` == the last snapshot
/// reached this camera's relay.
type ReachState = std::collections::HashMap<String, bool>;

/// Reachability TRANSITION tracker (issue 1309) — the reachability sibling of
/// [`fps_alert_transitions`], and the reason `poll_state`'s per-poll `relay unreachable` WARN was
/// downgraded to `debug`. Given the previous per-camera reachable flag and the current views,
/// returns ONE log line per camera whose reachability just FLIPPED (reachable -> unreachable and
/// back), plus a one-time line for a camera first seen already down — so the strih log records a
/// relay going away / coming back ONCE per transition instead of every ~2 s (the 365 KB/run spam).
/// Updates `prev` in place and prunes cameras that dropped out of the config.
pub fn reach_transitions(prev: &mut ReachState, views: &[CameraView]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for v in views {
        seen.insert(v.id.clone());
        match prev.get(&v.id).copied() {
            Some(was) if was != v.reachable => {
                lines.push(if v.reachable {
                    format!("relay {} reachable again", v.id)
                } else {
                    format!("relay {} unreachable", v.id)
                });
            }
            // First sighting already down: record it once (a relay that starts the service down).
            None if !v.reachable => lines.push(format!("relay {} unreachable", v.id)),
            _ => {}
        }
        prev.insert(v.id.clone(), v.reachable);
    }
    prev.retain(|id, _| seen.contains(id));
    lines
}

/// Refused-relay TRANSITION tracker (shading#39), next to [`reach_transitions`]: ONE line when a
/// camera's relay port starts or stops refusing the connection (a refusal = something answers at
/// that address, but no relay listens), with the address. `prev` holds the refused camera ids.
pub fn refusal_transitions(
    prev: &mut std::collections::HashSet<String>,
    views: &[CameraView],
) -> Vec<String> {
    let mut lines = Vec::new();
    for v in views {
        if v.relay_refused && prev.insert(v.id.clone()) {
            let address = v
                .registration
                .as_ref()
                .filter(|r| r.fresh)
                .map(|r| r.address.as_str())
                .or(v.address.as_deref())
                .unwrap_or("?");
            lines.push(format!(
                "relay {} refused the connection at {address} (relay not running?)",
                v.id
            ));
        } else if !v.relay_refused && prev.remove(&v.id) {
            // The end of a refusal is a recovery only when the relay answers; a timeout, or an
            // expired registration (nothing is dialled), ends it too.
            lines.push(if v.reachable {
                format!("relay {} answers again after refusing", v.id)
            } else {
                format!(
                    "relay {}: refusal no longer observed (still unreachable: timeout or no address to dial)",
                    v.id
                )
            });
        }
    }
    prev.retain(|id| views.iter().any(|v| &v.id == id));
    lines
}

/// Per-camera preview liveness, tracked across pump cycles (issue 808): `true` == the last
/// snapshot had a fresh preview frame for this camera.
type PreviewState = HashMap<String, bool>;

/// Preview-liveness TRANSITION tracker (issue 808) — the preview sibling of [`reach_transitions`].
/// A feed that stops leaves the preview worker on quiet capture timeouts, so nothing would reach
/// the service log while the panel shows "obraz sa zastavil". Returns ONE line per preview-capable
/// camera whose `preview_live` just FLIPPED (live -> stale and back), plus a one-time line for a
/// camera first seen without a fresh frame. A camera without an NDI preview is ignored. Updates
/// `prev` in place and prunes cameras that left the config.
pub fn preview_transitions(prev: &mut PreviewState, views: &[CameraView]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for v in views.iter().filter(|v| v.has_preview) {
        seen.insert(v.id.clone());
        match prev.get(&v.id).copied() {
            Some(was) if was != v.preview_live => lines.push(if v.preview_live {
                format!("preview {} live (fresh NDI frame)", v.id)
            } else {
                format!(
                    "preview {} stale (no fresh NDI frame; the panel shows its placeholder)",
                    v.id
                )
            }),
            None if !v.preview_live => {
                lines.push(format!("preview {} has no fresh NDI frame", v.id))
            }
            _ => {}
        }
        prev.insert(v.id.clone(), v.preview_live);
    }
    prev.retain(|id, _| seen.contains(id));
    lines
}

/// A periodic reachability HEARTBEAT summary (issue 1309): `N/M relays reachable` (plus the
/// down ids), emitted every ~5 min by the pump so a chronically-down set stays visible without the
/// per-poll spam the transition tracker replaced.
pub fn reach_heartbeat_line(views: &[CameraView]) -> String {
    let total = views.len();
    let up = views.iter().filter(|v| v.reachable).count();
    let down: Vec<&str> = views
        .iter()
        .filter(|v| !v.reachable)
        .map(|v| v.id.as_str())
        .collect();
    if down.is_empty() {
        format!("relay reachability heartbeat: {up}/{total} reachable")
    } else {
        format!(
            "relay reachability heartbeat: {up}/{total} reachable (down: {})",
            down.join(", ")
        )
    }
}
