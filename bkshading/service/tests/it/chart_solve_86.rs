//! shading#86: two different cameras become the same through the chart, inside named limits, though
//! the simulated cameras answer otherwise than the solve assumes.

use bkshading::chart::solve::{
    matched, neutralised, same_colours, Shown, Solution, GAIN_LIMIT, GAMMA_LIMIT, GOOD, LIFT_LIMIT,
    MIRED_LIMIT, SATURATION_LIMIT, TINT_LIMIT,
};
use bkshading::grade::look::{film_warm, natural, Offset};
use bkshading::grade::values::{request, Values, CONTRAST, KELVIN, SATURATION, TINT};
use bkshading_proto::chart::ChartAdvice;

use crate::chart_pictures::{values, Body};

const RANGE: (i64, i64) = (2500, 10_000);
/// The named error: after two writes the mean of the patches is nearer than this (Delta E 1976;
/// about 2 is what an eye notices side by side).
const MATCHED: f64 = 2.5;

fn solved(camera: &Body, own: &Values, reference: &Body, theirs: &Values) -> Solution {
    matched(
        &Shown {
            reading: &camera.reading(own),
            values: own,
        },
        &Shown {
            reading: &reference.reading(theirs),
            values: theirs,
        },
        RANGE,
    )
}

/// Presses "measure" and "apply" up to `times`; the errors before each, and the last one.
fn worked(
    camera: &Body,
    own: &mut Values,
    reference: &Body,
    theirs: &Values,
    times: usize,
) -> Vec<f64> {
    let mut errors = Vec::new();
    for _ in 0..times {
        let s = solved(camera, own, reference, theirs);
        errors.push(s.error.mean);
        assert_limits(own, theirs, &s);
        *own = own.with(&s.changes);
    }
    errors.push(solved(camera, own, reference, theirs).error.mean);
    errors
}

/// Every written value lies inside its limit around the reference camera's.
fn assert_limits(own: &Values, theirs: &Values, s: &Solution) {
    for c in &s.changes {
        let rest = theirs.get(&c.key).unwrap();
        let (off, limit) = match c.key.as_str() {
            KELVIN => (1e6 / c.to - 1e6 / rest, MIRED_LIMIT + 1.5),
            TINT => (c.to - rest, TINT_LIMIT + 0.5),
            SATURATION => ((c.to / rest).ln(), SATURATION_LIMIT.ln()),
            // A channel's own part beside the shared one: at most twice the limit.
            k if k.starts_with("lift") => (c.to - rest, 2.0 * LIFT_LIMIT),
            k if k.starts_with("gamma") => (c.to - rest, 2.0 * GAMMA_LIMIT),
            k if k.starts_with("gain") => (c.to - rest, 2.0 * GAIN_LIMIT),
            _ => (c.to - rest, 0.001),
        };
        let was = own.get(&c.key).unwrap();
        let inside = off.abs() <= limit + 0.002 || (c.to - rest).abs() < (was - rest).abs();
        assert!(inside, "{} to {} beside {rest}", c.key, c.to);
    }
    // Only white balance and the corrector can go out at all.
    let sent = request(&s.changes);
    assert!(sent.iso.is_none() && sent.shutter.is_none() && sent.fps.is_none());
    assert!(sent.aperture_norm.is_none() && sent.aperture_step.is_none());
}

fn reference() -> Body {
    Body::new(0.75, [1.05, 1.0, 0.95], 0.03)
}

#[test]
fn two_different_cameras_become_the_same() {
    let warm = |kelvin: f64| {
        let mut v = values(kelvin, true);
        for (key, x) in film_warm().corrector.iter() {
            v.set(key, x);
        }
        v
    };
    for (what, camera, own, theirs) in [
        (
            "another tint of the sensor",
            Body::new(0.75, [0.92, 1.0, 1.12], 0.03),
            values(4500.0, true),
            values(4500.0, true),
        ),
        (
            "more saturated and darker",
            Body::new(0.62, [1.0, 1.0, 1.0], 0.01),
            values(4500.0, true),
            values(4500.0, true),
        ),
        (
            "another white balance",
            Body::new(0.78, [1.05, 1.0, 0.95], 0.05),
            values(6000.0, true),
            values(4500.0, true),
        ),
        (
            "the reference has the film look",
            Body::new(0.70, [0.95, 1.0, 1.08], 0.0),
            values(5000.0, true),
            warm(4500.0),
        ),
        (
            "both have it",
            Body::new(0.70, [0.95, 1.0, 1.08], 0.0),
            warm(5000.0),
            warm(4500.0),
        ),
    ] {
        let mut own = own;
        let errors = worked(&camera, &mut own, &reference(), &theirs, 2);
        println!("{what}: {errors:.2?}");
        assert!(errors[0] > 4.0, "{what}: nothing to do {errors:?}");
        assert!(errors[1] < errors[0], "{what}: {errors:?}");
        assert!(*errors.last().unwrap() < MATCHED, "{what}: {errors:?}");
    }
}

