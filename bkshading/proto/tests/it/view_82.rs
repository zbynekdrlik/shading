//! The layout of the shading picture (shading#82): where the halves are, what a field can show.

use bkshading_proto::view::{Area, Field, Layout, Source, SourceKind, ViewState};

fn area(x: u32, y: u32, width: u32, height: u32, side: u32) -> Area {
    Area {
        x,
        y,
        width,
        height,
        cols: side,
        rows: side,
        fields: vec![Field::default(); (side * side) as usize],
    }
}

fn layout(areas: Vec<Area>) -> Layout {
    Layout {
        width: 200,
        height: 100,
        areas,
    }
}

#[test]
fn the_halves_come_from_the_layout() {
    let l = layout(vec![
        area(0, 0, 100, 50, 1),
        area(100, 0, 100, 50, 1),
        area(0, 50, 100, 50, 2),
        area(120, 30, 80, 70, 3),
    ]);
    let of = |f: fn(&Layout, &Area) -> bool| l.areas.iter().map(|a| f(&l, a)).collect::<Vec<_>>();
    assert_eq!(of(Layout::is_upper), [true, true, false, false]);
    assert_eq!(of(Layout::is_left), [true, false, true, false]);
    assert!(l.is_sound());
}

#[test]
fn a_layout_that_reaches_out_or_lacks_fields_is_not_sound() {
    let mut few = area(0, 0, 10, 10, 2);
    few.fields.pop();
    let mut none = area(0, 0, 10, 10, 1);
    (none.cols, none.fields) = (0, Vec::new());
    let mut many = area(0, 0, 10, 10, 1);
    (many.cols, many.rows) = (u32::MAX, u32::MAX);
    for bad in [
        few,
        none,
        many,
        area(150, 0, 51, 10, 1),
        area(0, u32::MAX, 10, 10, 1),
        area(0, 0, 0, 10, 1),
    ] {
        assert!(!layout(vec![bad.clone()]).is_sound(), "{bad:?}");
    }
}

#[test]
fn a_field_can_show_the_cameras_the_program_and_grading() {
    let source = |id: &str, kind| Source {
        id: id.into(),
        name: id.to_uppercase(),
        kind,
        signal: bkshading_proto::view::Signal::Ok,
    };
    let state = ViewState {
        layout: layout(vec![]),
        sources: vec![
            source("cam1", SourceKind::Camera),
            source("bible", SourceKind::Other),
            source("cam2", SourceKind::Camera),
        ],
        grading: "cam1".into(),
    };
    assert_eq!(state.choices(), ["cam1", "cam2", "program", "grading"]);
}
