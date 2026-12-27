//! shading#90: the grader's controller against a simulated camera, over hours: the corrector's
//! answer as measured on cam5, noise, a delay between a write and the picture, and answers that differ
//! from it. The readings go through the real [`SkinWatch`]; only the face detector is replaced.

use bkshading::grade::control::{
    aim, Decision, Input, Memory, GAMMA_LIMIT, LIFT_LIMIT, MIRED_LIMIT, TINT_LIMIT,
};
use bkshading::grade::look::{film_warm, live, natural, Look, Offset, Target};
use bkshading::grade::picture;
use bkshading::grade::run::{air, restore, Air};
use bkshading::grade::store::{GradeDoc, GradeStore, LOG_LINES};
use bkshading::grade::values::{
    change, neutral, request, same, Known, Values, APERTURE, CODEC, CONTRAST, GAMMA_LUMA, ISO,
    KELVIN, LIFT_LUMA, SATURATION, SHUTTER, TINT,
};
use bkshading::grade::white::Shift;
use bkshading::grade::window::Place;
use bkshading::preview::frame::RawFrame;
use bkshading::skin::detector::Face;
use bkshading::skin::propose::{PER_MIRED, PER_TINT};
use bkshading::skin::watch::{Seen, SkinWatch, View};
use bkshading::tally::TallyState;
use bkshading_proto::color::WheelKind;
use bkshading_proto::grade::{
    GradeAdvice, GradeChange, GradeEvent, GradeMode, GradeRefusal, GradeStatus, Picture, FILM_WARM,
    MAX_LOOKS,
};
use bkshading_proto::preset::TallyKnowledge;
use bkshading_proto::skin::{cb_cr_of, SkinColor, SkinReading, SkinStatus, LUMA};

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 3600;

fn luma(rgb: [f64; 3]) -> f64 {
    rgb.iter().zip(LUMA).map(|(v, k)| v * k).sum()
}

fn reading_of(rgb: [f64; 3]) -> SkinReading {
    let (cb, cr) = cb_cr_of(rgb).unwrap();
    SkinReading {
        color: SkinColor::from_cb_cr(cb, cr),
        brightness: luma(rgb),
    }
}

/// What the camera's settings do to a colour that shows as `rgb` at 4500 K, tint 0 and neutral
/// wheels. `kelvin_gain` and `wheel_gain`: how much stronger the camera answers than cam5 did.
#[derive(Clone, Copy)]
struct Camera {
    kelvin_gain: f64,
    wheel_gain: f64,
}

impl Camera {
    fn shows(&self, rgb: [f64; 3], v: &Values) -> [f64; 3] {
        let get = |k: &str| v.get(k).unwrap();
        let mired = (1e6 / get(KELVIN) - 1e6 / 4500.0) * self.kelvin_gain;
        let tint = get(TINT);
        let red = (PER_MIRED.0 * mired + PER_TINT.0 * tint).exp();
        let blue = (PER_MIRED.1 * mired + PER_TINT.1 * tint).exp();
        let mut out = [rgb[0] * red, rgb[1], rgb[2] * blue];
        if get(CODEC) < 0.5 {
            return out.map(|v| v.clamp(0.0, 1.0));
        }
        for (x, part) in out.iter_mut().zip(["red", "green", "blue"]) {
            let both =
                |wheel: &str| get(&format!("{wheel}.{part}")) + get(&format!("{wheel}.luma"));
            let lift = both("lift") * self.wheel_gain;
            let gamma = both("gamma") * self.wheel_gain;
            let contrast = get(CONTRAST) - 1.0;
            // As measured on cam5, 23.12.2026, behind its LUT: see the table on shading#90.
            *x = (*x * (both("gain") - 1.0)).clamp(0.0, 1.0);
            *x += lift * (0.25 + 5.5 * *x * (1.0 - *x));
            *x = x.clamp(0.0, 1.0).powf((-2.75 * gamma).exp());
            *x += 6.0 * contrast * *x * (1.0 - *x) * (*x - 0.69);
        }
        let grey = luma(out);
        // A power curve alone makes a face paler by 2.75 per 1.0 of gamma; on cam5 it was 1.6.
        let kept = (1.15 * get(GAMMA_LUMA) * self.wheel_gain).exp();
        out.map(|v| (grey + (v - grey) * get(SATURATION) * kept).clamp(0.0, 1.0))
    }
}

/// The scene in front of the camera.
#[derive(Clone, Copy)]
struct Scene {
    /// How much warmer the light is than the one the natural look was read in.
    light_mired: f64,
    exposure: f64,
    /// Black of the picture before the corrector.
    black: f64,
    /// The person at 4500 K in the natural light.
    skin: SkinColor,
    lamp: Option<[f64; 3]>,
    face: Result<(), SkinStatus>,
}

impl Scene {
    fn usual() -> Self {
        Scene {
            light_mired: 0.0,
            exposure: 1.0,
            black: 0.035,
            skin: natural().skin.color,
            lamp: None,
            face: Ok(()),
        }
    }

    fn skin_rgb(&self) -> [f64; 3] {
        let level = 0.58 * self.exposure;
        let lamp = self.lamp.unwrap_or([1.0; 3]);
        let [r, g, b] = self.skin.rgb();
        // A warmer light does what a higher kelvin of the camera does.
        let red = (-PER_MIRED.0 * self.light_mired).exp();
        let blue = (-PER_MIRED.1 * self.light_mired).exp();
        [
            r * level * red * lamp[0],
            g * level * lamp[1],
            b * level * blue * lamp[2],
        ]
    }
}

/// "Film warm" as somebody would save it from this camera, with the usual person before it. The
/// built-in one's skin is a hand reading of other people.
fn warm() -> Look {
    let look = film_warm();
    let mut v = camera_values(look.balance.kelvin as f64, true);
    look.corrector.iter().for_each(|(key, x)| v.set(key, x));
    let camera = Camera {
        kelvin_gain: 1.0,
        wheel_gain: 1.0,
    };
    let scene = Scene::usual();
    Look {
        skin: reading_of(camera.shows(scene.skin_rgb(), &v)),
        black: luma(camera.shows([scene.black; 3], &v)),
        ..look
    }
}

fn camera_values(kelvin: f64, raw: bool) -> Values {
    let mut v = neutral();
    v.set(KELVIN, kelvin);
    v.set(TINT, 0.0);
    v.set(CODEC, f64::from(u8::from(raw)));
    v.set(APERTURE, 4.0);
    v.set(ISO, 800.0);
    v.set(SHUTTER, 50.0);
    v
}

/// One write of the simulation.
struct Step {
    at: u64,
    changes: Vec<GradeChange>,
}

