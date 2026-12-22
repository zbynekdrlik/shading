//! Recording on the cameras' cards (shading#87): what the panel asked for, and what that means for
//! what each camera says about itself.
//!
//! [`RecordBook`] holds, per camera, whether it was asked to record and since when it does. It is
//! kept in a file, so a restarted service still knows that a camera should be recording. Nothing
//! here ever sends a start or a stop on its own; the presses are [`run`]'s.
//!
//! The book is applied to every view under the live channel's lock, like the tally
//! ([`crate::aggregator::Aggregator::publish_snapshot`]); its file is written outside of it.

pub mod run;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::bluetooth::RelayTransport;
use bkshading_proto::record::{
    RecordAlarm, RecordOutcome, RecordPress, RecordView, RecordWord, RecordingState,
};
use bkshading_proto::wire::{Aggregate, CameraView};
use serde::{Deserialize, Serialize};

use crate::json_file::{self, Found};
use crate::layout::atomic_write;
use crate::preview::store::wall_clock_ms;

/// The file's name, beside the layout file (or the config).
pub const DEFAULT_RECORD_FILE: &str = "bkshading-record.json";

/// How long a camera that should record may say nothing before it is an alarm: one lost poll of
/// its relay (every 2 s, 1.5 s timeout) is none.
pub const SILENCE_GRACE: Duration = Duration::from_secs(6);

/// The moment of a look at the cameras.
#[derive(Debug, Clone, Copy)]
pub struct Moment {
    /// For the running time, which outlives a restart.
    pub wall_ms: u64,
    /// For a silence, which a step of the clock must not lengthen.
    pub mono: Instant,
}

impl Moment {
    pub fn now() -> Self {
        Moment {
            wall_ms: wall_clock_ms(),
            mono: Instant::now(),
        }
    }
}

pub fn record_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_RECORD_FILE)
}

/// What the file keeps of one camera.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Kept {
    /// The last press asked it to record.
    pub wanted: bool,
    /// Since when it records (wall clock); kept while it says nothing.
    pub since_ms: Option<u64>,
    /// It recorded already when it was seen first.
    pub at_least: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Doc {
    cameras: BTreeMap<String, Kept>,
}

/// What the running service knows beside it.
#[derive(Debug, Clone, Default)]
struct Seen {
    working: Option<RecordPress>,
    word: Option<RecordWord>,
    silent_since: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    doc: Doc,
    seen: HashMap<String, Seen>,
    unsaved: bool,
    /// The last write failed (logged once until one works).
    unwritable: bool,
}

pub struct RecordBook {
    /// A leaf lock: never held across IO.
    inner: Mutex<Inner>,
    path: Option<PathBuf>,
    /// Held over a write of the file, so an older text never lands on a newer one.
    file: Mutex<()>,
    /// One press at a time per camera, and what came of the last one.
    turns: Mutex<HashMap<String, Turn>>,
}

type Turn = Arc<tokio::sync::Mutex<Option<(RecordPress, RecordOutcome)>>>;

