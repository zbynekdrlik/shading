//! The scene of an event (shading#136): what Companion's custom variable `scena` says and what kind
//! of scene that is. [`SCENES`] is the one list of the known words. And the stage lights, as
//! BlinderKitten's read-only interface tells them (zbynekdrlik/blinderkitten#45): [`Lights`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What happens on the stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SceneKind {
    /// People sing.
    Singing,
    /// One person speaks.
    Speech,
    Film,
    Collection,
    /// Before the event: a countdown.
    Pause,
    /// Another one, a word that is not in [`SCENES`], or a kind this reader does not know.
    #[serde(other)]
    Other,
}

/// The words Companion's scene keys write, each with its kind.
pub const SCENES: &[(&str, SceneKind)] = &[
    ("ytfast", SceneKind::Other),
    ("5min", SceneKind::Pause),
    ("1min", SceneKind::Pause),
    ("uvitanie", SceneKind::Speech),
    ("chvaly", SceneKind::Singing),
    ("modlitba", SceneKind::Speech),
    ("evanjelium", SceneKind::Speech),
    ("oznamy", SceneKind::Speech),
    ("zbierka", SceneKind::Collection),
    ("kosik", SceneKind::Collection),
    ("svedectvo", SceneKind::Speech),
    ("trailer", SceneKind::Film),
    ("kazen", SceneKind::Speech),
    ("host", SceneKind::Speech),
    ("ytslow", SceneKind::Other),
    ("default", SceneKind::Other),
    ("party", SceneKind::Other),
    ("tyzden", SceneKind::Other),
    ("cg-manual", SceneKind::Other),
];

/// The letters kept of a word: a wrong address can answer with a whole page.
pub const LONGEST_WORD: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    /// As Companion says it; empty = no scene was pressed yet.
    pub word: String,
    pub kind: SceneKind,
}

impl Scene {
    /// From Companion's answer.
    pub fn of(said: &str) -> Self {
        let word: String = said.trim().chars().take(LONGEST_WORD).collect();
        let known = SCENES.iter().find(|s| s.0 == word);
        let kind = known.map_or(SceneKind::Other, |s| s.1);
        Scene { word, kind }
    }
}

/// From here on a light counts as lit.
pub const LIT: f64 = 0.05;
/// A change of the strength from here on is a clear one.
const STRENGTH_MOVED: f64 = 0.1;
/// So is one of a part of the colour, or of the kelvin.
const COLOUR_MOVED: f64 = 0.25;
const KELVIN_MOVED: u32 = 300;

/// One zone of the stage lights: what the lighting desk sends, not what falls on a face.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoneLight {
    /// 0 to 1, the mean of the last 2 s.
    pub strength: f64,
    /// Red, green and blue, 0 to 1, the brightest one 1. `None` = a white light, one that is
    /// dark at this moment, or not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<[f64; 3]>,
    /// Of a white light that tells it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kelvin: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flashing: bool,
}

/// `value` with two decimals when it is a number from 0 to 1.
fn part(value: &Value) -> Option<f64> {
    let value = (value.as_f64()? * 100.0).round() / 100.0;
    (0.0..=1.0).contains(&value).then_some(value)
}

impl ZoneLight {
    /// From one zone of the interface; `None` = not known.
    fn of(zone: &Value) -> Option<Self> {
        if zone["live"] != true {
            return None;
        }
        let colour = zone["colour"].as_array().and_then(|c| match c.as_slice() {
            [r, g, b] => Some([part(r)?, part(g)?, part(b)?]),
            _ => None,
        });
        let kelvin = zone["kelvin"].as_f64();
        let kelvin = kelvin.filter(|k| (1_000.0..=20_000.0).contains(k));
        Some(ZoneLight {
            strength: part(&zone["strength_avg"])?,
            colour,
            kelvin: kelvin.map(|k| (k / 10.0).round() as u32 * 10),
            flashing: zone["flashing"] == true,
        })
    }

    pub fn is_lit(&self) -> bool {
        self.strength >= LIT
    }

    /// Whether `other`, a later one, is clearly another light. The colour of one that is off is nothing to see.
    fn differs(&self, other: &Self) -> bool {
        let moved = |a: f64, b: f64, by: f64| (a - b).abs() > by - 0.001;
        if self.is_lit() != other.is_lit() || moved(self.strength, other.strength, STRENGTH_MOVED) {
            return true;
        }
        if !self.is_lit() {
            return false;
        }
        let colour = match (self.colour, other.colour) {
            (Some(a), Some(b)) => a.iter().zip(b).any(|(a, b)| moved(*a, b, COLOUR_MOVED)),
            // White now, not only dark at this moment.
            (Some(_), None) => other.kelvin.is_some(),
            (None, colour) => colour.is_some(),
        };
        let white = self.kelvin.zip(other.kelvin);
        colour || white.is_some_and(|(a, b)| a.abs_diff(b) >= KELVIN_MOVED)
    }
}

/// The stage lights by zone. One that is not known is absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Lights {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pastor: Option<ZoneLight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worship: Option<ZoneLight>,
    /// On the people from behind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backlight: Option<ZoneLight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_bars: Option<ZoneLight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_pars: Option<ZoneLight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beams: Option<ZoneLight>,
}

impl Lights {
    /// From the interface's answer. Whatever has another shape than expected is not known. Each zone says
    /// itself whether it is live; the answer's own `live` is false as soon as one of them is not.
    pub fn of(answer: &Value) -> Self {
        let zone = |name: &str| ZoneLight::of(&answer["zones"][name]);
        Lights {
            pastor: zone("pastor"),
            worship: zone("worship"),
            backlight: zone("backlight"),
            background_bars: zone("background_bars"),
            background_pars: zone("background_pars"),
            beams: zone("beams"),
        }
    }

    /// Whether anything is known of them.
    pub fn known(&self) -> bool {
        *self != Self::default()
    }

    fn zones(&self) -> [&Option<ZoneLight>; 6] {
        [
            &self.pastor,
            &self.worship,
            &self.backlight,
            &self.background_bars,
            &self.background_pars,
            &self.beams,
        ]
    }

    /// Whether a zone is clearly another one in `other`, the later ones, or known in only one of the two.
    pub fn differs(&self, other: &Self) -> bool {
        let mut zones = self.zones().into_iter().zip(other.zones());
        zones.any(|pair| match pair {
            (Some(a), Some(b)) => a.differs(b),
            (a, b) => a.is_some() != b.is_some(),
        })
    }
}

/// `venue` in `GET /api/grade`, only at a venue whose scene is asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VenueView {
    /// `None` = Companion does not answer.
    pub scene: Option<Scene>,
    /// Whether it counts as live: the last answer, and live before the first one and while the service is
    /// off. The colours stay locked for some minutes longer. `None` = the service does not ask for it.
    pub live: Option<bool>,
    /// `None` = the service does not ask for them, empty = they are not known. They decide nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lights: Option<Lights>,
}
