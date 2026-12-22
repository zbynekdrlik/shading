//! The skin helper's test pictures (shading#85): two public domain portraits, and what the
//! camera's white balance does to a picture, as measured on cam5.
#![allow(dead_code)]

use bkshading::preview::frame::RawFrame;
use bkshading_proto::skin::WhiteBalance;

fn ppm(bytes: &[u8]) -> RawFrame {
    let pixels = bytes
        .strip_prefix(b"P6\n320 180\n255\n")
        .expect("the fixture's header");
    let frame = RawFrame::new(320, 180, pixels.to_vec());
    assert!(frame.is_valid());
    frame
}

pub fn collins() -> RawFrame {
    ppm(include_bytes!("../../fixtures/skin/collins.ppm"))
}

pub fn bluford() -> RawFrame {
    ppm(include_bytes!("../../fixtures/skin/bluford.ppm"))
}

/// Every pixel times `gain`.
pub fn lit(frame: &RawFrame, gain: [f64; 3]) -> RawFrame {
    let mut out = frame.clone();
    for (i, v) in out.rgb.iter_mut().enumerate() {
        *v = (f64::from(*v) * gain[i % 3]).round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// `frame` resized to `width` x `height` by the nearest pixel.
pub fn resized(frame: &RawFrame, width: u32, height: u32) -> RawFrame {
    let mut rgb = Vec::with_capacity(RawFrame::expected_len(width, height));
    for y in 0..height {
        for x in 0..width {
            let (sx, sy) = (x * frame.width / width, y * frame.height / height);
            let at = ((sy * frame.width + sx) * 3) as usize;
            rgb.extend_from_slice(&frame.rgb[at..at + 3]);
        }
    }
    RawFrame::new(width, height, rgb)
}

/// A black picture with `parts` (a frame and where its corner goes).
pub fn collage(width: u32, height: u32, parts: &[(&RawFrame, u32, u32)]) -> RawFrame {
    let mut out = RawFrame::new(
        width,
        height,
        vec![0; RawFrame::expected_len(width, height)],
    );
    for (part, left, top) in parts {
        for y in 0..part.height {
            let from = (y * part.width * 3) as usize;
            let to = (((top + y) * width + left) * 3) as usize;
            let len = (part.width * 3) as usize;
            out.rgb[to..to + len].copy_from_slice(&part.rgb[from..from + len]);
        }
    }
    out
}

/// Red/green and blue/green of the lit strips, cam5, 22.12.2026 (the ticket's table).
const KELVIN: [(f64, f64, f64); 4] = [
    (3600.0, 0.875, 1.047),
    (4500.0, 0.961, 0.948),
    (5600.0, 1.024, 0.838),
    (7000.0, 1.059, 0.748),
];
const TINT: [(f64, f64, f64); 3] = [
    (-25.0, 0.919, 0.866),
    (0.0, 0.961, 0.948),
    (25.0, 1.016, 1.007),
];

/// The two ratios at `x`, straight between the measured points and past their ends.
fn between(table: &[(f64, f64, f64)], x: f64) -> (f64, f64) {
    let i = table[1..table.len() - 1].iter().filter(|p| x > p.0).count();
    let (a, b) = (table[i], table[i + 1]);
    let part = (x - a.0) / (b.0 - a.0);
    (a.1 + (b.1 - a.1) * part, a.2 + (b.2 - a.2) * part)
}

/// What the camera shows with `wb` of a scene that looks like `frame` at `right`.
pub fn shot(frame: &RawFrame, right: WhiteBalance, wb: WhiteBalance) -> RawFrame {
    let of = |w: WhiteBalance| {
        let (k, t) = (
            between(&KELVIN, w.kelvin as f64),
            between(&TINT, w.tint as f64),
        );
        (k.0 * t.0, k.1 * t.1)
    };
    let (now, good) = (of(wb), of(right));
    lit(frame, [now.0 / good.0, 1.0, now.1 / good.1])
}

pub fn wb(kelvin: i64, tint: i64) -> WhiteBalance {
    WhiteBalance { kelvin, tint }
}