struct Sim {
    camera: Camera,
    target: Target,
    watch: SkinWatch,
    memory: Memory,
    place: Place,
    /// What the camera had from when on, the newest last.
    values: Vec<(u64, Values)>,
    delay: u64,
    noise: f64,
    seed: u64,
    now: u64,
    steps: Vec<Step>,
    seen: Vec<GradeStatus>,
    last: Decision,
}

impl Sim {
    fn new(look: &Look, kelvin: f64) -> Self {
        Sim {
            camera: Camera {
                kelvin_gain: 1.0,
                wheel_gain: 1.0,
            },
            target: look.at(100),
            watch: SkinWatch::default(),
            memory: Memory::default(),
            place: Place::Off,
            values: vec![(0, camera_values(kelvin, true))],
            delay: 700,
            noise: 0.006,
            seed: 90,
            now: T0,
            steps: Vec::new(),
            seen: Vec::new(),
            last: Decision {
                status: GradeStatus::Measuring,
                changes: Vec::new(),
                advice: None,
            },
        }
    }

    fn has(&self) -> &Values {
        &self.values.last().unwrap().1
    }

    /// About -1 to 1, mostly near 0.
    fn random(&mut self) -> f64 {
        let mut one = || {
            self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (self.seed >> 40) as f64 / (1u64 << 24) as f64
        };
        (one() + one() + one()) * 2.0 / 3.0 - 1.0
    }

    fn measure(&mut self, scene: &Scene) -> Seen {
        let shown = self.now - self.delay;
        let then = self.values.iter().rev().find(|v| v.0 <= shown).unwrap();
        let skin = reading_of(self.camera.shows(scene.skin_rgb(), &then.1));
        let black = luma(self.camera.shows([scene.black; 3], &then.1));
        let (cb, cr) = skin.color.cb_cr();
        let n = self.noise;
        let color = SkinColor::from_cb_cr(cb + self.random() * n, cr + self.random() * n);
        let brightness = skin.brightness + self.random() * n;
        let face = Face {
            x: 100.0,
            y: 100.0,
            width: 60.0,
            height: 80.0,
        };
        Seen {
            faces: Ok(vec![face]),
            skin: scene.face.map(|()| SkinReading { color, brightness }),
            face: Some((face, true)),
            picture: Some(Picture {
                black: black + self.random() * n / 4.0,
                middle: 0.3,
                white: 0.9,
                clipped_black: 0.0,
                clipped_white: 0.0,
                saturation: 0.1,
                shadows: None,
                midtones: None,
                highlights: None,
            }),
        }
    }

    /// One second of the service.
    fn second(&mut self, scene: &Scene) {
        let values = self.has().clone();
        let balance = bkshading_proto::skin::WhiteBalance {
            kelvin: values.get(KELVIN).unwrap() as i64,
            tint: values.get(TINT).unwrap() as i64,
        };
        self.watch.ask("cam1", Some(balance), self.now);
        let seen = self.measure(scene);
        self.watch.look_with("cam1", self.now, |_| seen);
        let view = self.watch.ask("cam1", Some(balance), self.now);
        let target = self.target.clone();
        let decision = self.memory.decide(&Input {
            now_ms: self.now,
            view,
            picture: self.watch.picture("cam1", self.now),
            corrector: values.get(CODEC) == Some(1.0),
            values: &values,
            kelvin_range: (2500, 10_000),
            place: self.place,
            target: &target,
            white: None,
        });
        if !decision.changes.is_empty() {
            self.values.push((self.now, values.with(&decision.changes)));
            self.watch.restart("cam1", self.now);
            self.memory.wrote(self.now);
            self.steps.push(Step {
                at: self.now,
                changes: decision.changes.clone(),
            });
        }
        self.seen.push(decision.status);
        self.last = decision;
        self.now += 1_000;
    }

    fn run(&mut self, scene: &Scene, seconds: u64) {
        for _ in 0..seconds {
            self.second(scene);
        }
    }

    /// How far the true skin and black are from what the grader aims at.
    fn off(&self, scene: &Scene) -> (f64, f64, f64) {
        let v = self.has();
        let skin = reading_of(self.camera.shows(scene.skin_rgb(), v));
        let black = luma(self.camera.shows([scene.black; 3], v));
        let raw = v.get(CODEC) == Some(1.0);
        let input = Input {
            now_ms: 0,
            view: View::Steady(skin),
            picture: None,
            values: v,
            corrector: raw,
            kelvin_range: (2500, 10_000),
            place: Place::Off,
            target: &self.target,
            white: None,
        };
        (
            skin.color.distance(&aim(&input)),
            (skin.brightness - self.target.skin.brightness).abs(),
            (black - self.target.black).abs(),
        )
    }

    /// The picture is in the look and every value inside its limits.
    fn assert_in_look(&self, scene: &Scene, what: &str) {
        let (color, face, black) = self.off(scene);
        assert!(
            color < 0.024 && face < 0.07 && black < 0.035,
            "{what}: off by {color:.4} {face:.4} {black:.4} with {:?}",
            self.has()
        );
        for (key, own) in self.target.corrector.iter() {
            // The saturation also gives back what the luma wheels took.
            if ![GAMMA_LUMA, LIFT_LUMA, SATURATION].contains(&key) {
                assert!(
                    same(key, own, self.has().get(key).unwrap()),
                    "{what}: {key}"
                );
            }
        }
        self.assert_limits(what);
    }

    /// Every value ever written lies inside its limits.
    fn assert_limits(&self, what: &str) {
        let t = &self.target;
        let middle = 1e6 / t.balance.kelvin as f64;
        for c in self.steps.iter().flat_map(|s| &s.changes) {
            let own = t.corrector.get(&c.key).unwrap_or(0.0);
            let (at, middle, limit) = match c.key.as_str() {
                KELVIN => (1e6 / c.to, middle, MIRED_LIMIT + 1.5),
                TINT => (c.to, t.balance.tint as f64, TINT_LIMIT),
                GAMMA_LUMA => (c.to, own, GAMMA_LIMIT),
                LIFT_LUMA => (c.to, own, LIFT_LIMIT),
                _ => continue,
            };
            // Nearer than before is right too: a value a hand left outside comes back in steps.
            let before = if c.key == KELVIN {
                1e6 / c.from
            } else {
                c.from
            };
            assert!(
                (at - middle).abs() <= limit.max((before - middle).abs()) + 1e-9,
                "{what}: {c:?}"
            );
        }
    }

    /// How often `key` turned back within the steps.
    fn turns(&self, key: &str) -> usize {
        let ways: Vec<bool> = self
            .steps
            .iter()
            .flat_map(|s| &s.changes)
            .filter(|c| c.key == key)
            .map(|c| c.to > c.from)
            .collect();
        ways.windows(2).filter(|w| w[0] != w[1]).count()
    }
}

