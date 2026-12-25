//! shading#86: the colours of a found chart, and the plain reasons why they cannot be used.

use bkshading::chart::find::{find, Search};
use bkshading::chart::fit::Plane;
use bkshading::chart::read::{judge, read, FrameRead, Reading};
use bkshading_proto::chart::ChartStatus;

use crate::chart_pictures::{patches, Behind, Camera, Curve, Picture, Pose};

fn seen(picture: &Picture) -> FrameRead {
    let frame = picture.draw();
    match find(&frame) {
        Search::One(f) => read(&frame, &f.plane).expect("inside the picture"),
        other => panic!("{other:?}"),
    }
}

fn film() -> Camera {
    Camera {
        exposure: 0.8,
        curve: Curve::Film,
        ..Camera::plain()
    }
}

fn usual() -> Picture {
    Picture {
        behind: Behind::Stage,
        noise: 3.0,
        blur: 1,
        camera: film(),
        ..Picture::of(Pose::plain((300.0, 170.0), 30.0))
    }
}

/// Several pictures of the same thing, each with its own noise.
fn reading(picture: &Picture) -> Result<Reading, ChartStatus> {
    let frames: Vec<FrameRead> = (0..3)
        .map(|seed| {
            seen(&Picture {
                seed: seed + 1,
                ..picture.clone()
            })
        })
        .collect();
    judge(&frames)
}

#[test]
fn the_colours_are_those_of_the_patches() {
    let p = Pose::plain((300.0, 170.0), 30.0);
    for (what, pose) in [
        ("plain", p),
        ("small", Pose { pitch: 15.0, ..p }),
        (
            "upside down and turned away",
            Pose {
                roll: 170.0,
                yaw: 30.0,
                nod: 15.0,
                ..p
            },
        ),
    ] {
        let picture = Picture {
            chart: Some(pose),
            ..usual()
        };
        let r = reading(&picture).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert!(r.ignored.is_empty(), "{what}: {:?}", r.ignored);
        for (i, (a, b)) in r.patches.iter().zip(patches(&picture.camera)).enumerate() {
            for (x, y) in a.iter().zip(b) {
                assert!((x - y).abs() < 0.015, "{what}, patch {i}: {x} for {y}");
            }
        }
    }
}

#[test]
fn a_chart_that_cannot_be_used_says_why() {
    let p = Pose::plain((300.0, 170.0), 30.0);
    let with = |pose: Pose| Picture {
        chart: Some(pose),
        ..usual()
    };
    let camera = |exposure: f64, curve: Curve| Picture {
        camera: Camera {
            exposure,
            curve,
            ..film()
        },
        ..usual()
    };
    for (what, picture, why) in [
        ("tilted", with(Pose { yaw: 56.0, ..p }), ChartStatus::Tilted),
        (
            "clipped",
            camera(1.6, Curve::Video),
            ChartStatus::Overexposed,
        ),
        ("dark", camera(0.05, Curve::Video), ChartStatus::TooDark),
        (
            "uneven",
            Picture {
                uneven: 2.2,
                ..usual()
            },
            ChartStatus::UnevenLight,
        ),
        (
            "a grey covered",
            Picture {
                covered: vec![20],
                ..usual()
            },
            ChartStatus::Covered,
        ),
        (
            "many covered",
            Picture {
                covered: vec![2, 3, 4],
                ..usual()
            },
            ChartStatus::Covered,
        ),
    ] {
        assert_eq!(reading(&picture).map(|r| r.ignored), Err(why), "{what}");
    }
    // One picture in which it is somewhere else.
    let frames = [
        seen(&usual()),
        seen(&with(Pose {
            at: (315.0, 170.0),
            ..p
        })),
    ];
    assert_eq!(judge(&frames).map(|_| ()), Err(ChartStatus::Moving));
    assert_eq!(judge(&[]).map(|_| ()), Err(ChartStatus::NotFound));
}

/// How far apart the patches must be goes by the camera's view (shading#116): the switcher's picture
/// has a camera in half its size, each pixel the mean of four, and reads as small a chart.
#[test]
fn a_smaller_picture_of_the_same_view_reads_as_small_a_chart() {
    let read_at = |size: (u32, u32), pitch: f64| {
        let pose = Pose::plain((size.0 as f64 * 0.57, size.1 as f64 * 0.46), pitch);
        let ends = [(0.0, 0.0), (5.0, 0.0), (5.0, 3.0), (0.0, 3.0)];
        let plane = Plane::through(&ends.map(|e| (e, pose.shows(e)))).unwrap();
        let picture = Picture {
            size,
            noise: 1.5,
            blur: 0,
            ..Picture {
                chart: Some(pose),
                ..usual()
            }
        };
        judge(&[read(&picture.draw(), &plane).unwrap()])
    };
    for (size, pitch, fine) in [
        ((1920, 1080), 13.0, true),
        ((1920, 1080), 11.0, false),
        ((960, 540), 7.0, true),
        ((960, 540), 5.5, false),
        // a very small picture shows less than a small part of it
        ((640, 360), 5.5, false),
    ] {
        match read_at(size, pitch) {
            Ok(r) => {
                assert!(fine, "{size:?} {pitch}");
                for (a, b) in r.patches.iter().zip(patches(&film())) {
                    for (x, y) in a.iter().zip(b) {
                        assert!((x - y).abs() < 0.015, "{size:?} {pitch}: {x} for {y}");
                    }
                }
            }
            Err(why) => assert_eq!(
                (why, fine),
                (ChartStatus::TooSmall, false),
                "{size:?} {pitch}"
            ),
        }
    }
}

#[test]
fn what_does_not_spoil_it_is_left_out() {
    let covered = Picture {
        covered: vec![8],
        ..usual()
    };
    assert_eq!(reading(&covered).unwrap().ignored, [8]);
    // The light of a stage is never quite even.
    let uneven = Picture {
        uneven: 1.25,
        ..usual()
    };
    assert_eq!(reading(&uneven).unwrap().ignored, [0; 0]);
    let white = Picture {
        camera: Camera {
            exposure: 1.04,
            ..Camera::plain()
        },
        ..usual()
    };
    assert_eq!(reading(&white).unwrap().ignored, [18]);
    // Also with a much too cold balance: the white one has lost that colour, the grey beside it not.
    let cold = Picture {
        camera: Camera {
            balance: [0.8, 1.0, 1.4],
            exposure: 1.05,
            ..Camera::plain()
        },
        ..usual()
    };
    assert_eq!(reading(&cold).map(|r| r.ignored), Ok(vec![18]));
}
