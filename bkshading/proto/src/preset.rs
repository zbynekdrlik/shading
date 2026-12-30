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

use crate::color::{ColorSet, COLOR_KEY};
use crate::mapping::{nearest_choice_index, nearest_choice_norm};
use crate::wire::{CameraCaps, CameraView, ControlStatus, RelayState, SetRequest, Tally};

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
    /// The colour corrector (shading#83). Absent in a preset saved before 0.2.44 and for a camera
    /// without one: the recall then leaves the colour alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorSet>,
}

impl PresetValues {
    /// Whether nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.f_number.is_none()
            && self.iso.is_none()
            && self.shutter.is_none()
            && self.kelvin.is_none()
            && self.tint.is_none()
            && self.color.is_none()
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
    /// The recall takes the look of a camera whose colours the preset does not hold.
    NoLook,
    /// The request body is not a recall (`{all, cameras, confirmPgm, onlyAperture, lookFrom}`).
    Malformed,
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
            PresetRefusal::NoLook => "no-look",
            PresetRefusal::Malformed => "malformed",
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
            PresetRefusal::NoLook,
            PresetRefusal::Malformed,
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

/// What a camera's live state gives a preset; `None` when it reports none of the values.
pub fn values_from_state(state: &RelayState) -> Option<PresetValues> {
    let params = &state.params;
    let values = PresetValues {
        f_number: params.aperture_av.and_then(av_to_fnumber),
        iso: params.iso,
        shutter: params.shutter,
        kelvin: params.kelvin,
        tint: params.tint,
        color: state.color.as_ref().and_then(ColorSet::of_state),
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
            .and_then(values_from_state);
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

/// The most cameras one recall names (a venue has fewer; more is cut, never echoed).
pub const MAX_RECALL_TARGETS: usize = 64;

/// A recall: onto every camera (`all`) or onto `cameras` (one, or the panel's selection).
/// `confirmPgm` lists cameras whose iris the operator confirmed to move although they are in PGM
/// (or the tally is not known). `onlyAperture` writes the iris alone (the panel's confirm button:
/// the other values were written by the recall it confirms). `lookFrom` (shading#146) gives every
/// target the stored colours of that ONE camera and nothing else: white, iris, ISO and shutter
/// belong to each camera's own light and lens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallRequest {
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default)]
    pub confirm_pgm: Vec<String>,
    #[serde(default)]
    pub only_aperture: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_from: Option<String>,
}

/// Whether the service knows the tally at the recall: no `[tally]` configured (nothing to know),
/// or a healthy one. A configured tally that is failing or has lost OBS is `Unknown`: every iris
/// then waits for the operator's confirmation, since the camera on air cannot be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TallyKnowledge {
    /// No tally source configured.
    Off,
    /// The tally is followed (the views carry it).
    Known,
    /// The tally is configured but not known now.
    Unknown,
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
    /// A reason this panel does not know (a newer service).
    #[serde(other)]
    Unknown,
}

/// Why one value was not written. Wire: kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeySkip {
    /// The camera is LIVE in program: its iris moves only on the operator's confirmation.
    Pgm,
    /// The camera reports no f-number grid now: the stored f-number cannot be written.
    NoGrid,
    /// The tally is configured but not known now: whether the camera is live cannot be told.
    TallyUnknown,
    /// The camera reports no colour corrector now: the stored colour cannot be written.
    NoCorrector,
    /// A reason this panel does not know (a newer service).
    #[serde(other)]
    Unknown,
}

/// The aperture written on another listed stop than the stored f-number (the camera's grid has no
/// stop for it): what was stored and what was written.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ApertureRounded {
    pub stored: f64,
    pub written: f64,
}

/// The stored and written f-numbers differ by more than display rounding.
pub const APERTURE_ROUND_EPS: f64 = 0.05;

/// One value that was not written, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedKey {
    /// `aperture` or `color` (the values a recall can leave out on their own).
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
    /// The aperture went onto another listed stop than the stored one.
    pub rounded: Option<ApertureRounded>,
}

