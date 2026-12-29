//! shading#130: the exposure that rides the face, against a simulated camera and stage, in the units
//! of `face_light`: right at 0.54 (cam5, 27.12.2026). A walk takes 1.5 s, a turned head is 0.15, a write
//! is seen in a picture only 0.4 to 0.8 s later, and there are three pictures a second.

use std::collections::VecDeque;

use bkshading::grade::control::answer;
use bkshading::grade::look::{live, Target};
use bkshading::grade::ride::{Input, Ride, State, Step, REACH_DOWN, REACH_UP, SPEED, TICK_MS};
use bkshading::grade::values::{
    neutral, Values, APERTURE, CODEC, FOCAL, GAMMA_LUMA, ISO, SATURATION, SHUTTER,
};

const T0: u64 = 1_800_000_000_000;
/// Where the wheel stood on air.
const REST: f64 = 0.08;
/// The face in the shadow with the wheel there, and where there is no light at all.
const SHADOW: f64 = 0.29;
const PULPIT: f64 = 0.19;
/// The largest step in the camera's precision of 0.001.
const MOST_STEP: f64 = 0.010;

/// What stands before the camera at one moment.
#[derive(Clone, Copy)]
struct Scene {
    /// The brightness of the face with the wheel at [`REST`].
    face: Option<f64>,
    /// A lamp of another colour lights it: nothing to read.
    blue: bool,
    /// Grows when the followed face is another one.
    person: u32,
}

fn face(brightness: f64) -> Scene {
    Scene {
        face: Some(brightness),
        blue: false,
        person: 0,
    }
}

/// From `a` to `b` in `seconds` from `at` on.
fn from_to(a: f64, b: f64, at: f64, seconds: f64, t: f64) -> f64 {
    a + (b - a) * ((t - at) / seconds).clamp(0.0, 1.0)
}

