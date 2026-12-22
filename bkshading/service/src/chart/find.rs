//! Finds the ColorChecker Classic in a picture (shading#86), pure.
//!
//! The patches are even-coloured parallelograms on black: [`blobs`] collects everything like that,
//! [`lattice`] looks for blobs that stand in rows and columns, and [`fits`] asks whether the colours
//! at the 24 places follow the published ones. A stage is full of even squares, so only that last
//! question decides; a grid of other colours scores far below [`MIN_LIKENESS`].

use std::collections::{HashMap, VecDeque};

use bkshading_proto::chart::{COLUMNS, PATCHES};

use super::fit::{distance, likeness, place, Plane, Point, Rgb};
use crate::preview::frame::RawFrame;

/// The picture is searched at about this width first, and at twice of it when nothing was there.
const WIDTH: usize = 640;
/// The steps between neighbouring pixels that still belong to one patch: a soft picture needs a
/// small one, a noisy one a large one.
const STEPS: [f32; 4] = [0.016, 0.028, 0.047, 0.08];
/// The smallest patch, as the root of its pixels.
const MIN_SIZE: f64 = 4.0;
/// How well a blob fills the parallelogram of its own spread. 1 = it is one; an ellipse has 0.955.
const FILLED: (f64, f64) = (0.86, 1.12);
/// So many patches must stand in a lattice by themselves; the others may be covered or too dark
/// to tell from the frame.
const MIN_NODES: usize = 10;
/// The colours must follow the published ones so well.
const MIN_LIKENESS: f64 = 0.86;
/// Where a person pointed at the chart, less will do.
const MIN_LIKENESS_POINTED: f64 = 0.75;

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// From the places of the patches ([`place`]) to pixels of the frame.
    pub plane: Plane,
    pub likeness: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Search {
    Nothing,
    One(Found),
    /// The real chart and one on a screen, for example.
    Several,
}

/// A picture made smaller by a whole factor.
struct Image {
    width: usize,
    height: usize,
    factor: usize,
    px: Vec<[f32; 3]>,
}

impl Image {
    fn of(frame: &RawFrame, factor: usize) -> Image {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (width, height) = (w / factor, h / factor);
        let part = 1.0 / (255 * factor * factor) as f32;
        let mut px = vec![[0f32; 3]; width * height];
        for (y, line) in frame
            .rgb
            .chunks_exact(w * 3)
            .take(height * factor)
            .enumerate()
        {
            let out = &mut px[y / factor * width..][..width];
            let pixels = line.as_chunks::<3>().0;
            for (x, p) in pixels.iter().take(width * factor).enumerate() {
                for (sum, v) in out[x / factor].iter_mut().zip(p) {
                    *sum += f32::from(*v) * part;
                }
            }
        }
        Image {
            width,
            height,
            factor,
            px,
        }
    }

    /// The mean of each pixel and its neighbours, against noise.
    fn soft(&self) -> Vec<[f32; 3]> {
        let (w, h) = (self.width, self.height);
        let mean = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| {
            std::array::from_fn(|i| (a[i] + b[i] + c[i]) / 3.0)
        };
        let across: Vec<[f32; 3]> = (0..w * h)
            .map(|at| {
                let x = at % w;
                let (l, r) = (at - usize::from(x > 0), at + usize::from(x + 1 < w));
                mean(self.px[l], self.px[at], self.px[r])
            })
            .collect();
        (0..w * h)
            .map(|at| {
                let (u, d) = (
                    if at >= w { at - w } else { at },
                    if at + w < w * h { at + w } else { at },
                );
                mean(across[u], across[at], across[d])
            })
            .collect()
    }

    /// The mean colour around a patch's middle, `None` outside the picture.
    fn patch(&self, plane: &Plane, (u, v): Point) -> Option<Rgb> {
        let mut sum = [0.0; 3];
        for i in 0..25 {
            let (du, dv) = ((i % 5) as f64 - 2.0, (i / 5) as f64 - 2.0);
            let (x, y) = plane.at((u + du * 0.11, v + dv * 0.11));
            if !(x >= 0.0 && y >= 0.0 && x < self.width as f64 && y < self.height as f64) {
                return None;
            }
            let p = self.px[y as usize * self.width + x as usize];
            for (s, v) in sum.iter_mut().zip(p) {
                *s += f64::from(v) / 25.0;
            }
        }
        Some(sum)
    }
}