#[test]
fn it_ends_and_does_not_swing() {
    // The camera answers to the white balance half as strongly again, and a lot weaker.
    // Without a LUT the wheels act weaker than the solve takes from the Film formula.
    for (gain, lut) in [(2.7, true), (0.9, true), (1.8, false)] {
        let mut camera = Body::new(0.66, [0.9, 1.0, 1.15], 0.015);
        camera.balance_gain = gain;
        camera.lut = lut;
        let mut reference = reference();
        reference.lut = lut;
        let mut own = values(5000.0, true);
        let theirs = values(4500.0, true);
        let errors = worked(&camera, &mut own, &reference, &theirs, 6);
        println!("{gain}: {errors:.2?}");
        for pair in errors.windows(2) {
            assert!(pair[1] <= pair[0] + 0.05, "{gain}: {errors:?}");
        }
        assert!(*errors.last().unwrap() < MATCHED, "{gain}: {errors:?}");
        // At the end there is nothing left to press.
        assert_eq!(solved(&camera, &own, &reference, &theirs).changes, []);
    }
}

#[test]
fn the_same_camera_gets_no_proposal() {
    let v = values(4500.0, true);
    let s = solved(&reference(), &v, &reference(), &v);
    assert!(s.error.mean < 1e-9 && s.changes.is_empty() && s.advice.is_none());
    assert_eq!(s.error, s.expected);
    // Under the threshold the picture is left alone.
    let near = Body::new(0.755, [1.055, 1.0, 0.95], 0.03);
    let s = solved(&near, &v, &reference(), &v);
    assert!(s.error.mean < GOOD && s.changes.is_empty(), "{s:?}");
}

#[test]
fn without_a_corrector_only_the_white_balance_moves() {
    let mut camera = Body::new(0.75, [0.88, 1.0, 1.15], 0.03);
    camera.lut = true;
    let theirs = values(4500.0, true);
    let mut own = values(4500.0, false);
    let s = solved(&camera, &own, &reference(), &theirs);
    assert!(!s.changes.is_empty());
    assert!(
        s.changes
            .iter()
            .all(|c| [KELVIN, TINT].contains(&c.key.as_str())),
        "{s:?}"
    );
    let errors = worked(&camera, &mut own, &reference(), &theirs, 2);
    assert!(errors[2] < errors[0] / 2.0, "{errors:?}");
    // A camera that does not say whether its corrector acts is not written either.
    let mut silent = Values::default();
    silent.set(KELVIN, 4500.0);
    silent.set(TINT, 0.0);
    let reading = camera.reading(&values(4500.0, false));
    let goal = reference().reading(&theirs);
    let shown = Shown {
        reading: &reading,
        values: &silent,
    };
    let s = matched(
        &shown,
        &Shown {
            reading: &goal,
            values: &theirs,
        },
        RANGE,
    );
    assert!(
        s.changes
            .iter()
            .all(|c| [KELVIN, TINT].contains(&c.key.as_str())),
        "{s:?}"
    );
}

#[test]
fn another_exposure_is_told_and_not_pushed_through_the_wheels() {
    let v = values(4500.0, true);
    let mut dark = reference();
    dark.camera.exposure = 0.2;
    let s = solved(&dark, &v, &reference(), &v);
    assert_eq!(s.advice, Some(ChartAdvice::MoreLight));
    assert_limits(&v, &v, &s);
    let s = solved(&reference(), &v, &dark, &v);
    assert_eq!(s.advice, Some(ChartAdvice::LessLight));
    // A light that no white balance makes up for stops at the limit.
    let blue = Body::new(0.75, [0.35, 1.0, 2.6], 0.03);
    let s = solved(&blue, &v, &reference(), &v);
    assert!(s.limited, "{s:?}");
    assert_limits(&v, &v, &s);
}

