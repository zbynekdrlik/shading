//! The editor on the page `/view` (shading#82), its decisions: where the fields lie, what they are
//! called and what the page says, in Slovak. The names are those vswitcher draws into the picture.

use bkshading_proto::view::{
    Area, Away, FalseColor, Field, Layout, Signal, ViewAnswer, ViewState, GRADING, LUT, PREVIEW,
    PROGRAM,
};

/// A field by its numbers in the layout, from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Place {
    pub area: usize,
    pub field: usize,
}

/// A field with its rectangle, as CSS in parts of the picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cell {
    pub place: Place,
    pub style: String,
}

fn percent(part: f64, whole: u32) -> String {
    format!("{:.4}%", part * 100.0 / f64::from(whole))
}

/// All fields, area by area and row by row.
pub fn cells(layout: &Layout) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (n, a) in layout.areas.iter().enumerate() {
        let width = f64::from(a.width) / f64::from(a.cols);
        let height = f64::from(a.height) / f64::from(a.rows);
        for field in 0..a.fields.len() {
            let (row, col) = split(a, field);
            let left = f64::from(a.x) + width * f64::from(col);
            let top = f64::from(a.y) + height * f64::from(row);
            cells.push(Cell {
                place: Place { area: n, field },
                style: format!(
                    "left:{};top:{};width:{};height:{}",
                    percent(left, layout.width),
                    percent(top, layout.height),
                    percent(width, layout.width),
                    percent(height, layout.height)
                ),
            });
        }
    }
    cells
}

/// The row and the column of a field.
fn split(area: &Area, field: usize) -> (u32, u32) {
    let field = field as u32;
    (field / area.cols, field % area.cols)
}

pub fn area_of(state: &ViewState, place: Place) -> Option<&Area> {
    state.layout.areas.get(place.area)
}

pub fn field_of(state: &ViewState, place: Place) -> Option<&Field> {
    area_of(state, place)?.fields.get(place.field)
}

/// Where the chosen field is after a change: in its row and column, as vswitcher keeps them, or in
/// the nearest ones left.
pub fn follow(before: &Layout, after: &Layout, place: Place) -> Option<Place> {
    let old = before.areas.get(place.area)?;
    let new = after.areas.get(place.area)?;
    let (row, col) = split(old, place.field);
    let (row, col) = (row.min(new.rows - 1), col.min(new.cols - 1));
    Some(Place {
        area: place.area,
        field: (row * new.cols + col) as usize,
    })
}

/// Where the settings lie: on the other side of the picture, so that the field stays in sight.
/// They begin as high as the field's area; lower down they move up when they need the room.
pub fn menu_style(layout: &Layout, area: &Area) -> String {
    let whole = layout.width;
    let is_left = layout.is_left(area);
    let beside = if is_left {
        whole - area.x - area.width
    } else {
        area.x
    };
    // a wide area leaves no room beside it, so they lie over its far half
    let width = if beside < whole / 4 {
        whole / 2
    } else {
        beside
    };
    let (left, right) = if is_left {
        (whole - width, 0)
    } else {
        (0, whole - width)
    };
    format!(
        "left:{};right:{};--top:{}",
        percent(f64::from(left), whole),
        percent(f64::from(right), whole),
        percent(f64::from(area.y), layout.height)
    )
}

/// "Pole vľavo dole".
pub fn area_title(layout: &Layout, area: &Area) -> String {
    if layout.is_whole(area) {
        return "Veľký obraz".into();
    }
    let side = if layout.is_left(area) {
        "vľavo"
    } else {
        "vpravo"
    };
    let height = if layout.is_upper(area) {
        "hore"
    } else {
        "dole"
    };
    format!("Pole {side} {height}")
}

/// The name people know a source by.
pub fn source_name(state: &ViewState, id: &str) -> String {
    match id {
        PROGRAM => return "PGM".into(),
        GRADING => return "Grading".into(),
        PREVIEW => return "PVW".into(),
        "cg" => return "CG".into(),
        _ => {}
    }
    let known = state.sources.iter().find(|s| s.id == id);
    known.map_or_else(|| id.to_owned(), |s| s.name.clone())
}

/// Whether nothing comes from this source now.
pub fn is_without_signal(state: &ViewState, id: &str) -> bool {
    let id = if id == GRADING { &state.grading } else { id };
    let source = state.sources.iter().find(|s| s.id == id);
    source.is_some_and(|s| matches!(s.signal, Signal::Lost | Signal::Off))
}

/// A LUT by the name people gave it; a word nobody here knows as it is.
pub fn false_color_name(state: &ViewState, which: &FalseColor) -> String {
    match which {
        FalseColor::Off => "Vypnuté".into(),
        FalseColor::RedVideo => "RED Video".into(),
        FalseColor::Arri => "ARRI".into(),
        FalseColor::Spectrum => "Spektrum".into(),
        FalseColor::Other(word) => {
            let lut = state.luts.iter().find(|lut| lut.word() == *which);
            lut.map_or(word, |lut| &lut.name).clone()
        }
    }
}