/// The cameras the grader must cope with: cam5, a kelvin answer 30 % wrong either way,
/// and wheels that answer half or twice as much.
const CAMERAS: [(f64, f64); 5] = [(1.0, 1.0), (0.7, 1.0), (1.3, 1.0), (1.0, 0.5), (1.3, 2.0)];

#[test]
fn it_brings_the_picture_into_the_look_and_then_keeps_still_for_hours() {
    for (kelvin_gain, wheel_gain) in CAMERAS {
        for delay in [300, 1_200, 2_500] {
            for light in [-20.0, 0.0, 20.0] {
                let what = format!("{kelvin_gain} {wheel_gain} {delay} {light}");
                let mut sim = Sim::new(&warm(), 4500.0);
                sim.camera = Camera {
                    kelvin_gain,
                    wheel_gain,
                };
                sim.delay = delay;
                let scene = Scene {
                    light_mired: light,
                    ..Scene::usual()
                };
                sim.run(&scene, 300);
                sim.assert_in_look(&scene, &what);
                let settled = sim.steps.len();
                let long = light == 0.0 && delay == 1_200;
                sim.run(&scene, if long { 6 * HOUR } else { HOUR / 2 });
                sim.assert_in_look(&scene, &what);
                let later = sim.steps.len() - settled;
                assert!(later <= 3, "{what}: {later} steps in a quiet time");
                for key in [KELVIN, TINT, GAMMA_LUMA, LIFT_LUMA] {
                    assert!(sim.turns(key) <= 1, "{what}: {key} goes to and fro");
                }
            }
        }
    }
}

/// A brighter gamma makes the whole picture paler (cam5: a sixth of the colour per 0.1), a darker one
/// stronger. That is no wrong white balance. Only what is too strong is taken back: a saturation
/// raised above the look's own made a face in the shadow red (shading#129).
#[test]
fn a_face_made_brighter_or_darker_keeps_its_colour() {
    for exposure in [0.75, 1.2] {
        let what = format!("{exposure}");
        let mut sim = Sim::new(&warm(), 4800.0);
        let scene = Scene {
            exposure,
            ..Scene::usual()
        };
        sim.run(&scene, HOUR);
        assert!(
            (sim.has().get(GAMMA_LUMA).unwrap()).abs() > 0.03,
            "{what}: the face was not corrected"
        );
        let mut wb = sim.steps.iter().flat_map(|s| &s.changes);
        assert!(
            !wb.any(|c| [KELVIN, TINT].contains(&c.key.as_str())),
            "{what}"
        );
        let skin = reading_of(sim.camera.shows(scene.skin_rgb(), sim.has()));
        let off = skin.color.distance(&warm().skin.color);
        let most = if exposure < 1.0 { 0.04 } else { 0.015 };
        assert!(off < most, "{what}: off by {off:.4}");
        let own = warm().corrector.get(SATURATION).unwrap();
        assert!(sim.has().get(SATURATION).unwrap() <= own + 1e-9, "{what}");
    }
}

/// People's skins differ in hue: a child on cam5 stood 10 degrees from the adult the look was read
/// with (23.12.2026), and the tint went to its limit for it.
#[test]
fn a_person_of_another_hue_does_not_turn_the_picture() {
    let own = film_warm().balance;
    for hue in [-10.0, 0.0, 10.0] {
        for (kelvin, tint) in [(4800.0, 0.0), (4000.0, -8.0), (5800.0, 8.0)] {
            let what = format!("hue {hue:+}, from {kelvin} {tint:+}");
            let mut sim = Sim::new(&warm(), kelvin);
            sim.values[0].1.set(TINT, tint);
            let mut scene = Scene::usual();
            scene.skin.hue += hue;
            sim.run(&scene, HOUR);
            let has = |key: &str| sim.has().get(key).unwrap();
            let mired = 1e6 / has(KELVIN) - 1e6 / own.kelvin as f64;
            assert!(mired.abs() < 15.0, "{what}: ended at {} K", has(KELVIN));
            assert!(
                (has(TINT) - own.tint as f64).abs() < 4.0,
                "{what}: ended at tint {}",
                has(TINT)
            );
            assert_eq!(sim.last.status, GradeStatus::InLook, "{what}");
        }
    }
}

#[test]
fn it_follows_a_slow_change_of_the_light_and_of_the_exposure_all_evening() {
    for (kelvin_gain, wheel_gain) in CAMERAS {
        let mut sim = Sim::new(&warm(), 4800.0);
        sim.camera = Camera {
            kelvin_gain,
            wheel_gain,
        };
        sim.run(&Scene::usual(), 1200);
        let mut last = Scene::usual();
        for second in 0..4 * HOUR {
            let part = (second as f64 / (2 * HOUR) as f64 * std::f64::consts::PI).sin();
            last = Scene {
                light_mired: 20.0 * part,
                exposure: 1.0 - 0.10 * part,
                ..last
            };
            sim.second(&last);
            if second % 600 == 599 {
                let (color, face, _) = sim.off(&last);
                assert!(
                    color < 0.035 && face < 0.085,
                    "{kelvin_gain} {wheel_gain} at {second}: {color} {face}"
                );
            }
        }
        sim.assert_limits("evening");
        assert!(sim.steps.len() < 200, "{} steps", sim.steps.len());
    }
}

/// shading#86: a camera matched with the chart needs other settings than the reference for the same
/// picture. With its offset the grader works around those, inside the same limits.
#[test]
fn a_matched_camera_comes_into_the_same_look_around_its_own_offset() {
    // Its sensor sees everything as if the light were 45 mireds colder, and a little darker.
    let sensor = -45.0;
    let theirs = camera_values(4500.0, true);
    let mut own = theirs.clone();
    own.set(KELVIN, 1e6 / (1e6 / 4500.0 + sensor));
    own.set(GAMMA_LUMA, 0.03);
    let offset = Offset::between(&theirs, &own).unwrap();
    for (kelvin_gain, wheel_gain) in CAMERAS {
        // Further, a camera that answers 30 % too weakly would need more than the kelvin limit.
        for light in [-10.0, 0.0, 10.0] {
            let what = format!("{kelvin_gain} {wheel_gain} {light}");
            let scene = Scene {
                light_mired: sensor + light,
                ..Scene::usual()
            };
            let mut sim = Sim::new(&warm(), own.get(KELVIN).unwrap());
            sim.camera = Camera {
                kelvin_gain,
                wheel_gain,
            };
            sim.target = warm().on_camera(100, Some(&offset));
            sim.run(&scene, 300);
            let settled = sim.steps.len();
            sim.run(&scene, HOUR / 2);
            sim.assert_in_look(&scene, &what);
            assert!(sim.steps.len() - settled <= 3, "{what}: not quiet");
            let middle = 1e6 / sim.target.balance.kelvin as f64;
            let plain = 1e6 / warm().balance.kelvin as f64;
            assert!((middle - plain - sensor).abs() < 1.5, "{middle} {plain}");
        }
    }
}

