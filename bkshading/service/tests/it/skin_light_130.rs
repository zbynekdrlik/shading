//! shading#130: the light on a face, read around its last box, on drawn pictures (no picture of a
//! person is in this repository but the free portraits of `skin_pictures`).

use crate::skin_pictures::{bluford, collage, collins, lit};

use bkshading::preview::frame::RawFrame;
use bkshading::skin::detector::Face;
use bkshading::skin::measure::{face_light, read_skin};
use bkshading::skin::watch::{SkinWatch, EVERY_MS};

const W: u32 = 640;
const H: u32 = 360;
/// The colour of a skin at luma 1.
const SKIN: [f64; 3] = [1.32, 0.94, 0.65];
const BLUE: [f64; 3] = [0.6, 0.9, 3.2];

/// A head at the middle of the picture on a dark blue stage: an oval of skin whose shadow side is
/// darker, hair above it, a dark suit with a white collar below.
fn head(light: f64, skin: [f64; 3], scale: u32) -> RawFrame {
    let (w, h) = (W * scale, H * scale);
    let k = f64::from(scale);
    let mut rgb = Vec::with_capacity(RawFrame::expected_len(w, h));
    for row in 0..h {
        for col in 0..w {
            let x = (f64::from(col) / k - 320.0) / 40.0;
            let y = (f64::from(row) / k - 160.0) / 54.0;
            let color = if x.hypot(y) <= 1.0 && y > -0.6 {
                skin.map(|c| c * light * (1.0 - 0.15 * x))
            } else if x.hypot(y) <= 1.15 && y <= -0.4 {
                [0.06, 0.05, 0.04]
            } else if y > 1.0 && x.abs() < 0.3 {
                [0.85, 0.86, 0.88]
            } else if y > 1.0 {
                [0.05, 0.05, 0.06]
            } else {
                [0.03, 0.04, 0.09]
            };
            rgb.extend(color.map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8));
        }
    }
    RawFrame::new(w, h, rgb)
}

/// The box of that head, moved by parts of its size.
fn at(right: f64, down: f64) -> Face {
    Face {
        x: 320.0 + right * 80.0,
        y: 160.0 + down * 108.0,
        width: 80.0,
        height: 108.0,
    }
}

#[test]
fn it_reads_the_light_on_the_skin_and_nothing_of_the_rest() {
    for light in [0.20, 0.30, 0.45, 0.60] {
        let read = face_light(&head(light, SKIN, 1), &at(0.0, 0.0)).unwrap();
        // 62 % of the skin is darker: a little on the lit side.
        assert!((1.0..1.08).contains(&(read / light)), "{light}: {read}");
    }
}

#[test]
fn a_head_that_moved_away_from_its_box_reads_the_same() {
    let frame = head(0.5, SKIN, 1);
    let still = face_light(&frame, &at(0.0, 0.0)).unwrap();
    for (right, down) in [
        (0.4, 0.0),
        (-0.4, 0.0),
        (0.0, 0.2),
        (0.0, -0.2),
        (0.3, 0.15),
    ] {
        let moved = face_light(&frame, &at(right, down)).unwrap();
        assert!((moved - still).abs() < 0.02, "{right} {down}: {moved}");
    }
    // The three patches of the colour reading are beside the face then.
    let patches = |f: &Face| read_skin(&frame, f).map(|r| r.brightness);
    let there = patches(&at(0.0, 0.0)).unwrap();
    assert!(!patches(&at(0.6, 0.0)).is_ok_and(|b| (b - there).abs() < 0.05));
}

#[test]
fn it_is_the_same_in_a_picture_of_another_size() {
    let small = face_light(&head(0.5, SKIN, 1), &at(0.0, 0.0)).unwrap();
    let f = at(0.0, 0.0).scaled((W, H), (2 * W, 2 * H));
    let large = face_light(&head(0.5, SKIN, 2), &f).unwrap();
    assert!((small - large).abs() < 0.01, "{small} {large}");
}

