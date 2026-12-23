//! Focus assist (peaking) per display, for `GET /api/focus-assist` (shading#74): the cameraman's
//! peaking button switches autofocus, so autofocus asks about twice a second. Only a read; the
//! relay never writes it. Same rules as the focus read: the lane's own copy of the known camera, no
//! session lock, shared while it runs, never drops the link.

use std::collections::BTreeMap;
use std::sync::Arc;

use bkshading_proto::rest::{focus_assist_path, FocusAssist, MonitoringDisplays, OffSpeed, Zoom};
use bkshading_proto::rest::{FOCUS_ASSIST, FORMAT, MONITORING_DISPLAYS, ZOOM};
use serde::de::DeserializeOwned;

use super::super::not_served;
use super::super::rest::{RestClient, RestError};
use super::{flip, lock, log_flip, FocusError, FocusLane, FocusLog, Known};

/// In [`AssistRead::unread`] instead of names: the camera serves no display list, so no display could
/// be read (shading#94, the Pocket 6K).
const ALL_DISPLAYS: &str = "*";

/// Whether focus assist is on, per display the camera lists, the focal length and the HFR button.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistRead {
    pub displays: BTreeMap<String, bool>,
    /// Displays whose read failed, or [`ALL_DISPLAYS`]: not known, never "off".
    pub unread: Vec<String>,
    /// `lens/zoom`, whole mm: autofocus takes the zoom out of the face size. `None` = not known.
    pub focal_mm: Option<i64>,
    /// `system/format offSpeedEnabled` (#77): the cameraman's HFR button moves autofocus on to the
    /// next face. `None` = not known.
    pub off_speed: Option<bool>,
}

pub(super) type AssistAnswer = Result<AssistRead, FocusError>;

/// How a read ended, for one log line per change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum AssistHealth {
    /// Every display was read, or the camera lists none, which is no failure. The focal length and
    /// the off-speed state have their own log lines (`read_help`).
    #[default]
    Whole,
    /// Some displays were not read.
    Partial,
    Failed,
}

impl AssistHealth {
    pub(super) fn of(out: &AssistAnswer) -> AssistHealth {
        match out {
            Ok(a) if a.unread.is_empty() || a.unread == [ALL_DISPLAYS] => AssistHealth::Whole,
            Ok(_) => AssistHealth::Partial,
            Err(_) => AssistHealth::Failed,
        }
    }
}

/// A failed camera read: an endpoint the firmware does not serve, or any other failure. Pure.
fn failed(e: RestError) -> FocusError {
    if not_served(&e) {
        FocusError::NotServed(FOCUS_ASSIST)
    } else {
        FocusError::Camera(e)
    }
}

/// The answer of one read over all displays. No display read: the first failure that is not "not
/// served" explains it, and only a camera that serves none of them is "not served". Pure.
fn assemble(reads: Vec<(String, Result<bool, RestError>)>) -> AssistAnswer {
    let mut out = AssistRead::default();
    let mut errors = Vec::new();
    for (name, read) in reads {
        match read {
            Ok(on) => {
                out.displays.insert(name, on);
            }
            Err(e) => {
                out.unread.push(name);
                errors.push(e);
            }
        }
    }
    if !out.displays.is_empty() {
        return Ok(out);
    }
    let why = errors.iter().position(|e| !not_served(e)).unwrap_or(0);
    Err(if errors.is_empty() {
        FocusError::Camera(RestError::Decode(format!(
            "{MONITORING_DISPLAYS}: no display listed"
        )))
    } else {
        failed(errors.swap_remove(why))
    })
}

fn read_display(client: &RestClient, name: &str) -> Result<bool, RestError> {
    let path = focus_assist_path(name);
    client
        .get_json::<FocusAssist>(&path)?
        .enabled
        .ok_or_else(|| RestError::Decode(format!("{path}: no enabled")))
}

impl FocusLane {
    /// Focus assist per display now (no read floor). Callers that arrive while a read runs share it.
    pub async fn read_assist(self: &Arc<Self>) -> Result<AssistRead, FocusError> {
        self.read_shared(
            |lane| &lane.assist_readers,
            |lane| lane.get_assist(),
            |lane, out| lane.note_assist(out),
        )
        .await
    }

