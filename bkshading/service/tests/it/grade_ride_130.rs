//! shading#130: the exposure that rides the face, against a simulated camera and stage. The numbers
//! are those of cam5 on 27.12.2026: a face of 0.62 in the light and 0.25 to 0.38 in the shadow, a walk
//! of 1.5 s, a turned head of 0.15. A write is seen in a picture only 0.4 to 0.8 s later, and a new
//! box of the face comes about once a second.

use std::collections::VecDeque;

use bkshading::grade::control::answer;
use bkshading::grade::look::{live, Target};
use bkshading::grade::ride::{Input, Ride, State, DOWN, SPEED, TICK_MS, UP};
use bkshading::grade::values::{
    neutral, Values, APERTURE, CODEC, FOCAL, GAMMA_LUMA, ISO, SATURATION, SHUTTER,
};
use bkshading_proto::skin::{SkinColor, SkinReading, SkinStatus};

const T0: u64 = 1_800_000_000_000;
/// Where the wheel stood on air.
const REST: f64 = 0.08;
const SHADOW: f64 = 0.38;
/// The largest step in the camera's precision of 0.001.
const MOST_STEP: f64 = 0.004;
const SKIN: SkinColor = SkinColor {
    hue: 124.0,
    saturation: 0.22,
};
const BLUE: SkinColor = SkinColor {
    hue: 300.0,
    saturation: 0.40,
};

/// What stands before the camera at one moment.
#[derive(Clone, Copy)]
struct Scene {
    /// The brightness of the face with the wheel at [`REST`].
    face: Option<f64>,
    color: SkinColor,
    /// Grows when the followed face is another one.
    person: u32,
}

fn face(brightness: f64) -> Scene {
    Scene {
        face: Some(brightness),
        color: SKIN,
        person: 0,
    }
}

/// From `a` to `b` in `seconds` from `at` on.
fn from_to(a: f64, b: f64, at: f64, seconds: f64, t: f64) -> f64 {
    a + (b - a) * ((t - at) / seconds).clamp(0.0, 1.0)
}

struct Line {
    t: f64,
    seen: Option<f64>,
    gamma: f64,
    state: State,
}

struct Rig {
    ride: Ride,
    target: Target,
    values: Values,
    /// How much stronger or weaker than cam5 the camera answers.
    gain: f64,
    delay_ms: u64,
    /// Between two new boxes of the face.
    every_ms: u64,
    noise: f64,
    seed: u64,
    ms: u64,
    writes: Vec<(u64, f64, Option<f64>)>,
    /// The wheel as the pictures show it.
    shown: VecDeque<(u64, f64)>,
    person: u32,
    lines: Vec<Line>,
}

impl Rig {
    fn new(wheel: f64) -> Rig {
        let mut values = neutral();
        for (key, v) in [
            (GAMMA_LUMA, wheel),
            (SATURATION, 1.14),
            (CODEC, 1.0),
            (ISO, 800.0),
            (SHUTTER, 50.0),
            (APERTURE, 4.4),
            (FOCAL, 136.0),
        ] {
            values.set(key, v);
        }
        Rig {
            ride: Ride::default(),
            target: live().at(100),
            values,
            gain: 1.0,
            delay_ms: 600,
            every_ms: 1_000,
            noise: 0.015,
            seed: 7,
            ms: 0,
            writes: Vec::new(),
            shown: VecDeque::from([(0, wheel)]),
            person: 0,
            lines: Vec::new(),
        }
    }