/// An even-coloured part of the picture that is as good as a parallelogram.
#[derive(Debug, Clone, Copy)]
struct Blob {
    at: Point,
    /// The root of its area.
    size: f64,
}

/// What is summed over the pixels of a blob.
#[derive(Clone, Copy, Default)]
struct Sums {
    n: f64,
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
    /// It touches the edge of the picture: its shape is not known.
    cut: bool,
}

impl Sums {
    fn blob(&self, largest: f64) -> Option<Blob> {
        let size = self.n.sqrt();
        if self.cut || !(MIN_SIZE..=largest).contains(&size) {
            return None;
        }
        let (x, y) = (self.x / self.n, self.y / self.n);
        // The spread of whole pixels, each a square of its own.
        let own = 1.0 / 12.0;
        let (xx, yy) = (
            self.xx / self.n - x * x + own,
            self.yy / self.n - y * y + own,
        );
        let xy = self.xy / self.n - x * y;
        let det = xx * yy - xy * xy;
        // 12 times the root of the determinant is the area of any parallelogram.
        let filled = self.n / (12.0 * det.max(1e-9).sqrt());
        // The longer axis over the shorter one.
        let (half, rest) = ((xx + yy) / 2.0, ((xx - yy) / 2.0).hypot(xy));
        let long = ((half + rest) / (half - rest).max(1e-9)).sqrt();
        (filled >= FILLED.0 && filled <= FILLED.1 && long < 2.6).then_some(Blob {
            at: (x + 0.5, y + 0.5),
            size,
        })
    }
}

/// The blobs of `soft` for every step size, one at each place.
fn blobs(soft: &[[f32; 3]], width: usize) -> Near {
    let height = soft.len() / width.max(1);
    let largest = width as f64 / COLUMNS as f64;
    let mut all = Near::default();
    for step in STEPS {
        let one = |a: usize, b: usize| {
            let off = |i: usize| (soft[a][i] - soft[b][i]).abs();
            off(0).max(off(1)).max(off(2)) < step
        };
        let mut parent: Vec<u32> = (0..soft.len() as u32).collect();
        fn root(parent: &mut [u32], mut at: u32) -> u32 {
            while parent[at as usize] != at {
                parent[at as usize] = parent[parent[at as usize] as usize];
                at = parent[at as usize];
            }
            at
        }
        for at in 0..soft.len() {
            let left = (at % width > 0 && one(at, at - 1)).then(|| at - 1);
            let up = (at >= width && one(at, at - width)).then(|| at - width);
            for other in [left, up].into_iter().flatten() {
                let (a, b) = (
                    root(&mut parent, at as u32),
                    root(&mut parent, other as u32),
                );
                parent[a.max(b) as usize] = a.min(b);
            }
        }
        let mut sums: Vec<Sums> = vec![Sums::default(); soft.len()];
        for at in 0..soft.len() {
            let (x, y) = (at % width, at / width);
            let s = &mut sums[root(&mut parent, at as u32) as usize];
            let (fx, fy) = (x as f64, y as f64);
            s.n += 1.0;
            s.x += fx;
            s.y += fy;
            s.xx += fx * fx;
            s.yy += fy * fy;
            s.xy += fx * fy;
            s.cut |= x == 0 || y == 0 || x + 1 == width || y + 1 == height;
        }
        for blob in sums.iter().filter_map(|s| s.blob(largest)) {
            all.add(blob);
        }
    }
    all
}

/// The blobs, and which of them are near a place.
#[derive(Default)]
struct Near {
    blobs: Vec<Blob>,
    cells: HashMap<(i32, i32), Vec<usize>>,
}

const CELL: f64 = 12.0;

impl Near {
    fn cell(at: Point) -> (i32, i32) {
        ((at.0 / CELL) as i32, (at.1 / CELL) as i32)
    }