fn input<'a>(values: &'a Values, target: &'a Target, now_ms: u64) -> Input<'a> {
    Input {
        now_ms,
        values,
        target,
        rest: REST,
        hand: None,
    }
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
    /// Between two pictures.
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
            every_ms: 325,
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
                let light = self.shows(&scene).filter(|_| !scene.blue);
                let light = light.map(|b| if b > 0.90 { 0.90 } else { b + noise });
                let light = light.filter(|b| *b >= 0.16);
                let same = std::mem::replace(&mut self.person, scene.person) == scene.person;
                self.ride.saw(T0 + self.ms, light, same);
            }
            if self.ms.is_multiple_of(TICK_MS) {
                self.look(&scene);
            }
        }
    }

    fn look(&mut self, scene: &Scene) {
        let now_ms = T0 + self.ms;
        let d = self.ride.decide(&input(&self.values, &self.target, now_ms));
        if let Some(step) = d.step {
            self.ride.sends(now_ms, &step);
            self.values.set(GAMMA_LUMA, step.gamma);
            if let Some(s) = step.saturation {
                self.values.set(SATURATION, s);
            }
            self.shown.push_back((self.ms, step.gamma));
            self.writes.push((self.ms, step.gamma, step.saturation));
            self.ride.wrote(now_ms);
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
            // 0.0023, and what the camera's precision makes of it.
            let most = 0.0043;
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
    live().skin.brightness - 0.086
}

/// Where the wheel should end for a face that shows as `bare` at rest: a part of what is missing, no
/// more than its reach.
fn right(bare: f64) -> f64 {
    let missing = (goal() - bare) / answer::FACE_PER_GAMMA;
    let way = if missing > 0.0 { 0.6 } else { 0.8 } * missing;
    REST + way.clamp(-REACH_DOWN, REACH_UP)
}

impl Rig {
    /// Less than what starts a ride may be left.
    fn assert_right(&self, bare: f64) {
        let (is, should) = (self.wheel(), right(bare));
        assert!((is - should).abs() < 0.05, "{bare}: {is}, not {should}");
    }

    /// The most the wheel was away from its rest, in brightness of the face.
    fn furthest(&self) -> f64 {
        let off = self.lines.iter().map(|l| (l.gamma - REST).abs());
        off.fold(0.0, f64::max) * answer::FACE_PER_GAMMA
    }
}

/// The owner, 29.12.2026: too slow into the light and into the dark (it took about 3 s on cam5).
#[test]
fn a_quick_walk_into_the_light_or_the_dark_is_right_within_a_second_and_a_half() {
    for (from, to) in [(goal(), SHADOW), (0.42, 0.70), (goal(), 0.72)] {
        let mut rig = Rig::new(REST);
        rig.run(25.0, |t| face(from_to(from, to, 10.0, 0.7, t)));
        let end = rig.lines.last().unwrap().seen.unwrap();
        let off = |l: &&Line| (l.seen.unwrap() - end).abs() > 0.04;
        let last = rig.lines.iter().rev().find(off).unwrap().t;
        println!(
            "{from:.2} -> {to:.2}: right {:.1} s after the walk",
            last - 10.7
        );
        assert!(last - 10.7 <= 1.6, "{from} -> {to}: {last}");
        rig.assert_smooth(REST);
    }
}

#[test]
fn light_to_shadow_is_made_good_within_2_s_and_back_again() {
    let mut rig = Rig::new(REST);
    let walk = |t| {
        if t < 20.0 {
            face(from_to(goal(), SHADOW, 10.0, 1.5, t))
        } else {
            face(from_to(SHADOW, goal(), 20.0, 1.5, t))
        }
    };
    rig.run(20.0, walk);
    let began = rig.first_after(0.0).unwrap();
    let took = rig.last_write() - began;
    rig.assert_right(SHADOW);
    rig.run(20.0, walk);
    rig.print("light to shadow at 10 s, back at 20 s");
    println!("up: began {began:.1}, took {took:.1}");
    assert!((10.0..=11.5).contains(&began), "{began}");
    assert!((0.8..=2.5).contains(&took), "{took}");
    let back = rig.first_after(20.0).unwrap();
    println!("back: began {back:.1}");
    assert!(back <= 22.0, "{back}");
    rig.assert_right(goal());
    // Down again it does not go too far.
    assert!(rig.past(goal(), 26.0, -1.0) <= 0.03);
    assert_eq!(rig.state(), State::Steady);
    rig.assert_smooth(REST);
}

/// The owner, 27.12.2026: where there is no light the face must not be lifted much.
#[test]
fn no_light_on_the_pulpit_stays_darker_and_the_panel_says_that_light_is_missing() {
    let mut rig = Rig::new(REST);
    rig.run(40.0, |t| face(from_to(goal(), PULPIT, 10.0, 1.5, t)));
    rig.print("no light on the pulpit, from 10 s");
    let seen = rig.lines.last().unwrap().seen.unwrap();
    assert!((0.25..=0.33).contains(&seen), "{seen}");
    let most = rig.lines.iter().map(|l| l.gamma).fold(0.0, f64::max);
    assert!(most <= REST + REACH_UP + 1e-9, "{most}");
    assert_eq!(rig.state(), State::IsoUp);
    rig.assert_smooth(REST);
}

/// On air at 12:31 on 27.12.2026: a ride had ended half way, the face stayed at 0.34 with the wheel at
/// 0.13, and what was left to do was too little to start again.
#[test]
fn in_the_dark_after_half_a_ride_it_starts_again_and_lifts_the_face() {
    let mut rig = Rig::new(0.13);
    let dark = 0.34 - answer::FACE_PER_GAMMA * (0.13 - REST);
    rig.run(20.0, |_| face(dark));
    rig.print("in the dark after half a ride");
    assert!(rig.first_after(0.0).is_some_and(|t| t <= 1.5));
    assert!(rig.wheel() > 0.19, "{}", rig.wheel());
    let seen = rig.lines.last().unwrap().seen.unwrap();
    assert!(seen > 0.39, "{seen}");
    rig.assert_smooth(0.13);
}

/// The background beside a head that moved away from its box is no dark face.
#[test]
fn a_reading_too_dark_for_a_face_counts_for_nothing() {
    let mut rig = Rig::new(REST);
    rig.run(60.0, |t| face(if t % 4.0 < 1.0 { goal() } else { 0.13 }));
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
            for every_ms in [325, 500] {
                for (seed, bare) in [(1, SHADOW), (2, SHADOW), (3, 0.66), (4, 0.66)] {
                    let mut rig = Rig::new(REST);
                    (rig.delay_ms, rig.gain, rig.every_ms) = (delay_ms, gain, every_ms);
                    rig.seed = seed * 7919;
                    rig.run(60.0, |t| face(from_to(goal(), bare, 10.0, 1.5, t)));
                    let what = format!("{bare}, {delay_ms} ms, x{gain}, {every_ms} ms, {seed}");
                    assert!(!rig.writes.is_empty(), "{what}");
                    let side = (goal() - bare).signum();
                    let past = rig.past(goal(), 11.5, side);
                    // cam5 was measured at x1 (0.99 to 1.03). What a camera answers more than that
                    // is seen only when the median has it: it ends inside the dead band of 0.07, so
                    // it does not turn back.
                    let most = if gain > 1.0 { 0.07 } else { 0.03 };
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

/// The price of an answer within a second: a longer turn moves it a little, and it comes back.
#[test]
fn a_turned_head_moves_it_a_little_and_it_comes_back() {
    let mut most: f64 = 0.0;
    for every_ms in [325, 500] {
        for side in [0.15, -0.15] {
            for (seconds, allowed) in [(0.3, 0.0), (1.0, 0.09), (1.5, 0.10)] {
                let mut rig = Rig::new(REST);
                rig.every_ms = every_ms;
                rig.run(118.0, |t| {
                    let turned = (3.0..3.0 + seconds).contains(&(t % 7.3));
                    face(goal() + if turned { side } else { 0.0 })
                });
                let (what, moved) = (format!("{every_ms} {side} {seconds}"), rig.furthest());
                println!("{what}: {moved:.3}");
                most = most.max(moved);
                assert!(moved <= allowed, "{what}: {moved}");
                let back = (rig.wheel() - REST).abs() * answer::FACE_PER_GAMMA;
                // Down it starts only from 0.07 off.
                assert!(back <= 0.07, "{what}: {back}");
                rig.assert_smooth(REST);
            }
        }
    }
    assert!(most > 0.0);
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

/// A rig in the middle of a ride up.
fn under_way() -> Rig {
    let mut rig = Rig::new(REST);
    while rig.wheel() < 0.11 {
        rig.run(0.05, |_| face(SHADOW));
        assert!(rig.ms < 3_000, "it does not move");
    }
    assert_eq!(rig.state(), State::Moving);
    rig
}

#[test]
fn a_lost_face_in_the_middle_of_a_ride_ends_it_softly_and_it_goes_on_afterwards() {
    let mut rig = under_way();
    let at = rig.wheel();
    rig.run(3.0, |_| Scene {
        face: None,
        ..face(0.0)
    });
    // The readings of the last second still count for a moment; never back to the rest.
    assert!((at..=at + 0.05).contains(&rig.wheel()), "{}", rig.wheel());
    assert!(rig.last_write() <= 4.0 && rig.state() == State::Holding);
    rig.run(15.0, |_| face(SHADOW));
    rig.print("no face from 2.4 s to 5.4 s, in the middle of a ride");
    rig.assert_right(SHADOW);
    rig.assert_smooth(REST);
}

#[test]
fn a_cut_in_the_middle_of_a_ride_ends_it_softly_and_it_goes_on_afterwards() {
    let mut rig = under_way();
    let at = rig.wheel();
    rig.ride.cut();
    rig.run(0.6, |_| face(SHADOW));
    assert!((at..=at + 0.02).contains(&rig.wheel()), "{}", rig.wheel());
    rig.run(15.0, |_| face(SHADOW));
    rig.print("a cut at 2.4 s, in the middle of a ride");
    rig.assert_right(SHADOW);
    rig.assert_smooth(REST);
}

/// The first person's face says nothing about the next one.
#[test]
fn another_person_in_the_middle_of_a_ride_is_looked_at_first() {
    let mut rig = under_way();
    let at = rig.wheel();
    let other = |_| Scene {
        person: 1,
        ..face(0.72)
    };
    rig.run(0.6, other);
    assert!((at..=at + 0.04).contains(&rig.wheel()), "{}", rig.wheel());
    rig.run(15.0, other);
    rig.assert_right(0.72);
    rig.assert_smooth(REST);
}

#[test]
fn another_person_of_a_little_darker_or_lighter_skin_moves_nothing() {
    for other in [goal() - 0.05, goal() + 0.05] {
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
        assert!(rig.first_after(0.0).unwrap() >= 10.6);
        rig.assert_right(other);
        rig.assert_smooth(REST);
    }
}

#[test]
fn coloured_stage_light_on_the_face_moves_nothing() {
    let mut rig = Rig::new(REST);
    rig.run(30.0, |t| Scene {
        blue: t >= 10.0,
        ..face(if t >= 10.0 { 0.30 } else { goal() })
    });
    assert!(rig.writes.is_empty(), "{:?}", rig.writes);
    assert_eq!(rig.state(), State::Holding);
}

/// 0.64 stop of ISO is 0.12 of the face's brightness, so half a stop is 0.094.
#[test]
fn a_zoom_that_costs_half_a_stop_in_2_s_is_made_good_in_part_and_is_no_hand() {
    for (cost, least) in [(0.094, 0.025), (0.20, 0.09)] {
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
        let good = (rig.wheel() - REST) * answer::FACE_PER_GAMMA;
        assert!(good >= least, "{cost}: {good}");
        rig.assert_right(goal() - cost);
        assert_eq!(rig.state(), State::Steady);
        rig.assert_smooth(REST);
    }
}

#[test]
fn a_hand_on_the_wheel_stops_it_until_a_person_turns_it_on_again() {
    let mut rig = under_way();
    let before = rig.writes.len();
    rig.values.set(GAMMA_LUMA, 0.05);
    rig.run(600.0, |t| face(if t % 60.0 < 30.0 { SHADOW } else { 0.75 }));
    assert_eq!(rig.writes.len(), before);
    assert_eq!((rig.wheel(), rig.state()), (0.05, State::Stopped));
    rig.ride = Ride::default();
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.writes.len() > before);
}

#[test]
fn a_late_answer_of_the_camera_is_no_hand() {
    let mut rig = under_way();
    let now = rig.wheel();
    // What the camera had a moment ago.
    let late = rig.writes[rig.writes.len() - 4].1;
    assert!(now - late > 0.015);
    rig.values.set(GAMMA_LUMA, late);
    rig.run(0.2, |_| face(SHADOW));
    assert_eq!(rig.state(), State::Moving);
    assert!(rig.wheel() > now, "{}", rig.wheel());
}

#[test]
fn a_hand_on_iso_iris_or_shutter_is_read_afresh_and_the_ride_goes_on() {
    for (key, to) in [(ISO, 1000.0), (APERTURE, 5.6), (SHUTTER, 60.0)] {
        let mut rig = under_way();
        let at = rig.wheel();
        rig.values.set(key, to);
        rig.run(0.6, |_| face(0.72));
        assert!(
            (at..=at + 0.02).contains(&rig.wheel()),
            "{key}: {}",
            rig.wheel()
        );
        rig.run(15.0, |_| face(0.72));
        rig.assert_right(0.72);
    }
}

#[test]
fn the_saturation_goes_with_the_wheel_below_the_looks_own_and_comes_back_whole() {
    let mut rig = Rig::new(REST);
    let own = rig.target.corrector.get(GAMMA_LUMA).unwrap();
    let bright = |t| face(if t < 30.0 { 0.75 } else { goal() });
    rig.run(30.0, bright);
    assert!(rig.wheel() < own - 0.03, "{}", rig.wheel());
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

/// More than the look's, from before the ride: up it does not go further, and down only with the wheel.
#[test]
fn a_saturation_above_the_looks_own_is_not_pulled_down_by_the_ride() {
    let mut rig = Rig::new(REST);
    rig.values.set(SATURATION, 1.30);
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.wheel() > REST + 0.05);
    assert_eq!(rig.values.get(SATURATION), Some(1.30));
}

/// Two writes hang; the first one reaches the camera after the second.
#[test]
fn a_step_that_lands_after_the_next_one_went_out_is_no_hand() {
    let mut rig = under_way();
    let mut steps: Vec<f64> = Vec::new();
    for n in 1..=8 {
        let now_ms = T0 + rig.ms + n * TICK_MS;
        let step = rig
            .ride
            .decide(&input(&rig.values, &rig.target, now_ms))
            .step;
        // Slower after the cut, so the second one is another value.
        let another = |s: &Step| steps.iter().all(|had| (had - s.gamma).abs() > 0.002);
        if let Some(step) = step.filter(another) {
            rig.ride.sends(now_ms, &step);
            steps.push(step.gamma);
            rig.ride.cut();
        }
    }
    assert!((2..=3).contains(&steps.len()), "{steps:?}");
    let mut answered = rig.ride.clone();
    answered.wrote(T0 + rig.ms + 850);
    // The relay writes one after the other: once one is answered, those before it are settled.
    assert!(rig.ride.had(GAMMA_LUMA, steps[0]) && !answered.had(GAMMA_LUMA, steps[0]));
    rig.values.set(GAMMA_LUMA, steps[0]);
    rig.ms += 900;
    let d = rig
        .ride
        .decide(&input(&rig.values, &rig.target, T0 + rig.ms));
    assert_ne!(d.state, State::Stopped);
}

#[test]
fn a_hand_on_the_saturation_keeps_it_and_the_wheel_rides_on() {
    let mut rig = Rig::new(REST);
    rig.run(5.0, |_| face(goal()));
    rig.values.set(SATURATION, 0.9);
    rig.run(20.0, |_| face(0.75));
    assert!(rig.wheel() < 0.0, "{}", rig.wheel());
    assert_eq!(rig.values.get(SATURATION), Some(0.9));
}

/// A speaker comes back into strong light with the wheel at its upper end.
#[test]
fn a_face_too_bright_to_be_read_is_brought_down_to_the_lower_end() {
    let mut rig = Rig::new(REST + REACH_UP);
    rig.run(30.0, |_| face(0.95));
    rig.assert_right(0.95);
    assert_eq!(rig.state(), State::IsoDown);
}

#[test]
fn without_blackmagic_raw_nothing_is_written() {
    let mut rig = Rig::new(REST);
    rig.values.set(CODEC, 0.0);
    rig.run(20.0, |_| face(SHADOW));
    assert!(rig.writes.is_empty() && rig.state() == State::Holding);
}
