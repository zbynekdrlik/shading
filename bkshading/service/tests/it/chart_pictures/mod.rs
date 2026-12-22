//! Charts drawn by the tests themselves (shading#86): a ColorChecker Classic in perspective on a
//! stage, seen by a camera with its own light, colour mixing and film curve. No photo is used.
#![allow(dead_code)]

use bkshading::chart::fit::{place, Plane, Point, Rgb};
use bkshading::chart::read::Reading;
use bkshading::grade::values::{neutral, Values, CODEC, CONTRAST, KELVIN, SATURATION, TINT};
use bkshading::preview::frame::RawFrame;
use bkshading::skin::propose::{PER_MIRED, PER_TINT};
use bkshading_proto::chart::{PATCHES, PUBLISHED};

/// How the chart is held.
#[derive(Clone, Copy)]
pub struct Pose {
    /// Its middle in the picture.
    pub at: Point,
    /// From one patch to the next, in pixels.
    pub pitch: f64,
    /// Turned in the picture, and away from the camera around both axes, in degrees.
    pub roll: f64,
    pub yaw: f64,
    pub nod: f64,
}

impl Pose {
    pub fn plain(at: Point, pitch: f64) -> Self {
        Pose {
            at,
            pitch,
            roll: 0.0,
            yaw: 0.0,
            nod: 0.0,
        }
    }

    /// Where the place (column, row) of the chart shows.
    pub fn shows(&self, (u, v): Point) -> Point {
        let (x, y) = (u - 2.5, v - 1.5);
        let (sin, cos) = self.roll.to_radians().sin_cos();
        let (ys, yc) = self.yaw.to_radians().sin_cos();
        let (ns, nc) = self.nod.to_radians().sin_cos();
        let (x, z) = (x * yc, x * ys);
        let (y, z) = (y * nc - z * ns, y * ns + z * nc);
        // Held as far away as a camera with a longer lens sees it.
        let far = 30.0 / (30.0 + z);
        let (x, y) = (x * far, y * far);
        (
            self.at.0 + (x * cos - y * sin) * self.pitch,
            self.at.1 + (x * sin + y * cos) * self.pitch,
        )
    }

    fn back(&self) -> Plane {
        let ends = [(-1.0, -1.0), (6.0, -1.0), (6.0, 4.0), (-1.0, 4.0)];
        Plane::through(&ends.map(|e| (self.shows(e), e))).unwrap()
    }
}

/// What stands behind the chart, as linear light.
#[derive(Clone, Copy, PartialEq)]
pub enum Behind {
    Black,
    /// LED strips, a wall of coloured even squares, boards, a person.
    Stage,
    /// Squares in rows and columns, in colours that are no chart's.
    Tiles(u64),
}

/// How the light becomes a picture.
#[derive(Clone, Copy, PartialEq)]
pub enum Curve {
    Video,
    /// Blackmagic-like film log with a contrast LUT over it.
    Film,
}

#[derive(Clone, Copy)]
pub struct Camera {
    pub exposure: f64,
    /// Red, green and blue gain: a wrong white balance.
    pub balance: Rgb,
    /// The part of each channel that leaks into the other two (below 0: more saturated).
    pub leak: f64,
    pub curve: Curve,
}

impl Camera {
    pub fn plain() -> Self {
        Camera {
            exposure: 0.85,
            balance: [1.0; 3],
            leak: 0.0,
            curve: Curve::Video,
        }
    }

    /// The camera's raw light.
    pub fn light(&self, rgb: Rgb) -> Rgb {
        let sum: f64 = rgb.iter().sum();
        std::array::from_fn(|i| {
            let mixed = rgb[i] * (1.0 - 3.0 * self.leak) + sum * self.leak;
            (mixed * self.balance[i] * self.exposure).max(0.0)
        })
    }

    pub fn shows(&self, rgb: Rgb) -> Rgb {
        self.light(rgb).map(|v| developed(self.curve, v))
    }
}

pub fn log(v: f64) -> f64 {
    // About Blackmagic Film: black at 0.09, middle grey at 0.38, white at 0.6.
    0.09 + 0.13 * (1.0 + v * 90.0).ln()
}

/// The LUT on the camera's output, over the log picture.
pub fn lut(v: f64) -> f64 {
    let x = ((v - 0.09) / 0.60).clamp(0.0, 1.0);
    // An S over it.
    let s = x * x * (3.0 - 2.0 * x);
    (0.02 + 0.96 * (0.45 * x + 0.55 * s)).clamp(0.0, 1.0)
}

pub fn developed(curve: Curve, v: f64) -> f64 {
    match curve {
        Curve::Video => v.min(1.0).powf(1.0 / 2.2),
        Curve::Film => lut(log(v)),
    }
}

/// The light a patch sends back.
pub fn reflects(i: usize) -> Rgb {
    PUBLISHED[i].map(|v| (f64::from(v) / 255.0).powf(2.2))
}

