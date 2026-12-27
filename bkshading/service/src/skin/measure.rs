//! The skin of one face in one picture (shading#85), pure.
//!
//! The cheeks and the forehead of the face box, of these the pixels of middle brightness (hair,
//! beard, eyes and the shadow side are darker, shine is brighter), and of those the median: a few
//! wrong pixels do not move it.
//!
//! [`face_light`] is another reading of the same face, only of its brightness, for the exposure ride
//! (shading#130): it holds also while the head moves away from the last box.

use bkshading_proto::skin::{cb_cr_of, SkinColor, SkinReading, SkinStatus, LUMA};

use crate::preview::frame::RawFrame;
use crate::skin::detector::Face;

/// The parts of the face box that are read, `(left, top, right, bottom)` in parts of it.
const PATCHES: [(f64, f64, f64, f64); 3] = [
    (0.30, 0.10, 0.70, 0.26),
    (0.14, 0.45, 0.36, 0.66),
    (0.64, 0.45, 0.86, 0.66),
];
/// A narrower face has too few pixels of skin to read.
pub const MIN_FACE_PX: f64 = 24.0;
/// The pixels kept, by brightness: from the darkest `.0` to `.1`.
const KEEP: (f64, f64) = (0.40, 0.90);
/// A channel this high is clipped: its colour is lost.
const CLIPPED: u8 = 250;
/// More clipped pixels than this part and the face is overexposed.
const MAX_CLIPPED: f64 = 0.35;
/// Darker skin than this is mostly noise and the picture's black level.
const MIN_LUMA: f64 = 0.12;

/// The place [`face_light`] reads, from the middle of the box in widths and heights of it.
const AROUND: (f64, f64, f64, f64) = (-0.95, -0.75, 0.95, 0.35);
/// A smaller part of the picture's width than this is no face to go by.
const MIN_WIDTH: f64 = 0.03;
/// Fewer pixels of skin than this part of the box are no face.
const MIN_SKIN: f64 = 0.12;
/// The skin's light: this part of its pixels is darker.
const LIGHT_AT: f64 = 0.62;
/// A darker pixel is no skin to go by, and a darker face none.
const DARK_PIXEL: f64 = 0.14;
const DARK_FACE: f64 = 0.16;
/// What a face too bright to be read stands for: it must not hold a wheel that made it so bright.
const BURNT: f64 = 0.90;

/// How bright the skin around the last box of `face` is; `None` = nothing to go by. The box is new
/// only about once a second and the head moves in between, so every skin-coloured pixel in a wider
/// place counts: on cam5 it read 0.53 to 0.57 where the three patches read 0.63 to 0.69 (27.12.2026).
/// A blue or green stage light leaves no such pixel.
pub fn face_light(frame: &RawFrame, face: &Face) -> Option<f64> {
    if !frame.is_valid() || face.width < MIN_WIDTH * f64::from(frame.width) {
        return None;
    }
    let mut skin = Vec::new();
    let (mut inside, mut burnt) = (0u32, 0u32);
    let (w, h) = (frame.width as usize, frame.height as usize);
    // A negative place saturates to 0.
    let x = |part: f64| ((face.x + part * face.width) as usize).min(w);
    let y = |part: f64| ((face.y + part * face.height) as usize).min(h);
    for row in (y(AROUND.1)..y(AROUND.3)).step_by(2) {
        for col in (x(AROUND.0)..x(AROUND.2)).step_by(2) {
            let at = (row * w + col) * 3;
            let [r, g, b] = [0, 1, 2].map(|c| f64::from(frame.rgb[at + c]) / 255.0);
            let clipped = r.max(g).max(b) * 255.0 >= f64::from(CLIPPED);
            if (x(-0.5)..x(0.5)).contains(&col) && row >= y(-0.5) {
                inside += 1;
                burnt += u32::from(clipped);
            }
            let luma = r * LUMA[0] + g * LUMA[1] + b * LUMA[2];
            let warm = r > g * 1.03 && g > b * 0.98 && r < g * 2.2;
            if warm && !clipped && luma > DARK_PIXEL {
                skin.push(luma);
            }
        }
    }
    if f64::from(burnt) > MAX_CLIPPED * f64::from(inside.max(1)) {
        return Some(BURNT);
    }
    // Every second pixel of every second line was looked at.
    if (skin.len() as f64) < MIN_SKIN * face.width * face.height / 4.0 {
        return None;
    }
    skin.sort_by(f64::total_cmp);
    let at = (LIGHT_AT * skin.len() as f64) as usize;
    skin.get(at).copied().filter(|v| *v >= DARK_FACE)
}

/// The colour of the skin of `face`, or why it cannot be told.
pub fn read_skin(frame: &RawFrame, face: &Face) -> Result<SkinReading, SkinStatus> {
    if face.width < MIN_FACE_PX {
        return Err(SkinStatus::FaceTooSmall);
    }
    let mut pixels: Vec<(f64, [u8; 3])> = Vec::new();
    for patch in PATCHES {
        collect(frame, face, patch, &mut pixels);
    }
    if pixels.is_empty() {
        return Err(SkinStatus::FaceTooSmall);
    }
    let clipped = pixels
        .iter()
        .filter(|(_, p)| p.iter().any(|v| *v >= CLIPPED))
        .count();
    if clipped as f64 > MAX_CLIPPED * pixels.len() as f64 {
        return Err(SkinStatus::Overexposed);
    }
    pixels.retain(|(_, p)| p.iter().all(|v| *v < CLIPPED));
    pixels.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |part: f64| (part * pixels.len() as f64) as usize;
    let kept = &pixels[at(KEEP.0)..at(KEEP.1).max(at(KEEP.0) + 1)];
    let brightness = kept[kept.len() / 2].0;
    if brightness < MIN_LUMA {
        return Err(SkinStatus::TooDark);
    }
    let (cb, cr): (Vec<f64>, Vec<f64>) = kept
        .iter()
        .filter_map(|(_, p)| cb_cr_of(p.map(f64::from)))
        .unzip();
    match (median(cb), median(cr)) {
        (Some(cb), Some(cr)) => Ok(SkinReading {
            color: SkinColor::from_cb_cr(cb, cr),
            brightness,
        }),
        _ => Err(SkinStatus::TooDark),
    }
}

/// Adds the pixels of `patch` with their luma (0..1).
fn collect(
    frame: &RawFrame,
    face: &Face,
    (left, top, right, bottom): (f64, f64, f64, f64),
    into: &mut Vec<(f64, [u8; 3])>,
) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    // A negative place saturates to 0.
    let x = |part: f64| ((face.x + (part - 0.5) * face.width) as usize).min(w);
    let y = |part: f64| ((face.y + (part - 0.5) * face.height) as usize).min(h);
    for row in y(top)..y(bottom) {
        let line = &frame.rgb[(row * w + x(left)) * 3..(row * w + x(right)) * 3];
        for p in line.as_chunks::<3>().0 {
            let luma: f64 = p.iter().zip(LUMA).map(|(v, k)| f64::from(*v) * k).sum();
            into.push((luma / 255.0, *p));
        }
    }
}

/// The middle value; `None` for none.
pub fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}