#[test]
fn it_writes_nothing_without_a_readable_face_in_an_honest_light() {
    let usual = Scene::usual();
    let wait = |face: SkinStatus| Scene {
        face: Err(face),
        ..usual
    };
    let coloured = Scene {
        lamp: Some([0.3, 0.45, 1.6]),
        ..usual
    };
    let dark = Scene {
        exposure: 0.3,
        ..usual
    };
    for (scene, status) in [
        (wait(SkinStatus::NoFace), GradeStatus::NoFace),
        (wait(SkinStatus::FaceTooSmall), GradeStatus::FaceTooSmall),
        (wait(SkinStatus::TooDark), GradeStatus::TooDark),
        (wait(SkinStatus::Overexposed), GradeStatus::Overexposed),
        (coloured, GradeStatus::ColouredLight),
        (dark, GradeStatus::TooDark),
    ] {
        let mut sim = Sim::new(&warm(), 5600.0);
        sim.run(&scene, HOUR);
        assert!(sim.steps.is_empty(), "{status:?}");
        assert_eq!(sim.last.status, status);
    }
}

#[test]
fn a_hold_in_the_middle_keeps_the_values_and_goes_on_only_after_a_calm_time() {
    let mut sim = Sim::new(&warm(), 4500.0);
    let scene = Scene::usual();
    sim.run(&scene, 600);
    let before = sim.has().clone();
    let count = sim.steps.len();
    let lamp = Scene {
        lamp: Some([0.3, 0.45, 1.6]),
        ..scene
    };
    sim.run(&lamp, 300);
    assert_eq!((sim.has(), sim.steps.len()), (&before, count));
    let back = sim.now;
    let warmer = Scene {
        light_mired: 22.0,
        ..scene
    };
    sim.run(&warmer, 300);
    let first = sim.steps.get(count).expect("the new light is corrected").at;
    assert!(first - back >= 20_000, "after {} ms", first - back);
}

#[test]
fn two_people_taking_turns_do_not_make_it_go_to_and_fro() {
    let mut sim = Sim::new(&warm(), 4500.0);
    let one = Scene::usual();
    sim.run(&one, 900);
    // Saturation a strong skin takes back, and a black that is wrong for all, go one way only.
    let for_people = |sim: &Sim| {
        let keys = [KELVIN, TINT, GAMMA_LUMA];
        let rest = |s: &&Step| s.changes.iter().any(|c| keys.contains(&c.key.as_str()));
        assert!(sim.turns(SATURATION) <= 1 && sim.turns(LIFT_LUMA) <= 1);
        sim.steps.iter().filter(rest).count()
    };
    let count = for_people(&sim);
    let mut other = one;
    other.skin = SkinColor {
        hue: 113.0,
        saturation: 0.20,
    };
    other.exposure = 0.75;
    for _ in 0..200 {
        sim.run(&other, 12);
        sim.run(&one, 12);
    }
    assert_eq!(for_people(&sim), count, "nobody stayed long enough");
    assert!(sim.seen.contains(&GradeStatus::Changing));
    // Longer turns: nobody is graded after the other.
    for turn in [30, 45, 60, 90] {
        let mut sim = Sim::new(&warm(), 4500.0);
        sim.run(&one, 900);
        // The first change of people cannot be told from a new light; then what they share is
        // corrected, and that is all.
        for _ in 0..8 {
            sim.run(&other, turn);
            sim.run(&one, turn);
        }
        assert!(sim.turns(KELVIN) <= 3, "{turn} s");
        let count = for_people(&sim);
        for _ in 0..30 {
            sim.run(&other, turn);
            sim.run(&one, turn);
        }
        assert_eq!(for_people(&sim), count, "{turn} s");
    }
    // Whoever stays is graded in the end.
    sim.run(&other, 900);
    assert!(sim.steps.len() > count);
}

#[test]
fn what_everybody_needs_is_corrected_also_while_it_changes() {
    // A speaker who walks between two brightnesses, and two people in a light wrong for both.
    let one = Scene::usual();
    let mut dim = one;
    dim.exposure = 0.78;
    let mut other = one;
    other.skin = SkinColor {
        hue: 131.0,
        saturation: 0.19,
    };
    for (what, second) in [("walking", dim), ("two people", other)] {
        for turn in [30, 60, 120, 280] {
            let mut sim = Sim::new(&warm(), 5600.0);
            for _ in 0..(90 * 60 / (2 * turn)) {
                sim.run(&one, turn);
                sim.run(&second, turn);
            }
            let (first, last) = (sim.off(&one).0, sim.off(&second).0);
            // In the look for one of them, or between the two: they lie 0.08 apart.
            assert!(
                first.min(last) < 0.024 || first + last < 0.09,
                "{what} {turn} s: {first} {last}"
            );
            sim.assert_limits(what);
            if turn < 100 {
                assert!(sim.turns(KELVIN) <= 1, "{what} {turn} s");
            }
        }
    }
}

#[test]
fn a_light_that_fades_for_a_minute_is_followed_in_the_end() {
    let fades = [(30.0, 60), (30.0, 75), (30.0, 90), (20.0, 60), (30.0, 180)];
    for (mireds, seconds) in fades {
        let mut sim = Sim::new(&warm(), 4500.0);
        sim.run(&Scene::usual(), 900);
        let light = |part: f64| Scene {
            light_mired: mireds * part,
            ..Scene::usual()
        };
        for s in 0..seconds {
            sim.second(&light(s as f64 / seconds as f64));
        }
        sim.run(&light(1.0), 1200);
        sim.assert_in_look(&light(1.0), "after the fade");
        assert_ne!(
            sim.last.status,
            GradeStatus::NotHelping,
            "it says what it is"
        );
    }
}

#[test]
fn a_sudden_light_change_is_not_followed_at_once() {
    let mut sim = Sim::new(&warm(), 4500.0);
    sim.run(&Scene::usual(), 1200);
    let (count, at) = (sim.steps.len(), sim.now);
    let warmer = Scene {
        light_mired: 25.0,
        ..Scene::usual()
    };
    sim.run(&warmer, 1200);
    assert!(sim.steps[count].at - at >= 20_000);
    sim.assert_in_look(&warmer, "the new light");
}

