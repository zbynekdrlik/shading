//! The little linear algebra the chart needs (shading#86), pure: equations, a plane perspective,
//! and the relation between the published colours and those of a picture.

use bkshading_proto::chart::{COLUMNS, PATCHES, PUBLISHED};

pub type Rgb = [f64; 3];
/// A place in a picture, in pixels.
pub type Point = (f64, f64);

pub fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The `x` of `a x = b`; `None` when the equations do not determine it.
pub fn solve<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    let size = a.iter().flatten().fold(0.0f64, |m, v| m.max(v.abs()));
    for at in 0..N {
        let best = (at..N).max_by(|x, y| a[*x][at].abs().total_cmp(&a[*y][at].abs()))?;
        if a[best][at].abs() <= size * 1e-13 {
            return None;
        }
        a.swap(at, best);
        b.swap(at, best);
        let (from, known) = (a[at], b[at]);
        for row in at + 1..N {
            let part = a[row][at] / from[at];
            for (v, f) in a[row].iter_mut().zip(from) {
                *v -= part * f;
            }
            b[row] -= part * known;
        }
    }
    for at in (0..N).rev() {
        let known: f64 = (at + 1..N).map(|k| a[at][k] * b[k]).sum();
        b[at] = (b[at] - known) / a[at][at];
    }
    b.iter().all(|v| v.is_finite()).then_some(b)
}

/// Least squares: collects `row x = value` and solves them.
pub struct Equations<const N: usize> {
    a: [[f64; N]; N],
    b: [f64; N],
}

impl<const N: usize> Default for Equations<N> {
    fn default() -> Self {
        Equations {
            a: [[0.0; N]; N],
            b: [0.0; N],
        }
    }
}

impl<const N: usize> Equations<N> {
    pub fn add(&mut self, row: [f64; N], value: f64) {
        for (i, r) in row.iter().enumerate() {
            for (j, c) in row.iter().enumerate() {
                self.a[i][j] += r * c;
            }
            self.b[i] += r * value;
        }
    }

    pub fn solve(self) -> Option<[f64; N]> {
        solve(self.a, self.b)
    }

    /// The solution with every unknown held back by the part `short` of its own weight
    /// (Levenberg-Marquardt).
    pub fn solve_short(&self, short: f64) -> Option<[f64; N]> {
        let mut a = self.a;
        for (i, row) in a.iter_mut().enumerate() {
            row[i] *= 1.0 + short;
        }
        solve(a, self.b)
    }
}

/// A flat thing seen in perspective: from places on it to places in the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plane([f64; 8]);

impl Plane {
    /// The perspective nearest to `pairs` (on the plane, in the picture), at least four.
    pub fn through(pairs: &[(Point, Point)]) -> Option<Plane> {
        if pairs.len() < 4 {
            return None;
        }
        // Around their middle and in their own size, or the equations lose their precision.
        let n = pairs.len() as f64;
        let mean = |f: fn(&(Point, Point)) -> f64| pairs.iter().map(f).sum::<f64>() / n;
        let (mx, my) = (mean(|p| p.1 .0), mean(|p| p.1 .1));
        let span = pairs.iter().map(|p| distance(p.1, (mx, my))).sum::<f64>() / n;
        if span <= 0.0 {
            return None;
        }
        let mut e = Equations::<8>::default();
        for ((u, v), (x, y)) in pairs {
            let (x, y) = ((x - mx) / span, (y - my) / span);
            e.add([*u, *v, 1.0, 0.0, 0.0, 0.0, -u * x, -v * x], x);
            e.add([0.0, 0.0, 0.0, *u, *v, 1.0, -u * y, -v * y], y);
        }
        let h = e.solve()?;
        // Back to pixels: x = span * x' + mx.
        let back = |row: [f64; 3], m: f64| {
            [
                span * row[0] + m * h[6],
                span * row[1] + m * h[7],
                span * row[2] + m,
            ]
        };
        let x = back([h[0], h[1], h[2]], mx);
        let y = back([h[3], h[4], h[5]], my);
        Some(Plane([x[0], x[1], x[2], y[0], y[1], y[2], h[6], h[7]]))
    }