    /// The blobs within `reach` of `at`.
    fn around(&self, at: Point, reach: f64) -> impl Iterator<Item = usize> + '_ {
        let (from, to) = (
            Self::cell((at.0 - reach, at.1 - reach)),
            Self::cell((at.0 + reach, at.1 + reach)),
        );
        (from.1..=to.1)
            .flat_map(move |y| (from.0..=to.0).map(move |x| (x, y)))
            .filter_map(|cell| self.cells.get(&cell))
            .flatten()
            .copied()
            .filter(move |i| distance(self.blobs[*i].at, at) <= reach)
    }

    /// The same patch at another step size counts once, in its larger shape.
    fn add(&mut self, blob: Blob) {
        let known = self
            .around(blob.at, blob.size * 0.25)
            .find(|i| like(&self.blobs[*i], &blob));
        if let Some(i) = known {
            if blob.size > self.blobs[i].size {
                self.blobs[i].size = blob.size;
            }
            return;
        }
        self.cells
            .entry(Self::cell(blob.at))
            .or_default()
            .push(self.blobs.len());
        self.blobs.push(blob);
    }
}

/// Whether two blobs may be patches of one chart.
fn like(a: &Blob, b: &Blob) -> bool {
    (0.58..1.72).contains(&(a.size / b.size))
}

type Step = (f64, f64);
type Nodes = HashMap<(i32, i32), usize>;

/// The rows and columns that go on from blob `seed` by the steps `u` and `v`.
fn grow(near: &Near, seed: usize, u: Step, v: Step) -> Nodes {
    let mut nodes: Nodes = HashMap::from([((0, 0), seed)]);
    let mut open = VecDeque::from([((0, 0), u, v)]);
    let mut taken = vec![seed];
    while let Some(((a, b), u, v)) = open.pop_front() {
        let from = near.blobs[nodes[&(a, b)]];
        for (da, db) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            let key = (a + da, b + db);
            // Longer than the chart either way: another thing.
            if nodes.contains_key(&key) || key.0.abs() > 7 || key.1.abs() > 7 {
                continue;
            }
            let step = if da != 0 { u } else { v };
            let sign = f64::from(da + db);
            let goal = (from.at.0 + sign * step.0, from.at.1 + sign * step.1);
            let reach = step.0.hypot(step.1) * 0.24;
            let next = near
                .around(goal, reach)
                .filter(|i| like(&near.blobs[*i], &from) && !taken.contains(i))
                .min_by(|x, y| {
                    let off = |i: &usize| distance(near.blobs[*i].at, goal);
                    off(x).total_cmp(&off(y))
                });
            let Some(next) = next else { continue };
            let to = near.blobs[next].at;
            let seen = (sign * (to.0 - from.at.0), sign * (to.1 - from.at.1));
            // The steps change slowly in perspective.
            let mix = |old: Step| ((old.0 + seen.0) / 2.0, (old.1 + seen.1) / 2.0);
            let (u, v) = if da != 0 { (mix(u), v) } else { (u, mix(v)) };
            nodes.insert(key, next);
            taken.push(next);
            open.push_back((key, u, v));
        }
    }
    nodes
}

/// The largest lattice through blob `seed`.
fn lattice(near: &Near, seed: usize) -> Nodes {
    let me = near.blobs[seed];
    let steps: Vec<Step> = near
        .around(me.at, me.size * 2.3)
        .filter(|i| *i != seed && like(&near.blobs[*i], &me))
        .map(|i| (near.blobs[i].at.0 - me.at.0, near.blobs[i].at.1 - me.at.1))
        .collect();
    let mut steps: Vec<(f64, Step)> = steps.into_iter().map(|s| (s.0.hypot(s.1), s)).collect();
    steps.sort_by(|a, b| a.0.total_cmp(&b.0));
    steps.truncate(8);
    let mut best = Nodes::new();
    for (lu, u) in &steps {
        for (lv, v) in &steps {
            // The turn from u to v goes as from a column to a row: no chart is seen from behind.
            let turn = (u.0 * v.1 - u.1 * v.0) / (lu * lv);
            // A diagonal is no row: it leans over the other step by more than half of it.
            let lean = (u.0 * v.0 + u.1 * v.1).abs() / lu.min(*lv).powi(2);
            if turn < 0.5 || lean > 0.6 || !(0.45..2.2).contains(&(lu / lv)) {
                continue;
            }
            let nodes = grow(near, seed, *u, *v);
            if nodes.len() > best.len() {
                best = nodes;
            }
        }
    }
    best
}

fn on_plane((a, b): (i32, i32)) -> Point {
    (f64::from(a), f64::from(b))
}