#[test]
fn a_light_beyond_the_limits_stops_it_there_and_it_says_so() {
    let mut sim = Sim::new(&warm(), 4500.0);
    let scene = Scene {
        light_mired: 90.0,
        ..Scene::usual()
    };
    sim.run(&scene, 2 * HOUR);
    sim.assert_limits("beyond");
    assert!(
        [GradeStatus::AtLimit, GradeStatus::NotHelping].contains(&sim.last.status),
        "{:?}",
        sim.last
    );
    let count = sim.steps.len();
    sim.run(&scene, 2 * HOUR);
    assert_eq!(sim.steps.len(), count);
}

#[test]
fn a_camera_set_far_too_low_comes_into_the_look() {
    let mut sim = Sim::new(&warm(), 3000.0);
    sim.run(&Scene::usual(), 600);
    sim.assert_in_look(&Scene::usual(), "from 3000 K");
}

#[test]
fn a_camera_that_answers_the_wrong_way_round_is_left_alone_after_a_few_steps() {
    let mut sim = Sim::new(&warm(), 4500.0);
    sim.camera.kelvin_gain = -1.0;
    let scene = Scene {
        light_mired: 25.0,
        ..Scene::usual()
    };
    sim.run(&scene, HOUR);
    let count = sim.steps.len();
    let kelvin = sim.steps.iter().flat_map(|s| &s.changes);
    assert!(kelvin.filter(|c| c.key == KELVIN).count() <= 8);
    assert!(sim.seen.contains(&GradeStatus::NotHelping));
    sim.run(&scene, HOUR);
    assert_eq!(sim.steps.len(), count);
}

#[test]
fn a_restarted_service_does_not_jump() {
    let mut sim = Sim::new(&warm(), 4500.0);
    let scene = Scene::usual();
    sim.run(&scene, 1200);
    let count = sim.steps.len();
    sim.memory = Memory::default();
    sim.watch = SkinWatch::default();
    sim.run(&scene, HOUR);
    assert!(sim.steps.len() - count <= 1);
    // The light changed while it was down: still a calm time first, then steps of the usual size.
    let warmer = Scene {
        light_mired: 25.0,
        ..scene
    };
    sim.memory = Memory::default();
    sim.watch = SkinWatch::default();
    let (count, at) = (sim.steps.len(), sim.now);
    sim.run(&warmer, 300);
    let first = &sim.steps[count];
    assert!(first.at - at >= 6_000);
    assert!((1e6 / first.changes[0].to - 1e6 / first.changes[0].from).abs() <= 5.0);
}

#[test]
fn without_blackmagic_raw_only_kelvin_and_tint_move() {
    let mut sim = Sim::new(&warm(), 4500.0);
    sim.values = vec![(0, camera_values(4500.0, false))];
    let scene = Scene {
        light_mired: 40.0,
        exposure: 0.8,
        ..Scene::usual()
    };
    sim.run(&scene, HOUR);
    assert!(!sim.steps.is_empty());
    for c in sim.steps.iter().flat_map(|s| &s.changes) {
        assert!([KELVIN, TINT].contains(&c.key.as_str()), "{c:?}");
    }
    assert!(sim.off(&scene).0 < 0.024);
    assert_eq!(sim.last.advice, None);
}

#[test]
fn it_says_when_a_person_must_change_the_exposure() {
    for (exposure, wanted) in [
        (0.6, GradeAdvice::MoreLight),
        (1.35, GradeAdvice::LessLight),
    ] {
        let mut sim = Sim::new(&natural(), 4500.0);
        sim.values = vec![(0, camera_values(4500.0, false))];
        let scene = Scene {
            exposure,
            ..Scene::usual()
        };
        sim.run(&scene, 60);
        assert_eq!(sim.last.advice, Some(wanted));
    }
}

#[test]
fn a_clock_set_back_does_not_stop_or_hurry_it() {
    let mut sim = Sim::new(&warm(), 4500.0);
    let scene = Scene::usual();
    sim.run(&scene, 20);
    sim.now -= 30_000;
    sim.values.iter_mut().for_each(|v| v.0 = 0);
    let count = sim.steps.len();
    sim.run(&scene, 1200);
    assert!(sim.steps.len() > count);
    for pair in sim.steps[count..].windows(2) {
        assert!(pair[1].at - pair[0].at >= 1_000);
    }
    sim.assert_in_look(&scene, "after the clock");
}

// --- the values ---

#[test]
fn a_write_can_only_say_white_balance_and_the_corrector() {
    let mut all: Vec<GradeChange> = neutral().iter().map(|(k, v)| change(k, 0.0, v)).collect();
    all.extend([KELVIN, TINT, APERTURE, ISO, SHUTTER, CODEC, "x"].map(|k| change(k, 0.0, 50.0)));
    let req = request(&all);
    assert_eq!((req.kelvin, req.tint), (Some(50), Some(50)));
    assert!(req.aperture_norm.is_none() && req.aperture_step.is_none() && req.iso.is_none());
    assert!(req.shutter.is_none() && req.fps.is_none() && req.auto_wb.is_none());
    let color = req.color.unwrap();
    assert!(WheelKind::ALL
        .into_iter()
        .all(|k| color.wheel(k).and_then(|w| w.luma) == Some(k.neutral())));
    assert_eq!(color.saturation, Some(1.0));
    assert!(request(&[change(ISO, 1.0, 2.0)]).color.is_none());
}

#[test]
fn its_own_echo_is_told_from_a_hand() {
    let before = camera_values(4500.0, true);
    let mut known = Known::default();
    assert!(known.foreign(&before).is_empty(), "the first reading");
    let step = [
        change(KELVIN, 4500.0, 4600.0),
        change("gamma.red", 0.0, 0.0025),
    ];
    known.sent = Values::default().with(&step);
    // The old values still show for a while; then the new ones, as the camera rounds them.
    assert!(known.foreign(&before).is_empty());
    let mut after = before.with(&step);
    after.set("gamma.red", 0.0029);
    assert!(known.foreign(&after).is_empty());
    // A value that stops being reported is no change.
    let mut less = Values::default();
    less.set(TINT, 0.0);
    assert!(known.foreign(&less).is_empty());
    for (key, v) in [
        (KELVIN, 4650.0),
        (TINT, 1.0),
        ("gamma.red", 0.02),
        (CODEC, 0.0),
    ] {
        let mut hand = after.clone();
        hand.set(key, v);
        let mut one = known.clone();
        let seen = one.foreign(&hand);
        assert!(
            seen.len() == 1 && seen[0].key == key && seen[0].to == v,
            "{seen:?}"
        );
        assert!(one.foreign(&hand).is_empty(), "taken over");
    }
    // The exposure is a person's: a zoom or an iris is nothing the grader has to know.
    let mut lens = after.clone();
    lens.set(APERTURE, 4.5);
    lens.set(ISO, 400.0);
    lens.set(SHUTTER, 60.0);
    assert!(known.foreign(&lens).is_empty());
}

