//! From the places of the patches to their colours, or a plain reason why they cannot be used
//! (shading#86), pure.

use bkshading_proto::chart::{ChartStatus, PATCHES};
use bkshading_proto::skin::LUMA;
use serde::{Deserialize, Serialize};

use super::fit::{distance, likeness, place, Equations, Plane, Point, Rgb};
use crate::preview::frame::RawFrame;
use crate::skin::measure::median;

/// The part of a patch around its middle that is read, in distances between patches.
const HALF: f64 = 0.27;
/// So many places of a patch are read, each way.
const PLACES: usize = 14;
/// A channel this high is clipped, and a patch with so many clipped places is overexposed.
const CLIPPED: u8 = 250;
const MAX_CLIPPED: f64 = 0.1;
/// The quarters of an even patch do not differ more.
const EVEN: f64 = 0.10;
/// A grey patch leans to a colour as its two neighbours do, as a part of the signal.
const GREY: f64 = 0.05;
/// Closer together than this part of the picture's width the patches run into each other: 12 pixels
/// of a camera's 1920. In a picture made smaller each pixel is the mean of those it covers, so it
/// counts by what the camera sees (shading#116).
const MIN_PITCH: f64 = 12.0 / 1920.0;
/// And never closer than so many pixels.
const MIN_PIXELS: f64 = 6.0;
/// The shorter side of a tilted patch over the longer one. 0.62 = turned away by about 50 degrees,
/// where the surface begins to shine.
const MIN_TILT: f64 = 0.62;
/// The white patch must be so bright, and so much brighter than the black one.
const DARK_WHITE: f64 = 0.33;
const FLAT: f64 = 0.20;
/// How much brighter one end of the chart shows than the other, as a part of the signal. 0.2 is a
/// light about 1.5 times as strong.
const MAX_UNEVEN: f64 = 0.20;
/// Further than this part of a patch between two pictures it was moving.
const MAX_MOVED: f64 = 0.35;
/// So many patches may be missing, none of them a grey one.
const MAX_IGNORED: usize = 2;
/// The first grey patch, the white one.
pub const WHITE: usize = 18;
pub const BLACK: usize = 23;

/// One patch of one picture.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Patch {
    rgb: Rgb,
    even: bool,
    clipped: bool,
}

/// The patches of one picture.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRead {
    plane: Plane,
    size: (f64, f64),
    patches: [Patch; PATCHES],
}

/// The chart as a camera shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// 0 to 1.
    pub patches: [Rgb; PATCHES],
    /// The patches that do not count.
    pub ignored: Vec<usize>,
}

pub fn luma(rgb: Rgb) -> f64 {
    rgb.iter().zip(LUMA).map(|(v, k)| v * k).sum()
}

/// The patches of `frame` at `plane`; `None` when the chart leaves the picture.
pub fn read(frame: &RawFrame, plane: &Plane) -> Option<FrameRead> {
    let (w, h) = (f64::from(frame.width), f64::from(frame.height));
    let mut patches = [Patch::default(); PATCHES];
    for (i, patch) in patches.iter_mut().enumerate() {
        let (u, v) = place(i);
        let mut all: [Vec<f64>; 3] = Default::default();
        let mut quarters = [[0.0f64; 3]; 4];
        let mut clipped = 0;
        for k in 0..PLACES * PLACES {
            let (column, row) = (k % PLACES, k / PLACES);
            let part = |n: usize| ((n as f64 + 0.5) / PLACES as f64 * 2.0 - 1.0) * HALF;
            let (x, y) = plane.at((u + part(column), v + part(row)));
            if !(x >= 0.0 && y >= 0.0 && x < w && y < h) {
                return None;
            }
            let at = (y as usize * frame.width as usize + x as usize) * 3;
            let p = &frame.rgb[at..at + 3];
            clipped += usize::from(p.iter().any(|v| *v >= CLIPPED));
            let quarter = 2 * (row * 2 / PLACES) + column * 2 / PLACES;
            for (channel, v) in p.iter().enumerate() {
                let v = f64::from(*v) / 255.0;
                all[channel].push(v);
                quarters[quarter][channel] += v / (PLACES * PLACES / 4) as f64;
            }
        }
        let spread = |c: usize| {
            let q = quarters.iter().map(|q| q[c]);
            q.clone().fold(0.0, f64::max) - q.fold(1.0, f64::min)
        };
        *patch = Patch {
            rgb: all.map(middle_mean),
            even: (0..3).all(|c| spread(c) <= EVEN),
            clipped: clipped as f64 > MAX_CLIPPED * (PLACES * PLACES) as f64,
        };
    }
    Some(FrameRead {
        plane: *plane,
        size: (w, h),
        patches,
    })
}

/// The mean of the middle half: finer than the steps of a picture, and no dust counts.
fn middle_mean(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let middle = &v[v.len() / 4..v.len() * 3 / 4];
    middle.iter().sum::<f64>() / middle.len().max(1) as f64
}