/// The perspective of some nodes of a lattice, without those that are off it.
fn plane_of(near: &Near, mut nodes: Vec<((i32, i32), usize)>) -> Option<Plane> {
    loop {
        if nodes.len() < MIN_NODES {
            return None;
        }
        let pairs: Vec<(Point, Point)> = nodes
            .iter()
            .map(|(k, i)| (on_plane(*k), near.blobs[*i].at))
            .collect();
        let plane = Plane::through(&pairs)?;
        let off = |(k, i): &((i32, i32), usize)| {
            let blob = near.blobs[*i];
            distance(plane.at(on_plane(*k)), blob.at) / blob.size
        };
        let worst = (0..nodes.len()).max_by(|a, b| off(&nodes[*a]).total_cmp(&off(&nodes[*b])))?;
        if off(&nodes[worst]) <= 0.2 {
            return Some(plane);
        }
        nodes.swap_remove(worst);
    }
}

/// The four ways a chart lies on a part of a lattice, from the part's (a, b) to (column, row):
/// column = t0 a + t1 b + t2, row = t3 a + t4 b + t5. None of them is a mirrored one.
const TURNS: [[i32; 6]; 4] = [
    [1, 0, 0, 0, 1, 0],
    [-1, 0, 5, 0, -1, 3],
    [0, 1, 0, -1, 0, 3],
    [0, -1, 5, 1, 0, 0],
];

fn turned(t: &[i32; 6], (a, b): (i32, i32)) -> (i32, i32) {
    (t[0] * a + t[1] * b + t[2], t[3] * a + t[4] * b + t[5])
}

