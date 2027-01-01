//! shading#136: the recordings of the service in SNV on 27.12.2026, as numbers: the largest face and the
//! picture every 2 s (`fixtures/readings_2712.jsonl`, no picture and no place). Each is played through
//! the grader and the look after a change of scene, as if the scene had just changed to it.
//!
//! What a write does shows in the readings that follow, by the answer measured on cam5: the white by
//! [`moved`], the saturation in proportion. The recordings do not say what the cameras had: cam5 stood at
//! 4750 K and cam3 at 4700 K (shading#90, 27.12.2026), the rest is taken as the look's own.

use bkshading::grade::look::live;
use bkshading::grade::reassess;
use bkshading::grade::run::{tick, Grader};
use bkshading::grade::values::{Values, CONTRAST, GAMMA_LUMA, KELVIN, LIFT_LUMA, SATURATION, TINT};
use bkshading::grade::venue::Variable;
use bkshading::skin::detector::Face;
use bkshading::skin::propose::{coloured_light, moved};
use bkshading::skin::watch::Seen;
use bkshading_proto::grade::{Picture, ReassessState};
use bkshading_proto::skin::{SkinColor, SkinReading, SkinStatus};
use serde_json::{json, Value};

use crate::grade_reassess_90::LIVE;
use crate::grade_run_90::{Relay, Rig, TALLY};

/// The seconds between two looks of a recording.
const EVERY: usize = 2;

/// One look: the largest face, with its skin or why that cannot be read, and the picture.
#[derive(Clone, Copy)]
pub struct Look {
    face: Option<(f64, Result<SkinReading, SkinStatus>)>,
    picture: Picture,
}

