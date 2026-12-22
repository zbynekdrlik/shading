//! The skin of one face in one picture (shading#85), pure.
//!
//! The cheeks and the forehead of the face box, of these the pixels of middle brightness (hair,
//! beard, eyes and the shadow side are darker, shine is brighter), and of those the median: a few
//! wrong pixels do not move it.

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
