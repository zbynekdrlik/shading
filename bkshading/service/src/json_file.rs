//! Reading one of the service's own JSON documents (the layout, presets, the skin reference): a broken file is
//! moved aside to `<file>.bad`, an unreadable one is never overwritten. Written with
//! [`crate::layout::atomic_write`].

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// What [`read`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum Found<T> {
    /// No file yet, or a broken one, moved aside.
    Nothing,
    Doc(T),
    /// The file is there but cannot be read: it must not be overwritten.
    Unreadable,
}

/// Reads the document at `path`; `what` names it in the log.
pub fn read<T: DeserializeOwned>(path: &Path, what: &str) -> Found<T> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(file = %path.display(), "{what}: no file yet");
            return Found::Nothing;
        }
        Err(e) => {
            tracing::error!(file = %path.display(), error = %e,
                "{what}: file not readable; kept in memory only so the file is never \
                 overwritten (fix its permissions and restart)");
            return Found::Unreadable;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(doc) => {
            tracing::info!(file = %path.display(), "{what}: read");
            Found::Doc(doc)
        }
        Err(e) => {
            let mut bad = path.as_os_str().to_owned();
            bad.push(".bad");
            let moved = std::fs::rename(path, &bad);
            tracing::error!(file = %path.display(), error = %e,
                moved_to = %PathBuf::from(&bad).display(), moved_ok = moved.is_ok(),
                "{what}: file is not such a document, moved aside; starting without it");
            Found::Nothing
        }
    }
}