/// The write of `values` on a camera with `caps`: every stored value, the f-number as the
/// `apertureNorm` of its nearest listed stop. `hold_iris` leaves the aperture out with that reason
/// (PGM, or the tally unknown); `only_aperture` writes the aperture alone. The stored colour is
/// written like the other values, unless the camera reports no corrector now (`has_color`).
pub fn recall_request(
    values: &PresetValues,
    caps: Option<&CameraCaps>,
    has_color: bool,
    hold_iris: Option<KeySkip>,
    only_aperture: bool,
) -> (SetRequest, Vec<SkippedKey>, Option<ApertureRounded>) {
    let mut skipped = Vec::new();
    let mut rounded = None;
    let mut req = if only_aperture {
        SetRequest::default()
    } else {
        SetRequest {
            iso: values.iso,
            shutter: values.shutter,
            kelvin: values.kelvin,
            tint: values.tint,
            color: values.color.filter(|_| has_color).map(Box::new),
            ..SetRequest::default()
        }
    };
    if values.color.is_some() && !has_color && !only_aperture {
        skipped.push(SkippedKey {
            key: COLOR_KEY.into(),
            reason: KeySkip::NoCorrector,
        });
    }
    if let Some(f) = values.f_number {
        let grid = caps.map(|c| c.fnumber_choices.as_slice()).unwrap_or(&[]);
        let index = nearest_choice_index(f, grid);
        match (hold_iris, index) {
            (Some(reason), _) => skipped.push(SkippedKey {
                key: "aperture".into(),
                reason,
            }),
            (None, None) => skipped.push(SkippedKey {
                key: "aperture".into(),
                reason: KeySkip::NoGrid,
            }),
            (None, Some(i)) => {
                req.aperture_norm = nearest_choice_norm(f, grid);
                let written = grid[i];
                if (written - f).abs() > APERTURE_ROUND_EPS {
                    rounded = Some(ApertureRounded { stored: f, written });
                }
            }
        }
    }
    (req, skipped, rounded)
}

