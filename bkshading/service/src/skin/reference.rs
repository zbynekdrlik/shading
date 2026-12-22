//! The venue's skin reference (shading#85): `bkshading-skin.json` beside the presets, shared by
//! every panel of the venue. The file holds one [`SkinReference`], or `null` after a removal.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use bkshading_proto::skin::SkinReference;

use crate::json_file::{read, Found};
use crate::layout::atomic_write;

/// The default file name, beside the layout file.
pub const DEFAULT_SKIN_FILE: &str = "bkshading-skin.json";

/// Where the file goes (`power::service_file_path`).
pub fn skin_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_SKIN_FILE)
}

/// The reference and its file. Cheap to clone.
#[derive(Clone, Default)]
pub struct ReferenceStore {
    path: Option<PathBuf>,
    now: Arc<Mutex<Option<SkinReference>>>,
}

impl ReferenceStore {
    /// A store over `path` (loaded now), or in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            tracing::warn!(
                "skin reference: no --config, --layout-file or --skin-file; it lives in memory \
                 only and is lost at restart"
            );
            return Self::default();
        };
        let (path, now) = match read::<Option<SkinReference>>(&path, "skin reference") {
            Found::Doc(doc) => (Some(path), doc),
            Found::Nothing => (Some(path), None),
            Found::Unreadable => (None, None),
        };
        ReferenceStore {
            path,
            now: Arc::new(Mutex::new(now)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<SkinReference>> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Option<SkinReference> {
        self.lock().clone()
    }

    /// Stores `next` (`None` removes the reference); `Err` when the file write failed, and then
    /// nothing changed.
    pub fn set(&self, next: Option<SkinReference>, peer: &str) -> Result<(), String> {
        // Held across the write, so two saves never interleave.
        let mut now = self.lock();
        if let Some(path) = &self.path {
            let written = serde_json::to_string_pretty(&next)
                .map_err(|e| e.to_string())
                .and_then(|text| atomic_write(path, &text).map_err(|e| e.to_string()));
            if let Err(e) = written {
                tracing::error!(peer, file = %path.display(), error = %e,
                    "skin reference: write failed, the stored one is unchanged");
                return Err(e);
            }
        }
        tracing::info!(peer, reference = ?next, "skin reference: set");
        *now = next;
        Ok(())
    }
}