    fn wheel(&self) -> f64 {
        self.values.get(GAMMA_LUMA).unwrap()
    }

    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed % 2001) as f64 / 1000.0 - 1.0
    }

    /// The face as a picture of now shows it, without noise.
    fn shows(&self, scene: &Scene) -> Option<f64> {
        let at = self.ms.saturating_sub(self.delay_ms);
        let had = self.shown.iter().rev().find(|w| w.0 <= at);
        let wheel = had.unwrap_or(&self.shown[0]).1;
        let per = answer::FACE_PER_GAMMA * self.gain;
        Some((scene.face? + per * (wheel - REST)).clamp(0.0, 1.0))
    }

    /// `seconds` of `stage`, which is told the seconds since the beginning of the rig.
    fn run(&mut self, seconds: f64, stage: impl Fn(f64) -> Scene) {
        let end = self.ms + (seconds * 1000.0) as u64;
        while self.ms < end {
            self.ms += 25;
            let scene = stage(self.ms as f64 / 1000.0);
            if self.ms.is_multiple_of(self.every_ms) {
                let noise = self.noise * self.random();
                let seen = match self.shows(&scene) {
                    None => Err(SkinStatus::NoFace),
                    Some(b) if b < 0.12 => Err(SkinStatus::TooDark),
                    Some(b) if b > 0.90 => Err(SkinStatus::Overexposed),
                    Some(b) => Ok(SkinReading {
                        color: scene.color,
                        brightness: b + noise,
                    }),
                };
                let same = std::mem::replace(&mut self.person, scene.person) == scene.person;
                self.ride.saw(T0 + self.ms, &seen, same);
            }
            if self.ms.is_multiple_of(TICK_MS) {
                self.look(&scene);
            }
        }
    }

    fn look(&mut self, scene: &Scene) {
        let now_ms = T0 + self.ms;
        let d = self.ride.decide(&Input {
            now_ms,
            values: &self.values,
            target: &self.target,
            rest: REST,
        });
        if let Some(step) = d.step {
            self.values.set(GAMMA_LUMA, step.gamma);
            if let Some(s) = step.saturation {
                self.values.set(SATURATION, s);
            }
            self.shown.push_back((self.ms, step.gamma));
            self.writes.push((self.ms, step.gamma, step.saturation));
            self.ride.wrote(now_ms, &step);
        }
        self.lines.push(Line {
            t: self.ms as f64 / 1000.0,
            seen: self.shows(scene),
            gamma: self.wheel(),
            state: d.state,
        });
    }

    fn state(&self) -> State {
        self.lines.last().unwrap().state
    }

    /// When the first step after `t` went out.
    fn first_after(&self, t: f64) -> Option<f64> {
        let mut times = self.writes.iter().map(|w| w.0 as f64 / 1000.0);
        times.find(|at| *at >= t)
    }

    /// When the wheel last moved.
    fn last_write(&self) -> f64 {
        self.writes.last().unwrap().0 as f64 / 1000.0
    }

    /// Every step is tiny and so is every change of the speed, except where it had to stop at once.
    fn assert_smooth(&self, wheel: f64) {
        let mut last = wheel;
        for (at, gamma, _) in &self.writes {
            let step = (gamma - last).abs();
            assert!(step <= MOST_STEP + 1e-9, "{at}: {last} -> {gamma}");
            last = *gamma;
        }
        let speeds: Vec<f64> = self
            .lines
            .windows(2)
            .map(|w| w[1].gamma - w[0].gamma)
            .collect();
        for (i, w) in speeds.windows(2).enumerate() {
            let harder = w[1].abs() > w[0].abs() || w[0] * w[1] < 0.0;
            // 0.0004, and what the camera's precision makes of it.
            let most = 0.0021;
            assert!(!harder || (w[1] - w[0]).abs() <= most, "{i}: {w:?}");
        }
    }

    /// The most the shown face was past `goal` on the far side after `t`, coming from below (`1.0`)
    /// or above (`-1.0`).
    fn past(&self, goal: f64, t: f64, side: f64) -> f64 {
        let after = self.lines.iter().filter(|l| l.t >= t);
        let past = after.filter_map(|l| Some((l.seen? - goal) * side));
        past.fold(f64::MIN, f64::max)
    }

    /// The simulated run, for the report on the ticket (`--nocapture`).
    fn print(&self, what: &str) {
        println!("{what}\n  time  face  gamma  state");
        for l in self.lines.iter().filter(|l| (l.t * 10.0) as u64 % 10 == 0) {
            let seen = l.seen.map_or("   -".into(), |s| format!("{s:.2}"));
            println!("{:6.1}  {seen}  {:.3}  {:?}", l.t, l.gamma, l.state);
        }
    }
}

