//! The venue's settings chosen in the panel (shading#98): one JSON document,
//! `bkshading-settings.json` beside `--layout-file` (else beside `--config`, `--settings-file`
//! overrides; none = memory only). Today it holds the shutter every camera must run.
//!
//! A camera's expected shutter is its OWN `expected_shutter` in the config, else the value stored
//! here (which may be "do not check"), else the config's venue-wide one. [`SettingsStore::apply`]
//! puts it into every view before it is published. No camera is ever written from here.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use bkshading_proto::settings::{
    shutter_or_off, SettingSource, SettingsChanged, SettingsPut, VenueSettings,
};
use bkshading_proto::wire::{shutter_mismatch, Aggregate};
use serde::{Deserialize, Serialize};

use crate::config::ServiceConfig;
use crate::json_file::{self, Found};
use crate::layout::atomic_write;

/// The default settings file name, beside the layout file.
pub const DEFAULT_SETTINGS_FILE: &str = "bkshading-settings.json";

/// Where the settings file goes (`power::service_file_path`).
pub fn settings_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_SETTINGS_FILE)
}

/// The stored document. An absent `expectedShutter` = nothing chosen, the config decides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_shutter: Option<ShutterChoice>,
}

/// A choice made in the panel; `value: null` = do not check.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct ShutterChoice {
    #[serde(deserialize_with = "shutter_or_off")]
    value: Option<i64>,
}

/// The venue's settings and their file. Cheap to clone.
#[derive(Clone, Default)]
pub struct SettingsStore {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    path: Option<PathBuf>,
    /// The config's venue-wide shutter.
    venue: Option<i64>,
    /// Every camera of the config with its own shutter, in the config's order.
    cameras: Vec<(String, Option<i64>)>,
    /// Held across a change and its file write, so two changes never interleave.
    saving: Mutex<()>,
    /// Read under the live channel's lock, so never held while a file is written.
    doc: Mutex<SettingsDoc>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // The document is replaced whole: a poisoned lock still holds a whole one.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl SettingsStore {
    /// The settings at `path` (loaded now) over `config`, or in memory only.
    pub fn open(path: Option<PathBuf>, config: &ServiceConfig) -> Self {
        let (path, doc) = match path {
            Some(p) => match json_file::read::<SettingsDoc>(&p, "settings") {
                Found::Doc(doc) => (Some(p), doc),
                Found::Nothing => (Some(p), SettingsDoc::default()),
                Found::Unreadable => (None, SettingsDoc::default()),
            },
            None => {
                tracing::warn!(
                    "settings: no --config, --layout-file or --settings-file; what is chosen in \
                     the panel lives in memory only and is lost at restart"
                );
                (None, SettingsDoc::default())
            }
        };
        SettingsStore {
            inner: Arc::new(Inner {
                path,
                venue: config.expected_shutter,
                cameras: config
                    .cameras
                    .iter()
                    .map(|c| (c.id.clone(), c.expected_shutter))
                    .collect(),
                saving: Mutex::new(()),
                doc: Mutex::new(doc),
            }),
        }
    }

    fn choice(&self) -> Option<ShutterChoice> {
        lock(&self.inner.doc).expected_shutter
    }

    /// The shutter of every camera without its own.
    fn venue_shutter(&self) -> Option<i64> {
        match self.choice() {
            Some(choice) => choice.value,
            None => self.inner.venue,
        }
    }

    /// The settings as `GET /api/settings` answers them.
    pub fn current(&self) -> VenueSettings {
        let (expected_shutter, source) = match (self.choice(), self.inner.venue) {
            (Some(choice), _) => (choice.value, SettingSource::Panel),
            (None, Some(venue)) => (Some(venue), SettingSource::Config),
            (None, None) => (None, SettingSource::None),
        };
        VenueSettings {
            expected_shutter,
            source,
            own_cameras: self
                .inner
                .cameras
                .iter()
                .filter(|(_, own)| own.is_some())
                .map(|(id, _)| id.clone())
                .collect(),
        }
    }

    /// Each camera of the config with the shutter it is checked against now.
    pub fn expected_shutters(&self) -> Vec<(String, Option<i64>)> {
        let venue = self.venue_shutter();
        self.inner
            .cameras
            .iter()
            .map(|(id, own)| (id.clone(), own.or(venue)))
            .collect()
    }

    /// Stores the panel's choice from `caller`. `Err` = the file write failed, nothing changed.
    pub fn set(&self, put: &SettingsPut, caller: &str) -> std::io::Result<SettingsChanged> {
        let _saving = lock(&self.inner.saving);
        let before = self.current();
        let next = SettingsDoc {
            expected_shutter: Some(ShutterChoice {
                value: put.expected_shutter,
            }),
        };
        if let Some(path) = &self.inner.path {
            serde_json::to_string_pretty(&next)
                .map_err(std::io::Error::from)
                .and_then(|text| atomic_write(path, &text))
                .inspect_err(|e| {
                    tracing::error!(caller, file = %path.display(), error = %e,
                        "settings: write failed, the settings are unchanged");
                })?;
        }
        *lock(&self.inner.doc) = next;
        let settings = self.current();
        tracing::info!(caller, from = ?before.expected_shutter, from_source = ?before.source,
            to = ?settings.expected_shutter, persisted = self.inner.path.is_some(),
            "settings: the venue's expected shutter changed");
        Ok(SettingsChanged {
            settings,
            caller: caller.to_string(),
            previous: before.expected_shutter,
        })
    }

    /// Puts each camera's expected shutter, and whether the camera reads another one, into the
    /// views. A camera this store does not know keeps what its view says.
    pub fn apply(&self, agg: &mut Aggregate) {
        let venue = self.venue_shutter();
        for view in &mut agg.cameras {
            let Some((_, own)) = self.inner.cameras.iter().find(|(id, _)| *id == view.id) else {
                continue;
            };
            view.expected_shutter = own.or(venue);
            let read = view.state.as_ref().and_then(|s| s.params.shutter);
            view.shutter_mismatch = shutter_mismatch(view.expected_shutter, read);
        }
    }

    /// Every check problem `/api/status` lists: a check switched off in the panel stays as visible
    /// as one the config never armed (shading#47).
    pub fn check_problems(&self, config: &ServiceConfig) -> Vec<String> {
        let Some(choice) = self.choice() else {
            return config.check_problems();
        };
        let mut problems: Vec<String> = config
            .cameras
            .iter()
            .filter(|c| c.expected_shutter.or(choice.value).is_none())
            .map(|c| format!("shutter check off for {}: switched off in the panel", c.id))
            .collect();
        problems.extend(config.lut_check_problems());
        problems
    }
}