    /// A value that is only a help beside the peaking: a failure never fails the answer by itself.
    /// One log line per change between read and failed, because a silent endpoint slows every poll
    /// down; a camera that does not serve it is no failure. Blocking.
    fn read_help<T: DeserializeOwned>(
        &self,
        client: &RestClient,
        path: &str,
        what: &'static str,
        failing: fn(&mut FocusLog) -> &mut bool,
    ) -> Result<T, RestError> {
        let read = client.get_json::<T>(path);
        let error = match &read {
            Err(e) if !not_served(e) => Some(e.to_string()),
            _ => None,
        };
        let flipped = flip(failing(&mut lock(&self.log)), error.is_some());
        log_flip(what, flipped, error);
        read
    }

    /// The names of the camera's displays, `None` when it serves no list: asked once per known
    /// camera. `camera.displays` belongs to the camera this read started with: one found meanwhile
    /// has its own. Blocking.
    fn display_names(
        &self,
        camera: &Known,
        client: &RestClient,
    ) -> Result<Option<Vec<String>>, FocusError> {
        if let Some(known) = camera.displays.get() {
            return Ok(known.clone());
        }
        let names = match client.get_json::<MonitoringDisplays>(MONITORING_DISPLAYS) {
            Ok(list) => list.names(),
            Err(e) if not_served(&e) => {
                tracing::info!(camera = %client.addr, "the camera serves no display list: its focus assist cannot be read");
                let _ = camera.displays.set(None);
                return Ok(None);
            }
            Err(e) => return Err(FocusError::Camera(e)),
        };
        // Only a list that names a display is kept.
        if !names.is_empty() {
            tracing::info!(camera = %client.addr, displays = ?names, "camera displays read (focus assist)");
            let _ = camera.displays.set(Some(names.clone()));
        }
        Ok(Some(names))
    }

    /// The display list (once per known camera), then one camera GET per display, then the focal
    /// length and the off-speed state. Without a list the last two are the answer, and only a
    /// camera that serves neither is "not served". Blocking.
    fn get_assist(&self) -> AssistAnswer {
        let camera = self.camera()?;
        let client = RestClient::new(camera.addr.clone(), self.timeout);
        let names = self.display_names(&camera, &client)?;
        let listed = names.is_some();
        let mut out = match names {
            Some(names) => assemble(
                names
                    .into_iter()
                    .map(|name| {
                        let read = read_display(&client, &name);
                        (name, read)
                    })
                    .collect(),
            )?,
            None => AssistRead {
                unread: vec![ALL_DISPLAYS.to_string()],
                ..AssistRead::default()
            },
        };
        let zoom =
            self.read_help::<Zoom>(&client, ZOOM, "focal length read", |l| &mut l.focal_failing);
        let format = self.read_help::<OffSpeed>(&client, FORMAT, "off-speed read", |l| {
            &mut l.off_speed_failing
        });
        if let (false, Err(z), Err(f)) = (listed, &zoom, &format) {
            if not_served(z) && not_served(f) {
                return Err(FocusError::NotServed(FOCUS_ASSIST));
            }
        }
        out.focal_mm = zoom.ok().and_then(|z| z.focal_mm());
        out.off_speed = format.ok().and_then(|f| f.off_speed_enabled);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16) -> RestError {
        RestError::Status {
            status,
            body: String::new(),
        }
    }

    fn reads(list: Vec<(&str, Result<bool, RestError>)>) -> Vec<(String, Result<bool, RestError>)> {
        list.into_iter().map(|(n, r)| (n.to_string(), r)).collect()
    }

    #[test]
    fn a_failed_display_is_unread_never_off_74() {
        let out = assemble(reads(vec![
            ("HDMI", Err(status(404))),
            ("LCD", Ok(true)),
            ("SDI", Err(status(500))),
        ]))
        .unwrap();
        assert_eq!(out.displays, BTreeMap::from([("LCD".to_string(), true)]));
        assert_eq!(out.unread, ["HDMI", "SDI"]);
    }

    #[test]
    fn no_display_read_is_not_served_only_when_none_is_served_74() {
        assert_eq!(
            assemble(reads(vec![
                ("HDMI", Err(status(404))),
                ("LCD", Err(status(501)))
            ])),
            Err(FocusError::NotServed(FOCUS_ASSIST))
        );
        assert_eq!(
            assemble(reads(vec![
                ("HDMI", Err(status(404))),
                ("LCD", Err(status(500)))
            ])),
            Err(FocusError::Camera(status(500)))
        );
        assert!(matches!(assemble(vec![]), Err(FocusError::Camera(_))));
    }
}
