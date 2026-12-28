//! The scene of an event (shading#136): what Companion's custom variable `scena` says and what kind
//! of scene that is. [`SCENES`] is the one list of the known words.

use serde::{Deserialize, Serialize};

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

/// `venue` in `GET /api/grade`, only at a venue whose scene is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VenueView {
    /// `None` = Companion does not answer.
    pub scene: Option<Scene>,
    /// What the lock of the colours counts: the last answer, and live before the first one and while the
    /// service is off. `None` = the service does not ask for it.
    pub live: Option<bool>,
}