impl FrameRead {
    /// The distances between patches near the middle, along the rows and the columns.
    fn pitches(&self) -> (f64, f64) {
        let at = |p: Point| self.plane.at(p);
        (
            distance(at((2.0, 1.5)), at((3.0, 1.5))),
            distance(at((2.5, 1.0)), at((2.5, 2.0))),
        )
    }

    /// The middles of the four corner patches, in parts of the picture.
    pub fn corners(&self) -> [[f64; 2]; 4] {
        [(0.0, 0.0), (5.0, 0.0), (5.0, 3.0), (0.0, 3.0)].map(|c| {
            let (x, y) = self.plane.at(c);
            [x / self.size.0, y / self.size.1]
        })
    }

    fn moved(&self, other: &FrameRead) -> bool {
        let reach = self.pitches().0.min(self.pitches().1) * MAX_MOVED;
        (0..PATCHES).any(|i| {
            let at = place(i);
            distance(self.plane.at(at), other.plane.at(at)) > reach
        })
    }
}

/// One reading out of several pictures, or why there is none. The reasons come in the order in
/// which a person can do something about them.
pub fn judge(frames: &[FrameRead]) -> Result<Reading, ChartStatus> {
    let first = frames.first().ok_or(ChartStatus::NotFound)?;
    if frames.iter().any(|f| f.moved(first)) {
        return Err(ChartStatus::Moving);
    }
    let (across, down) = first.pitches();
    let least = (first.size.0 * MIN_PITCH).max(MIN_PIXELS);
    if across.min(down) < least && across.max(down) * MIN_TILT < least {
        return Err(ChartStatus::TooSmall);
    }
    if across.min(down) < MIN_TILT * across.max(down) {
        return Err(ChartStatus::Tilted);
    }
    let of = |i: usize, c: usize| median(frames.iter().map(|f| f.patches[i].rgb[c]).collect());
    let mut patches = [[0.0; 3]; PATCHES];
    for (i, p) in patches.iter_mut().enumerate() {
        for (c, v) in p.iter_mut().enumerate() {
            *v = of(i, c).unwrap_or_default();
        }
    }
    let most = |f: fn(&Patch) -> bool, i: usize| {
        2 * frames.iter().filter(|x| f(&x.patches[i])).count() > frames.len()
    };
    let clipped: Vec<usize> = (0..PATCHES).filter(|i| most(|p| p.clipped, *i)).collect();
    // The white one alone may be at its end: the other greys say the same.
    if clipped.len() > MAX_IGNORED || clipped.iter().any(|i| *i > WHITE) {
        return Err(ChartStatus::Overexposed);
    }
    let like = likeness(&patches).ok_or(ChartStatus::NotFound)?;
    // A finger is about as bright as a grey patch, but the greys keep one colour.
    let coloured = |i: &usize| {
        // A white one at its end has lost that colour.
        let near = [i.wrapping_sub(1), i + 1];
        let near: Vec<usize> = near.into_iter().filter(|n| !clipped.contains(n)).collect();
        (WHITE + 1..BLACK).contains(i)
            && [0, 2].iter().any(|c| {
                let own = |i: usize| patches[i][*c] - patches[i][1];
                let theirs: f64 = near.iter().map(|n| own(*n)).sum();
                (own(*i) - theirs / near.len().max(1) as f64).abs() > GREY
            })
    };
    let odd = |i: &usize| like.wrong.contains(i) || coloured(i) || most(|p| !p.even, *i);
    let covered: Vec<usize> = (0..PATCHES)
        .filter(|i| !clipped.contains(i) && odd(i))
        .collect();
    // A dark picture first: there the greys and the frame are one.
    if !covered.contains(&WHITE) {
        let (white, black) = (luma(patches[WHITE]), luma(patches[BLACK]));
        if white < DARK_WHITE || white - black < FLAT {
            return Err(ChartStatus::TooDark);
        }
    }
    if covered.len() + clipped.len() > MAX_IGNORED || covered.iter().any(|i| *i >= WHITE) {
        return Err(ChartStatus::Covered);
    }
    let mut ignored = [clipped, covered].concat();
    ignored.sort_unstable();
    let mut e = Equations::<3>::default();
    for i in (0..PATCHES).filter(|i| !ignored.contains(i)) {
        let ((u, v), own) = (place(i), luma(like.expected[i]));
        e.add(
            [own * (u / 5.0 - 0.5), own * (v / 3.0 - 0.5), own],
            luma(patches[i]) - own,
        );
    }
    let slope = e.solve().ok_or(ChartStatus::NotFound)?;
    if slope[0].abs() + slope[1].abs() > MAX_UNEVEN {
        return Err(ChartStatus::UnevenLight);
    }
    Ok(Reading { patches, ignored })
}
