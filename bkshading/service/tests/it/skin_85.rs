//! shading#85: the skin helper's pure half on real pictures: the face, its skin, the verdict, and
//! that applying the proposals brings a wrong white balance back and stops there.

use crate::skin_pictures;

use bkshading::preview::frame::RawFrame;
use bkshading::preview::pattern::test_pattern_rgb;
use bkshading::skin::detector::Detector;
use bkshading::skin::measure::read_skin;
use bkshading::skin::propose::{
    judge, Balance, NEAR_LINE, NEAR_REFERENCE, PER_MIRED, PER_TINT, SATURATION,
};
use bkshading_proto::skin::{
    SkinColor, SkinReading, SkinReference, SkinReport, SkinStatus, WhiteBalance, SKIN_LINE_HUE,
};
use skin_pictures::{bluford, collage, collins, lit, resized, shot, wb};

const RANGE: (i64, i64) = (2500, 10000);

fn read(detector: &Detector, frame: &RawFrame) -> Result<SkinReading, SkinStatus> {
    let faces = detector.find(frame).unwrap();
    read_skin(frame, faces.first().ok_or(SkinStatus::NoFace)?)
}

fn at(now: WhiteBalance) -> Balance {
    Balance {
        now: Some(now),
        kelvin_range: RANGE,
    }
}

fn reference(reading: SkinReading) -> SkinReference {
    SkinReference {
        camera: "cam1".into(),
        color: reading.color,
        saved_at_ms: 1,
    }
}

fn reading(hue: f64, saturation: f64) -> SkinReading {
    SkinReading {
        color: SkinColor { hue, saturation },
        brightness: 0.6,
    }
}

#[test]
fn the_face_is_found_where_it_is_in_a_frame_of_any_size() {
    let detector = Detector::new().unwrap();
    for (width, height) in [(320, 180), (640, 360), (1280, 720)] {
        let k = f64::from(width) / 320.0;
        let faces = detector.find(&resized(&collins(), width, height)).unwrap();
        assert_eq!(faces.len(), 1, "{faces:?}");
        let f = faces[0];
        assert!(
            (f.x / k - 141.0).abs() < 8.0 && (f.y / k - 75.0).abs() < 8.0,
            "{f:?}"
        );
        assert!((40.0..75.0).contains(&(f.width / k)), "{f:?}");
    }
}

#[test]
fn a_picture_without_a_face_gives_none_and_a_broken_frame_an_error() {
    let detector = Detector::new().unwrap();
    for tick in 0..4 {
        let bars = RawFrame::new(320, 180, test_pattern_rgb(320, 180, tick));
        assert_eq!(detector.find(&bars).unwrap(), []);
    }
    assert!(detector
        .find(&RawFrame::new(320, 180, vec![0; 10]))
        .is_err());
}

#[test]
fn light_and_dark_skin_both_lie_near_the_skin_line_and_are_good() {
    let detector = Detector::new().unwrap();
    for frame in [collins(), bluford()] {
        let skin = read(&detector, &frame).unwrap();
        assert!(skin.color.past_line().abs() < 10.0, "{skin:?}");
        let report = judge(skin, None, &at(wb(4500, 0)));
        assert_eq!(report.status, SkinStatus::Good, "{skin:?}");
        assert_eq!(report.proposal, None);
    }
    let light = read(&detector, &collins()).unwrap().brightness;
    let dark = read(&detector, &bluford()).unwrap().brightness;
    assert!(light > dark + 0.15, "{light} {dark}");
}

#[test]
fn the_exposure_does_not_change_the_colour() {
    let detector = Detector::new().unwrap();
    let skin = read(&detector, &bluford()).unwrap();
    for gain in [0.5, 0.75, 1.15] {
        let other = read(&detector, &lit(&bluford(), [gain; 3])).unwrap();
        assert!(
            other.color.distance(&skin.color) < 0.008,
            "{gain}: {other:?} {skin:?}"
        );
        assert!(
            (other.brightness / skin.brightness - gain).abs() < 0.05,
            "{other:?}"
        );
    }
}

/// The portraits exposed as a camera would: the light one is near white in print.
fn scenes() -> [RawFrame; 2] {
    [lit(&collins(), [0.8; 3]), bluford()]
}

/// Applies every proposal until there is none: the white balances, the start included.
fn work(
    detector: &Detector,
    scene: &RawFrame,
    right: WhiteBalance,
    start: WhiteBalance,
    reference: Option<&SkinReference>,
) -> (Vec<WhiteBalance>, SkinReport) {
    let mut path = vec![start];
    loop {
        let now = path[path.len() - 1];
        let skin = read(detector, &shot(scene, right, now)).unwrap();
        let report = judge(skin, reference, &at(now));
        match report.proposal {
            Some(p) => {
                assert_eq!(p.from, now);
                assert_ne!(p.to, now);
                path.push(p.to);
            }
            None => return (path, report),
        }
        assert!(path.len() < 9, "no end: {path:?}");
    }
}

