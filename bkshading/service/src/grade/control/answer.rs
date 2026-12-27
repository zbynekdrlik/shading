//! How the picture answers the corrector: measured on cam5 (23.12.2026, Pocket 4K, Blackmagic RAW
//! 12:1, HDMI LUT on, around "Film warm"; the table is on shading#90). All levels are 0..1 of the
//! shown picture, behind the LUT. Kelvin and tint are in `skin/propose.rs`.

/// Brightness of a face per 1.0 of the gamma wheel's luma: 0.89 to 0.93 between 0.35 and 0.6.
pub const FACE_PER_GAMMA: f64 = 0.9;
/// Black level per 1.0 of the lift wheel's luma, where the black is high enough to correct
/// (0.05 to 0.1). In a deep black it is 0.3.
pub const BLACK_PER_LIFT: f64 = 0.55;
/// Lift moves a face more than the black.
pub const FACE_PER_LIFT: f64 = 1.45;
pub const BLACK_PER_GAMMA: f64 = 0.1;
/// A brighter picture is a paler one: the logarithm of the colour's strength per 1.0.
const PALER_PER_GAMMA: f64 = 1.6;
const PALER_PER_LIFT: f64 = 3.0;
/// More contrast is more colour, in the same unit.
const STRONGER_PER_CONTRAST: f64 = 1.5;

/// A level after the contrast went up by `more`: it turns around 0.69 and spares the ends.
pub fn contrast(level: f64, more: f64) -> f64 {
    let v = level.clamp(0.0, 1.0);
    level + 6.0 * more * v * (1.0 - v) * (v - 0.69)
}

/// What the colours are multiplied by when the contrast goes up by `more`.
pub fn stronger(more: f64) -> f64 {
    (STRONGER_PER_CONTRAST * more).exp()
}

/// What the colours are multiplied by when the two luma wheels go up by so much.
pub fn paler(gamma: f64, lift: f64) -> f64 {
    (-PALER_PER_GAMMA * gamma - PALER_PER_LIFT * lift).exp()
}
