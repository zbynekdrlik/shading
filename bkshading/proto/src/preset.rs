//! Shading presets (shading#69): a named SCENE. One name stores the current shading values (iris,
//! ISO, shutter, white balance kelvin + tint) of every camera; a recall writes each target camera
//! ITS OWN stored values (owner 18.12.2026: "viem ten preset si vybrat ci aplikujem na jednu
//! kameru na vsetky alebo ktore mam selektnute").
//!
//! Pure and IO-free: the service (store, API, recall) and the panel (dialog, result lines) both
//! use these types and rules. The service stores the document in `bkshading-presets.json` beside
//! the layout file and writes a recall through the same per-camera path as a panel press.
//!
//! The aperture is stored as the f-number, not the slider norm: the camera's f-number grid can
//! widen between the save and the recall (shading#22), so the recall maps the stored f-number onto
//! the camera's grid AT THE RECALL (the nearest listed stop; a fine off-list stop lands on the
//! nearest listed one, the relay's write path accepts only listed stops).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::mapping::nearest_choice_norm;
use crate::wire::{CameraCaps, CameraView, ControlStatus, SetRequest, ShadingParams, Tally};

/// The longest preset name, in characters.
pub const MAX_NAME_CHARS: usize = 40;

/// How many presets one venue keeps.
pub const MAX_PRESETS: usize = 50;

/// The stored values of ONE camera. `None` = the camera did not report it at the save (never
/// written at the recall).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f_number: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iso: Option<i64>,
    /// Shutter denominator (`500` = 1/500 s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutter: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<i64>,
}

impl PresetValues {
    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.f_number.is_none()
            && self.iso.is_none()
            && self.shutter.is_none()
            && self.kelvin.is_none()
            && self.tint.is_none()
    }
}

/// One named scene: the values of every camera that reported them at the save.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: String,
    /// When it was saved (service wall clock, ms since the epoch).
    pub saved_at_ms: u64,
    pub cameras: BTreeMap<String, PresetValues>,
}

/// The venue's presets (the file, and `GET /api/presets`), in the order they were first saved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PresetList {
    #[serde(default)]
    pub presets: Vec<Preset>,
}

impl PresetList {
    /// The preset called `name`.
    pub fn find(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name)
    }
}

/// Why the service refused a preset action. Answered as 200 `{"error": <word>}` (Chromium logs
/// every 4xx as a console error, the layout rule of shading#16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetRefusal {
    /// Empty, too long, or with a control character.
    InvalidName,
    /// No preset of that name.
    NotFound,
    /// [`MAX_PRESETS`] are stored already.
    Full,
    /// No camera reports values now: nothing to save.
    NoValues,
    /// The recall named no camera.
    NoTargets,
}

impl PresetRefusal {
    /// The wire word.
    pub fn text(self) -> &'static str {
        match self {
            PresetRefusal::InvalidName => "invalid-name",
            PresetRefusal::NotFound => "not-found",
            PresetRefusal::Full => "full",
            PresetRefusal::NoValues => "no-values",
            PresetRefusal::NoTargets => "no-targets",
        }
    }

    /// The refusal for a wire word.
    pub fn from_text(word: &str) -> Option<Self> {
        [
            PresetRefusal::InvalidName,
            PresetRefusal::NotFound,
            PresetRefusal::Full,
            PresetRefusal::NoValues,
            PresetRefusal::NoTargets,
        ]
        .into_iter()
        .find(|r| r.text() == word)
    }
}

/// A preset name as stored: trimmed, 1..=[`MAX_NAME_CHARS`] characters, no control character.
pub fn clean_name(raw: &str) -> Result<String, PresetRefusal> {
    let name = raw.trim();
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(PresetRefusal::InvalidName);
    }
    Ok(name.to_string())
}

/// The f-number of an aperture value (`AV = 2*log2(f)`), to two decimals.
pub fn av_to_fnumber(av: f64) -> Option<f64> {
    if !av.is_finite() {
        return None;
    }
    let f = 2f64.powf(av / 2.0);
    Some((f * 100.0).round() / 100.0)
}

/// What a camera's live params give a preset; `None` when it reports none of the five.
pub fn values_from_params(params: &ShadingParams) -> Option<PresetValues> {
    let values = PresetValues {
        f_number: params.aperture_av.and_then(av_to_fnumber),
        iso: params.iso,
        shutter: params.shutter,
        kelvin: params.kelvin,
        tint: params.tint,
    };
    (!values.is_empty()).then_some(values)
}

/// Whether a camera's block can take a write now: its relay answers and the camera is online.
pub fn controllable(view: &CameraView) -> bool {
    view.control == ControlStatus::Ok && view.state.as_ref().is_some_and(|s| s.online)
}

