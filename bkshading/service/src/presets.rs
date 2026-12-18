//! The venue's shading presets (shading#69), stored by the service: one JSON document per venue,
//! `bkshading-presets.json` beside `--layout-file` (else beside `--config`, `--presets-file`
//! overrides; none = memory only, logged loudly at start), shared by every panel of the venue.
//! Writes are atomic (`layout::atomic_write`); a broken file is moved aside to `<file>.bad` and
//! the venue starts with no presets, never without a panel. The rules are `bkshading_proto::preset`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bkshading_proto::preset::PresetValues;
use bkshading_proto::preset::{apply_delete, apply_save, Preset, PresetList, PresetRefusal};
use std::collections::BTreeMap;

use crate::layout::atomic_write;

/// The default presets file name, beside the layout file.
pub const DEFAULT_PRESETS_FILE: &str = "bkshading-presets.json";

/// WARN lines one client's refused recalls may write per minute (the endpoint is unauthenticated
/// on the venue LAN).
pub const REFUSAL_LINES_PER_WINDOW: usize = 10;

/// Where the presets file goes (`power::service_file_path`: explicit, else beside the layout
/// file, else beside the config).
pub fn presets_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_PRESETS_FILE)
}

/// Why a save or delete did not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetError {
    Refused(PresetRefusal),
    /// The file write failed; the stored presets are unchanged.
    Write(String),
}

/// What [`load`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    List(PresetList),
    /// The file is there but cannot be read: it must not be overwritten.
    Unreadable,
}

/// Reads the presets at `path`: no file = none; a file that is not a presets document is moved to
/// `<file>.bad` (ERROR) and the venue starts with none; an unreadable file is [`Loaded::Unreadable`].
pub fn load(path: &Path) -> Loaded {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(file = %path.display(), "presets: no file yet, no presets");
            return Loaded::List(PresetList::default());
        }
        Err(e) => {
            tracing::error!(file = %path.display(), error = %e,
                "presets: file not readable; saves kept in memory only so the file is never \
                 overwritten (fix its permissions and restart)");
            return Loaded::Unreadable;
        }
    };
    match serde_json::from_slice::<PresetList>(&bytes) {
        Ok(list) => {
            tracing::info!(file = %path.display(), presets = list.presets.len(), "presets: loaded");
            Loaded::List(list)
        }
        Err(e) => {
            let mut bad = path.as_os_str().to_owned();
            bad.push(".bad");
            let moved = std::fs::rename(path, &bad);
            tracing::error!(file = %path.display(), error = %e,
                moved_to = %PathBuf::from(&bad).display(), moved_ok = moved.is_ok(),
                "presets: file is not a presets document, moved aside; no presets");
            Loaded::List(PresetList::default())
        }
    }
}

/// The venue's presets and their file. Cheap to clone.
#[derive(Clone)]
pub struct PresetStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: Option<PathBuf>,
    /// WARN lines a client's refused recalls may write per minute.
    budget: crate::client_budget::ClientBudget,
    /// Held across the change and the file write, so two saves never interleave.
    list: Mutex<PresetList>,
}

impl PresetStore {
    /// A store over `path` (loaded now), or in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let (path, list) = match path {
            Some(p) => match load(&p) {
                Loaded::List(l) => (Some(p), l),
                Loaded::Unreadable => (None, PresetList::default()),
            },
            None => {
                tracing::warn!(
                    "presets: no --config, --layout-file or --presets-file; presets live in \
                     memory only and are lost at restart"
                );
                (None, PresetList::default())
            }
        };
        Self::with_list(path, list)
    }

    /// A store holding `list` (tests).
    pub fn with_list(path: Option<PathBuf>, list: PresetList) -> Self {
        PresetStore {
            inner: Arc::new(Inner {
                path,
                budget: crate::client_budget::ClientBudget::new(
                    "presets",
                    REFUSAL_LINES_PER_WINDOW,
                ),
                list: Mutex::new(list),
            }),
        }
    }

    /// The refusal-line budget per client.
    pub fn budget(&self) -> &crate::client_budget::ClientBudget {
        &self.inner.budget
    }

    /// The file, if any.
    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PresetList> {
        // The list is replaced whole, never edited in place: a poisoned lock still holds a whole one.
        self.inner.list.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every preset.
    pub fn list(&self) -> PresetList {
        self.lock().clone()
    }

    /// The preset `name`.
    pub fn get(&self, name: &str) -> Option<Preset> {
        self.lock().find(name.trim()).cloned()
    }

    fn write(&self, next: &PresetList, peer: &str, what: &str) -> Result<(), PresetError> {
        let Some(path) = &self.inner.path else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(next).map_err(|e| {
            tracing::error!(peer, error = %e, "presets: serialize failed");
            PresetError::Write(e.to_string())
        })?;
        atomic_write(path, &text).map_err(|e| {
            tracing::error!(peer, file = %path.display(), error = %e,
                "presets: {what}: write failed, the stored presets are unchanged");
            PresetError::Write(e.to_string())
        })
    }

    /// Saves `cameras` as `name` from `peer` at `now_ms`: the stored preset and whether it
    /// replaced one of the same name.
    pub fn save(
        &self,
        name: &str,
        cameras: BTreeMap<String, PresetValues>,
        peer: &str,
        now_ms: u64,
    ) -> Result<(Preset, bool), PresetError> {
        let mut list = self.lock();
        let (next, overwritten) = apply_save(&list, name, cameras, now_ms).map_err(|r| {
            tracing::warn!(peer, name, refusal = r.text(), "presets: save refused");
            PresetError::Refused(r)
        })?;
        self.write(&next, peer, "save")?;
        let saved = next
            .presets
            .iter()
            .find(|p| p.name == name.trim())
            .cloned()
            .unwrap_or_default();
        tracing::info!(peer, name = %saved.name, overwritten,
            cameras = ?saved.cameras.keys().collect::<Vec<_>>(),
            values = %serde_json::to_string(&saved.cameras).unwrap_or_default(),
            "presets: saved");
        *list = next;
        Ok((saved, overwritten))
    }

    /// Deletes `name` from `peer`.
    pub fn delete(&self, name: &str, peer: &str) -> Result<(), PresetError> {
        let mut list = self.lock();
        let next = apply_delete(&list, name).map_err(|r| {
            tracing::warn!(peer, name, refusal = r.text(), "presets: delete refused");
            PresetError::Refused(r)
        })?;
        self.write(&next, peer, "delete")?;
        tracing::info!(peer, name, "presets: deleted");
        *list = next;
        Ok(())
    }
}
