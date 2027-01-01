//! shading#136: the sermon of 31.12.2026 in Spišská, as numbers: what the service read of the largest face
//! every 5 s on two cameras at the same time (`fixtures/readings_3112.jsonl`, no picture and no place). The
//! preacher walked, so the brightness of the face went up and down all the time, while its colour stood.
//! That evening no look at the colours began.

use bkshading::grade::look::live;
use bkshading::grade::reassess;
use bkshading::grade::run::{tick, Grader};
use bkshading::grade::values::{Values, CONTRAST, KELVIN, TINT};
use bkshading::grade::venue::Variable;
use bkshading_proto::grade::ReassessState;
use bkshading_proto::skin::{SkinColor, SkinReading};
use serde_json::json;

use crate::grade_reassess_90::LIVE;
use crate::grade_run_90::{Relay, Rig, TALLY};
use crate::recordings_136::{looks_of, middle, see, Look};

const FILE: &str = include_str!("../fixtures/readings_3112.jsonl");
/// The seconds between two looks.
const EVERY: usize = 5;

/// What the service aimed at then on each of them.
const AIMS: [SkinColor; 2] = [
    SkinColor {
        hue: 124.1,
        saturation: 0.169,
    },
    SkinColor {
        hue: 124.1,
        saturation: 0.208,
    },
];

/// What the two cameras had: cam5 and cam3.
fn had(relay: &Relay, gamma: f64, lift: f64, saturation: f64) {
    let mut s = relay.state.lock().unwrap();
    let c = s.color.as_mut().unwrap();
    c.saturation = Some(saturation);
    c.contrast.as_mut().unwrap().adjust = live().corrector.get(CONTRAST).unwrap();
    c.gamma.as_mut().unwrap().luma = gamma;
    c.lift.as_mut().unwrap().luma = lift;
}

#[derive(Debug)]
struct Played {
    /// The seconds at which a step went out to either.
    steps: Vec<usize>,
    /// The second the first look was over.
    over: Option<usize>,
    /// Kelvin and tint of each at the end.
    white: [(f64, f64); 2],
    /// The middle distance of each one's honest faces from the look's skin with the white of the end, and
    /// with the one of the beginning.
    off: [(f64, f64); 2],
}

/// Plays `part` from its look `start` on; the sermon begins there, after the announcements.
async fn play(part: &str, kelvin: i64, start: usize) -> Played {
    let of = |cam: &str| looks_of(FILE, &format!("{cam}-{part}"));
    let pairs: Vec<[Look; 2]> = of("cam5")
        .into_iter()
        .zip(of("cam3"))
        .map(|p| [p.0, p.1])
        .collect();
    let (relay, address) = Relay::serve(4700, true).await;
    let beside = format!("{address}\"\nndi_preview = \"Y");
    let extra = format!("{TALLY}{LIVE}");
    let mut rig = Rig::build(&beside, kelvin, true, &extra, Grader::default()).await;
    let relays = [rig.relay.clone(), relay];
    had(&relays[0], 0.189, 0.0, 1.14);
    had(&relays[1], -0.015, -0.008, 0.99);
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
    scene.says("oznamy");
    tick(&rig.state, &cameras[0], rig.now).await;
    scene.says("kazen");

    let has = |r: &Relay| Values::of(&r.state.lock().unwrap());
    let then = relays.each_ref().map(has);
    let (mut steps, mut over, mut written) = (Vec::new(), None, 0);
    let seconds = pairs[start..].iter().flat_map(|p| [p; EVERY]);
    for (second, pair) in seconds.enumerate() {
        rig.now += 1_000;
        for (i, look) in pair.iter().enumerate() {
            see(&rig, &cameras[i].id, *look, &then[i], &has(&relays[i]));
            tick(&rig.state, &cameras[i], rig.now).await;
        }
        rig.poll().await;
        let now = relays.iter().map(Relay::written).sum();
        if now > written {
            (written, over) = (now, None);
            steps.push(second);
        } else if reassess::view(&rig.state).state != ReassessState::Moving {
            over = over.or((written > 0).then_some(second));
        }
    }
    let end = relays.each_ref().map(has);
    let white = end.clone().map(|v| v.only(&[KELVIN, TINT]));
    let off = [0, 1].map(|i| {
        let far = |values: &Values| {
            let skins = pairs[start..]
                .iter()
                .filter_map(|p| p[i].honest(&then[i], values));
            let far = |s: SkinReading| s.color.distance(&AIMS[i]);
            middle(skins.map(far).collect()).unwrap()
        };
        // By the white alone: what the saturation does, it does to the goal too.
        let mut whiter = then[i].clone();
        white[i].iter().for_each(|(key, v)| whiter.set(key, v));
        (far(&whiter), far(&then[i]))
    });
    Played {
        steps,
        over,
        white: end.map(|v| (v.get(KELVIN).unwrap(), v.get(TINT).unwrap())),
        off,
    }
}

/// Both cameras asked for a warmer white all the time, cam3 for the smaller part.
#[tokio::test]
async fn a_preacher_who_walks_gets_the_look_at_the_colours() {
    for start in (0..50).step_by(10) {
        let p = play("first", 4700, start).await;
        let what = format!("from {start}: {p:?}");
        assert!(!p.steps.is_empty(), "{what}");
        assert_eq!(p.white[0], p.white[1], "{what}");
        assert!((4050.0..=4300.0).contains(&p.white[0].0), "{what}");
        for (after, before) in p.off {
            assert!(after < before, "{what}");
        }
        // Once, and within a minute.
        let (first, last) = (p.steps[0], p.steps[p.steps.len() - 1]);
        assert!(last - first < 60 && p.over.is_some(), "{what}");
    }
}

/// Another part of it, in which the colour went to and fro more, and cam5 had been given 4550 K by hand.
#[tokio::test]
async fn wherever_in_the_sermon_it_begins_no_camera_gets_visibly_worse() {
    /// By so much single readings of one person in one light differed on cam5.
    const NOISE: f64 = 0.0124;
    let mut better = 0;
    for start in (5..100).step_by(10) {
        let p = play("later", 4550, start).await;
        let what = format!("from {start}: {p:?}");
        assert!(!p.steps.is_empty(), "{what}");
        assert_eq!(p.white[0], p.white[1], "{what}");
        for (after, before) in p.off {
            assert!(after < before + NOISE, "{what}");
        }
        better += usize::from(p.off.iter().all(|(after, before)| after < before));
    }
    assert!(better >= 8, "{better}");
}