#[test]
fn stopping_goes_back_to_the_looks_own_values() {
    let warm = film_warm();
    let mut now = camera_values(5200.0, true);
    now.set(GAMMA_LUMA, 0.12);
    let after = now.with(&restore(&warm, 100, None, &now));
    assert_eq!(
        (after.get(KELVIN), after.get(TINT)),
        (Some(4800.0), Some(0.0))
    );
    for (key, v) in warm.corrector.iter() {
        assert!(same(key, v, after.get(key).unwrap()), "{key}");
    }
    now.set(CODEC, 0.0);
    let keys: Vec<String> = restore(&warm, 100, None, &now)
        .into_iter()
        .map(|c| c.key)
        .collect();
    assert_eq!(keys, [KELVIN, TINT], "the tint too, although it is right");
}

// --- looks ---

#[test]
fn strength_goes_from_the_natural_picture_to_the_look() {
    let warm = film_warm();
    assert_eq!(warm.at(0).corrector, neutral());
    assert!(warm.at(0).skin.color.distance(&natural().skin.color) < 1e-9);
    assert_eq!(warm.at(100).corrector, warm.corrector);
    let half = warm.at(50);
    assert!((half.corrector.get(CONTRAST).unwrap() - 1.05).abs() < 1e-9);
    assert!((half.corrector.get("gain.red").unwrap() - 1.002).abs() < 1e-9);
}

#[test]
fn looks_are_kept_replaced_and_not_removed_while_a_camera_uses_them() {
    let mut doc = GradeDoc::default();
    let named = |name: &str| Look {
        name: name.into(),
        ..natural()
    };
    for bad in ["", "  ", FILM_WARM, "natural", "a/b", &"x".repeat(41)] {
        assert_eq!(doc.save_look(named(bad)), Err(GradeRefusal::InvalidName));
    }
    for i in 0..MAX_LOOKS {
        doc.save_look(named(&format!("look {i}"))).unwrap();
    }
    assert_eq!(doc.save_look(named("more")), Err(GradeRefusal::Full));
    doc.save_look(named(" look 3 ")).unwrap();
    assert_eq!(doc.looks().len(), MAX_LOOKS + 3);
    assert_eq!(
        doc.delete_look(FILM_WARM, ""),
        Err(GradeRefusal::UnknownLook)
    );
    let cam = doc.cameras.entry("cam1".into()).or_default();
    cam.look = "look 3".into();
    cam.mode = GradeMode::Auto;
    assert_eq!(doc.delete_look("look 3", "other"), Err(GradeRefusal::InUse));
    doc.cameras.get_mut("cam1").unwrap().mode = GradeMode::Off;
    doc.delete_look("look 3", "").unwrap();
    assert_eq!(doc.cameras["cam1"].look, FILM_WARM);
}

#[test]
fn the_settings_survive_a_restart_and_the_log_stays_short() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bkshading-grade.json");
    let store = GradeStore::open(Some(path.clone()));
    store.update("cam1", |c| {
        c.mode = GradeMode::Auto;
        c.strength = 60;
        c.known.now = camera_values(4500.0, true);
        for i in 0..100 {
            c.note(i, GradeEvent::Step, None, vec![change(TINT, 0.0, 1.0)]);
        }
    });
    store.save().unwrap();
    let again = GradeStore::open(Some(path)).camera("cam1");
    assert_eq!(again, store.camera("cam1"));
    assert_eq!((again.log.len(), again.log[0].at_ms), (LOG_LINES, 70));
    assert!(again.runs());
}

// --- the picture ---

#[test]
fn the_pictures_numbers_are_its_levels_clipping_and_colours() {
    // Left dark blue, middle grey, right a clipped warm white.
    let mut rgb = Vec::new();
    for _ in 0..90 {
        for x in 0..160 {
            rgb.extend(match x {
                0..=39 => [10u8, 10, 40],
                40..=119 => [110, 110, 110],
                _ => [255, 230, 200],
            });
        }
    }
    let p = picture::measure(&RawFrame::new(160, 90, rgb)).unwrap();
    assert!((p.black - 12.0 / 255.0).abs() < 0.01, "{p:?}");
    assert!(
        (p.middle - 110.0 / 255.0).abs() < 0.01 && p.white > 0.88,
        "{p:?}"
    );
    assert!((p.clipped_white - 0.25).abs() < 0.01 && p.clipped_black == 0.0);
    assert!(p.midtones.unwrap().saturation < 1e-6);
    let (cb, _) = p.shadows.unwrap().cb_cr();
    assert!(cb > 0.3, "blue shadows");
    let (cb, cr) = p.highlights.unwrap().cb_cr();
    assert!(cb < 0.0 && cr > 0.0, "warm highlights");
    let broken = RawFrame::new(160, 90, vec![0; 5]);
    assert!(picture::measure(&broken).is_none());
}

// --- on air ---

#[test]
fn a_camera_is_off_air_only_when_the_tally_says_another_one_is_on() {
    let tally = |pgm| {
        Some(TallyState {
            pgm,
            pvw: 0,
            obs_connected: true,
        })
    };
    let known = TallyKnowledge::Known;
    assert_eq!(air("cam1", known, tally(1).as_ref()), Air::On);
    assert_eq!(air("cam1", known, tally(2).as_ref()), Air::Off);
    for (id, knowledge, t) in [
        ("cam1", known, tally(0)),
        ("cam1", known, None),
        ("cam1", TallyKnowledge::Off, tally(2)),
        ("cam1", TallyKnowledge::Unknown, tally(2)),
        ("handheld", known, tally(2)),
    ] {
        assert_eq!(air(id, knowledge, t.as_ref()), Air::Unknown, "{id}");
    }
    let lost = TallyState {
        pgm: 2,
        pvw: 0,
        obs_connected: false,
    };
    assert_eq!(air("cam1", known, Some(&lost)), Air::Unknown);
}

// --- too strong a skin (shading#129) ---

/// The controller with the readings given, on "live" as cam5 had it on 27.12.2026: saturation 1.359.
struct Told {
    memory: Memory,
    target: Target,
    values: Values,
    now: u64,
    wrote: Option<u64>,
    white: Option<Shift>,
    /// The saturation after each step, and the step.
    steps: Vec<(f64, Vec<GradeChange>)>,
}

impl Told {
    fn new() -> Self {
        let target = live().at(100);
        let mut values = camera_values(target.balance.kelvin as f64, true);
        target.corrector.iter().for_each(|(k, v)| values.set(k, v));
        values.set(SATURATION, 1.359);
        Told {
            memory: Memory::default(),
            target,
            values,
            now: T0,
            wrote: None,
            white: None,
            steps: Vec::new(),
        }
    }

