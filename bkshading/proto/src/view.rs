//! The layout of the shading picture (shading#82): what the page `/view` hears from the service and
//! what it may ask for. vswitcher keeps the layout as its view `shading` (`docs/API.md` there); the
//! field names here are its own, so the service reads its messages with the same types. The large
//! picture of `/view-big` (shading#150) is its view `shading-big`: one area with one field.

use serde::{Deserialize, Serialize};

/// The program and the camera chosen on the Stream Deck, which a field can show besides a source.
pub const PROGRAM: &str = "program";
pub const GRADING: &str = "grading";
/// What comes next, for a field that is the whole picture.
pub const PREVIEW: &str = "preview";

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

/// What a field is seen through: a word of vswitcher.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum FalseColor {
    #[default]
    Off,
    RedVideo,
    Arri,
    Spectrum,
    /// An own LUT of vswitcher ([`Lut::word`]), or a word only a newer one knows.
    Other(String),
}

impl FalseColor {
    /// Those every vswitcher has. Its own LUTs come after them, [`ViewState::luts`].
    pub const CHOICES: [Self; 4] = [Self::Off, Self::RedVideo, Self::Arri, Self::Spectrum];

    pub fn word(&self) -> &str {
        match self {
            Self::Off => "off",
            Self::RedVideo => "red-video",
            Self::Arri => "arri",
            Self::Spectrum => "spectrum",
            Self::Other(word) => word,
        }
    }
}

impl From<String> for FalseColor {
    fn from(word: String) -> Self {
        let known = Self::CHOICES.into_iter().find(|c| c.word() == word);
        known.unwrap_or(Self::Other(word))
    }
}

impl From<FalseColor> for String {
    fn from(which: FalseColor) -> Self {
        which.word().to_owned()
    }
}

/// A LUT that a person gave to vswitcher (shading#132).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lut {
    pub id: String,
    /// The name for people.
    pub name: String,
}

impl Lut {
    /// How a field has it.
    pub fn word(&self) -> FalseColor {
        FalseColor::Other(format!("{LUT}{}", self.id))
    }
}

/// Before the id of a LUT in the word of a field.
pub const LUT: &str = "lut:";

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
    /// The own LUTs, in vswitcher's order. One before 1.9.0 has none.
    #[serde(default)]
    pub luts: Vec<Lut>,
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
    /// It has no such view, because it is an older one.
    NoView,
    /// It answers without a layout this release can read.
    Unreadable,
    /// The shading service is switched off.
    ServiceOff,
}

/// All that a page can ask for: the three commands of vswitcher, on the page's own view only.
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

    /// Whether `area` is the whole picture, as in the large window (shading#150). Its source is the
    /// page's, and it is not divided.
    pub fn is_whole(&self, area: &Area) -> bool {
        (area.x, area.y, area.width, area.height) == (0, 0, self.width, self.height)
    }

    /// The upper areas show what the Stream Deck chooses: only their false colour is the page's.
    pub fn is_upper(&self, area: &Area) -> bool {
        !self.is_whole(area)
            && u64::from(area.y) * 2 + u64::from(area.height) <= u64::from(self.height)
    }

    /// Whether the middle of `area` is in the left half.
    pub fn is_left(&self, area: &Area) -> bool {
        u64::from(area.x) * 2 + u64::from(area.width) <= u64::from(self.width)
    }
}

impl ViewState {
    /// What a field can show, in the order of the buttons: the cameras, the program, Grading. One
    /// that is the whole picture can show the preview too.
    pub fn choices(&self) -> Vec<&str> {
        let cameras = self.sources.iter().filter(|s| s.kind == SourceKind::Camera);
        let cameras = cameras.map(|s| s.id.as_str());
        let whole = self.layout.areas.iter().any(|a| self.layout.is_whole(a));
        let preview = whole.then_some(PREVIEW);
        cameras
            .chain([PROGRAM])
            .chain(preview)
            .chain([GRADING])
            .collect()
    }

    /// What a field can be seen through, in the order of the buttons.
    pub fn false_colors(&self) -> Vec<FalseColor> {
        let luts = self.luts.iter().map(Lut::word);
        FalseColor::CHOICES.into_iter().chain(luts).collect()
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
                if self.layout.is_whole(lower(*n)?) {
                    return Err("the large picture is not divided".into());
                }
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
                if !self.false_colors().contains(false_color) {
                    return Err("no such false colour".into());
                }
            }
        }
        Ok(())
    }
}
