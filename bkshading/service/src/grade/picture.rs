//! The whole picture in numbers (shading#90), pure: levels, clipped parts, the saturation and the
//! colour of its dark, middle and bright parts.
//!
//! The grader steers only the black level by them. The rest is shown and logged: the mean colour
//! and saturation of a stage follow what stands on it, so steering by them would grade the
//! backdrop.

use bkshading_proto::grade::Picture;
use bkshading_proto::skin::{cb_cr_of, SkinColor, LUMA};

use crate::preview::frame::RawFrame;
use crate::skin::measure::median;

/// Every second pixel of every second line is enough for statistics.
const STRIDE: usize = 2;
/// A channel this high is clipped.
const CLIPPED: u8 = 250;
/// A pixel with every channel this low is black.
const BLACK: u8 = 2;
/// The luma between dark and middle, and middle and bright.
const BANDS: (f64, f64) = (0.25, 0.60);
/// A band with fewer than this part of the pixels has no colour of its own.
const MIN_BAND: f64 = 0.01;

/// The statistics of `frame`; `None` for a broken one.
pub fn measure(frame: &RawFrame) -> Option<Picture> {
    if !frame.is_valid() {
        return None;
    }
    let width = frame.width as usize;
    let mut levels = [0u32; 256];
    let mut bands = [(0u32, [0f64; 3]); 3];
    let (mut count, mut low, mut high, mut saturation) = (0u32, 0u32, 0u32, 0.0);
    for line in frame.rgb.chunks_exact(width * 3).step_by(STRIDE) {
        for p in line.as_chunks::<3>().0.iter().step_by(STRIDE) {
            let rgb = p.map(f64::from);
            let luma: f64 = rgb.iter().zip(LUMA).map(|(v, k)| v * k).sum();
            count += 1;
            levels[(luma.round() as usize).min(255)] += 1;
            high += u32::from(p.iter().any(|v| *v >= CLIPPED));
            low += u32::from(p.iter().all(|v| *v <= BLACK));
            // Near black the ratio to the luma is noise.
            if luma > 8.0 {
                if let Some((cb, cr)) = cb_cr_of(rgb) {
                    saturation += cb.hypot(cr);
                }
            }
            let band = match luma / 255.0 {
                l if l < BANDS.0 => 0,
                l if l < BANDS.1 => 1,
                _ => 2,
            };
            bands[band].0 += 1;
            for (sum, v) in bands[band].1.iter_mut().zip(rgb) {
                *sum += v;
            }
        }
    }
    let part = |n: u32| f64::from(n) / f64::from(count.max(1));
    let level = |wanted: f64| {
        let mut seen = 0;
        let at = levels.iter().position(|n| {
            seen += n;
            part(seen) >= wanted
        });
        at.unwrap_or(255) as f64 / 255.0
    };
    let color = |(n, sum): (u32, [f64; 3])| {
        let (cb, cr) = cb_cr_of(sum).filter(|_| part(n) >= MIN_BAND)?;
        Some(SkinColor::from_cb_cr(cb, cr))
    };
    Some(Picture {
        black: level(0.01),
        middle: level(0.50),
        white: level(0.99),
        clipped_black: part(low),
        clipped_white: part(high),
        saturation: saturation / f64::from(count.max(1)),
        shadows: color(bands[0]),
        midtones: color(bands[1]),
        highlights: color(bands[2]),
    })
}

/// The middle of several pictures' numbers; the colours are the last picture's. `None` for none.
pub fn middle(pictures: &[Picture]) -> Option<Picture> {
    let of = |f: fn(&Picture) -> f64| median(pictures.iter().map(f).collect());
    Some(Picture {
        black: of(|p| p.black)?,
        middle: of(|p| p.middle)?,
        white: of(|p| p.white)?,
        clipped_black: of(|p| p.clipped_black)?,
        clipped_white: of(|p| p.clipped_white)?,
        saturation: of(|p| p.saturation)?,
        ..*pictures.last()?
    })
}
