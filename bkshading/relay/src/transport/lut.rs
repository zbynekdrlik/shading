//! The REST relay's display LUT read (shading#47): which displays the camera has, whether the
//! display LUT is applied on each, and the active preset. Read at the read floor (a plain
//! `read_state`, never a write's read-back), the display list once per link.
//!
//! Every endpoint is optional: a firmware that does not serve one (404/501) leaves that part
//! unknown, logged once by the session. A failure of any GET only leaves its value unknown this
//! cycle: the LUT read never takes the camera offline (the shading read already proved it online).

use std::sync::Mutex;

use bkshading_proto::lut::LutState;
use bkshading_proto::rest::{self, ActivePreset, DisplayLut, MonitoringDisplays};

use super::not_served;
use super::rest::{RestClient, RestError};

/// One LUT read's endpoint errors: `(path, error)`, for the session's once-per-link / every-cycle
/// logging (`note_missing` / `note_endpoint_failure`).
pub type LutMisses = Vec<(String, RestError)>;

/// The LUT reads of one camera link. A leaf lock: never held across camera IO.
#[derive(Default)]
pub struct LutReader {
    /// The camera's display names, read once per link. `Some(empty)` = it serves no display list.
    displays: Mutex<Option<Vec<String>>>,
    /// The last state logged, so a change is one INFO line, never one per read.
    logged: Mutex<Option<Option<LutState>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl LutReader {
    /// Forgets the display list and the logged state (the link dropped: another camera may answer).
    pub fn forget(&self) {
        *lock(&self.displays) = None;
        *lock(&self.logged) = None;
    }

    /// The display names: the cached list, else one `GET monitoring/display`. A not-served list is
    /// cached as empty (no display LUT on this firmware); any other failure is retried next read.
    fn display_names(&self, client: &RestClient, misses: &mut LutMisses) -> Vec<String> {
        if let Some(d) = lock(&self.displays).as_ref() {
            return d.clone();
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
                *lock(&self.displays) = Some(names.clone());
                names
            }
            Err(e) => {
                if not_served(&e) {
                    *lock(&self.displays) = Some(Vec::new());
                }
                misses.push((rest::MONITORING_DISPLAYS.to_string(), e));
                Vec::new()
            }
        }
    }

    /// One LUT read: `displayLUT` per display and the active preset. `None` when nothing at all
    /// was read (the relay then reports no `lut`).
    pub fn read(&self, client: &RestClient) -> (Option<LutState>, LutMisses) {
        let mut misses = LutMisses::new();
        let mut state = LutState::default();
        for name in self.display_names(client, &mut misses) {
            let path = rest::display_lut_path(&name);
            match client.get_json::<DisplayLut>(&path) {
                Ok(DisplayLut {
                    enabled: Some(on), ..
                }) => {
                    state.displays.insert(name, on);
                }
                Ok(_) => misses.push((
                    path,
                    RestError::Decode("displayLUT answer without `enabled`".into()),
                )),
                Err(e) => misses.push((path, e)),
            }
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
        let state = (!state.is_empty()).then_some(state);
        let mut logged = lock(&self.logged);
        if logged.as_ref() != Some(&state) {
            match &state {
                Some(s) => tracing::info!(
                    camera = %client.addr, displays = ?s.displays, preset = ?s.preset,
                    "camera display LUT state"
                ),
                None => {
                    tracing::info!(camera = %client.addr, "camera display LUT state: unknown (no LUT endpoint answered)")
                }
            }
            *logged = Some(state.clone());
        }
        (state, misses)
    }
}
