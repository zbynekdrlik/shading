//! What the grader keeps over a restart (shading#90): `bkshading-grade.json` beside the presets,
//! with the venue's own looks and, per camera, the mode, the look, its strength, the last
//! known values and the log.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use bkshading_proto::grade::{
    GradeChange, GradeEvent, GradeLogLine, GradeMode, GradeRefusal, LookView, FILM_WARM, MAX_LOOKS,
};
use serde::{Deserialize, Serialize};

use super::look::{builtin, valid_name, Look};
use super::values::{same, Known, Values, GAMMA_LUMA, SATURATION};
use crate::json_file::{read, Found};
use crate::layout::atomic_write;

/// The default file name, beside the layout file.
pub const DEFAULT_GRADE_FILE: &str = "bkshading-grade.json";
/// The log lines kept per camera.
pub const LOG_LINES: usize = 30;

/// Where the file goes (`power::service_file_path`).
pub fn grade_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_GRADE_FILE)
}

/// The exposure ride of a camera (shading#130).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RideSet {
    /// The wheel when it was switched on; `None` = not seen yet.
    pub rest: Option<f64>,
    /// By a hand on the wheel.
    pub stopped: bool,
}

/// One camera's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraGrade {
    pub mode: GradeMode,
    pub look: String,
    pub strength: u8,
    pub known: Known,
    /// The saturation somebody set by hand: the grader sets no more until another one, or until a
    /// look is chosen or saved (shading#129).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f64>,
    /// The exposure ride, which works only in `auto`; `None` = off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ride: Option<RideSet>,
    /// The way back of the last applied proposal.
    pub undo: Vec<GradeChange>,
    pub log: Vec<GradeLogLine>,
}

impl Default for CameraGrade {
    fn default() -> Self {
        CameraGrade {
            mode: GradeMode::Off,
            look: FILM_WARM.into(),
            strength: 100,
            known: Known::default(),
            saturation: None,
            ride: None,
            undo: Vec::new(),
            log: Vec::new(),
        }
    }
}

impl CameraGrade {
    /// Whether automatic may write now.
    pub fn runs(&self) -> bool {
        self.mode == GradeMode::Auto
    }

    /// Takes over what the camera reports and gives what somebody else changed. `by_hand` = a
    /// saturation that the grader did not set is a hand's; else the camera itself came to it.
    pub fn takes(&mut self, reported: &Values, by_hand: bool) -> Vec<GradeChange> {
        let learning = self.known.learning();
        let before = self.known.now.get(SATURATION);
        let foreign = self.known.foreign(reported);
        let now = reported.get(SATURATION);
        let turned = if learning {
            // Nothing counts as a hand's then, but only a hand can have turned it, or set more than
            // the last one did.
            let other = |v: &f64| before.is_some_and(|b| !same(SATURATION, b, *v));
            let more = |v: &f64| self.saturation.is_some_and(|most| *v > most);
            now.filter(|v| other(v) || more(v))
        } else {
            now.filter(|_| foreign.iter().any(|c| c.key == SATURATION))
        };
        self.saturation = turned.filter(|_| by_hand).or(self.saturation);
        foreign
    }

    pub fn note(
        &mut self,
        at_ms: u64,
        event: GradeEvent,
        on_air: Option<bool>,
        changes: Vec<GradeChange>,
    ) {
        self.log.push(GradeLogLine {
            at_ms,
            event,
            on_air,
            changes,
        });
        let old = self.log.len().saturating_sub(LOG_LINES);
        self.log.drain(..old);
    }
}

/// The document.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradeDoc {
    pub looks: Vec<Look>,
    pub cameras: BTreeMap<String, CameraGrade>,
    /// After a change of scene the automatic looks at the colours once by itself (shading#136).
    #[serde(rename = "sceneLook")]
    pub scene_look: bool,
}

impl GradeDoc {
    pub fn look(&self, name: &str) -> Option<Look> {
        let own = self.looks.iter().find(|l| l.name == name).cloned();
        own.or_else(|| builtin().into_iter().find(|l| l.name == name))
    }

    pub fn looks(&self) -> Vec<LookView> {
        let mut all: Vec<LookView> = builtin().iter().map(Look::view).collect();
        all.extend(self.looks.iter().map(Look::view));
        all
    }

    /// Adds `look`, or replaces the one of its name.
    pub fn save_look(&mut self, look: Look) -> Result<(), GradeRefusal> {
        let name = valid_name(&look.name).ok_or(GradeRefusal::InvalidName)?;
        let look = Look { name, ..look };
        match self.looks.iter().position(|l| l.name == look.name) {
            Some(at) => self.looks[at] = look,
            None if self.looks.len() >= MAX_LOOKS => return Err(GradeRefusal::Full),
            None => self.looks.push(look),
        }
        Ok(())
    }

