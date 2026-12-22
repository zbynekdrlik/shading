//! What the chart leaves over a restart (shading#86): `bkshading-chart.json` beside the presets,
//! with the reference camera's reading and, per camera, its match and the way back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use bkshading_proto::chart::ChartError;
use bkshading_proto::grade::GradeChange;
use serde::{Deserialize, Serialize};

use super::read::Reading;
use crate::grade::look::Offset;
use crate::grade::values::Values;
use crate::json_file::{read, Found};
use crate::layout::atomic_write;

/// The default file name, beside the layout file.
pub const DEFAULT_CHART_FILE: &str = "bkshading-chart.json";

/// Where the file goes (`power::service_file_path`).
pub fn chart_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_CHART_FILE)
}

/// The reading every other camera is matched to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub camera: String,
    pub taken_ms: u64,
    pub reading: Reading,
    /// What the camera was set to.
    pub values: Values,
}

/// A camera made to show the same as the reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub reference: String,
    pub saved_ms: u64,
    pub expected: ChartError,
    pub offset: Offset,
}

/// What the last press of "apply" replaced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Before {
    /// Back to the values from before it.
    pub changes: Vec<GradeChange>,
    pub matched: Option<Match>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraChart {
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub matched: Option<Match>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Before>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartDoc {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Reference>,
    pub cameras: BTreeMap<String, CameraChart>,
}

impl ChartDoc {
    /// `reference` replaces the old one. Another camera makes the other matches void: they say how
    /// far each camera is from the old one.
    pub fn set_reference(&mut self, reference: Reference) {
        self.reference = Some(reference);
        self.drop_void();
    }

    /// Forgets camera `id`'s match, or every one when it is the reference. The way back stays: it
    /// is about the camera's values.
    pub fn forget(&mut self, id: &str) {
        if self.reference.as_ref().is_some_and(|r| r.camera == id) {
            self.reference = None;
        }
        if let Some(c) = self.cameras.get_mut(id) {
            c.matched = None;
            if let Some(b) = &mut c.before {
                b.matched = None;
            }
        }
        self.drop_void();
    }

    /// Drops the matches to a reference that is none any more.
    pub fn drop_void(&mut self) {
        let of = self.reference.as_ref().map(|r| r.camera.clone());
        let void = |m: &Option<Match>| m.as_ref().map(|m| &m.reference) != of.as_ref();
        for (id, c) in &mut self.cameras {
            if void(&c.matched) || Some(id) == of.as_ref() {
                c.matched = None;
            }
            if let Some(b) = c.before.as_mut().filter(|b| void(&b.matched)) {
                b.matched = None;
            }
            // Nothing was written and there is no match to take back.
            let empty = |b: &Before| b.changes.is_empty() && b.matched.is_none();
            if c.matched.is_none() && c.before.as_ref().is_some_and(empty) {
                c.before = None;
            }
        }
        self.cameras
            .retain(|_, c| c.matched.is_some() || c.before.is_some());
    }
}

/// The document and its file. Cheap to clone.
#[derive(Clone, Default)]
pub struct ChartStore {
    path: Option<PathBuf>,
    doc: Arc<Mutex<ChartDoc>>,
    /// Held across a file write, so a later document never loses to an earlier one.
    file: Arc<Mutex<()>>,
}

impl ChartStore {
    /// A store over `path` (loaded now), or in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            tracing::warn!(
                "chart: no --config, --layout-file or --chart-file; the match of the cameras lives \
                 in memory only and is lost at restart"
            );
            return Self::default();
        };
        let (path, doc) = match read::<ChartDoc>(&path, "chart") {
            Found::Doc(doc) => (Some(path), doc),
            Found::Nothing => (Some(path), ChartDoc::default()),
            Found::Unreadable => (None, ChartDoc::default()),
        };
        ChartStore {
            path,
            doc: Arc::new(Mutex::new(doc)),
            file: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ChartDoc> {
        self.doc.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn doc(&self) -> ChartDoc {
        self.lock().clone()
    }

    pub fn camera(&self, id: &str) -> CameraChart {
        self.lock().cameras.get(id).cloned().unwrap_or_default()
    }

    /// What camera `id` needs beside a look.
    pub fn offset(&self, id: &str) -> Option<Offset> {
        let doc = self.lock();
        let matched = doc.cameras.get(id)?.matched.as_ref()?;
        Some(matched.offset.clone())
    }

    /// Changes the document in memory and writes it. When the file cannot be written the change
    /// still counts until the next start: it says what the camera already has.
    pub fn change(&self, f: impl FnOnce(&mut ChartDoc)) -> Result<(), String> {
        let _file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        let doc = {
            let mut doc = self.lock();
            f(&mut doc);
            doc.clone()
        };
        let Some(path) = &self.path else {
            return Ok(());
        };
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())
            .and_then(|text| atomic_write(path, &text).map_err(|e| e.to_string()))
            .inspect_err(
                |e| tracing::error!(file = %path.display(), error = %e, "chart: write failed"),
            )
    }
}