    fn knob(&self) -> f64 {
        self.values.get(SATURATION).unwrap()
    }

    /// `seconds` in which the camera shows `view`; after every write the readings start again.
    fn run(&mut self, view: View, shown: bool, seconds: u64) {
        self.go(
            view,
            if shown { Place::Unknown } else { Place::Off },
            seconds,
        );
    }

    fn go(&mut self, view: View, place: Place, seconds: u64) {
        for _ in 0..seconds {
            let again = self.wrote.is_some_and(|at| self.now - at < 4_000);
            let decision = self.memory.decide(&Input {
                now_ms: self.now,
                view: if again {
                    View::Not(SkinStatus::Measuring)
                } else {
                    view
                },
                picture: None,
                values: &self.values,
                corrector: true,
                kelvin_range: (2500, 10_000),
                place,
                target: &self.target,
                white: self.white,
            });
            if !decision.changes.is_empty() {
                self.values = self.values.with(&decision.changes);
                self.memory.wrote(self.now);
                self.wrote = Some(self.now);
                self.steps.push((self.knob(), decision.changes));
            }
            self.now += 1_000;
        }
    }
}

fn reads(hue: f64, saturation: f64, brightness: f64) -> View {
    View::Steady(SkinReading {
        color: SkinColor { hue, saturation },
        brightness,
    })
}

/// The pastor in the shadow before the stage was red on air: the face was too dark for a reading that
/// counts, or so strong that it passed for a coloured light, and nothing took the colour back.
#[test]
fn a_much_too_strong_skin_gets_less_saturation_in_small_steps_also_in_the_dark() {
    for (hue, saturation, brightness) in [
        (112.0, 0.44, 0.18),
        (119.0, 0.44, 0.18),
        (127.0, 0.44, 0.18),
        (119.0, 0.67, 0.18),
        (119.0, 0.67, 0.45),
    ] {
        let what = format!("{hue} {saturation} {brightness}");
        let mut told = Told::new();
        let view = reads(hue, saturation, brightness);
        told.run(view, false, 3);
        assert!(told.steps.is_empty(), "{what}: not at the first look");
        told.run(view, false, 29);
        let soon = told.knob();
        assert!((0.85..=1.01).contains(&soon), "{what}: {soon}");
        told.run(view, false, 300);
        let late = told.knob();
        assert!((0.85..=1.0).contains(&late), "{what}: {late}");
        let mut before = 1.359;
        for (knob, _) in &told.steps {
            assert!(before - knob <= 0.015 + 1e-9 && *knob <= before);
            before = *knob;
        }
    }
}

#[test]
fn one_strong_reading_changes_nothing() {
    let mut told = Told::new();
    told.values.set(SATURATION, 1.14);
    let good = View::Steady(live().skin);
    told.run(good, false, 60);
    let count = told.steps.len();
    told.run(reads(119.0, 0.44, 0.18), false, 1);
    told.run(good, false, 120);
    assert_eq!((told.steps.len(), told.knob()), (count, 1.14));
}

#[test]
fn a_raised_gamma_does_not_put_the_saturation_above_the_looks_own() {
    let mut told = Told::new();
    let own = told.target.corrector.get(SATURATION).unwrap();
    told.values.set(SATURATION, 1.0);
    told.values.set(GAMMA_LUMA, 0.145);
    told.run(reads(124.1, 0.17, 0.6), false, 600);
    let knob = told.knob();
    assert!(knob <= own + 1e-9 && knob > own - 0.02, "{knob}");
}

/// Every write to a camera in program is seen as a flicker, and without a tally nobody knows of a cut.
#[test]
fn a_camera_that_may_be_in_program_is_measured_and_never_written_to() {
    for view in [
        reads(119.0, 0.44, 0.18),
        reads(119.0, 0.44, 0.40),
        reads(140.0, 0.15, 0.40),
        View::Not(SkinStatus::TooDark),
        View::Not(SkinStatus::NoFace),
    ] {
        for white in [None, Some(Shift::default())] {
            let mut told = Told::new();
            told.white = white;
            told.values.set(KELVIN, 5600.0);
            told.values.set(GAMMA_LUMA, 0.2);
            told.run(view, true, 600);
            assert!(told.steps.is_empty(), "{view:?} {white:?}");
        }
    }
}

/// A camera off program can be in program a second later.
#[test]
fn no_step_of_the_automatic_is_a_large_one() {
    for white in [None, Some(Shift::default())] {
        let mut told = Told::new();
        told.white = white;
        told.values.set(KELVIN, 6500.0);
        told.values.set(TINT, 9.0);
        for (key, v) in [(GAMMA_LUMA, -0.2), (CONTRAST, 1.0), (SATURATION, 0.8)] {
            told.values.set(key, v);
        }
        told.run(reads(124.1, 0.24, 0.40), false, 600);
        assert!(told.steps.len() > 10);
        for c in told.steps.iter().flat_map(|s| &s.1) {
            let most = match c.key.as_str() {
                KELVIN => 100.0,
                TINT => 2.0,
                GAMMA_LUMA => 0.02,
                SATURATION => 0.015,
                CONTRAST => 0.01,
                _ => 0.05,
            };
            assert!((c.to - c.from).abs() <= most + 1e-9, "{c:?}");
        }
    }
}

#[test]
fn a_blue_or_magenta_lamp_on_a_face_is_not_a_strong_skin() {
    for hue in [330.0, 45.0, 90.0, 200.0] {
        let mut told = Told::new();
        told.run(reads(hue, 0.5, 0.18), false, 120);
        assert!(told.steps.is_empty(), "{hue}");
    }
}

#[test]
fn a_face_too_dark_to_read_brings_the_saturation_to_1_and_no_lower() {
    let mut told = Told::new();
    let dark = View::Not(SkinStatus::TooDark);
    told.run(dark, false, 10);
    assert!(told.steps.is_empty());
    told.run(dark, false, 300);
    assert_eq!(told.knob(), 1.0);
}

#[test]
fn the_saturation_comes_back_only_after_a_minute_of_good_readings_and_slowly() {
    let mut told = Told::new();
    told.run(reads(119.0, 0.44, 0.18), false, 40);
    let low = told.knob();
    assert!(low < 0.95, "{low}");
    // The skin at that saturation, back in the white light.
    let good = reads(124.1, 0.17, 0.62);
    told.run(good, false, 55);
    assert_eq!(told.knob(), low);
    told.run(View::Not(SkinStatus::NoFace), false, 300);
    assert_eq!(told.knob(), low, "nobody there says nothing");
    told.run(good, false, 55);
    assert_eq!(told.knob(), low, "the minute begins again");
    let before = told.steps.len();
    told.run(good, false, 600);
    let mut last = low;
    for (knob, _) in &told.steps[before..] {
        assert!((-1e-9..=0.015 + 1e-9).contains(&(knob - last)), "{knob}");
        last = *knob;
    }
    assert!((last - 1.14).abs() < 0.002, "{last}");
}