#[test]
fn no_step_is_larger_than_what_is_allowed() {
    assert!(SPEED * TICK_MS as f64 / 1000.0 <= MOST_STEP);
}

fn goal() -> f64 {
    live().skin.brightness
}

/// Where the wheel ends for a face that shows as `bare` at rest: a part of what is missing, no more
/// than its range.
fn right(bare: f64) -> f64 {
    let missing = (goal() - bare) / answer::FACE_PER_GAMMA;
    let way = if missing > 0.0 { 0.6 } else { 1.0 } * missing;
    REST + way.clamp(-DOWN, UP)
}

#[test]
fn light_to_shadow_is_followed_within_6_s_and_back_again() {
    let mut rig = Rig::new(REST);
    let walk = |t| {
        if t < 30.0 {
            face(from_to(goal(), SHADOW, 10.0, 1.5, t))
        } else {
            face(from_to(SHADOW, goal(), 30.0, 1.5, t))
        }
    };
    rig.run(30.0, walk);
    let began = rig.first_after(0.0).unwrap();
    assert!((11.0..=15.0).contains(&began), "{began}");
    let took = rig.last_write() - began;
    assert!((3.5..=6.0).contains(&took), "{took}");
    assert!((rig.wheel() - (REST + UP)).abs() < 0.035, "{}", rig.wheel());
    let up = rig.wheel();
    rig.run(30.0, walk);
    rig.print("light to shadow at 10 s, back at 30 s");
    println!("up: began {began:.1}, took {took:.1}, to {up:.3}");
    assert!((rig.wheel() - REST).abs() < 0.035, "{}", rig.wheel());
    // Down again it does not go too far.
    assert!(rig.past(goal(), 40.0, -1.0) <= 0.03);
    assert_eq!(rig.state(), State::Steady);
    rig.assert_smooth(REST);
}

/// The owner, 27.12.2026: where there is no light the face must not be lifted much.
#[test]
fn no_light_on_the_pulpit_stays_darker_and_the_panel_says_that_light_is_missing() {
    let mut rig = Rig::new(REST);
    rig.run(40.0, |t| face(from_to(goal(), 0.25, 10.0, 1.5, t)));
    rig.print("no light on the pulpit, from 10 s");
    let seen = rig.lines.last().unwrap().seen.unwrap();
    assert!((0.32..=0.36).contains(&seen), "{seen}");
    let most = rig.lines.iter().map(|l| l.gamma).fold(0.0, f64::max);
    assert!(most <= REST + UP + 1e-9, "{most}");
    assert_eq!(rig.state(), State::IsoUp);
    rig.assert_smooth(REST);
}

/// The background beside a face that moved out of its box is no dark face.
#[test]
fn a_reading_under_0_18_counts_for_nothing() {
    let mut rig = Rig::new(REST);
    // Three of four boxes miss the face.
    rig.run(60.0, |t| face(if t % 4.0 < 1.0 { goal() } else { 0.15 }));
    assert!(rig.writes.is_empty(), "{:?}", rig.writes);
    rig.run(20.0, |_| face(0.10));
    assert!(rig.writes.is_empty(), "{:?}", rig.writes);
    assert_eq!(rig.state(), State::Holding);
}

