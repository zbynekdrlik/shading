//! The automatic colour grader (shading#90): what the service tells the panel about it and what
//! the panel may ask for. Pure wire types; the rules live in the service (`service/src/grade`).

use serde::{Deserialize, Serialize};

use crate::skin::{FaceBox, FaceSource, SkinColor, SkinReading, SkinStatus};

/// What the grader may do on one camera.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GradeMode {
    #[default]
    Off,
    /// It says what it would change, a person presses.
    Propose,
    /// It keeps the picture in the look by itself.
    Auto,
}

/// The looks that are always there, by name.
pub const NATURAL: &str = "natural";
pub const FILM_WARM: &str = "film-warm";
pub const LIVE: &str = "live";

/// The most looks a venue stores, and the longest name.
pub const MAX_LOOKS: usize = 20;
pub const MAX_LOOK_NAME: usize = 40;

/// What the grader does on a camera now, or why it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GradeStatus {
    Off,
    /// The picture is in the look: nothing to do.
    InLook,
    /// Automatic: it has just changed something, or changes more in a moment.
    Correcting,
    /// Propose: nobody has asked for a suggestion since the last one was used.
    Ready,
    /// Propose: the values wait for a press.
    Proposal,
    /// The picture is off, but the grader may not go further that way.
    AtLimit,
    /// Its corrections did not bring the picture nearer, so it stopped them.
    NotHelping,
    /// Automatic: it would change something, but not while the venue is live or the camera is shown.
    Locked,
    /// Not enough steady readings yet.
    Measuring,
    /// The light or the person has just changed.
    Changing,
    NoPicture,
    NoFace,
    FaceTooSmall,
    TooDark,
    Overexposed,
    ColouredLight,
    /// The camera or its relay does not answer.
    CameraOffline,
    /// The camera does not report its white balance.
    NoWhiteBalance,
    /// The camera did not take the last write; it is tried again later.
    WriteFailed,
    /// The shading service is switched off.
    ServiceOff,
    /// The chosen look is not there any more.
    NoLook,
    /// The measurement itself does not work (the service's log says why).
    Failed,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

impl From<SkinStatus> for GradeStatus {
    /// Why the skin cannot be read. The verdicts of the skin helper never reach the grader.
    fn from(s: SkinStatus) -> Self {
        match s {
            SkinStatus::NoPicture => GradeStatus::NoPicture,
            SkinStatus::NoFace => GradeStatus::NoFace,
            SkinStatus::FaceTooSmall => GradeStatus::FaceTooSmall,
            SkinStatus::TooDark => GradeStatus::TooDark,
            SkinStatus::Overexposed => GradeStatus::Overexposed,
            SkinStatus::ColouredLight => GradeStatus::ColouredLight,
            SkinStatus::NoWhiteBalance => GradeStatus::NoWhiteBalance,
            SkinStatus::AtLimit => GradeStatus::AtLimit,
            SkinStatus::Failed => GradeStatus::Failed,
            SkinStatus::Measuring | SkinStatus::Good | SkinStatus::Proposal => {
                GradeStatus::Measuring
            }
            SkinStatus::Unknown => GradeStatus::Unknown,
        }
    }
}

/// What only a person may change: the grader never writes aperture, ISO or shutter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GradeAdvice {
    /// The face is darker than the grader can or may lift.
    MoreLight,
    LessLight,
    /// A visible part of the picture is clipped to white.
    Clipped,
    #[serde(other)]
    Unknown,
}

/// One value the grader changes. `key` is `kelvin`, `tint`, `contrast.adjust`, `contrast.pivot`,
/// `hue`, `saturation`, `lumaMix`, or `<wheel>.<red|green|blue|luma>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradeChange {
    pub key: String,
    pub from: f64,
    pub to: f64,
}

/// What a log line is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GradeEvent {
    /// The automatic mode wrote a step.
    Step,
    /// A person pressed the proposal.
    Applied,
    /// A person took the last proposal back.
    Undone,
    /// A person stopped it and the look's own values went to the camera.
    Restored,
    /// A person matched the camera to the reference camera with the chart (shading#86).
    Matched,
    /// Somebody changed the camera by hand; automatic measures afresh and goes on. (Up to 1.2 it
    /// paused then, and a person had to resume it.)
    #[serde(alias = "paused")]
    Hand,
    /// The mode, look or strength was set.
    #[serde(alias = "resumed")]
    Set,
    /// A write the camera or its relay did not take.
    Failed,
    #[serde(other)]
    Unknown,
}

/// One line of a camera's log, the newest last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeLogLine {
    /// Service wall clock, ms since the epoch.
    pub at_ms: u64,
    pub event: GradeEvent,
    /// As [`GradeReport::on_air`], at that moment.
    #[serde(default)]
    pub on_air: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<GradeChange>,
}