/// The values of every controllable camera of `views` (the save), and the ids left out.
pub fn capture(views: &[CameraView]) -> (BTreeMap<String, PresetValues>, Vec<String>) {
    let mut cameras = BTreeMap::new();
    let mut missing = Vec::new();
    for view in views {
        let values = view
            .state
            .as_ref()
            .filter(|_| controllable(view))
            .and_then(|s| values_from_params(&s.params));
        match values {
            Some(v) => {
                cameras.insert(view.id.clone(), v);
            }
            None => missing.push(view.id.clone()),
        }
    }
    (cameras, missing)
}

/// The list after saving `cameras` as `name` at `now_ms`: a preset of the same name is replaced in
/// its place (`true` = overwritten), a new one goes last.
pub fn apply_save(
    list: &PresetList,
    name: &str,
    cameras: BTreeMap<String, PresetValues>,
    now_ms: u64,
) -> Result<(PresetList, bool), PresetRefusal> {
    let name = clean_name(name)?;
    if cameras.is_empty() {
        return Err(PresetRefusal::NoValues);
    }
    let preset = Preset {
        name: name.clone(),
        saved_at_ms: now_ms,
        cameras,
    };
    let mut next = list.clone();
    if let Some(slot) = next.presets.iter_mut().find(|p| p.name == name) {
        *slot = preset;
        return Ok((next, true));
    }
    if next.presets.len() >= MAX_PRESETS {
        return Err(PresetRefusal::Full);
    }
    next.presets.push(preset);
    Ok((next, false))
}

/// The list without the preset `name`.
pub fn apply_delete(list: &PresetList, name: &str) -> Result<PresetList, PresetRefusal> {
    let name = name.trim();
    if list.find(name).is_none() {
        return Err(PresetRefusal::NotFound);
    }
    Ok(PresetList {
        presets: list
            .presets
            .iter()
            .filter(|p| p.name != name)
            .cloned()
            .collect(),
    })
}

/// A recall: onto every camera (`all`) or onto `cameras` (one, or the panel's selection).
/// `confirmPgm` lists cameras whose iris the operator confirmed to move although they are in PGM.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallRequest {
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default)]
    pub confirm_pgm: Vec<String>,
}

/// Why a whole camera was left out of a recall. Wire: kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecallSkip {
    /// The config does not list the camera.
    UnknownCamera,
    /// The preset holds no values for it (it was offline at the save, or new since).
    NotInPreset,
    /// Its relay does not answer or the camera is offline now.
    Offline,
    /// Nothing is left to write (only its iris was stored, and it is in PGM).
    NothingToWrite,
}

/// Why one value was not written. Wire: kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeySkip {
    /// The camera is LIVE in program: its iris moves only on the operator's confirmation.
    Pgm,
    /// The camera reports no f-number grid now: the stored f-number cannot be written.
    NoGrid,
}

/// One value that was not written, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedKey {
    /// `aperture` (the only value a recall can leave out on its own).
    pub key: String,
    pub reason: KeySkip,
}

/// What the recall does for one target camera.
#[derive(Debug, Clone, PartialEq)]
pub struct RecallStep {
    pub id: String,
    /// The write, or why the camera is left out.
    pub write: Result<SetRequest, RecallSkip>,
    /// Values left out of the write.
    pub skipped: Vec<SkippedKey>,
}

/// The write of `values` on a camera with `caps`: every stored value, the f-number as the
/// `apertureNorm` of its nearest listed stop. `pgm` leaves the aperture out ([`KeySkip::Pgm`]).
pub fn recall_request(
    values: &PresetValues,
    caps: Option<&CameraCaps>,
    pgm: bool,
) -> (SetRequest, Vec<SkippedKey>) {
    let mut skipped = Vec::new();
    let mut req = SetRequest {
        iso: values.iso,
        shutter: values.shutter,
        kelvin: values.kelvin,
        tint: values.tint,
        ..SetRequest::default()
    };
    if let Some(f) = values.f_number {
        let norm = caps.and_then(|c| nearest_choice_norm(f, &c.fnumber_choices));
        match (pgm, norm) {
            (true, _) => skipped.push(SkippedKey {
                key: "aperture".into(),
                reason: KeySkip::Pgm,
            }),
            (false, None) => skipped.push(SkippedKey {
                key: "aperture".into(),
                reason: KeySkip::NoGrid,
            }),
            (false, Some(n)) => req.aperture_norm = Some(n),
        }
    }
    (req, skipped)
}

/// Whether a write carries nothing.
pub fn write_is_empty(req: &SetRequest) -> bool {
    *req == SetRequest::default()
}

