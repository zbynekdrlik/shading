//! shading#86: the chart is found in pictures the tests draw themselves, however it is held, and
//! never where there is none.

use bkshading::chart::find::{at_corners, find, Search};
use bkshading::chart::fit::Plane;
use bkshading::preview::frame::RawFrame;

use crate::chart_pictures::{misses, Behind, Camera, Curve, Picture, Pose};
use crate::skin_pictures;

fn found(what: &str, picture: &Picture) -> Plane {
    match find(&picture.draw()) {
        Search::One(f) => {
            let off = misses(&f.plane, &picture.chart.unwrap());
            assert!(off < 0.15, "{what}: off by {off:.2} of a patch");
            f.plane
        }
        other => panic!("{what}: {other:?}"),
    }
}

fn usual() -> Pose {
    Pose::plain((300.0, 170.0), 32.0)
}

fn on_stage(pose: Pose) -> Picture {
    Picture {
        behind: Behind::Stage,
        noise: 2.0,
        blur: 1,
        ..Picture::of(pose)
    }
}

#[test]
fn it_is_found_however_it_is_held() {
    let p = usual();
    for (what, pose) in [
        ("plain", p),
        ("turned 20", Pose { roll: 20.0, ..p }),
        ("turned 45", Pose { roll: 45.0, ..p }),
        ("on its side", Pose { roll: 90.0, ..p }),
        ("upside down", Pose { roll: 180.0, ..p }),
        ("on the other side", Pose { roll: -87.0, ..p }),
        ("turned away", Pose { yaw: 40.0, ..p }),
        ("tipped", Pose { nod: -35.0, ..p }),
        (
            "all at once",
            Pose {
                roll: -25.0,
                yaw: 25.0,
                nod: 25.0,
                ..p
            },
        ),
        ("small", Pose { pitch: 13.0, ..p }),
        (
            "smaller and turned",
            Pose {
                pitch: 14.0,
                roll: 33.0,
                ..p
            },
        ),
        ("large", Pose::plain((320.0, 175.0), 78.0)),
    ] {
        found(what, &on_stage(pose));
    }
}

#[test]
fn it_is_found_in_bad_pictures() {
    let film = Camera {
        exposure: 0.8,
        curve: Curve::Film,
        ..Camera::plain()
    };
    let p = Picture {
        blur: 1,
        ..on_stage(usual())
    };
    for (what, picture) in [
        (
            "noise",
            Picture {
                noise: 7.0,
                ..p.clone()
            },
        ),
        (
            "blur",
            Picture {
                blur: 6,
                ..p.clone()
            },
        ),
        (
            "uneven light",
            Picture {
                uneven: 2.2,
                ..p.clone()
            },
        ),
        (
            "a hand over a corner",
            Picture {
                covered: vec![18, 19],
                ..p.clone()
            },
        ),
        (
            "a hand over the middle",
            Picture {
                covered: vec![8, 9],
                ..p.clone()
            },
        ),
        (
            "a film curve with a LUT",
            Picture {
                camera: film,
                ..p.clone()
            },
        ),
        (
            "too warm",
            Picture {
                camera: Camera {
                    balance: [1.5, 1.0, 0.5],
                    ..film
                },
                ..p.clone()
            },
        ),
        (
            "too cold and pale",
            Picture {
                camera: Camera {
                    balance: [0.65, 1.0, 1.6],
                    leak: 0.12,
                    ..film
                },
                ..p.clone()
            },
        ),
        (
            "overexposed",
            Picture {
                camera: Camera {
                    exposure: 1.5,
                    ..Camera::plain()
                },
                ..p.clone()
            },
        ),
        (
            "dark",
            Picture {
                camera: Camera {
                    exposure: 0.12,
                    ..Camera::plain()
                },
                ..p.clone()
            },
        ),
        (
            "tiles all around it",
            Picture {
                behind: Behind::Tiles(5),
                ..p.clone()
            },
        ),
    ] {
        found(what, &picture);
    }
}

#[test]
fn in_a_full_picture_it_may_be_as_small() {
    let picture = Picture {
        size: (1920, 1080),
        ..on_stage(Pose {
            roll: 8.0,
            ..Pose::plain((1100.0, 500.0), 22.0)
        })
    };
    found("full picture", &picture);
}

#[test]
fn nothing_is_found_where_there_is_no_chart() {
    let none = |what: &str, frame: &RawFrame| {
        assert_eq!(find(frame), Search::Nothing, "{what}");
    };
    let empty = Picture {
        chart: None,
        ..on_stage(usual())
    };
    none("stage", &empty.draw());
    for seed in 0..12 {
        let tiles = Picture {
            behind: Behind::Tiles(seed),
            ..empty.clone()
        };
        none("tiles", &tiles.draw());
    }
    none("a face", &skin_pictures::bluford());
    none("another face", &skin_pictures::collins());
    let grey = RawFrame::new(640, 360, vec![120; 640 * 360 * 3]);
    none("grey", &grey);
    none("not a picture", &RawFrame::new(640, 360, vec![0; 5]));
    none("tiny", &RawFrame::new(8, 8, vec![9; 192]));
    // Its own neighbours in the wrong order: a chart in a mirror, and one without colours.
    let mirror = Picture {
        mirrored: true,
        ..Picture::of(usual())
    };
    none("mirror", &mirror.draw());
    let mut colourless = Picture::of(usual()).draw();
    for p in colourless.rgb.as_chunks_mut::<3>().0 {
        *p = [p[1]; 3];
    }
    none("without colours", &colourless);
}

#[test]
fn two_charts_are_not_guessed_between() {
    let two = Picture {
        screen: Some(Pose::plain((520.0, 90.0), 15.0)),
        ..on_stage(Pose::plain((200.0, 200.0), 30.0))
    };
    assert_eq!(find(&two.draw()), Search::Several);
}

#[test]
fn a_person_can_point_at_its_corners() {
    let pose = Pose {
        roll: 12.0,
        yaw: 20.0,
        ..usual()
    };
    let picture = on_stage(pose);
    let frame = picture.draw();
    // Not exact, and in any order.
    let near = [(0.2, 0.15), (5.15, -0.2), (-0.2, 3.1), (4.8, 3.2)].map(|c| pose.shows(c));
    let f = at_corners(&frame, near).expect("a chart");
    assert!(
        misses(&f.plane, &pose) < 0.15,
        "{}",
        misses(&f.plane, &pose)
    );
    let beside = near.map(|c| (c.0 + 180.0, c.1 - 60.0));
    assert_eq!(at_corners(&frame, beside), None);
    let line = [(10.0, 10.0), (20.0, 20.0), (30.0, 30.0), (40.0, 40.0)];
    assert_eq!(at_corners(&frame, line), None);
    assert_eq!(at_corners(&frame, [(50.0, 50.0); 4]), None);
}