fn number(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn color(v: &Value) -> Option<SkinColor> {
    (!v.is_null()).then(|| SkinColor {
        hue: number(&v[0]),
        saturation: number(&v[1]),
    })
}

/// The looks of `recording`, one line each: `[recording, [width, [hue, saturation, brightness] | why] |
/// null, [black, middle, white, clipped black, clipped white, saturation, shadows, midtones, highlights]]`.
fn looks(recording: &str) -> Vec<Look> {
    looks_of(include_str!("../fixtures/readings_2712.jsonl"), recording)
}

pub fn looks_of(file: &str, recording: &str) -> Vec<Look> {
    let lines = file.lines();
    let lines = lines.map(|l| serde_json::from_str::<Value>(l).unwrap());
    let look = |v: Value| {
        let (face, p) = (&v[1], &v[2]);
        let skin = |s: &Value| {
            if s.is_string() {
                return Err(serde_json::from_value(s.clone()).unwrap());
            }
            Ok(SkinReading {
                color: color(s).unwrap(),
                brightness: number(&s[2]),
            })
        };
        Look {
            face: (!face.is_null()).then(|| (number(&face[0]), skin(&face[1]))),
            picture: Picture {
                black: number(&p[0]),
                middle: number(&p[1]),
                white: number(&p[2]),
                clipped_black: number(&p[3]),
                clipped_white: number(&p[4]),
                saturation: number(&p[5]),
                shadows: color(&p[6]),
                midtones: color(&p[7]),
                highlights: color(&p[8]),
            },
        }
    };
    lines.filter(|v| v[0] == recording).map(look).collect()
}

/// `skin` once the camera has `now` in place of `then`.
fn shown(skin: SkinReading, then: &Values, now: &Values) -> SkinReading {
    let of = |v: &Values, key| v.get(key).unwrap();
    let mired = 1e6 / of(now, KELVIN) - 1e6 / of(then, KELVIN);
    let white = moved(&skin.color, mired, of(now, TINT) - of(then, TINT));
    SkinReading {
        color: SkinColor {
            saturation: white.saturation * of(now, SATURATION) / of(then, SATURATION),
            ..white
        },
        ..skin
    }
}

impl Look {
    /// The skin in an honest light, as the camera would show it with `now` in place of `then`.
    pub fn honest(&self, then: &Values, now: &Values) -> Option<SkinReading> {
        let skin = self.face.and_then(|f| f.1.ok())?;
        let honest = skin.brightness >= 0.20 && !coloured_light(&skin);
        honest.then(|| shown(skin, then, now))
    }
}

/// Camera `id` shows `look`, recorded with the values `then`, now that it has `now`.
pub fn see(rig: &Rig, id: &str, look: Look, then: &Values, now: &Values) {
    let face = look.face.map(|(width, skin)| {
        let face = Face {
            x: 100.0,
            y: 100.0,
            width,
            height: width * 1.3,
        };
        (face, skin.map(|s| shown(s, then, now)))
    });
    let previews = &rig.state.previews;
    previews.put(id, vec![1], rig.now);
    previews.skin().look_with(id, rig.now, |_| Seen {
        faces: Ok(face.iter().map(|f| f.0).collect()),
        skin: face.map_or(Err(SkinStatus::NoFace), |f| f.1),
        face: face.map(|f| (f.0, true)),
        picture: Some(look.picture),
    });
}

/// Gives the camera of `relay` the look's own values, but for the white.
fn dress(relay: &Relay) {
    let mut s = relay.state.lock().unwrap();
    let (c, look) = (s.color.as_mut().unwrap(), live().corrector);
    c.saturation = look.get(SATURATION);
    c.contrast.as_mut().unwrap().adjust = look.get(CONTRAST).unwrap();
    c.gamma.as_mut().unwrap().luma = look.get(GAMMA_LUMA).unwrap();
    c.lift.as_mut().unwrap().luma = look.get(LIFT_LUMA).unwrap();
}

/// What came of one play.
#[derive(Debug)]
struct Played {
    /// How the looks at the colours went; empty = none began.
    states: Vec<ReassessState>,
    writes: usize,
    kelvin: f64,
    /// The middle distance of the honest faces from the look's skin after the last write, and what it
    /// would have been without any; `None` = no write, or nobody seen after it.
    after: Option<(f64, f64)>,
}

pub fn middle(mut all: Vec<f64>) -> Option<f64> {
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied()
}

/// Plays `recording` from its look `start` on, to its end or until the scene has nothing left to begin
/// and to end: three minutes of waiting and one of moving.
async fn play(recording: &str, start: usize) -> Played {
    let kelvin = if recording == "cam3-1" { 4700 } else { 4750 };
    let extra = format!("{TALLY}{LIVE}");
    let mut rig = Rig::new(kelvin, true, &extra, Grader::default()).await;
    dress(&rig.relay);
    rig.poll().await;
    rig.set(json!({ "mode": "auto", "look": "live" })).await;
    let on = json!({ "sceneLook": true });
    rig.call("PUT", "/api/grade", on).await;
    let scene = rig.state.grade.venue.scene.clone();
    scene.says("chvaly");
    tick(&rig.state, &rig.cam, rig.now).await;
    scene.says("kazen");

    let has = |rig: &Rig| Values::of(&rig.relay.state.lock().unwrap());
    let then = has(&rig);
    let (mut states, mut writes) = (Vec::new(), 0);
    // The honest faces since the last write, as recorded.
    let mut since: Vec<SkinReading> = Vec::new();
    let seconds = looks(recording).into_iter().skip(start);
    let seconds = seconds.flat_map(|l| [l; EVERY]).take(4 * 60 + 10);
    for (second, look) in seconds.enumerate() {
        rig.now += 1_000;
        let now = has(&rig);
        see(&rig, "cam1", look, &then, &now);
        tick(&rig.state, &rig.cam, rig.now).await;
        if rig.relay.written() > writes {
            writes = rig.relay.written();
            since.clear();
            rig.poll().await;
        }
        let skin = look.face.and_then(|f| f.1.ok());
        let honest = |s: &SkinReading| s.brightness >= 0.20 && !coloured_light(s);
        since.extend(skin.filter(|s| honest(s) && second % EVERY == 0));
        let state = reassess::view(&rig.state).state;
        if state != ReassessState::Idle && states.last() != Some(&state) {
            states.push(state);
        }
    }
    let (now, look) = (has(&rig), live().skin.color);
    let off = |s: &SkinReading| s.color.distance(&look);
    let after = middle(since.iter().map(|s| off(&shown(*s, &then, &now))).collect());
    let without = middle(since.iter().map(off).collect());
    Played {
        states,
        writes,
        kelvin: now.get(KELVIN).unwrap(),
        after: after.zip(without).filter(|_| writes > 0),
    }
}

/// The pastor among the people, a quarter of the looks without white light, and the two short ones. No
/// look at the colours even begins: no face there stays calm for long enough.
#[tokio::test]
async fn where_the_white_light_comes_and_goes_nothing_is_written() {
    for recording in ["cam5-2", "cam5-3", "cam5-4"] {
        let p = play(recording, 0).await;
        assert_eq!((p.writes, p.states), (0, vec![]), "{recording}");
    }
}

/// Singers, a speaker, a sermon in a wide picture. Only the speaker who stands still ends in the look:
/// with people who move a step takes six seconds and more, so the minute is over on the way there.
#[tokio::test]
async fn in_white_light_the_skin_comes_nearer_to_the_look_and_the_minute_ends_it() {
    use ReassessState::{Done, Measuring, Moving, Timeout};
    for (recording, end) in [("cam5-1", Timeout), ("cam5-5", Done), ("cam3-1", Timeout)] {
        let p = play(recording, 0).await;
        assert_eq!(p.states[..3], [Measuring, Moving, end], "{recording} {p:?}");
        let (after, without) = p.after.unwrap();
        assert!(after < without, "{recording} {p:?}");
    }
}

/// The scene may change anywhere in them: played from every twentieth look, 40 s apart. When another
/// person comes after the look, the white made for the one before stays: in `cam5-5` from 100 to 140 that
/// is up to 0.007 worse than no correction, about half of what two readings of one person differ by.
#[tokio::test]
async fn wherever_the_scene_changes_no_picture_gets_visibly_worse() {
    /// By so much single readings of one person in one light differed on cam5.
    const NOISE: f64 = 0.0124;
    let mut compared = 0;
    for recording in ["cam5-1", "cam5-2", "cam5-3", "cam5-4", "cam5-5", "cam3-1"] {
        for start in (0..looks(recording).len()).step_by(20) {
            let p = play(recording, start).await;
            let what = format!("{recording} from {start}: {p:?}");
            // Whoever is corrected is still there to be compared.
            assert_eq!(p.after.is_some(), p.writes > 0, "{what}");
            if let Some((after, without)) = p.after {
                assert!(after <= without + NOISE, "{what}");
                compared += 1;
            }
            // The limits of a minute and of the grader hold.
            assert!((4000.0..=5700.0).contains(&p.kelvin), "{what}");
        }
    }
    assert!(compared >= 20, "{compared}");
}

/// Cameras 1 and 2 on automatic, far from each other in white, play a recording each to the end of the
/// shorter one. Gives how much each was written and the white each ends at.
async fn play_both(first: &str, second: &str, live: bool) -> [(usize, f64, f64); 2] {
    let (relay, address) = Relay::serve(5600, true).await;
    let beside = format!("{address}\"\nndi_preview = \"Y");
    let extra = format!("{TALLY}{LIVE}");
    let mut rig = Rig::build(&beside, 4100, true, &extra, Grader::default()).await;
    rig.state.grade.venue.says(if live { "1" } else { "0" });
    rig.poll().await;
    rig.auto_on_both().await;
    let relays = [rig.relay.clone(), relay];
    let has = |r: &Relay| Values::of(&r.state.lock().unwrap());
    let then = relays.each_ref().map(has);
    let cameras = rig.state.config.cameras.clone();
    for pair in looks(first).into_iter().zip(looks(second)) {
        for _ in 0..EVERY {
            rig.now += 1_000;
            for (i, look) in [pair.0, pair.1].into_iter().enumerate() {
                see(&rig, &cameras[i].id, look, &then[i], &has(&relays[i]));
                tick(&rig.state, &cameras[i], rig.now).await;
            }
            rig.poll().await;
        }
    }
    relays.each_ref().map(|r| {
        let now = has(r);
        (
            r.written(),
            now.get(KELVIN).unwrap(),
            now.get(TINT).unwrap(),
        )
    })
}

/// shading#129: singers, coloured light, a face in the shadow, people who come and go.
#[tokio::test]
async fn while_live_the_whole_service_is_played_without_one_write() {
    for (first, second) in [
        ("cam5-1", "cam3-1"),
        ("cam5-2", "cam5-5"),
        ("cam5-3", "cam5-4"),
    ] {
        let [a, b] = play_both(first, second, true).await;
        assert_eq!(
            (a, b),
            ((0, 4100.0, 0.0), (0, 5600.0, 0.0)),
            "{first} {second}"
        );
    }
}

/// shading#90: the cameras of one hall have one white, whoever each of them sees.
#[tokio::test]
async fn while_nobody_watches_two_cameras_of_the_service_come_to_one_white() {
    for (first, second) in [
        ("cam5-1", "cam3-1"),
        ("cam5-5", "cam3-1"),
        ("cam5-2", "cam5-1"),
    ] {
        let [a, b] = play_both(first, second, false).await;
        assert!(a.0 > 0 && b.0 > 0, "{first} {a:?} {second} {b:?}");
        assert_eq!((a.1, a.2), (b.1, b.2), "{first} {second}");
    }
}

/// The look after a change of scene with two cameras, as in the hall: the way to the common white needs no
/// new reading, one step a second, so it is over long before the minute, and whatever ends the look finds
/// them at one white.
#[tokio::test]
async fn after_a_scene_two_cameras_are_at_one_white_long_before_the_minute_ends() {
    let mut ended = 0;
    for (first, second) in [
        ("cam5-1", "cam3-1"),
        ("cam5-5", "cam3-1"),
        ("cam5-5", "cam5-1"),
        ("cam5-2", "cam3-1"),
    ] {
        let pairs = || looks(first).into_iter().zip(looks(second));
        for start in (0..pairs().count()).step_by(20) {
            let (relay, address) = Relay::serve(5300, true).await;
            let beside = format!("{address}\"\nndi_preview = \"Y");
            let extra = format!("{TALLY}{LIVE}");
            let mut rig = Rig::build(&beside, 4300, true, &extra, Grader::default()).await;
            let relays = [rig.relay.clone(), relay];
            relays.iter().for_each(dress);
            rig.poll().await;
            for id in ["cam1", "cam2"] {
                let on = json!({ "mode": "auto", "look": "live" });
                rig.call("PUT", &format!("/api/cameras/{id}/grade"), on)
                    .await;
            }
            rig.call("PUT", "/api/grade", json!({ "sceneLook": true }))
                .await;
            let scene = rig.state.grade.venue.scene.clone();
            let cameras = rig.state.config.cameras.clone();
            scene.says("chvaly");
            tick(&rig.state, &cameras[0], rig.now).await;
            scene.says("kazen");

            let has = |r: &Relay| Values::of(&r.state.lock().unwrap());
            let white = |r: &Relay| has(r).only(&[KELVIN, TINT]);
            let then = relays.each_ref().map(has);
            // Since when it moves, and after how many seconds of that the two were first at one white.
            let (mut moving, mut met) = (None, None);
            // Three minutes of waiting and one of moving.
            let seconds = pairs().skip(start).flat_map(|p| [p; EVERY]).take(250);
            for (at, pair) in seconds.enumerate() {
                rig.now += 1_000;
                for (i, look) in [pair.0, pair.1].into_iter().enumerate() {
                    see(&rig, &cameras[i].id, look, &then[i], &has(&relays[i]));
                    tick(&rig.state, &cameras[i], rig.now).await;
                }
                rig.poll().await;
                let one = white(&relays[0]).stands(&white(&relays[1]));
                let what = format!("{first} {second} from {start}, second {at}");
                if reassess::view(&rig.state).state == ReassessState::Moving {
                    let since = *moving.get_or_insert(at);
                    met = met.or(one.then_some(at - since));
                } else if moving.take().is_some() {
                    assert!(one, "{what}: {:?}", relays.each_ref().map(white));
                    let met = met.take();
                    assert!(met.is_some_and(|s| s <= 15), "{what}: {met:?}");
                    ended += 1;
                }
            }
        }
    }
    assert!(ended >= 20, "{ended}");
}