    pub fn at(&self, (u, v): Point) -> Point {
        let h = &self.0;
        let w = h[6] * u + h[7] * v + 1.0;
        // Behind the camera: nowhere in the picture.
        if w <= 1e-6 {
            return (f64::INFINITY, f64::INFINITY);
        }
        (
            (h[0] * u + h[1] * v + h[2]) / w,
            (h[3] * u + h[4] * v + h[5]) / w,
        )
    }

    /// The same plane in a picture `factor` times as large.
    pub fn scaled(&self, factor: f64) -> Plane {
        let mut h = self.0;
        for v in &mut h[..6] {
            *v *= factor;
        }
        Plane(h)
    }
}

/// Where patch `i` lies on the chart: its column and row.
pub fn place(i: usize) -> Point {
    ((i % COLUMNS) as f64, (i / COLUMNS) as f64)
}

/// The published colour of patch `i`, 0 to 1.
pub fn published(i: usize) -> Rgb {
    PUBLISHED[i].map(|v| f64::from(v) / 255.0)
}

/// So many patches may be wrong without hiding the chart.
const MAX_WRONG: usize = 4;
/// A patch this far from what the others say is wrong.
const WRONG: f64 = 0.14;

/// How the 24 colours of a picture follow the published ones.
#[derive(Debug, Clone, PartialEq)]
pub struct Likeness {
    /// 1 = exactly, 0 = not at all.
    pub score: f64,
    /// What each patch should be in this picture.
    pub expected: [Rgb; PATCHES],
    /// The patches that do not follow; they are left out of the rest.
    pub wrong: Vec<usize>,
}

/// Compares `seen` with the published colours. The camera's white balance, exposure, saturation and
/// contrast are not known, so each channel may be any mix of the published three.
pub fn likeness(seen: &[Rgb; PATCHES]) -> Option<Likeness> {
    let mut wrong: Vec<usize> = Vec::new();
    loop {
        let used: Vec<usize> = (0..PATCHES).filter(|i| !wrong.contains(i)).collect();
        let mut mix = [[0.0; 4]; 3];
        for (channel, m) in mix.iter_mut().enumerate() {
            let mut e = Equations::<4>::default();
            for i in &used {
                let [r, g, b] = published(*i);
                e.add([1.0, r, g, b], seen[*i][channel]);
            }
            *m = e.solve()?;
        }
        let expected = std::array::from_fn(|i| {
            let [r, g, b] = published(i);
            mix.map(|m| m[0] + m[1] * r + m[2] * g + m[3] * b)
        });
        let off = |i: usize| {
            let parts = seen[i].iter().zip(&expected[i]);
            parts
                .map(|(a, b): (&f64, &f64)| (a - b).abs())
                .fold(0.0, f64::max)
        };
        let worst = used.iter().max_by(|a, b| off(**a).total_cmp(&off(**b)))?;
        if off(*worst) > WRONG && wrong.len() < MAX_WRONG {
            wrong.push(*worst);
            continue;
        }
        let (mut rest, mut all) = (0.0, 0.0);
        for channel in 0..3 {
            let mean = used.iter().map(|i| seen[*i][channel]).sum::<f64>() / used.len() as f64;
            for i in &used {
                rest += (seen[*i][channel] - expected[*i][channel]).powi(2);
                all += (seen[*i][channel] - mean).powi(2);
            }
        }
        // A camera never turns red into green: each channel follows itself most.
        let own = (0..3).all(|c| {
            let m = mix[c];
            m[c + 1] > 0.0 && (0..3).all(|o| m[c + 1] >= m[o + 1])
        });
        // A flat wall has nothing to follow.
        let lively = all / (3 * used.len()) as f64 > 0.05f64.powi(2);
        wrong.sort_unstable();
        return Some(Likeness {
            score: if own && lively { 1.0 - rest / all } else { 0.0 },
            expected,
            wrong,
        });
    }
}