    /// Removes a look; camera `from`, where it was pressed, goes over to the default one. Another
    /// graded camera must not change its picture for that, so the look stays while one uses it.
    pub fn delete_look(&mut self, name: &str, from: &str) -> Result<(), GradeRefusal> {
        let at = self.looks.iter().position(|l| l.name == name);
        let at = at.ok_or(GradeRefusal::UnknownLook)?;
        let uses = |c: &CameraGrade| c.look == name;
        if self
            .cameras
            .iter()
            .any(|(id, c)| id != from && uses(c) && c.mode != GradeMode::Off)
        {
            return Err(GradeRefusal::InUse);
        }
        for c in self.cameras.values_mut().filter(|c| uses(c)) {
            c.look = FILM_WARM.into();
            c.saturation = None;
        }
        self.looks.remove(at);
        Ok(())
    }
}

/// The document and its file. Cheap to clone.
#[derive(Clone, Default)]
pub struct GradeStore {
    path: Option<PathBuf>,
    doc: Arc<Mutex<GradeDoc>>,
    /// Held across a file write, so a later document never loses to an earlier one.
    file: Arc<Mutex<()>>,
}

impl GradeStore {
    /// A store over `path` (loaded now), or in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            tracing::warn!(
                "grader: no --config, --layout-file or --grade-file; its settings live in memory \
                 only and are lost at restart"
            );
            return Self::default();
        };
        let (path, mut doc) = match read::<GradeDoc>(&path, "grader") {
            Found::Doc(doc) => (Some(path), doc),
            Found::Nothing => (Some(path), GradeDoc::default()),
            Found::Unreadable => (None, GradeDoc::default()),
        };
        // The ride does not save its single steps: they must not look like a hand's.
        for c in doc.cameras.values_mut().filter(|c| c.ride.is_some()) {
            c.known.forget(&[GAMMA_LUMA, SATURATION]);
        }
        for (camera, c) in doc.cameras.iter().filter(|(_, c)| c.mode != GradeMode::Off) {
            tracing::info!(%camera, mode = ?c.mode, look = %c.look, strength = c.strength,
                "grader: goes on after the start");
        }
        GradeStore {
            path,
            doc: Arc::new(Mutex::new(doc)),
            file: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, GradeDoc> {
        self.doc.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn doc(&self) -> GradeDoc {
        self.lock().clone()
    }

    pub fn camera(&self, id: &str) -> CameraGrade {
        self.lock().cameras.get(id).cloned().unwrap_or_default()
    }

    /// The exposure ride of `id` when it is on and may work.
    pub fn ride(&self, id: &str) -> Option<RideSet> {
        self.lock().cameras.get(id).filter(|c| c.runs())?.ride
    }

    pub fn look(&self, name: &str) -> Option<Look> {
        self.lock().look(name)
    }

    pub fn scene_look(&self) -> bool {
        self.lock().scene_look
    }

    /// Off in memory, when the file cannot be written.
    pub(super) fn no_scene_look(&self) {
        self.lock().scene_look = false;
    }

    /// Changes one camera in memory; [`Self::save`] writes the file.
    pub fn update<T>(&self, id: &str, f: impl FnOnce(&mut CameraGrade) -> T) -> T {
        f(self.lock().cameras.entry(id.to_string()).or_default())
    }

    /// Changes the document and writes it; when either fails nothing changed.
    pub fn change<T>(
        &self,
        f: impl FnOnce(&mut GradeDoc) -> Result<T, GradeRefusal>,
    ) -> Result<T, GradeRefusal> {
        let _file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let mut doc = self.lock();
        let mut next = doc.clone();
        let out = f(&mut next)?;
        self.write(&next).map_err(|_| GradeRefusal::Write)?;
        *doc = next;
        Ok(out)
    }

    /// Writes the present document.
    pub fn save(&self) -> Result<(), String> {
        let _file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let doc = self.doc();
        self.write(&doc)
    }

    fn write(&self, doc: &GradeDoc) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        serde_json::to_string_pretty(doc)
            .map_err(|e| e.to_string())
            .and_then(|text| atomic_write(path, &text).map_err(|e| e.to_string()))
            .inspect_err(
                |e| tracing::error!(file = %path.display(), error = %e, "grader: write failed"),
            )
    }
}