/// The chart on a part of a lattice, if the colours there say so. What stands around the chart may
/// have joined the lattice, so every part of a chart's size is tried by itself.
fn fits(image: &Image, near: &Near, nodes: &Nodes) -> Option<Found> {
    let range = |f: fn(&(i32, i32)) -> i32| {
        let all = nodes.keys().map(f);
        (all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
    };
    let (a, b) = (range(|k| k.0), range(|k| k.1));
    let mut best: Option<Found> = None;
    for turn in TURNS {
        let (long, high) = if turn[0] != 0 { (6, 4) } else { (4, 6) };
        for a0 in a.0 - long / 2..=a.1 - long / 2 + 1 {
            for b0 in b.0 - high / 2..=b.1 - high / 2 + 1 {
                let part = (0..long * high).filter_map(|i| {
                    let (da, db) = (i % long, i / long);
                    let node = nodes.get(&(a0 + da, b0 + db))?;
                    Some((turned(&turn, (da, db)), *node))
                });
                let found = plane_of(near, part.collect())
                    .and_then(|plane| checked(image, plane, MIN_LIKENESS));
                if let Some(f) = found {
                    if best.as_ref().is_none_or(|b| f.likeness > b.likeness) {
                        best = Some(f);
                    }
                }
            }
        }
    }
    best
}

/// The chart at `plane` (in the pixels of `image`), if its colours follow well enough.
fn checked(image: &Image, plane: Plane, needed: f64) -> Option<Found> {
    let l = likeness(&colours(image, &plane)?)?;
    (l.score >= needed).then(|| Found {
        plane: plane.scaled(image.factor as f64),
        likeness: l.score,
    })
}

fn colours(image: &Image, plane: &Plane) -> Option<[Rgb; PATCHES]> {
    let mut seen = [[0.0; 3]; PATCHES];
    for (i, c) in seen.iter_mut().enumerate() {
        *c = image.patch(plane, place(i))?;
    }
    Some(seen)
}

/// The middle of the chart.
const MIDDLE: Point = (2.5, 1.5);

/// Looks for the chart in the whole `frame`.
pub fn find(frame: &RawFrame) -> Search {
    if !frame.is_valid() {
        return Search::Nothing;
    }
    let factors = [WIDTH, 2 * WIDTH].map(|w| (frame.width as usize).div_ceil(w).max(1));
    for (i, factor) in factors.iter().enumerate() {
        if i > 0 && factors[0] == *factor {
            break;
        }
        let found = search(&Image::of(frame, *factor));
        if found != Search::Nothing {
            return found;
        }
    }
    Search::Nothing
}

fn search(image: &Image) -> Search {
    if image.width < 40 || image.height < 40 {
        return Search::Nothing;
    }
    let near = blobs(&image.soft(), image.width);
    let mut looked = vec![false; near.blobs.len()];
    let mut found: Option<Found> = None;
    for seed in 0..near.blobs.len() {
        if looked[seed] {
            continue;
        }
        let nodes = lattice(&near, seed);
        if nodes.len() < MIN_NODES {
            continue;
        }
        for i in nodes.values() {
            looked[*i] = true;
        }
        let Some(new) = fits(image, &near, &nodes) else {
            continue;
        };
        let Some(old) = &found else {
            found = Some(new);
            continue;
        };
        let at = |f: &Found| f.plane.at(MIDDLE);
        let width = distance(new.plane.at((0.0, 1.5)), new.plane.at((5.0, 1.5)));
        if distance(at(&new), at(old)) > width / 4.0 {
            return Search::Several;
        }
        if new.likeness > old.likeness {
            found = Some(new);
        }
    }
    found.map_or(Search::Nothing, Search::One)
}

/// The chart whose corner patches have their middles near `corners` (frame pixels, any order).
/// A finger is not exact, so each corner is moved while that makes the patches more even.
pub fn at_corners(frame: &RawFrame, corners: [Point; 4]) -> Option<Found> {
    if !frame.is_valid() {
        return None;
    }
    let image = Image::of(frame, (frame.width as usize).div_ceil(2 * WIDTH).max(1));
    // Around their middle clockwise, then every turn of the chart is tried.
    let middle = corners
        .iter()
        .fold((0.0, 0.0), |m, c| (m.0 + c.0 / 4.0, m.1 + c.1 / 4.0));
    let mut round = corners;
    let angle = |c: &Point| (c.1 - middle.1).atan2(c.0 - middle.0);
    round.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
    let round = round.map(|c| (c.0 / image.factor as f64, c.1 / image.factor as f64));
    let through = |c: &[Point; 4]| {
        let ends = [(0.0, 0.0), (5.0, 0.0), (5.0, 3.0), (0.0, 3.0)];
        Plane::through(&std::array::from_fn::<_, 4, _>(|i| (ends[i], c[i])))
    };
    let mut best: Option<Found> = None;
    for turn in 0..4 {
        let mut c: [Point; 4] = std::array::from_fn(|i| round[(i + turn) % 4]);
        let width = distance(c[0], c[1]).min(distance(c[2], c[3])) / 5.0;
        let height = distance(c[1], c[2]).min(distance(c[3], c[0])) / 3.0;
        // Along the short side there are only four patches.
        if !(0.4..2.5).contains(&(width / height)) {
            continue;
        }
        let uneven = |c: &[Point; 4]| through(c).map_or(f64::INFINITY, |p| unevenness(&image, &p));
        let mut now = uneven(&c);
        for part in [0.24, 0.12, 0.06] {
            let step = width.min(height) * part;
            for _ in 0..4 {
                for i in 0..4 {
                    for (dx, dy) in [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)] {
                        let mut next = c;
                        next[i] = (c[i].0 + dx, c[i].1 + dy);
                        let new = uneven(&next);
                        if new < now {
                            (c, now) = (next, new);
                        }
                    }
                }
            }
        }
        let found = through(&c).and_then(|p| checked(&image, p, MIN_LIKENESS_POINTED));
        if let Some(f) = found {
            if best.as_ref().is_none_or(|b| f.likeness > b.likeness) {
                best = Some(f);
            }
        }
    }
    best
}

/// How much the colours differ inside the patches when they lie at `plane`: smallest when each
/// probe stays on its patch.
fn unevenness(image: &Image, plane: &Plane) -> f64 {
    let mut sum = 0.0;
    for i in 0..PATCHES {
        let (u, v) = place(i);
        let mut seen = [[0.0f64; 3]; 9];
        for (k, s) in seen.iter_mut().enumerate() {
            let (du, dv) = ((k % 3) as f64 - 1.0, (k / 3) as f64 - 1.0);
            let (x, y) = plane.at((u + du * 0.36, v + dv * 0.36));
            if !(x >= 0.0 && y >= 0.0 && x < image.width as f64 && y < image.height as f64) {
                return f64::INFINITY;
            }
            *s = image.px[y as usize * image.width + x as usize].map(f64::from);
        }
        for channel in 0..3 {
            let mean = seen.iter().map(|s| s[channel]).sum::<f64>() / 9.0;
            sum += seen.iter().map(|s| (s[channel] - mean).abs()).sum::<f64>();
        }
    }
    sum
}