/// What the caption of a field says of it, in the words of vswitcher's own picture.
fn false_color_mark(which: &FalseColor) -> &'static str {
    match which {
        FalseColor::Other(word) if word.starts_with(LUT) => "LUT",
        _ => "FC",
    }
}

/// What a field shows, in words.
pub fn caption(state: &ViewState, place: Place) -> String {
    let (Some(area), Some(field)) = (area_of(state, place), field_of(state, place)) else {
        return String::new();
    };
    let Some(source) = &field.source else {
        return "prázdne".into();
    };
    let is_big_grading = source == GRADING && area.fields.len() == 1;
    let mut caption = if is_big_grading {
        format!("GRADING · {}", source_name(state, &state.grading))
    } else {
        source_name(state, source)
    };
    if field.false_color != FalseColor::Off {
        caption = format!("{caption} · {}", false_color_mark(&field.false_color));
        if is_big_grading {
            caption = format!("{caption} {}", false_color_name(state, &field.false_color));
        }
    }
    if is_without_signal(state, source) {
        caption += " · bez signálu";
    }
    caption
}

/// "Pole vľavo dole, políčko 2".
pub fn place_name(state: &ViewState, place: Place) -> String {
    let Some(area) = area_of(state, place) else {
        return String::new();
    };
    let title = area_title(&state.layout, area);
    let which = match area.fields.len() {
        1 => String::new(),
        _ => format!(", políčko {}", place.field + 1),
    };
    format!("{title}{which}")
}

/// The whole name of a field, for a screen reader.
pub fn field_title(state: &ViewState, place: Place) -> String {
    format!("{}: {}", place_name(state, place), caption(state, place))
}

/// Why the layout cannot be changed now; `None` while the page only waits.
pub fn away_text(why: Away) -> Option<&'static str> {
    match why {
        Away::Starting => None,
        Away::NoAnswer => Some("vswitcher neodpovedá, rozloženie sa teraz nedá meniť."),
        Away::NoView => {
            Some("Tento vswitcher tu nemá obraz pre shading, treba jeho novšiu verziu.")
        }
        Away::Unreadable => Some("vswitcher posiela rozloženie, ktorému shading nerozumie."),
        Away::ServiceOff => Some("Shading je vypnutý, rozloženie sa teraz nedá meniť."),
    }
}

/// The same when the service itself does not answer.
pub const LOST_TEXT: &str = "Bez spojenia so službou, rozloženie sa teraz nedá meniť.";