impl Default for RecordBook {
    fn default() -> Self {
        Self::open(None)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whose views are what the camera says now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learn<'a> {
    Nobody,
    One(&'a str),
    All,
}

/// The camera's own word, as a change of what is known about it.
fn note(kept: &mut Kept, seen: &mut Seen, says: Option<&RecordingState>, now: Moment) {
    match says.map(|r| r.state) {
        None => {
            seen.silent_since.get_or_insert(now.mono);
            if seen.word == Some(RecordWord::Idle) {
                // When it records after this, nobody saw it begin.
                seen.word = None;
            }
            return;
        }
        Some(RecordWord::Idle) => (kept.since_ms, kept.at_least) = (None, false),
        Some(RecordWord::Recording) if kept.since_ms.is_none() => {
            kept.since_ms = Some(now.wall_ms);
            // Seen idle just before, or started from here ([`RecordBook::finish`]): its beginning.
            kept.at_least = seen.word != Some(RecordWord::Idle);
        }
        Some(RecordWord::Recording) => {}
    }
    seen.word = says.map(|r| r.state);
    seen.silent_since = None;
}

/// What the panel shows of one camera.
fn view(kept: &Kept, seen: &Seen, says: Option<&RecordingState>, now: Moment) -> RecordView {
    let recording = says.is_some_and(RecordingState::is_recording);
    let alarm = match says {
        // The press under way is not judged yet.
        _ if seen.working.is_some() => None,
        Some(r) if recording => r
            .card
            .as_ref()
            .is_some_and(|c| c.is_low())
            .then_some(RecordAlarm::CardLow),
        Some(r) if kept.wanted => Some(match &r.card {
            _ if r.no_card => RecordAlarm::NoCard,
            Some(c) if c.is_full() => RecordAlarm::CardFull,
            _ => RecordAlarm::NotRecording,
        }),
        Some(_) => None,
        None => {
            let expected = kept.wanted || kept.since_ms.is_some();
            let silent = seen
                .silent_since
                .map_or(Duration::ZERO, |since| now.mono.duration_since(since));
            (expected && silent >= SILENCE_GRACE).then_some(RecordAlarm::Silent)
        }
    };
    RecordView {
        wanted: kept.wanted,
        expected: kept.wanted || kept.since_ms.is_some(),
        working: seen.working,
        elapsed_seconds: kept
            .since_ms
            .filter(|_| recording)
            .map(|since| now.wall_ms.saturating_sub(since) / 1000),
        at_least: recording && kept.at_least,
        alarm,
    }
}

fn on_bluetooth(cam: &CameraView) -> bool {
    let ble = cam.state.as_ref().and_then(|s| s.bluetooth.as_ref());
    ble.is_some_and(|b| b.transport == RelayTransport::Ble)
}

impl RecordBook {
    /// The book from `path`; `None`, or a file that cannot be read = in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let (path, doc) = match path {
            Some(p) => match json_file::read::<Doc>(&p, "recording") {
                Found::Doc(doc) => (Some(p), doc),
                Found::Nothing => (Some(p), Doc::default()),
                Found::Unreadable => (None, Doc::default()),
            },
            None => (None, Doc::default()),
        };
        for (id, kept) in &doc.cameras {
            if kept.wanted || kept.since_ms.is_some() {
                tracing::info!(id, ?kept, "recording: known from before the restart");
            }
        }
        RecordBook {
            inner: Mutex::new(Inner {
                doc,
                ..Inner::default()
            }),
            path,
            file: Mutex::new(()),
            turns: Mutex::default(),
        }
    }

    pub fn kept(&self, id: &str) -> Kept {
        let inner = lock(&self.inner);
        inner.doc.cameras.get(id).cloned().unwrap_or_default()
    }

    /// Whether `id` should record, or did when it was last heard.
    pub fn expects(&self, id: &str) -> bool {
        let kept = self.kept(id);
        kept.wanted || kept.since_ms.is_some()
    }

    /// Puts each camera's [`RecordView`] into `agg`, and remembers what the cameras of `learn` say
    /// (a publish under the live channel's lock).
    pub fn apply(&self, agg: &mut Aggregate, now: Moment, learn: Learn) {
        let mut inner = lock(&self.inner);
        let inner = &mut *inner;
        for cam in &mut agg.cameras {
            let says = cam.state.as_ref().and_then(|s| s.recording.as_ref());
            let known = inner.doc.cameras.get(&cam.id).cloned().unwrap_or_default();
            let mut kept = known.clone();
            let mut seen = inner.seen.get(&cam.id).cloned().unwrap_or_default();
            let learns = !agg.off && (learn == Learn::All || learn == Learn::One(&cam.id));
            if learns {
                note(&mut kept, &mut seen, says, now);
                if on_bluetooth(cam) {
                    // Recording is not driven over Bluetooth and the card says so: it is no camera
                    // that should record and does not.
                    kept = Kept::default();
                }
            }
            let mut shown = view(&kept, &seen, says, now);
            if agg.off {
                // Nothing is asked while the service is off, so nothing is missing either.
                shown.alarm = None;
                // What was heard before is old when it is switched on again.
                let entry = inner.seen.entry(cam.id.clone()).or_default();
                (entry.word, entry.silent_since) = (None, None);
            }
            cam.record = Some(shown);
            if learns {
                if kept != known {
                    inner.doc.cameras.insert(cam.id.clone(), kept);
                    inner.unsaved = true;
                }
                inner.seen.insert(cam.id.clone(), seen);
            }
        }
    }