#[test]
fn it_never_goes_too_far_and_never_pumps_whatever_the_delay_and_the_cameras_answer() {
    // Outside the measured 0.4 to 0.8 s only with the measured answer.
    for (delay_ms, gains) in [
        (300, &[1.0][..]),
        (400, &[0.5, 1.0, 1.5, 2.0]),
        (800, &[0.5, 1.0, 1.5, 2.0]),
        (1_000, &[1.0]),
    ] {
        for &gain in gains {
            for every_ms in [500, 1_000] {
                for (seed, bare) in [(1, SHADOW), (2, SHADOW), (3, 0.75), (4, 0.75)] {
                    let mut rig = Rig::new(REST);
                    (rig.delay_ms, rig.gain, rig.every_ms) = (delay_ms, gain, every_ms);
                    rig.seed = seed * 7919;
                    rig.run(90.0, |t| face(from_to(goal(), bare, 10.0, 1.5, t)));
                    let what = format!("{bare}, {delay_ms} ms, x{gain}, {every_ms} ms, {seed}");
                    assert!(!rig.writes.is_empty(), "{what}");
                    let side = (goal() - bare).signum();
                    let past = rig.past(goal(), 11.5, side);
                    // cam5 was measured at x1 (0.99 to 1.03). What a camera answers more than that
                    // is seen only when the median has it: it ends inside the dead band of 0.09, so
                    // it does not turn back.
                    let most = if gain > 1.0 { 0.09 } else { 0.03 };
                    assert!(past <= most, "{what}: {past} too far");
                    // One way only.
                    let one_way = |w: &[(u64, f64, Option<f64>)]| (w[1].1 - w[0].1) * side >= 0.0;
                    assert!(
                        rig.writes.windows(2).all(one_way),
                        "{what}: {:?}",
                        rig.writes
                    );
                    rig.assert_smooth(REST);
                }
            }
        }
    }
}

#[test]
fn a_turned_head_moves_nothing() {
    for every_ms in [500, 1_000] {
        for side in [0.15, -0.15] {
            for seconds in [1.0, 1.5] {
                let mut rig = Rig::new(REST);
                rig.every_ms = every_ms;
                rig.run(120.0, |t| {
                    face(goal() + if t % 7.3 < seconds { side } else { 0.0 })
                });
                assert!(rig.writes.is_empty(), "{every_ms} {side} {seconds}");
            }
        }
    }
}

#[test]
fn without_a_face_for_3_s_the_wheel_stays_where_it_is() {
    let mut rig = Rig::new(REST);
    rig.run(40.0, |t| Scene {
        face: (!(10.0..13.0).contains(&t)).then_some(goal()),
        ..face(0.0)
    });
    assert!(rig.writes.is_empty(), "{:?}", rig.writes);
}

/// What it does in the middle of a ride while there is nobody to go by: it runs out softly, never
/// back to its rest, and goes on once it knows enough.
fn interrupted(rig: &mut Rig, during: impl Fn(f64) -> Scene, after: impl Fn(f64) -> Scene) {
    let began = rig.last_write();
    let at = rig.wheel();
    assert!(at > REST + 0.03 && rig.state() == State::Moving, "{at}");
    rig.run(3.4, during);
    assert_eq!(rig.state(), State::Holding);
    assert!((at..=at + 0.02).contains(&rig.wheel()), "{}", rig.wheel());
    assert!(rig.last_write() - began <= 1.5, "{}", rig.last_write());
    rig.run(20.0, after);
    rig.assert_smooth(REST);
}

#[test]
fn a_lost_face_in_the_middle_of_a_ride_ends_it_softly_and_it_goes_on_afterwards() {
    let mut rig = Rig::new(REST);
    rig.run(8.0, |_| face(SHADOW));
    let nobody = |_| Scene {
        face: None,
        ..face(0.0)
    };
    interrupted(&mut rig, nobody, |_| face(SHADOW));
    rig.print("no face from 8 s to 11.4 s, in the middle of a ride");
    assert!(
        (rig.wheel() - right(SHADOW)).abs() < 0.035,
        "{}",
        rig.wheel()
    );
}

