//! The layout of the shading picture (shading#82): what the page `/view` hears from the service and
//! what it may ask for. vswitcher keeps the layout as its view `shading` (`docs/API.md` there); the
//! field names here are its own, so the service reads its messages with the same types.

use serde::{Deserialize, Serialize};

/// The program and the camera chosen on the Stream Deck, which a field can show besides a source.
pub const PROGRAM: &str = "program";
pub const GRADING: &str = "grading";

/// Into how many columns and rows a lower area can be divided.
pub const DIVISIONS: [u32; 3] = [1, 2, 3];

/// The layout: areas in a picture of `width` x `height`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub areas: Vec<Area>,
}

/// A rectangle of the picture, divided into `cols` x `rows` equal fields without gaps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
    /// Row by row from the top left.
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// The id of a source, [`PROGRAM`], [`GRADING`] or another word of vswitcher; `None` = empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub false_color: FalseColor,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FalseColor {
    #[default]
    Off,
    RedVideo,
    Arri,
    Spectrum,
    /// One that a newer vswitcher has.
    #[serde(other)]
    Other,
}

impl FalseColor {
    /// Those a field can be given.
    pub const CHOICES: [Self; 4] = [Self::Off, Self::RedVideo, Self::Arri, Self::Spectrum];
}

/// A source of vswitcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    /// The name for people.
    pub name: String,
    pub kind: SourceKind,
    pub signal: Signal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    Camera,
    /// A page, an NDI source, a composition.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Signal {
    Ok,
    Late,
    Lost,
    /// Nothing has come from it yet.
    Off,
    #[serde(other)]
    Other,
}

/// All that the editor shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewState {
    pub layout: Layout,
    pub sources: Vec<Source>,
    /// The id of what [`GRADING`] is now.
    pub grading: String,
}

/// What the service sends to the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ViewNews {
    State(ViewState),
    /// The layout is not known, so nothing of an older one may be shown.
    Away {
        why: Away,
    },
    /// Every second, so that the page notices a service whose machine went dark.
    Alive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Away {
    /// The connection is being made.
    Starting,
    /// vswitcher does not answer.
    NoAnswer,
    /// It answers without a layout this release can read.
    Unreadable,
    /// The shading service is switched off.
    ServiceOff,
}

/// All that the page can ask for: the three commands of vswitcher, on its view `shading` only.
/// `area` and `field` count from 0, as in the layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "name",
    content = "args",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ViewCommand {
    Divide {
        area: usize,
        cols: u32,
        rows: u32,
    },
    Field {
        area: usize,
        field: usize,
        source: String,
    },
    FalseColor {
        area: usize,
        field: usize,
        false_color: FalseColor,
    },
}

/// What the page sends: the command, and what it was meant for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRequest {
    /// The columns and rows of the area as the page showed them. In another division the same number
    /// is another field.
    pub split: (u32, u32),
    #[serde(flatten)]
    pub command: ViewCommand,
}

impl ViewCommand {
    pub const fn area(&self) -> usize {
        match self {
            Self::Divide { area, .. }
            | Self::Field { area, .. }
            | Self::FalseColor { area, .. } => *area,
        }
    }
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum ViewAnswer {
    /// vswitcher has done it.
    Done,
    /// The service does not pass it on.
    NotAllowed { detail: String },
    /// vswitcher said no.
    Refused { detail: String },
    /// It was sent, and nobody knows whether it was done. The next state tells.
    Unanswered,
    /// There is no connection to vswitcher; nothing was sent.
    NotSent,
}

impl Layout {
    /// Whether it holds together: this is what every place below relies on.
    pub fn is_sound(&self) -> bool {
        let inside = |start: u32, length: u32, whole: u32| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= whole)
        };
        self.areas.iter().all(|a| {
            inside(a.x, a.width, self.width)
                && inside(a.y, a.height, self.height)
                && a.cols > 0
                && a.rows > 0
                && a.cols.checked_mul(a.rows) == u32::try_from(a.fields.len()).ok()
        }) && self.width > 0
            && self.height > 0
    }

    /// The upper areas show what the Stream Deck chooses: only their false colour is the page's.
    pub fn is_upper(&self, area: &Area) -> bool {
        u64::from(area.y) * 2 + u64::from(area.height) <= u64::from(self.height)
    }

    /// Whether the middle of `area` is in the left half.
    pub fn is_left(&self, area: &Area) -> bool {
        u64::from(area.x) * 2 + u64::from(area.width) <= u64::from(self.width)
    }
}

impl ViewState {
    /// What a lower field can show, in the order of the buttons: the cameras, the program, Grading.
    pub fn choices(&self) -> Vec<&str> {
        let cameras = self.sources.iter().filter(|s| s.kind == SourceKind::Camera);
        let cameras = cameras.map(|s| s.id.as_str());
        cameras.chain([PROGRAM, GRADING]).collect()
    }

    /// Whether the command is one the editor offers in this layout; if not, why.
    pub fn check(&self, request: &ViewRequest) -> Result<(), String> {
        let area = |n: usize| {
            let area = self.layout.areas.get(n);
            area.ok_or_else(|| format!("no area {n} in this layout"))
        };
        let lower = |n: usize| {
            let area = area(n)?;
            if self.layout.is_upper(area) {
                return Err(format!("area {n} is switched on the Stream Deck"));
            }
            Ok(area)
        };
        let has = |area: &Area, field: usize| {
            let known = field < area.fields.len();
            known.then_some(()).ok_or(format!("no field {field} there"))
        };
        let now = area(request.command.area())?;
        if (now.cols, now.rows) != request.split {
            return Err("the area is divided another way now".into());
        }
        match &request.command {
            ViewCommand::Divide {
                area: n,
                cols,
                rows,
            } => {
                lower(*n)?;
                if cols != rows || !DIVISIONS.contains(cols) {
                    return Err(format!("{cols} x {rows} is not offered"));
                }
            }
            ViewCommand::Field {
                area: n,
                field,
                source,
            } => {
                has(lower(*n)?, *field)?;
                if !self.choices().contains(&source.as_str()) {
                    return Err(format!("no camera {source:?}"));
                }
            }
            ViewCommand::FalseColor {
                area: n,
                field,
                false_color,
            } => {
                has(area(*n)?, *field)?;
                if !FalseColor::CHOICES.contains(false_color) {
                    return Err("no such false colour".into());
                }
            }
        }
        Ok(())
    }
}