/// Why a command was not done, or not surely, and the technical reason. `Err` = the service gave no
/// answer.
pub fn failure_text(answer: Result<ViewAnswer, String>) -> Option<(&'static str, String)> {
    Some(match answer {
        Ok(ViewAnswer::Done) => return None,
        Ok(ViewAnswer::Refused { detail }) => ("vswitcher zmenu odmietol.", detail),
        Ok(ViewAnswer::NotAllowed { detail }) => (
            "Táto zmena sa tu nedá urobiť, rozloženie sa medzitým zmenilo.",
            detail,
        ),
        Ok(ViewAnswer::Unanswered) => (
            "vswitcher zmenu nepotvrdil. Platí rozloženie, ktoré vidíš.",
            String::new(),
        ),
        Ok(ViewAnswer::NotSent) => ("Zmena neprešla, vswitcher teraz neodpovedá.", String::new()),
        Err(e) => (
            "Služba zmenu nepotvrdila. Platí rozloženie, ktoré vidíš.",
            e,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::view::{Lut, Source, SourceKind};

    fn area(x: u32, y: u32, side: u32, fields: &[&str]) -> Area {
        let field = |source: &&str| Field {
            source: Some(source.to_string()),
            false_color: FalseColor::Off,
        };
        Area {
            x,
            y,
            width: 1280,
            height: 720,
            cols: side,
            rows: side,
            fields: fields.iter().map(field).collect(),
        }
    }

    fn state() -> ViewState {
        let source = |n: u32| Source {
            id: format!("cam{n}"),
            name: format!("Cam {n}"),
            kind: SourceKind::Camera,
            signal: if n == 6 { Signal::Lost } else { Signal::Ok },
        };
        let nine = [
            "cam1", "cam2", "cam3", "cam4", "cam5", "cam6", "cam7", "program", "grading",
        ];
        ViewState {
            layout: Layout {
                width: 2560,
                height: 1440,
                areas: vec![
                    area(0, 0, 1, &["grading"]),
                    area(1280, 0, 1, &["grading"]),
                    area(0, 720, 2, &["cam1", "cam2", "cam3", "program"]),
                    area(1280, 720, 3, &nine),
                ],
            },
            sources: (1..=7).map(source).collect(),
            grading: "cam3".into(),
            luts: Vec::new(),
        }
    }

    const fn place(area: usize, field: usize) -> Place {
        Place { area, field }
    }

    #[test]
    fn the_fields_lie_where_the_layout_says() {
        let cells = cells(&state().layout);
        assert_eq!(cells.len(), 1 + 1 + 4 + 9);
        let style = |p: Place| cells.iter().find(|c| c.place == p).unwrap().style.clone();
        assert_eq!(
            style(place(2, 3)),
            "left:25.0000%;top:75.0000%;width:25.0000%;height:25.0000%"
        );
        assert_eq!(
            style(place(3, 5)),
            "left:83.3333%;top:66.6667%;width:16.6667%;height:16.6667%"
        );
    }

    #[test]
    fn the_settings_lie_on_the_other_side() {
        let layout = state().layout;
        let of = |n: usize| menu_style(&layout, &layout.areas[n]);
        assert_eq!(of(2), "left:50.0000%;right:0.0000%;--top:50.0000%");
        assert_eq!(of(1), "left:0.0000%;right:50.0000%;--top:0.0000%");
        let mut wide = layout.areas[2].clone();
        for (x, left, right) in [(0, 50, 0), (256, 0, 50)] {
            (wide.x, wide.width) = (x, 2560 - x);
            let style = format!("left:{left}.0000%;right:{right}.0000%;--top:50.0000%");
            assert_eq!(menu_style(&layout, &wide), style);
        }
    }

    #[test]
    fn the_chosen_field_keeps_its_row_and_column() {
        let before = state().layout;
        let divided = |side: u32| {
            let mut after = before.clone();
            let fields = (side * side) as usize;
            let area = &mut after.areas[3];
            (area.cols, area.rows) = (side, side);
            area.fields = vec![Field::default(); fields];
            after
        };
        let of = |side, field| {
            follow(&before, &divided(side), place(3, field))
                .unwrap()
                .field
        };
        assert_eq!(of(2, 4), 3);
        assert_eq!(of(2, 8), 3);
        assert_eq!(of(2, 1), 1);
        assert_eq!(of(1, 5), 0);
        assert_eq!(of(3, 5), 5);
        let mut fewer = before.clone();
        fewer.areas.pop();
        assert_eq!(follow(&before, &fewer, place(3, 0)), None);
    }

    #[test]
    fn the_names_are_those_in_the_picture() {
        let mut s = state();
        s.layout.areas[1].fields[0].false_color = FalseColor::RedVideo;
        s.layout.areas[2].fields[2].false_color = FalseColor::Spectrum;
        s.layout.areas[2].fields[1].source = None;
        assert_eq!(caption(&s, place(0, 0)), "GRADING · Cam 3");
        assert_eq!(caption(&s, place(1, 0)), "GRADING · Cam 3 · FC RED Video");
        assert_eq!(caption(&s, place(2, 2)), "Cam 3 · FC");
        assert_eq!(caption(&s, place(2, 1)), "prázdne");
        assert_eq!(caption(&s, place(3, 5)), "Cam 6 · bez signálu");
        assert_eq!(caption(&s, place(3, 7)), "PGM");
        assert_eq!(caption(&s, place(3, 8)), "Grading");
        s.grading = "cam6".into();
        assert_eq!(caption(&s, place(3, 8)), "Grading · bez signálu");
        assert_eq!(
            field_title(&s, place(0, 0)),
            "Pole vľavo hore: GRADING · Cam 6 · bez signálu"
        );
        assert_eq!(
            field_title(&s, place(3, 0)),
            "Pole vpravo dole, políčko 1: Cam 1"
        );
        assert_eq!(source_name(&s, "bible"), "bible");
        // own LUTs, by their name where there is room; one that is gone by its id
        let lut = |id: &str| FalseColor::Other(format!("lut:{id}"));
        s.luts = vec![Lut {
            id: "warm".into(),
            name: "Look 709".into(),
        }];
        s.layout.areas[1].fields[0].false_color = lut("warm");
        s.layout.areas[2].fields[2].false_color = lut("old");
        assert_eq!(
            caption(&s, place(1, 0)),
            "GRADING · Cam 6 · LUT Look 709 · bez signálu"
        );
        assert_eq!(caption(&s, place(2, 2)), "Cam 3 · LUT");
        assert_eq!(false_color_name(&s, &lut("old")), "lut:old");
        assert_eq!(
            false_color_name(&s, &FalseColor::Other("zebra".into())),
            "zebra"
        );
    }

    #[test]
    fn the_large_picture_has_no_side() {
        let mut s = state();
        s.layout.areas.truncate(1);
        (s.layout.width, s.layout.height) = (1280, 720);
        assert_eq!(field_title(&s, place(0, 0)), "Veľký obraz: GRADING · Cam 3");
    }

    #[test]
    fn a_command_that_is_done_says_nothing() {
        assert_eq!(failure_text(Ok(ViewAnswer::Done)), None);
        let refused = ViewAnswer::Refused {
            detail: "not_found: x".into(),
        };
        let (text, detail) = failure_text(Ok(refused)).unwrap();
        assert_eq!(
            (text, detail.as_str()),
            ("vswitcher zmenu odmietol.", "not_found: x")
        );
    }
}