/// The targets of a recall: every camera of `views` (config order), or the named ones once each.
pub fn recall_targets(views: &[CameraView], req: &RecallRequest) -> Vec<String> {
    if req.all {
        return views.iter().map(|v| v.id.clone()).collect();
    }
    let mut out: Vec<String> = Vec::new();
    for id in &req.cameras {
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// The recall of `preset` per `req` against the live `views`: one step per target. A camera in
/// PGM keeps its iris unless `req.confirm_pgm` names it; an unknown, offline or absent camera is
/// skipped and named, never an error for the others.
pub fn plan_recall(
    preset: &Preset,
    views: &[CameraView],
    req: &RecallRequest,
) -> Result<Vec<RecallStep>, PresetRefusal> {
    let targets = recall_targets(views, req);
    if targets.is_empty() {
        return Err(PresetRefusal::NoTargets);
    }
    Ok(targets
        .into_iter()
        .map(|id| {
            let skip = |why| RecallStep {
                id: id.clone(),
                write: Err(why),
                skipped: Vec::new(),
            };
            let Some(view) = views.iter().find(|v| v.id == id) else {
                return skip(RecallSkip::UnknownCamera);
            };
            let Some(values) = preset.cameras.get(&id) else {
                return skip(RecallSkip::NotInPreset);
            };
            if !controllable(view) {
                return skip(RecallSkip::Offline);
            }
            let pgm = view.tally == Some(Tally::Pgm) && !req.confirm_pgm.contains(&id);
            let caps = view.state.as_ref().and_then(|s| s.caps.as_ref());
            let (write, skipped) = recall_request(values, caps, pgm);
            let write = if write_is_empty(&write) {
                Err(RecallSkip::NothingToWrite)
            } else {
                Ok(write)
            };
            RecallStep {
                id: id.clone(),
                write,
                skipped,
            }
        })
        .collect())
}

/// How one camera's recall ended. Wire: lowercase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecallOutcome {
    /// Every stored value written and taken.
    Applied,
    /// Written, but a value was left out or the camera did not take it.
    Partial,
    /// Nothing was written (see `skip`).
    Skipped,
    /// The write did not reach the camera (see `reason`).
    Failed,
}

/// One camera's line of a recall's answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallResult {
    pub id: String,
    pub outcome: RecallOutcome,
    /// Why the whole camera was left out (`outcome: skipped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<RecallSkip>,
    /// Values left out of the write (`aperture` in PGM).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedKey>,
    /// Keys the camera did not take (the relay's `notApplied`, its wire keys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_applied: Vec<String>,
    /// A failed write's reason word (`x-bkshading-reason`), or its text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RecallResult {
    /// The line of a camera left out of the recall.
    pub fn skipped(id: &str, skip: RecallSkip, skipped: Vec<SkippedKey>) -> Self {
        RecallResult {
            id: id.to_string(),
            outcome: RecallOutcome::Skipped,
            skip: Some(skip),
            skipped,
            not_applied: Vec::new(),
            reason: None,
        }
    }

    /// The line of a write the relay answered: `not_applied` = the keys of THIS write the camera
    /// did not take.
    pub fn written(id: &str, skipped: Vec<SkippedKey>, not_applied: Vec<String>) -> Self {
        let outcome = if skipped.is_empty() && not_applied.is_empty() {
            RecallOutcome::Applied
        } else {
            RecallOutcome::Partial
        };
        RecallResult {
            id: id.to_string(),
            outcome,
            skip: None,
            skipped,
            not_applied,
            reason: None,
        }
    }

    /// The line of a write that did not reach the camera.
    pub fn failed(id: &str, skipped: Vec<SkippedKey>, reason: String) -> Self {
        RecallResult {
            id: id.to_string(),
            outcome: RecallOutcome::Failed,
            skip: None,
            skipped,
            not_applied: Vec::new(),
            reason: Some(reason),
        }
    }

    /// Whether the operator can confirm this camera's iris (it was left out for PGM).
    pub fn awaits_pgm_confirm(&self) -> bool {
        self.skipped.iter().any(|s| s.reason == KeySkip::Pgm)
    }
}

/// The keys of `written` the relay's `not_applied` names (a relay's `notApplied` can still carry
/// an earlier write's key: only this write's count).
pub fn not_applied_of(written: &SetRequest, not_applied: &[String]) -> Vec<String> {
    let mine = |key: &str| match key {
        "apertureNorm" | "apertureStep" => written.aperture_norm.is_some(),
        "iso" => written.iso.is_some(),
        "shutter" => written.shutter.is_some(),
        "kelvin" => written.kelvin.is_some(),
        "tint" => written.tint.is_some(),
        _ => false,
    };
    let mut out: Vec<String> = Vec::new();
    for key in not_applied {
        if mine(key) && !out.contains(key) {
            out.push(key.clone());
        }
    }
    out
}

/// A recall's answer (`POST /api/presets/<name>/recall`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallAnswer {
    pub preset: String,
    pub results: Vec<RecallResult>,
}

/// A save's answer (`PUT /api/presets/<name>`): the stored preset, whether it replaced one of the
/// same name, and the cameras left out (offline or not reporting).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveAnswer {
    pub saved: Preset,
    pub overwritten: bool,
    pub missing: Vec<String>,
}