/// How far a white balance pulls grey from where the right one has it, in the measured slopes.
fn cast(a: WhiteBalance, right: WhiteBalance) -> f64 {
    let mired = 1e6 / a.kelvin as f64 - 1e6 / right.kelvin as f64;
    let tint = (a.tint - right.tint) as f64;
    (PER_MIRED.0 * mired + PER_TINT.0 * tint).hypot(PER_MIRED.1 * mired + PER_TINT.1 * tint)
}

/// The distance of a white balance from the right one, in steps the eye sees about equally.
fn wrong(a: WhiteBalance, right: WhiteBalance) -> (f64, f64) {
    let mired = 1e6 / a.kelvin as f64 - 1e6 / right.kelvin as f64;
    (mired.abs(), (a.tint - right.tint).abs() as f64)
}

#[test]
fn towards_a_reference_a_wrong_white_balance_comes_back_and_stops_there() {
    let detector = Detector::new().unwrap();
    let right = wb(4500, 0);
    for scene in scenes() {
        let good = reference(read(&detector, &scene).unwrap());
        for start in [
            wb(3600, 0),
            wb(5600, 0),
            wb(7000, 0),
            wb(4500, -25),
            wb(4500, 25),
            wb(5600, -20),
            wb(3800, 15),
        ] {
            let (path, report) = work(&detector, &scene, right, start, Some(&good));
            println!("{start:?} -> {path:?}");
            assert_eq!(report.status, SkinStatus::Good, "{path:?}");
            let end = path[path.len() - 1];
            let (mired, tint) = wrong(end, right);
            assert!(mired <= 14.0 && tint <= 10.0, "{path:?}");
            assert!(path.len() <= 7, "{path:?}");
            // Never swings: each step ends nearer to the reference than the one before.
            let distances: Vec<f64> = path
                .iter()
                .map(|w| {
                    let skin = read(&detector, &shot(&scene, right, *w)).unwrap();
                    skin.color.distance(&good.color)
                })
                .collect();
            assert!(distances.windows(2).all(|d| d[1] < d[0]), "{distances:?}");
            assert!(distances[distances.len() - 1] <= NEAR_REFERENCE);
        }
    }
}

#[test]
fn towards_the_skin_line_a_cast_is_taken_out_and_it_stops_there() {
    let detector = Detector::new().unwrap();
    let right = wb(4500, 0);
    for scene in scenes() {
        for start in [wb(4500, -40), wb(5600, -40), wb(4500, 45), wb(3000, 30)] {
            let (path, report) = work(&detector, &scene, right, start, None);
            println!("{start:?} -> {path:?} {report:?}");
            assert_eq!(report.status, SkinStatus::Good, "{path:?}");
            assert!(path.len() >= 2 && path.len() <= 6, "{path:?}");
            // Never swings: each step ends nearer to the skin line than the one before.
            let off: Vec<f64> = path
                .iter()
                .map(|w| {
                    let skin = read(&detector, &shot(&scene, right, *w)).unwrap().color;
                    skin.distance(&SkinColor {
                        hue: SKIN_LINE_HUE,
                        saturation: skin.saturation.clamp(SATURATION.0, SATURATION.1),
                    })
                })
                .collect();
            assert!(off.windows(2).all(|d| d[1] < d[0]), "{off:?} {path:?}");
            assert!(off[off.len() - 1] <= NEAR_LINE);
        }
    }
}

/// Without a reference a pure kelvin error cannot be told from a person's own colour, so it is not
/// taken out whole and a part of it goes into the tint. A small one may stay (up to a twentieth
/// worse), the strongest loses at least two fifths, and the tint takes two steps, or three at 10000 K.
#[test]
fn towards_the_skin_line_a_wrong_kelvin_is_reduced_within_limits() {
    let detector = Detector::new().unwrap();
    let right = wb(4500, 0);
    for scene in scenes() {
        for (kelvin, left, tint) in [
            (3000, 1.0, 30),
            (3600, 1.0, 15),
            (5600, 1.05, 15),
            (7000, 0.88, 30),
            (10000, 0.6, 45),
        ] {
            let start = wb(kelvin, 0);
            let (path, report) = work(&detector, &scene, right, start, None);
            println!("{path:?}");
            assert_eq!(report.status, SkinStatus::Good, "{path:?}");
            let last = path[path.len() - 1];
            let end = cast(last, right) / cast(start, right);
            assert!(end <= left && last.tint.abs() <= tint, "{end} {path:?}");
        }
    }
}

#[test]
fn a_face_that_cannot_be_read_names_why() {
    let detector = Detector::new().unwrap();
    let face = bluford();
    let status = |frame: &RawFrame| read(&detector, frame).unwrap_err();
    assert_eq!(status(&lit(&face, [0.15; 3])), SkinStatus::TooDark);
    assert_eq!(status(&lit(&face, [2.6; 3])), SkinStatus::Overexposed);
    let small = resized(&face, 120, 68);
    let far = collage(320, 180, &[(&small, 100, 50)]);
    assert_eq!(status(&far), SkinStatus::FaceTooSmall);
}