#[test]
fn a_patch_that_does_not_count_changes_nothing() {
    let v = values(4500.0, true);
    let camera = Body::new(0.72, [0.95, 1.0, 1.08], 0.03);
    let goal = reference().reading(&v);
    let mut hidden = camera.reading(&v);
    hidden.patches[8] = [0.9, 0.1, 0.9];
    hidden.ignored = vec![8];
    let other = Shown {
        reading: &goal,
        values: &v,
    };
    let with = matched(
        &Shown {
            reading: &hidden,
            values: &v,
        },
        &other,
        RANGE,
    );
    let without = matched(
        &Shown {
            reading: &camera.reading(&v),
            values: &v,
        },
        &other,
        RANGE,
    );
    assert!((with.expected.mean - without.expected.mean).abs() < 0.3);
}

#[test]
fn the_reference_gets_neutral_greys() {
    let camera = Body::new(0.75, [1.2, 1.0, 0.8], 0.0);
    let mut v = values(4500.0, true);
    let spread = |v: &Values| {
        let [r, g, b] = camera.reading(v).patches[21];
        r.max(g).max(b) - r.min(g).min(b)
    };
    let before = spread(&v);
    for _ in 0..3 {
        let reading = camera.reading(&v);
        let changes = neutralised(
            &Shown {
                reading: &reading,
                values: &v,
            },
            RANGE,
        );
        assert!(changes
            .iter()
            .all(|c| [KELVIN, TINT].contains(&c.key.as_str())));
        v = v.with(&changes);
    }
    assert!(
        before > 0.08 && spread(&v) < 0.02,
        "{before} {}",
        spread(&v)
    );
}

#[test]
fn the_offset_goes_under_any_look_and_off_again() {
    let theirs = values(4500.0, true);
    let mut own = values(5000.0, true).with(&[]);
    own.set("gain.blue", 1.08);
    own.set("gamma.luma", 0.05);
    own.set(SATURATION, 1.1);
    own.set(TINT, 4.0);
    let offset = Offset::between(&theirs, &own).unwrap();
    for look in [natural(), film_warm()] {
        for strength in [0, 40, 100] {
            let (bare, on) = (look.at(strength), look.on_camera(strength, Some(&offset)));
            assert_eq!(look.on_camera(strength, None), bare);
            assert_eq!((on.skin, on.black), (bare.skin, bare.black));
            let get = |v: &Values, k: &str| v.get(k).unwrap();
            let d = |k: &str| get(&on.corrector, k) - get(&bare.corrector, k);
            assert!((d("gain.blue") - 0.08).abs() < 1e-9 && (d("gamma.luma") - 0.05).abs() < 1e-9);
            assert_eq!(d(CONTRAST), 0.0);
            let ratio = get(&on.corrector, SATURATION) / get(&bare.corrector, SATURATION);
            assert!((ratio - 1.1).abs() < 1e-9);
            assert_eq!(on.balance.tint, bare.balance.tint + 4);
            let mired = 1e6 / on.balance.kelvin as f64 - 1e6 / bare.balance.kelvin as f64;
            assert!((mired - offset.mired).abs() < 1.5, "{mired} {offset:?}");
        }
        // A look saved on this camera is the same look for all.
        let mut there = look.clone();
        let on = look.on_camera(100, Some(&offset));
        (there.balance, there.corrector) = (on.balance, on.corrector);
        let back = there.without(Some(&offset));
        assert!((back.balance.kelvin - look.balance.kelvin).abs() <= 50);
        for (key, v) in look.corrector.iter() {
            assert!((back.corrector.get(key).unwrap() - v).abs() < 1e-9, "{key}");
        }
    }
    assert_eq!(Offset::between(&theirs, &Values::default()), None);
    let text = serde_json::to_string(&offset).unwrap();
    assert_eq!(serde_json::from_str::<Offset>(&text).unwrap(), offset);
}

#[test]
fn only_a_change_of_the_colours_makes_a_reading_old() {
    let v = values(4500.0, true);
    let mut other = v.clone();
    other.set("aperture", 4.0);
    assert!(same_colours(&v, &other));
    other.set("gain.blue", 1.05);
    assert!(!same_colours(&v, &other));
    other.set("codec", 0.0);
    assert!(!same_colours(&v, &other));
}
