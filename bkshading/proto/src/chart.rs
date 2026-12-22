//! Matching the cameras with a ColorChecker Classic (shading#86): what the service tells the panel
//! about the chart in a camera's picture and what the panel may ask for. Pure wire types; the
//! rules live in the service (`service/src/chart`). Refusals are [`crate::grade::GradeRefusal`]'s
//! words.

use serde::{Deserialize, Serialize};

use crate::grade::GradeChange;

/// The chart's patches: 6 in a row, 4 rows, the greys in the last one. Everything that lists
/// patches goes row by row from the brown one.
pub const COLUMNS: usize = 6;
pub const ROWS: usize = 4;
pub const PATCHES: usize = COLUMNS * ROWS;

/// The published values (sRGB, 0 to 255, before November 2014). They only serve to find the chart
/// and to notice wrong readings, so the slightly different later ones do as well.
pub const PUBLISHED: [[u8; 3]; PATCHES] = [
    [115, 82, 68],
    [194, 150, 130],
    [98, 122, 157],
    [87, 108, 67],
    [133, 128, 177],
    [103, 189, 170],
    [214, 126, 44],
    [80, 91, 166],
    [193, 90, 99],
    [94, 60, 108],
    [157, 188, 64],
    [224, 163, 46],
    [56, 61, 150],
    [70, 148, 73],
    [175, 54, 60],
    [231, 199, 31],
    [187, 86, 149],
    [8, 133, 161],
    [243, 243, 242],
    [200, 200, 200],
    [160, 160, 160],
    [122, 122, 121],
    [85, 85, 85],
    [52, 52, 52],
];

/// How the last reading of a camera went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChartStatus {
    /// Nothing was read since the service started.
    #[default]
    Idle,
    /// The pictures are being taken.
    Reading,
    /// The chart was read; the numbers are in the report.
    Read,
    /// It was read, but the camera's values are others now (also after an own write).
    Changed,
    /// No picture came from the camera.
    NoPicture,
    NotFound,
    /// The four corners somebody put in do not lie on a chart.
    NotAChart,
    /// More than one chart, e.g. the real one and a screen that shows it.
    Several,
    TooSmall,
    Tilted,
    Overexposed,
    TooDark,
    UnevenLight,
    /// Something lies over the patches.
    Covered,
    Moving,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// What a camera's chart reading is for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChartRole {
    /// There is no reference yet: this camera can become it.
    #[default]
    First,
    /// This camera is the reference.
    Reference,
    /// This camera is matched to the reference.
    Other,
    #[serde(other)]
    Unknown,
}

/// What only a person can do about the exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChartAdvice {
    /// The camera is so much darker than the reference that its aperture has to make up for it.
    MoreLight,
    LessLight,
    #[serde(other)]
    Unknown,
}

/// How far two readings are apart, in CIE Lab units (Delta E 1976). About 2 is what an eye notices
/// side by side.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ChartError {
    /// The mean of the patches.
    pub mean: f64,
    /// The worst patch.
    pub worst: f64,
}

/// The reference reading, as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartReference {
    pub camera: String,
    /// Service wall clock, ms since the epoch.
    pub taken_ms: u64,
}

/// A stored match of a camera, as the panel shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartMatch {
    /// The camera it was matched to.
    pub reference: String,
    pub saved_ms: u64,
    /// The error the write should have left.
    pub expected: ChartError,
}

/// `GET /api/cameras/<id>/chart`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChartReport {
    pub status: ChartStatus,
    pub role: ChartRole,
    /// The pictures taken so far and those needed.
    pub taken: usize,
    pub needed: usize,
    /// When the reading ended; it is also the version of `chart.jpg`. `None` = there is no picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken_ms: Option<u64>,
    /// The middles of the brown, bluish green, black and white patch, in parts of the picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corners: Option<[[f64; 2]; 4]>,
    /// The patches as the camera shows them, 0 to 1.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<[f64; 3]>,
    /// The same patches on the reference camera.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub goal: Vec<[f64; 3]>,
    /// The patches that do not count (covered or overexposed).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<ChartReference>,
    /// The reference camera has other values than when it was read: it has to be read again first.
    pub reference_moved: bool,
    /// How far this camera is from the reference, and how far it should be after the proposal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ChartError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<ChartError>,
    /// What a press of "apply" writes. On the reference camera (or without one) only the white
    /// balance that makes the greys grey.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub proposal: Vec<GradeChange>,
    /// The proposal stops at the end of what may be corrected.
    pub limited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<ChartAdvice>,
    /// The camera is near enough to the reference and there is nothing to write.
    pub fits: bool,
    /// `fits`, and the stored match says something else or is missing: "apply" stores it, without
    /// a write.
    pub keeps: bool,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub matched: Option<ChartMatch>,
    /// Whether "undo" has something to take back.
    pub undo: bool,
    /// The grader's automatic mode runs on this camera, so its colours do not hold still.
    pub automatic: bool,
    /// As in the grader's report: `None` = the tally cannot tell.
    pub on_air: Option<bool>,
    /// Whether the colour corrector acts (Blackmagic RAW).
    pub corrector: Option<bool>,
}

/// `POST …/chart/read`. With `corners` nothing is searched: the pictures of the last reading are
/// read there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartRead {
    /// The middles of the four corner patches in any order, in parts of the picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corners: Option<[[f64; 2]; 4]>,
}