#[derive(Clone)]
pub struct Picture {
    pub size: (u32, u32),
    pub chart: Option<Pose>,
    /// A second chart, as a screen on the stage would show it.
    pub screen: Option<Pose>,
    pub mirrored: bool,
    pub behind: Behind,
    pub camera: Camera,
    /// How much more light falls on one side of the picture than on the other, as a factor over the
    /// width of the chart.
    pub uneven: f64,
    /// Patches under a hand.
    pub covered: Vec<usize>,
    /// The spread of the noise, in levels of 255.
    pub noise: f64,
    /// How often neighbours are mixed.
    pub blur: usize,
    pub seed: u64,
}

impl Picture {
    pub fn of(pose: Pose) -> Self {
        Picture {
            size: (640, 360),
            chart: Some(pose),
            screen: None,
            mirrored: false,
            behind: Behind::Black,
            camera: Camera::plain(),
            uneven: 1.0,
            covered: Vec::new(),
            noise: 0.0,
            blur: 0,
            seed: 1,
        }
    }

    pub fn draw(&self) -> RawFrame {
        self.draw_with(|rgb| self.camera.shows(rgb))
    }

    /// The same picture through another camera.
    pub fn draw_with(&self, shows: impl Fn(Rgb) -> Rgb) -> RawFrame {
        self.film(self.lit(), shows)
    }

    /// The light of every pixel; the slow half of a picture.
    pub fn lit(&self) -> Vec<Rgb> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let charts: Vec<Plane> = [self.chart, self.screen]
            .into_iter()
            .flatten()
            .map(|p| p.back())
            .collect();
        let mut px = vec![[0.0f64; 3]; w * h];
        for (at, out) in px.iter_mut().enumerate() {
            for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let p = ((at % w) as f64 + dx, (at / w) as f64 + dy);
                let light = self.light(&charts, p);
                for (o, v) in out.iter_mut().zip(light) {
                    *o += v / 4.0;
                }
            }
        }
        for _ in 0..self.blur {
            px = blurred(&px, w);
        }
        px
    }

    /// That light through a camera, with this picture's noise.
    pub fn film(&self, px: Vec<Rgb>, shows: impl Fn(Rgb) -> Rgb) -> RawFrame {
        let mut seed = self.seed;
        let mut rgb = Vec::with_capacity(px.len() * 3);
        for p in px {
            for v in shows(p) {
                let level = v * 255.0 + noise(&mut seed) * self.noise;
                rgb.push(level.round().clamp(0.0, 255.0) as u8);
            }
        }
        RawFrame::new(self.size.0, self.size.1, rgb)
    }

    fn light(&self, charts: &[Plane], p: Point) -> Rgb {
        for (n, back) in charts.iter().enumerate() {
            let (mut u, v) = back.at(p);
            if self.mirrored {
                u = 5.0 - u;
            }
            if !((-0.72..5.72).contains(&u) && (-0.72..3.95).contains(&v)) {
                continue;
            }
            let (column, row) = (u.round().clamp(0.0, 5.0), v.round().clamp(0.0, 3.0));
            let i = row as usize * 6 + column as usize;
            let falls = self.uneven.powf(u / 5.0 - 0.5);
            let on = (u - column).abs() < 0.43 && (v - row).abs() < 0.43;
            let own = if n == 0 && self.covered.contains(&i) && (v - row).abs() < 0.5 {
                [0.42, 0.24, 0.17]
            } else if on {
                reflects(i)
            } else {
                [0.02; 3]
            };
            return own.map(|v| v * falls);
        }
        self.stage(p)
    }

    fn stage(&self, (x, y): Point) -> Rgb {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        let (x, y) = (x / w * 640.0, y / h * 360.0);
        match self.behind {
            Behind::Black => [0.01; 3],
            Behind::Tiles(seed) => {
                let (cx, cy) = ((x / 34.0).floor(), (y / 34.0).floor());
                if (x / 34.0).fract() > 0.86 || (y / 34.0).fract() > 0.86 {
                    return [0.015; 3];
                }
                let mut s = seed ^ ((cx as u64) << 20) ^ ((cy as u64) << 40);
                std::array::from_fn(|_| (noise(&mut s) * 0.18 + 0.3).clamp(0.02, 0.95))
            }
            Behind::Stage => {
                // Strips of white and coloured LEDs.
                if (x % 97.0) < 5.0 && y < 250.0 {
                    return if x < 300.0 { [2.5; 3] } else { [0.2, 0.3, 2.8] };
                }
                // A wall of even squares.
                if y < 70.0 && x > 330.0 && (x % 24.0) > 3.0 && (y % 24.0) > 3.0 {
                    let mut s = ((x / 24.0) as u64) << 8 | (y / 24.0) as u64;
                    return std::array::from_fn(|_| noise(&mut s).abs() * 0.3 + 0.05);
                }
                // Boards of the floor.
                if y > 290.0 {
                    let gap = (x + (y - 290.0) * 0.6) % 40.0 < 2.0;
                    return if gap { [0.02; 3] } else { [0.18, 0.11, 0.06] };
                }
                // Somebody in a dark suit.
                if ((x - 500.0) / 30.0).hypot((y - 130.0) / 38.0) < 1.0 {
                    return [0.45, 0.26, 0.18];
                }
                if (x - 500.0).abs() < 62.0 && y > 165.0 {
                    return [0.03, 0.035, 0.06];
                }
                let v = 0.03 + 0.05 * (x / 640.0) + 0.02 * (y / 60.0).sin();
                [v, v * 0.9, v * 1.2]
            }
        }
    }
}

