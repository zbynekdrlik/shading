//! The REST relay's display LUT read (shading#47): which displays the camera has, whether the
//! display LUT is applied on each, and the active preset. Read at the read floor (a plain
//! `read_state`, never a write's read-back), the display list once per link.
//!
//! Every endpoint is optional: a firmware that does not serve one (404/501) leaves that part
//! unknown, logged once by the session. A failure of any GET only leaves its value unknown this
//! cycle: the LUT read never takes the camera offline (the shading read already proved it online).
//! A transport failure (no answer) ends the LUT cycle at once: a hung camera costs one request
//! timeout, never one per display, while `read_state` holds the read cache a write waits on.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use bkshading_proto::lut::LutState;
use bkshading_proto::rest::{self, ActivePreset, DisplayLut, MonitoringDisplays};
use bkshading_proto::wire::RelayState;

use super::rest::{RestClient, RestError};
use super::{lock, not_served, CameraSession};

/// One LUT read's endpoint errors: `(path, error)`, for the session's once-per-link / every-cycle
/// logging (`note_missing` / `note_endpoint_failure`).
pub type LutMisses = Vec<(String, RestError)>;

/// The LUT reads of one camera link. Leaf locks: never held across camera IO.
#[derive(Default)]
pub struct LutReader {
    /// Bumped by [`LutReader::forget`]: a read that started on an older link stores nothing.
    generation: AtomicU64,
    /// The camera's display names, read once per link. `Some(empty)` = it serves no display list.
    displays: Mutex<Option<Vec<String>>>,
    /// The last read state of this link (`None` = not read yet). A write's answer carries it, and a
    /// change is one INFO line, never one per read.
    last: Mutex<Option<Option<LutState>>>,
    /// The "did not answer" WARN was logged for the current silence (once per streak).
    silent_logged: std::sync::atomic::AtomicBool,
}

fn gone(e: &RestError) -> bool {
    matches!(e, RestError::Transport(_))
}

impl LutReader {
    /// Forgets the display list and the last state (the link dropped: another camera may answer).
    pub fn forget(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        *lock(&self.displays) = None;
        *lock(&self.last) = None;
        self.silent_logged.store(false, Ordering::SeqCst);
    }

    /// The last state read on this link, for a read that does not read the LUT.
    pub fn last(&self) -> Option<LutState> {
        lock(&self.last).clone().flatten()
    }

    /// Stores `value` unless the link was forgotten since `generation` was taken.
    fn store<T>(&self, generation: u64, slot: &Mutex<T>, value: T) {
        let mut slot = lock(slot);
        if self.generation.load(Ordering::SeqCst) == generation {
            *slot = value;
        }
    }

    /// The display names: the cached list, else one `GET monitoring/display`. A not-served list is
    /// cached as empty (no display LUT on this firmware); any other failure is retried next read.
    /// `None` = the camera did not answer at all.
    fn display_names(
        &self,
        client: &RestClient,
        generation: u64,
        misses: &mut LutMisses,
    ) -> Option<Vec<String>> {
        if let Some(d) = lock(&self.displays).as_ref() {
            return Some(d.clone());
        }
        match client.get_json::<MonitoringDisplays>(rest::MONITORING_DISPLAYS) {
            Ok(d) => {
                let names: Vec<String> = d
                    .displays
                    .into_iter()
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
                    .collect();
                tracing::info!(camera = %client.addr, displays = ?names, "camera displays read (display LUT check)");
                self.store(generation, &self.displays, Some(names.clone()));
                Some(names)
            }
            Err(e) => {
                let stop = gone(&e);
                if not_served(&e) {
                    self.store(generation, &self.displays, Some(Vec::new()));
                }
                misses.push((rest::MONITORING_DISPLAYS.to_string(), e));
                (!stop).then(Vec::new)
            }
        }
    }

    /// One LUT read: `displayLUT` per display and the active preset. `None` when nothing at all
    /// was read (the relay then reports no `lut`). A display whose read failed is in `unread`.
    pub fn read(&self, client: &RestClient) -> (Option<LutState>, LutMisses) {
        let generation = self.generation.load(Ordering::SeqCst);
        let mut misses = LutMisses::new();
        let mut state = LutState::default();
        let mut stopped = false;
        match self.display_names(client, generation, &mut misses) {
            None => stopped = true,
            Some(names) => {
                for name in names {
                    if stopped {
                        state.unread.push(name);
                        continue;
                    }
                    let path = rest::display_lut_path(&name);
                    match client.get_json::<DisplayLut>(&path) {
                        Ok(DisplayLut {
                            enabled: Some(on), ..
                        }) => {
                            state.displays.insert(name, on);
                        }
                        Ok(_) => {
                            state.unread.push(name);
                            misses.push((
                                path,
                                RestError::Decode("displayLUT answer without `enabled`".into()),
                            ));
                        }
                        Err(e) => {
                            stopped = gone(&e);
                            state.unread.push(name);
                            misses.push((path, e));
                        }
                    }
                }
            }
        }
        if stopped {
            if !self.silent_logged.swap(true, Ordering::SeqCst) {
                tracing::warn!(camera = %client.addr, "display LUT read stopped: the camera did not answer (logged once until it answers)");
            }
        } else {
            if self.silent_logged.swap(false, Ordering::SeqCst) {
                tracing::info!(camera = %client.addr, "display LUT read: the camera answers again");
            }
            match client.get_json::<ActivePreset>(rest::PRESETS_ACTIVE) {
                Ok(p) => {
                    state.preset = p
                        .preset
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                }
                Err(e) => misses.push((rest::PRESETS_ACTIVE.to_string(), e)),
            }
        }
        let state = (!state.is_empty()).then_some(state);
        if lock(&self.last).as_ref() != Some(&state) {
            match &state {
                Some(s) => tracing::info!(
                    camera = %client.addr, displays = ?s.displays, unread = ?s.unread, preset = ?s.preset,
                    "camera display LUT state"
                ),
                None => {
                    tracing::info!(camera = %client.addr, "camera display LUT state: unknown (no LUT endpoint answered)")
                }
            }
        }
        self.store(generation, &self.last, Some(state.clone()));
        (state, misses)
    }
}

impl CameraSession {
    /// The display LUT state of the linked camera (shading#47): `None` without a link or when no
    /// LUT endpoint answered. A not-served endpoint is logged once, any other failure every read.
    pub(super) fn read_lut(&self) -> Option<LutState> {
        let link = lock(&self.link).clone()?;
        let (state, misses) = self.lut.read(&link.client);
        for (path, e) in &misses {
            if not_served(e) {
                self.note_missing(path, e);
            } else {
                self.note_endpoint_failure(path, e);
            }
        }
        state
    }

    /// A read that does not read the LUT (a write's basis or read-back) carries the last state of
    /// this link while the camera is online; after a link change there is none until a plain read.
    pub(super) fn carry_lut(&self, state: &mut RelayState) {
        if state.online {
            state.lut = self.lut.last();
        }
    }
}