#[test]
fn somebody_in_the_shadow_again_and_again_does_not_pull_the_saturation_to_and_fro() {
    for turn in [12, 45, 90, 120] {
        let mut told = Told::new();
        let mut lows = Vec::new();
        for _ in 0..20 {
            // As strong as the camera's saturation makes it.
            let shadow = 0.44 * told.knob() / 1.359;
            told.run(reads(119.0, shadow, 0.18), false, turn);
            lows.push(told.knob());
            told.run(reads(124.1, 0.17, 0.62), false, turn);
        }
        let ways: Vec<bool> = told
            .steps
            .iter()
            .flat_map(|s| &s.1)
            .filter(|c| c.key == SATURATION)
            .map(|c| c.to > c.from)
            .collect();
        let turns = ways.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(turns <= 2, "{turn} s: {turns} turns, {lows:?}");
    }
}

// --- a camera that is shown for long (shading#129) ---

/// CIE L*a*b* of a Rec.709 picture value (display gamma 2.4, D65).
fn lab(rgb: [f64; 3]) -> [f64; 3] {
    let l = rgb.map(|v| v.max(0.0).powf(2.4));
    let row = |k: [f64; 3], white: f64| {
        let t = k.iter().zip(l).map(|(k, v)| k * v).sum::<f64>() / white;
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let x = row([0.4124, 0.3576, 0.1805], 0.9505);
    let y = row([0.2126, 0.7152, 0.0722], 1.0);
    let z = row([0.0193, 0.1192, 0.9505], 1.089);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn in_program(kelvin: f64) -> Sim {
    Sim {
        place: Place::Program,
        ..Sim::new(&warm(), kelvin)
    }
}

#[test]
fn a_camera_in_program_for_long_comes_into_the_look_and_then_keeps_still() {
    for (kelvin_gain, wheel_gain) in CAMERAS {
        let what = format!("{kelvin_gain} {wheel_gain}");
        let mut sim = in_program(4500.0);
        sim.camera = Camera {
            kelvin_gain,
            wheel_gain,
        };
        let scene = Scene {
            light_mired: 20.0,
            exposure: 0.85,
            ..Scene::usual()
        };
        sim.run(&scene, HOUR);
        sim.assert_in_look(&scene, &what);
        assert!(!sim.seen.contains(&GradeStatus::NotHelping), "{what}");
        let settled = sim.steps.len();
        sim.run(&scene, HOUR);
        assert!(sim.steps.len() - settled <= 3, "{what}: not quiet");
        for key in [KELVIN, TINT, GAMMA_LUMA, LIFT_LUMA] {
            assert!(sim.turns(key) <= 1, "{what}: {key} goes to and fro");
        }
    }
}

#[test]
fn a_step_in_program_moves_one_thing_and_is_too_small_to_see() {
    let skin = Scene::usual().skin_rgb();
    let patches = [
        skin,
        skin.map(|v| v * 0.5),
        [0.9; 3],
        [0.5; 3],
        [0.18; 3],
        [0.04; 3],
        [0.6, 0.15, 0.12],
        [0.15, 0.45, 0.2],
        [0.15, 0.2, 0.6],
    ];
    let stage = |key: &str| match key {
        KELVIN | TINT => 0,
        GAMMA_LUMA => 1,
        LIFT_LUMA => 2,
        SATURATION => 3,
        CONTRAST => 4,
        _ => 5,
    };
    let mut kinds = std::collections::BTreeSet::new();
    for (exposure, black, kelvin) in [(0.75, 0.09, 7000.0), (1.3, 0.0, 4000.0)] {
        let mut sim = in_program(kelvin);
        let scene = Scene {
            exposure,
            black,
            ..Scene::usual()
        };
        sim.run(&scene, HOUR);
        for (step, before) in sim.steps.iter().zip(&sim.values) {
            let after = before.1.with(&step.changes);
            for p in patches {
                let (a, b) = (
                    lab(sim.camera.shows(p, &before.1)),
                    lab(sim.camera.shows(p, &after)),
                );
                let size = a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
                let size = size.sqrt();
                assert!(size < 2.0, "{size} on {p:?}: {:?}", step.changes);
            }
            let first = stage(&step.changes[0].key);
            assert!(step.changes.iter().all(|c| stage(&c.key) == first));
            kinds.extend(step.changes.iter().map(|c| c.key.clone()));
        }
    }
    for key in [KELVIN, GAMMA_LUMA, LIFT_LUMA, SATURATION, CONTRAST] {
        assert!(kinds.contains(key), "{key} was never moved");
    }
}

/// Below 3850 K one step of the kelvin would be seen. That must not keep the rest waiting.
#[test]
fn a_kelvin_that_cannot_move_in_program_does_not_hold_up_the_rest() {
    let mut sim = in_program(3500.0);
    let scene = Scene {
        exposure: 0.75,
        ..Scene::usual()
    };
    sim.run(&scene, HOUR);
    assert_eq!(sim.has().get(KELVIN), Some(3500.0));
    assert!(sim.has().get(GAMMA_LUMA).unwrap() > 0.02, "{:?}", sim.has());
    let own = sim.target.corrector.get(CONTRAST).unwrap();
    assert!(same(CONTRAST, own, sim.has().get(CONTRAST).unwrap()));
}

#[test]
fn a_clock_set_back_does_not_stop_a_step_that_needs_no_reading() {
    let back = |told: &mut Told, view: View, shown: Place, seconds: u64| {
        told.go(view, shown, 45);
        let count = told.steps.len();
        assert!(count > 0);
        told.now -= 3_600_000;
        told.wrote = None;
        told.go(view, shown, seconds);
        assert!(told.steps.len() > count, "{view:?}");
    };
    let strong = reads(119.0, 0.67, 0.18);
    let mut told = Told::new();
    told.values.set(SATURATION, 2.0);
    back(&mut told, strong, Place::Off, 10);
    let mut told = Told::new();
    told.values.set(SATURATION, 2.0);
    back(&mut told, strong, Place::Program, 60);
    let mut told = Told::new();
    told.white = Some(Shift::default());
    told.values.set(KELVIN, 10_000.0);
    back(&mut told, View::Not(SkinStatus::NoFace), Place::Off, 10);
}