fn blurred(px: &[Rgb], w: usize) -> Vec<Rgb> {
    let get = |x: i64, y: i64| {
        let h = (px.len() / w) as i64;
        px[y.clamp(0, h - 1) as usize * w + x.clamp(0, w as i64 - 1) as usize]
    };
    (0..px.len())
        .map(|at| {
            let (x, y) = ((at % w) as i64, (at / w) as i64);
            let mut sum = [0.0; 3];
            for (dx, dy, k) in [
                (0, 0, 4.0),
                (1, 0, 2.0),
                (-1, 0, 2.0),
                (0, 1, 2.0),
                (0, -1, 2.0),
                (1, 1, 1.0),
                (1, -1, 1.0),
                (-1, 1, 1.0),
                (-1, -1, 1.0),
            ] {
                for (s, v) in sum.iter_mut().zip(get(x + dx, y + dy)) {
                    *s += v * k / 16.0;
                }
            }
            sum
        })
        .collect()
}

/// About normal, spread 1.
pub fn noise(seed: &mut u64) -> f64 {
    let mut sum = 0.0;
    for _ in 0..6 {
        *seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        sum += ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
    }
    sum * 2f64.sqrt()
}

/// The 24 colours without a picture, as `camera` shows them.
pub fn patches(camera: &Camera) -> [Rgb; PATCHES] {
    std::array::from_fn(|i| camera.shows(reflects(i)))
}

/// The largest distance between where the patches are and where `plane` says, in pitches.
pub fn misses(plane: &Plane, pose: &Pose) -> f64 {
    let off = |i: usize| {
        let (a, b) = (plane.at(place(i)), pose.shows(place(i)));
        (a.0 - b.0).hypot(a.1 - b.1) / pose.pitch
    };
    (0..PATCHES).map(off).fold(0.0, f64::max)
}

/// A camera with its settings: the white balance acts on the light, the corrector on the log
/// signal, the LUT comes last. So none of the solve's formulas holds exactly here.
#[derive(Clone, Copy)]
pub struct Body {
    pub camera: Camera,
    /// How strongly kelvin and tint act on the light. 1.8 shows about the answer measured on cam5
    /// in the middle greys of the developed picture.
    pub balance_gain: f64,
    /// Whether the LUT is on the output.
    pub lut: bool,
}

impl Body {
    pub fn new(exposure: f64, balance: Rgb, leak: f64) -> Self {
        Body {
            camera: Camera {
                exposure,
                balance,
                leak,
                curve: Curve::Film,
            },
            balance_gain: 1.8,
            lut: true,
        }
    }

    pub fn shows(&self, rgb: Rgb, v: &Values) -> Rgb {
        let get = |k: &str| v.get(k).unwrap();
        let mired = (1e6 / get(KELVIN) - 1e6 / 4500.0) * self.balance_gain;
        let tint = get(TINT) * self.balance_gain;
        let light = self.camera.light(rgb);
        let light = [
            light[0] * (PER_MIRED.0 * mired + PER_TINT.0 * tint).exp(),
            light[1],
            light[2] * (PER_MIRED.1 * mired + PER_TINT.1 * tint).exp(),
        ];
        let mut out = light.map(log);
        if get(CODEC) > 0.5 {
            for (x, part) in out.iter_mut().zip(["red", "green", "blue"]) {
                let both = |w: &str| get(&format!("{w}.{part}")) + get(&format!("{w}.luma"));
                let gain = both("gain") - 1.0;
                *x = (*x * gain + both("lift") * (1.0 - *x))
                    .max(0.0)
                    .powf(1.0 / (1.0 + both("gamma")));
                *x = (*x - 0.5) * get(CONTRAST) + 0.5;
            }
            let grey = bkshading::chart::read::luma(out);
            out = out.map(|v| grey + (v - grey) * get(SATURATION));
        }
        out.map(|v| if self.lut { lut(v) } else { v.clamp(0.0, 1.0) })
    }

    pub fn reading(&self, v: &Values) -> Reading {
        Reading {
            patches: std::array::from_fn(|i| self.shows(reflects(i), v)),
            ignored: Vec::new(),
        }
    }
}

/// A camera's values with everything else at rest.
pub fn values(kelvin: f64, raw: bool) -> Values {
    let mut v = neutral();
    v.set(KELVIN, kelvin);
    v.set(TINT, 0.0);
    v.set(CODEC, f64::from(u8::from(raw)));
    v
}
