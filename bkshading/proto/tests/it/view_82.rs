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
        luts: vec![],
    };
    assert_eq!(state.choices(), ["cam1", "cam2", "program", "grading"]);
}

#[test]
fn a_word_of_a_newer_vswitcher_stays_as_it_came() {
    use bkshading_proto::view::{FalseColor, Lut};
    for (word, which) in [
        ("red-video", FalseColor::RedVideo),
        ("lut:warm", FalseColor::Other("lut:warm".into())),
        ("zebra", FalseColor::Other("zebra".into())),
    ] {
        let text = format!("\"{word}\"");
        assert_eq!(serde_json::from_str::<FalseColor>(&text).unwrap(), which);
        assert_eq!(serde_json::to_string(&which).unwrap(), text);
    }
    let lut = Lut {
        id: "warm".into(),
        name: "Look 709".into(),
    };
    assert_eq!(lut.word().word(), "lut:warm");
}

/// shading#150: by its place alone the one area of the large window would be an upper one.
#[test]
fn the_large_picture_has_a_source_and_the_preview_and_is_not_divided() {
    use bkshading_proto::view::{FalseColor, ViewCommand, ViewRequest};
    let mut state = ViewState {
        layout: layout(vec![area(0, 0, 200, 100, 1)]),
        sources: vec![],
        grading: "cam1".into(),
        luts: vec![],
    };
    assert!(!state.layout.is_upper(&state.layout.areas[0]));
    assert_eq!(state.choices(), ["program", "preview", "grading"]);
    let check = |state: &ViewState, command| {
        let split = (1, 1);
        state.check(&ViewRequest { split, command }).is_ok()
    };
    let show = |source: &str| ViewCommand::Field {
        area: 0,
        field: 0,
        source: source.into(),
    };
    assert!(check(&state, show("preview")) && check(&state, show("grading")));
    let through = ViewCommand::FalseColor {
        area: 0,
        field: 0,
        false_color: FalseColor::Arri,
    };
    assert!(check(&state, through));
    let divide = ViewCommand::Divide {
        area: 0,
        cols: 2,
        rows: 2,
    };
    assert!(!check(&state, divide));
    // one that is only half of the picture stays an upper one
    state.layout.areas[0].height = 50;
    assert!(!check(&state, show("grading")));
    assert_eq!(state.choices(), ["program", "grading"]);
}