#[test]
fn without_skin_there_is_nothing_to_go_by() {
    let centre = at(0.0, 0.0);
    // A blue lamp on the face.
    assert_eq!(face_light(&head(0.25, BLUE, 1), &centre), None);
    // Too dark.
    assert_eq!(face_light(&head(0.13, SKIN, 1), &centre), None);
    // The head is somewhere else, also at and over the edge of the picture.
    for (right, down) in [(3.0, 0.0), (-4.2, -1.5), (4.5, 2.2), (30.0, 30.0)] {
        assert_eq!(face_light(&head(0.5, SKIN, 1), &at(right, down)), None);
    }
    // Too small a face, and a broken picture.
    let far = Face {
        width: 18.0,
        height: 24.0,
        ..centre
    };
    assert_eq!(face_light(&head(0.5, SKIN, 1), &far), None);
    assert_eq!(face_light(&RawFrame::new(W, H, vec![0; 9]), &centre), None);
}

/// It must bring down a wheel that made it so bright.
#[test]
fn a_burnt_face_is_a_very_bright_one() {
    assert_eq!(face_light(&head(0.95, SKIN, 1), &at(0.0, 0.0)), Some(0.90));
}

/// The light in every picture, one each 300 ms; the skin is measured, so the square set, only in the
/// first and in one 900 ms later.
fn lights(pictures: &[RawFrame]) -> Vec<Option<f64>> {
    const T0: u64 = 1_000_000;
    let watch = SkinWatch::default();
    watch.ask("cam5", None, T0);
    watch.lights("cam5", T0);
    let times = (0..).map(|i| T0 + i * EVERY_MS / 3);
    for (now, picture) in times.zip(pictures) {
        watch.look("cam5", picture, now);
    }
    let read = watch.lights("cam5", T0 + EVERY_MS);
    read.into_iter().map(|(_, light, _)| light).collect()
}

/// A dim warm cloth, as wide as the place around a portrait's face that is read.
fn jacket() -> RawFrame {
    let color = SKIN.map(|c| (c * 0.28 * 255.0) as u8);
    RawFrame::new(140, 180, color.repeat(140 * 180))
}

/// cam5, 29.12.2026: a person stepped aside, the last square was a second old and only the jacket was
/// left in it, and the picture got brighter for a face that was as bright as before.
#[test]
fn a_quick_step_aside_reads_the_face_and_not_what_is_in_its_old_place() {
    let (person, jacket) = (bluford(), jacket());
    let before = collage(960, 540, &[(&person, 160, 180)]);
    let after = collage(960, 540, &[(&person, 310, 180), (&jacket, 250, 180)]);
    let read = lights(&[before, after.clone(), after]);
    let first = read[0].expect("a face");
    for light in &read[1..] {
        assert!((light.unwrap() - first).abs() < 0.03, "{read:?}");
    }
}

#[test]
fn of_two_people_the_followed_one_is_read_wherever_they_step() {
    let (person, other) = (bluford(), lit(&collins(), [0.5; 3]));
    let both = |x: u32| collage(960, 540, &[(&person, x, 0), (&other, 640, 330)]);
    let read = lights(&[both(0), both(60), both(120)]);
    let first = read[0].expect("a face");
    for light in &read[1..] {
        assert!((light.unwrap() - first).abs() < 0.03, "{read:?}");
    }
}

/// The head is turned away: no detector finds it, and the skin around its last place still tells.
#[test]
fn without_a_face_in_the_picture_the_last_place_counts() {
    let person = bluford();
    let before = collage(960, 540, &[(&person, 160, 180)]);
    let turned = collage(960, 540, &[(&jacket(), 250, 180)]);
    let read = lights(&[before, turned]);
    assert!(
        (read[1].expect("the cloth") - 0.28).abs() < 0.03,
        "{read:?}"
    );
}