/// Whether the tally can name camera `id`: exactly `cam<digits>` (the strih tally service's
/// camera numbers; the service's `tally::tally_number` rule).
pub fn has_tally_number(id: &str) -> bool {
    id.strip_prefix("cam")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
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
        if out.len() >= MAX_RECALL_TARGETS {
            break;
        }
        if !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// The recall of `preset` per `req` against the live `views`: one step per target. A camera in
/// PGM keeps its iris unless `req.confirm_pgm` names it, and so does EVERY camera while a
/// configured tally is not known (`tally`: the camera on air cannot be told); an unknown, offline
/// or absent camera is skipped and named, never an error for the others.
pub fn plan_recall(
    preset: &Preset,
    views: &[CameraView],
    req: &RecallRequest,
    tally: TallyKnowledge,
) -> Result<Vec<RecallStep>, PresetRefusal> {
    let targets = recall_targets(views, req);
    if targets.is_empty() {
        return Err(PresetRefusal::NoTargets);
    }
    let look = match &req.look_from {
        None => None,
        Some(from) => {
            let color = preset.cameras.get(from).and_then(|v| v.color);
            Some(PresetValues {
                color: Some(color.ok_or(PresetRefusal::NoLook)?),
                ..PresetValues::default()
            })
        }
    };
    Ok(targets
        .into_iter()
        .map(|id| {
            let skip = |why| RecallStep {
                id: id.clone(),
                write: Err(why),
                skipped: Vec::new(),
                rounded: None,
            };
            let Some(view) = views.iter().find(|v| v.id == id) else {
                return skip(RecallSkip::UnknownCamera);
            };
            let Some(values) = look.as_ref().or_else(|| preset.cameras.get(&id)) else {
                return skip(RecallSkip::NotInPreset);
            };
            if !controllable(view) {
                return skip(RecallSkip::Offline);
            }
            let confirmed = req.confirm_pgm.contains(&id);
            let hold = match tally {
                _ if confirmed => None,
                // Only a camera the tally can name (`cam<N>`) can be on air by the tally: a
                // handheld id is never PGM, known tally or not.
                TallyKnowledge::Unknown if has_tally_number(&id) => Some(KeySkip::TallyUnknown),
                _ if view.tally == Some(Tally::Pgm) => Some(KeySkip::Pgm),
                _ => None,
            };
            let caps = view.state.as_ref().and_then(|s| s.caps.as_ref());
            let has_color = view.state.as_ref().is_some_and(|s| s.color.is_some());
            let (write, skipped, rounded) =
                recall_request(values, caps, has_color, hold, req.only_aperture);
            let write = if write_is_empty(&write) {
                Err(RecallSkip::NothingToWrite)
            } else {
                Ok(write)
            };
            RecallStep {
                id: id.clone(),
                write,
                skipped,
                rounded,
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
    /// An outcome this panel does not know (a newer service).
    #[serde(other)]
    Unknown,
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
    /// The aperture went onto another listed stop than the stored one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aperture_rounded: Option<ApertureRounded>,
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
            aperture_rounded: None,
            reason: None,
        }
    }

    /// The line of a write the relay answered: `not_applied` = the keys of THIS write the camera
    /// did not take; a `rounded` aperture is not the stored one, so the camera is `partial`.
    pub fn written(
        id: &str,
        skipped: Vec<SkippedKey>,
        not_applied: Vec<String>,
        rounded: Option<ApertureRounded>,
    ) -> Self {
        let outcome = if skipped.is_empty() && not_applied.is_empty() && rounded.is_none() {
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
            aperture_rounded: rounded,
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
            aperture_rounded: None,
            reason: Some(reason),
        }
    }

    /// Whether the operator can confirm this camera's iris: it was held back because the camera
    /// is in PGM, or because the tally is not known, and the rest of the recall reached the
    /// camera (an iris-only confirm on a failed line would leave the other values unwritten).
    pub fn awaits_pgm_confirm(&self) -> bool {
        self.outcome != RecallOutcome::Failed
            && self
                .skipped
                .iter()
                .any(|s| matches!(s.reason, KeySkip::Pgm | KeySkip::TallyUnknown))
    }
}

/// `answer` with `confirmed`'s lines in place of the same cameras' (the confirm button's answer
/// keeps the other cameras of the recall it confirms on screen).
pub fn merge_results(answer: &RecallAnswer, confirmed: &RecallAnswer) -> RecallAnswer {
    let mut out = answer.clone();
    for r in &confirmed.results {
        let Some(slot) = out.results.iter_mut().find(|x| x.id == r.id) else {
            out.results.push(r.clone());
            continue;
        };
        let wrote = matches!(r.outcome, RecallOutcome::Applied | RecallOutcome::Partial);
        if slot.outcome == RecallOutcome::Failed {
            // Nothing of the first recall reached the camera: the confirm's own line is the truth.
            *slot = r.clone();
        } else if wrote {
            // The confirm wrote only the iris: the camera's earlier write stands, so its line
            // keeps what it said about the other values and drops the held iris.
            let mut merged = r.clone();
            merged.not_applied = slot
                .not_applied
                .iter()
                .filter(|k| !k.starts_with("aperture"))
                .chain(r.not_applied.iter())
                .cloned()
                .collect();
            merged.skipped = slot
                .skipped
                .iter()
                .filter(|k| k.key != "aperture")
                .chain(r.skipped.iter())
                .cloned()
                .collect();
            merged.outcome = if merged.not_applied.is_empty()
                && merged.skipped.is_empty()
                && merged.aperture_rounded.is_none()
            {
                RecallOutcome::Applied
            } else {
                RecallOutcome::Partial
            };
            *slot = merged;
        } else {
            // The confirm wrote nothing (the camera went away, the write failed): the earlier
            // values stand, the iris is still held, and the line says why the confirm did not go.
            slot.outcome = RecallOutcome::Partial;
            slot.reason = Some(match (&r.reason, r.skip) {
                (Some(reason), _) => reason.clone(),
                (None, Some(RecallSkip::Offline)) => "camera-offline".into(),
                (None, _) => "not-written".into(),
            });
        }
    }
    out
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
        COLOR_KEY => written.color.is_some(),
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