#[test]
fn a_cut_in_the_middle_of_a_ride_ends_it_softly_and_it_goes_on_afterwards() {
    let mut rig = Rig::new(REST);
    rig.run(8.0, |_| face(SHADOW));
    rig.ride.cut();
    interrupted(&mut rig, |_| face(SHADOW), |_| face(SHADOW));
    rig.print("a cut at 8 s, in the middle of a ride");
    assert!(
        (rig.wheel() - right(SHADOW)).abs() < 0.035,
        "{}",
        rig.wheel()
    );
}

/// The first person's face says nothing about the next one.
#[test]
fn another_person_in_the_middle_of_a_ride_is_looked_at_first() {
    let mut rig = Rig::new(REST);
    rig.run(8.0, |_| face(SHADOW));
    let other = |_| Scene {
        person: 1,
        ..face(0.80)
    };
    // A new person's first reading is the first of the four.
    interrupted(&mut rig, other, other);
    assert!((rig.wheel() - right(0.80)).abs() < 0.035, "{}", rig.wheel());
}

#[test]
fn another_person_of_a_little_darker_or_lighter_skin_moves_nothing() {
    for other in [goal() - 0.07, goal() + 0.05] {
        let mut rig = Rig::new(REST);
        rig.run(60.0, |t| Scene {
            person: u32::from(t >= 10.0),
            ..face(if t < 10.0 { goal() } else { other })
        });
        assert!(rig.writes.is_empty(), "{other}: {:?}", rig.writes);
    }
}

#[test]
fn another_person_of_a_much_darker_skin_is_lifted_only_in_part_and_a_much_lighter_one_brought_down()
{
    for other in [goal() - 0.20, goal() + 0.13] {
        let mut rig = Rig::new(REST);
        rig.run(40.0, |t| Scene {
            person: u32::from(t >= 10.0),
            ..face(if t < 10.0 { goal() } else { other })
        });
        rig.print(&format!("another person at 10 s, {other:.2}"));
        assert!(rig.first_after(0.0).unwrap() >= 13.0);
        assert!(
            (rig.wheel() - right(other)).abs() < 0.035,
            "{}",
            rig.wheel()
        );
        rig.assert_smooth(REST);
    }
}

#[test]
fn coloured_stage_light_on_the_face_moves_nothing() {
    let mut rig = Rig::new(REST);
    rig.run(30.0, |t| Scene {
        color: if t >= 10.0 { BLUE } else { SKIN },
        ..face(if t >= 10.0 { 0.35 } else { goal() })
    });
    assert!(rig.writes.is_empty(), "{:?}", rig.writes);
    assert_eq!(rig.state(), State::Holding);
}

/// 0.64 stop of ISO is 0.12 of the face's brightness, so half a stop is 0.094: 0.6 of it is less than
/// what starts a ride. More on top of it is made good.
#[test]
fn a_zoom_that_costs_half_a_stop_in_2_s_is_inside_the_dead_band_and_is_no_hand() {
    for (cost, rides) in [(0.094, false), (0.20, true)] {
        let mut rig = Rig::new(REST);
        let zoom = |t| face(from_to(goal(), goal() - cost, 10.0, 2.0, t));
        rig.run(10.0, zoom);
        for n in 1..=4 {
            rig.values.set(FOCAL, 136.0 + 16.0 * f64::from(n));
            rig.values
                .set(APERTURE, 4.4 * 2f64.powf(f64::from(n) / 16.0));
            rig.run(0.5, zoom);
        }
        rig.run(20.0, zoom);
        rig.print(&format!("a zoom at 10 s that costs {cost}"));
        assert_eq!(!rig.writes.is_empty(), rides, "{cost}");
        assert_eq!(rig.state(), State::Steady);
        rig.assert_smooth(REST);
    }
}