    /// A press on `id` begins: what it asks for is known from now on.
    fn begin(&self, id: &str, press: RecordPress) {
        let mut inner = lock(&self.inner);
        inner.doc.cameras.entry(id.into()).or_default().wanted = press == RecordPress::Start;
        inner.unsaved = true;
        inner.seen.entry(id.into()).or_default().working = Some(press);
    }

    /// The press on `id` is over. `began` = the camera began to record on it; `still_records` =
    /// it says that it records. After a stop a camera that does not say so is not missed any more,
    /// also when it could not be reached.
    pub fn finish(&self, id: &str, began: bool, still_records: bool) {
        let mut inner = lock(&self.inner);
        let inner = &mut *inner;
        let seen = inner.seen.entry(id.into()).or_default();
        let press = seen.working.take();
        seen.silent_since = None;
        if began {
            // Whatever was known of a recording before: this one is new.
            seen.word = Some(RecordWord::Idle);
            let kept = inner.doc.cameras.entry(id.into()).or_default();
            (kept.since_ms, kept.at_least) = (None, false);
            inner.unsaved = true;
        }
        if press == Some(RecordPress::Stop) && !still_records {
            seen.word = None;
            let kept = inner.doc.cameras.entry(id.into()).or_default();
            (kept.since_ms, kept.at_least) = (None, false);
            inner.unsaved = true;
        }
    }

    fn unwant(&self, id: &str) {
        let mut inner = lock(&self.inner);
        inner.doc.cameras.entry(id.into()).or_default().wanted = false;
        inner.unsaved = true;
    }

    fn working(&self, id: &str) -> Option<RecordPress> {
        lock(&self.inner).seen.get(id).and_then(|s| s.working)
    }

    fn turn(&self, id: &str) -> Turn {
        lock(&self.turns).entry(id.into()).or_default().clone()
    }

    /// Writes the file when something changed. Blocking.
    pub fn save(&self) {
        let _file = lock(&self.file);
        let doc = {
            let mut inner = lock(&self.inner);
            if !std::mem::take(&mut inner.unsaved) {
                return;
            }
            inner.doc.clone()
        };
        let Some(path) = &self.path else { return };
        let done = serde_json::to_string_pretty(&doc)
            .map_err(std::io::Error::from)
            .and_then(|text| atomic_write(path, &text));
        let mut inner = lock(&self.inner);
        if done.is_err() {
            // Tried again at the next save (the pump asks for one every turn).
            inner.unsaved = true;
        }
        let was = std::mem::replace(&mut inner.unwritable, done.is_err());
        drop(inner);
        if let (Err(e), false) = (done, was) {
            // A camera is started all the same: only a restart would forget it.
            tracing::error!(file = %path.display(), error = %e,
                "recording: file not written (logged once until it is); a restart would forget which cameras should record");
        }
    }

    /// [`Self::save`] off the async threads.
    pub async fn save_soon(self: &Arc<Self>) {
        let book = self.clone();
        if let Err(e) = tokio::task::spawn_blocking(move || book.save()).await {
            tracing::error!(error = %e, "recording: the save task failed");
        }
    }
}
