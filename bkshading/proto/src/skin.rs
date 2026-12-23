//! The skin helper (shading#85): what the service says about the face in a camera's picture.
//!
//! Pure wire types plus the one colour description both sides use: the hue on the Rec.709
//! vectorscope and the saturation RELATIVE to the brightness, so neither the exposure nor how dark
//! a person's skin is changes them.

use serde::{Deserialize, Serialize};

/// The skin line of the vectorscope, in degrees: skin of any tone lies near it.
pub const SKIN_LINE_HUE: f64 = 123.0;

/// Rec.709 luma weights.
pub const LUMA: [f64; 3] = [0.2126, 0.7152, 0.0722];
/// `B - Y` and `R - Y` per unit of Cb and Cr.
const CB_SPAN: f64 = 2.0 * (1.0 - LUMA[2]);
const CR_SPAN: f64 = 2.0 * (1.0 - LUMA[0]);

/// A colour without its brightness.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SkinColor {
    /// Degrees on the vectorscope, Cb to the right and Cr up: red 103, skin 123, yellow 175.
    pub hue: f64,
    /// The distance from grey over the brightness: 0 = grey, skin about 0.1 to 0.35.
    pub saturation: f64,
}

impl SkinColor {
    /// From Cb and Cr divided by the luma.
    pub fn from_cb_cr(cb: f64, cr: f64) -> Self {
        SkinColor {
            hue: cr.atan2(cb).to_degrees().rem_euclid(360.0),
            saturation: cb.hypot(cr),
        }
    }

    /// Cb and Cr over the luma.
    pub fn cb_cr(&self) -> (f64, f64) {
        let (sin, cos) = self.hue.to_radians().sin_cos();
        (self.saturation * cos, self.saturation * sin)
    }

    /// Red, green and blue at luma 1. A colour outside RGB gives a part below 0.
    pub fn rgb(&self) -> [f64; 3] {
        let (cb, cr) = self.cb_cr();
        let red = 1.0 + CR_SPAN * cr;
        let blue = 1.0 + CB_SPAN * cb;
        [red, (1.0 - LUMA[0] * red - LUMA[2] * blue) / LUMA[1], blue]
    }

    /// How far apart two colours are, in units of saturation.
    pub fn distance(&self, other: &SkinColor) -> f64 {
        let ((ab, ar), (bb, br)) = (self.cb_cr(), other.cb_cr());
        (ab - bb).hypot(ar - br)
    }

    /// How many degrees this hue lies past the skin line: above 0 towards yellow and green, below
    /// 0 towards red and magenta.
    pub fn past_line(&self) -> f64 {
        hue_past(self.hue, SKIN_LINE_HUE)
    }
}

/// `hue - from` the short way round, in -180..180.
pub fn hue_past(hue: f64, from: f64) -> f64 {
    (hue - from + 180.0).rem_euclid(360.0) - 180.0
}

/// Cb and Cr over the luma of an RGB value; `None` for black.
pub fn cb_cr_of(rgb: [f64; 3]) -> Option<(f64, f64)> {
    let luma: f64 = rgb.iter().zip(LUMA).map(|(v, w)| v * w).sum();
    (luma > 0.0).then(|| {
        (
            (rgb[2] / luma - 1.0) / CB_SPAN,
            (rgb[0] / luma - 1.0) / CR_SPAN,
        )
    })
}

/// What the helper sees now. Only [`SkinStatus::Proposal`] comes with values to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkinStatus {
    /// No fresh picture from the camera.
    NoPicture,
    NoFace,
    FaceTooSmall,
    TooDark,
    Overexposed,
    /// The face is lit by a coloured light: white balance is not what is wrong.
    ColouredLight,
    /// Not enough steady readings yet.
    Measuring,
    Good,
    Proposal,
    /// The skin is off, but the camera does not report its white balance.
    NoWhiteBalance,
    /// The skin is off, but the white balance is at the end of its range that way.
    AtLimit,
    /// The measurement itself does not work (the service's log says why).
    Failed,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// The measured skin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SkinReading {
    #[serde(flatten)]
    pub color: SkinColor,
    /// The luma of the skin in the picture, 0 to 1. Advice only, never part of the target.
    pub brightness: f64,
}

/// A white balance: Kelvin and tint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhiteBalance {
    pub kelvin: i64,
    pub tint: i64,
}

/// The proposed step: `to` is what the panel writes, `from` what the camera had when it was
/// measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkinProposal {
    pub from: WhiteBalance,
    pub to: WhiteBalance,
}

/// The venue's reference: the skin of one camera the operator called good.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinReference {
    /// The camera it was taken from.
    pub camera: String,
    #[serde(flatten)]
    pub color: SkinColor,
    /// When (service wall clock, ms since the epoch).
    pub saved_at_ms: u64,
}

/// Where the face is, in parts of the picture (0 to 1): `x`, `y` is the top left corner, cut at the
/// picture's edges.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FaceBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Who found the face that was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FaceSource {
    /// The autofocus service on the camera.
    Autofocus,
    /// The shading service's own detector.
    Own,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// `GET /api/cameras/<id>/skin`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkinReport {
    pub status: SkinStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<SkinReading>,
    /// What the skin is compared with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SkinColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<SkinProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<SkinReference>,
    /// `None` = nothing was measured in the last seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faces: Option<FaceSource>,
    /// The face of the last measurement, also when its skin could not be read; `None` without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<FaceBox>,
}

impl SkinReport {
    /// A report with a status alone.
    pub fn only(status: SkinStatus) -> Self {
        SkinReport {
            status,
            reading: None,
            target: None,
            proposal: None,
            reference: None,
            faces: None,
            face: None,
        }
    }
}

/// `PUT /api/skin/reference`: take the skin of this camera as the venue's reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkinReferencePut {
    pub camera: String,
}

/// Why no reference was stored. Answered as 200 `{"error": <word>}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkinRefusal {
    UnknownCamera,
    /// The camera has no steady reading of a face now.
    NoReading,
    /// That reading is a face in a coloured light.
    ColouredLight,
    Malformed,
}

impl SkinRefusal {
    /// The wire word.
    pub fn text(self) -> &'static str {
        match self {
            SkinRefusal::UnknownCamera => "unknown-camera",
            SkinRefusal::NoReading => "no-reading",
            SkinRefusal::ColouredLight => "coloured-light",
            SkinRefusal::Malformed => "malformed",
        }
    }
}