#[test]
fn a_hand_on_the_wheel_stops_it_until_a_person_turns_it_on_again() {
    let mut rig = Rig::new(REST);
    rig.run(7.0, |_| face(SHADOW));
    let before = rig.writes.len();
    assert!(before > 0 && rig.state() == State::Moving);
    rig.values.set(GAMMA_LUMA, 0.05);
    rig.run(600.0, |t| face(if t % 60.0 < 30.0 { SHADOW } else { 0.8 }));
    assert_eq!(rig.writes.len(), before);
    assert_eq!((rig.wheel(), rig.state()), (0.05, State::Stopped));
    rig.ride = Ride::default();
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.writes.len() > before);
}

#[test]
fn a_late_answer_of_the_camera_is_no_hand() {
    let mut rig = Rig::new(REST);
    rig.run(8.0, |_| face(SHADOW));
    let now = rig.wheel();
    // What the camera had a second ago.
    let late = rig.writes[rig.writes.len() - 8].1;
    assert!(now - late > 0.015);
    rig.values.set(GAMMA_LUMA, late);
    rig.run(0.25, |_| face(SHADOW));
    assert_eq!(rig.state(), State::Moving);
    assert!(rig.wheel() > now, "{}", rig.wheel());
}

#[test]
fn a_hand_on_iso_iris_or_shutter_is_read_afresh_and_the_ride_goes_on() {
    for (key, to) in [(ISO, 1000.0), (APERTURE, 5.6), (SHUTTER, 60.0)] {
        let mut rig = Rig::new(REST);
        rig.run(8.0, |_| face(SHADOW));
        rig.values.set(key, to);
        interrupted(&mut rig, |_| face(0.80), |_| face(0.80));
        assert!(
            (rig.wheel() - right(0.80)).abs() < 0.035,
            "{key}: {}",
            rig.wheel()
        );
    }
}

#[test]
fn the_saturation_goes_with_the_wheel_below_the_looks_own_and_comes_back_whole() {
    let mut rig = Rig::new(REST);
    let own = rig.target.corrector.get(GAMMA_LUMA).unwrap();
    let bright = |t| face(if t < 30.0 { 0.80 } else { goal() });
    rig.run(30.0, bright);
    assert!(rig.wheel() < own - 0.05, "{}", rig.wheel());
    let low = rig.values.get(SATURATION).unwrap();
    let want = 1.14 / answer::paler(rig.wheel() - own, 0.0);
    assert!((low - want).abs() < 0.002, "{low} {want}");
    rig.run(30.0, bright);
    assert!(rig.wheel() > own, "{}", rig.wheel());
    assert_eq!(rig.values.get(SATURATION), Some(1.14));
    // Brighter than the look's own it adds none.
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.writes.iter().all(|w| w.2.is_some_and(|s| s <= 1.14)));
}

#[test]
fn a_hand_on_the_saturation_keeps_it_and_the_wheel_rides_on() {
    let mut rig = Rig::new(REST);
    rig.run(5.0, |_| face(goal()));
    rig.values.set(SATURATION, 0.9);
    rig.run(20.0, |_| face(0.80));
    assert!(rig.wheel() < -0.02, "{}", rig.wheel());
    assert_eq!(rig.values.get(SATURATION), Some(0.9));
}

/// A speaker comes back into strong light with the wheel at its upper end.
#[test]
fn a_face_too_bright_to_be_read_is_brought_down_to_the_lower_end() {
    let mut rig = Rig::new(REST + UP);
    rig.run(30.0, |_| face(0.95));
    assert!(
        (rig.wheel() - (REST - DOWN)).abs() < 0.035,
        "{}",
        rig.wheel()
    );
    assert_eq!(rig.state(), State::IsoDown);
}

#[test]
fn without_blackmagic_raw_nothing_is_written() {
    let mut rig = Rig::new(REST);
    rig.values.set(CODEC, 0.0);
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.writes.is_empty() && rig.state() == State::Holding);
}