#[test]
fn a_face_in_coloured_light_gets_no_proposal() {
    let detector = Detector::new().unwrap();
    for (light, gain) in [
        ("blue", [0.25, 0.35, 1.1]),
        ("green", [0.3, 1.0, 0.35]),
        ("red", [1.0, 0.25, 0.25]),
        ("magenta", [1.0, 0.3, 1.0]),
    ] {
        for scene in [collins(), bluford()] {
            let skin = read(&detector, &lit(&scene, gain)).unwrap();
            let report = judge(skin, None, &at(wb(4500, 0)));
            assert_eq!(report.status, SkinStatus::ColouredLight, "{light} {skin:?}");
            assert_eq!(report.proposal, None);
        }
    }
}

/// shading#136: readings of 27.12.2026, a person the white light left, between looks at the same person
/// in it. The coloured light of a stage is weak and strong in colour at once.
#[test]
fn a_dark_face_of_a_strong_colour_is_one_in_coloured_light() {
    let says = |(hue, saturation, brightness)| {
        let color = SkinColor { hue, saturation };
        let reading = SkinReading { color, brightness };
        judge(reading, None, &at(wb(4750, 0))).status
    };
    for dark in [
        // The weakest one, on a camera set a little weaker.
        (119.0, 0.40, 0.22),
        (112.0, 0.72, 0.22),
        (117.0, 0.47, 0.20),
        (118.0, 0.44, 0.21),
        (120.0, 0.45, 0.22),
        (116.0, 0.43, 0.20),
    ] {
        assert_eq!(says(dark), SkinStatus::ColouredLight, "{dark:?}");
    }
    for lit in [
        (120.0, 0.38, 0.48),
        (125.0, 0.32, 0.49),
        (122.0, 0.36, 0.25),
        (131.0, 0.23, 0.19),
        // The strongest dim one there was, and the same on a camera set a little stronger.
        (135.0, 0.399, 0.29),
        (135.0, 0.42, 0.29),
        // A white that is far off, in good light, is still corrected.
        (140.0, 0.45, 0.58),
    ] {
        assert_ne!(says(lit), SkinStatus::ColouredLight, "{lit:?}");
    }
}

#[test]
fn a_step_is_limited_goes_in_the_camera_s_steps_and_stays_in_its_range() {
    // Far too yellow: the largest step, in the direction of less yellow.
    let far = judge(reading(140.0, 0.45), None, &at(wb(5650, 3)));
    let p = far.proposal.unwrap();
    assert_eq!((p.to.kelvin % 50, p.from), (0, wb(5650, 3)));
    assert!(p.to.kelvin < 5650, "{p:?}");
    let mired = 1e6 / p.to.kelvin as f64 - 1e6 / 5650.0;
    assert!(mired <= 52.0 && (p.to.tint - 3).abs() <= 15, "{p:?}");
    // Green: tint up. Red: tint down.
    let green = judge(reading(150.0, 0.2), None, &at(wb(4500, 0)))
        .proposal
        .unwrap();
    assert!(green.to.tint > 0, "{green:?}");
    let red = judge(reading(95.0, 0.2), None, &at(wb(4500, 0)))
        .proposal
        .unwrap();
    assert!(red.to.tint < 0, "{red:?}");
    // At both ends already: said, not proposed.
    let stuck = Balance {
        now: Some(wb(2500, 50)),
        kelvin_range: RANGE,
    };
    let pinned = [
        reading(150.0, 0.33),
        reading(145.0, 0.36),
        reading(140.0, 0.4),
    ]
    .map(|r| judge(r, None, &stuck).status);
    assert_eq!(pinned, [SkinStatus::AtLimit; 3]);
    // The camera does not say its white balance.
    let silent = Balance::of(None);
    assert_eq!(silent.kelvin_range, RANGE);
    let report = judge(reading(150.0, 0.2), None, &silent);
    assert_eq!(
        (report.status, report.proposal),
        (SkinStatus::NoWhiteBalance, None)
    );
}

/// shading#137: in cam3's wide picture of 27.12.2026 the preacher's face was 32 of 960 pixels wide and
/// was found in 3 of 162 looks.
#[test]
fn a_small_face_in_a_wide_picture_is_found_wherever_it_is() {
    let detector = Detector::new().unwrap();
    let portrait = bluford();
    let whole = detector.find(&portrait).unwrap()[0];
    let part = 32.0 / whole.width;
    let side = |v: u32| (f64::from(v) * part).round() as u32;
    let small = resized(&portrait, side(portrait.width), side(portrait.height));
    let (right, down) = (960 - small.width, 540 - small.height);
    // The corners, the middle, where the parts meet.
    for (x, y) in [
        (0, 0),
        (right, 0),
        (0, down),
        (right, down),
        (right / 2, down / 2),
        (400, 100),
    ] {
        let faces = detector
            .find(&collage(960, 540, &[(&small, x, y)]))
            .unwrap();
        assert_eq!(faces.len(), 1, "{x} {y}: {faces:?}");
        let middle = (f64::from(x) + whole.x * part, f64::from(y) + whole.y * part);
        let off = (faces[0].x - middle.0).hypot(faces[0].y - middle.1);
        assert!(off < 8.0, "{x} {y}: {off}");
        assert!((faces[0].width - 32.0).abs() < 8.0, "{:?}", faces[0]);
    }
}