/// The whole picture in numbers: luma and parts 0 to 1, colours as [`SkinColor`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    /// The luma under which 1 %, 50 % and 99 % of the picture lie.
    pub black: f64,
    pub middle: f64,
    pub white: f64,
    /// The parts with a channel at its end.
    pub clipped_black: f64,
    pub clipped_white: f64,
    /// The mean distance from grey.
    pub saturation: f64,
    /// The mean colour of the dark, middle and bright third of the luma; `None` with too few
    /// pixels there.
    pub shadows: Option<SkinColor>,
    pub midtones: Option<SkinColor>,
    pub highlights: Option<SkinColor>,
}

/// What the exposure ride does on a camera now (shading#130): the brightness of the face, also in
/// program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RideState {
    /// The face is right.
    Steady,
    Moving,
    /// Too few readings: nobody to read, or a cut or another person a moment ago.
    Holding,
    /// A hand was on the wheel; it stays off until a person switches it on again.
    Stopped,
    /// The wheel should go far beyond its end: a person's turn.
    IsoUp,
    IsoDown,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// `GET /api/cameras/<id>/grade`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeReport {
    pub mode: GradeMode,
    pub look: String,
    /// How much of the look, 0 to 100 %; the rest is the natural picture.
    pub strength: u8,
    pub status: GradeStatus,
    /// Whether the camera is on air; `None` = the tally cannot tell, and it is treated as on air.
    #[serde(default)]
    pub on_air: Option<bool>,
    /// Whether the corrector acts: `false` = the codec is not Blackmagic RAW, only kelvin and tint
    /// move; `None` = not known.
    #[serde(default)]
    pub corrector: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advice: Option<GradeAdvice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<SkinReading>,
    /// Who found the face; `None` = nothing was measured in the last seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faces: Option<FaceSource>,
    /// The face of the last measurement, as in the skin report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<FaceBox>,
    /// The skin the look asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SkinReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// The exposure ride, only in `auto`; `None` = it is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ride: Option<RideState>,
    /// What a press of "apply" writes (only with [`GradeStatus::Proposal`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposal: Vec<GradeChange>,
    /// What a press of "undo" writes back; empty = nothing to take back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<GradeChange>,
    pub log: Vec<GradeLogLine>,
}

/// One camera in `GET /api/grade`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GradeBadge {
    pub mode: GradeMode,
    pub status: GradeStatus,
}

/// Where a new look at the locked colours is, or how the last one ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReassessState {
    /// None since the service started.
    #[default]
    Idle,
    Measuring,
    Moving,
    /// All cameras are at the common goal.
    Done,
    /// The time was over before that.
    Timeout,
    /// Stopped by a coloured light on a face.
    ColouredLight,
    /// No camera was sure of a face: nothing changed.
    NoFace,
    /// The values from before are back.
    Undone,
    /// A camera did not take them; the undo can be asked again.
    NotUndone,
    #[serde(other)]
    Unknown,
}

/// `reassess` in `GET /api/grade`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReassessView {
    pub state: ReassessState,
    /// A camera on automatic is locked now, so a press does something.
    pub possible: bool,
    /// There is something to take back.
    pub undo: bool,
}

/// A look as the panel lists it (`GET /api/looks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookView {
    pub name: String,
    pub builtin: bool,
    /// The camera it was taken from, and when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at_ms: Option<u64>,
}

/// `PUT /api/grade`: what holds for all cameras; only what is given changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GradeAllPut {
    /// While live, once after a change of scene, the automatic looks at the colours by itself
    /// (shading#136).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_look: Option<bool>,
}

/// `PUT /api/cameras/<id>/grade`: only what is given changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradePut {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<GradeMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<u8>,
    /// The exposure ride on, or off. `true` also starts a stopped one again; its rest is then where
    /// the wheel stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ride: Option<bool>,
}

/// The body of `apply`, `undo` and `stop`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradePress {
    /// The operator knows that the camera is, or may be, on air.
    pub confirm: bool,
    /// `apply`: the proposal that was on the screen. Compared, never written: with another one now
    /// the answer is [`GradeRefusal::NothingToDo`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub proposal: Vec<GradeChange>,
}

/// `PUT /api/looks/<name>`: take the look from this camera's picture. `DELETE`: the camera whose
/// panel deletes it; it may use the look, and goes over to the default one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookPut {
    pub camera: String,
}

/// Why nothing was done. Answered as 200 `{"error": <word>}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GradeRefusal {
    UnknownCamera,
    Malformed,
    UnknownLook,
    /// The camera has no preview to measure.
    NoPreview,
    /// The camera is in program: `confirm` is needed.
    OnAir,
    /// The tally does not say whether the camera is in program: `confirm` is needed.
    MaybeOnAir,
    /// There is no proposal (or nothing to undo) now, or the camera has changed since.
    NothingToDo,
    /// The camera or its relay did not take the write.
    NotWritten,
    /// No steady reading of a face now.
    NoReading,
    ColouredLight,
    /// The camera does not report its white balance.
    NoValues,
    InvalidName,
    /// [`MAX_LOOKS`] are stored.
    Full,
    /// A camera still uses this look.
    InUse,
    /// The file could not be written; nothing changed.
    Write,
    #[serde(other)]
    Unknown,
}
