//! The record of the situation (shading#136): what the scene was, whether it was live, how the stage was
//! lit, what the grader saw on each camera, what it decided and what was written. An event can be looked
//! through with it afterwards, and played back through a new version.
//!
//! `bkshading-situation.jsonl` beside the grader's file: a line at a change of the scene, of live, of
//! the lights, of the switcher or of a camera's status, at a decision and a write, and every
//! [`EVERY_MS`] for a camera with a face. Numbers and words of its own only, no picture, not the name
//! somebody gave a look; but the scene's word is Companion's.
//!
//! It only watches: nothing here gives the grader anything. The lines go through a bounded queue to a
//! thread that writes them; when the disk is slower than that, lines are lost and the grader goes on.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bkshading_proto::grade::{
    GradeAdvice, GradeChange, GradeEvent, GradeMode, GradeStatus, Picture, RideState,
};
use bkshading_proto::scene::VenueView;
use bkshading_proto::skin::{FaceSource, SkinReading};
use serde::Serialize;

use super::control::{aim, Decision, Input, Scope};
use super::run::{air_now, in_preview, relay_state, ride_state, Air};
use super::store::CameraGrade;
use super::values::Values;
use crate::http::AppState;
use crate::preview::store::wall_clock_ms;
use crate::skin::watch::View;

/// Beside the grader's file.
pub const DEFAULT_SITUATION_FILE: &str = "bkshading-situation.jsonl";
/// About four hours of five cameras with a face, at 1.8 KB a line, while the lights change every second;
/// as much again is in the old file.
const MOST_BYTES: u64 = 32 * 1024 * 1024;
/// The lines that wait for the disk.
const QUEUE: usize = 256;
/// A camera with a face has a line at least this often.
const EVERY_MS: u64 = 5_000;
/// How often the scene, live, the lights and the switcher are looked at.
const LOOK: Duration = Duration::from_millis(300);
/// Between two lines for the lights alone.
const LIGHTS_MS: u64 = 1_000;

/// Why there is a line.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum On {
    Word(&'static str),
    /// A write, or a hand's change.
    Event(GradeEvent),
}

/// The cameras in program and preview; 0 = no single one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
struct Tally {
    pgm: u64,
    pvw: u64,
}

/// What is the same for all cameras.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Place {
    #[serde(flatten)]
    venue: VenueView,
    /// `None` = nobody tells.
    tally: Option<Tally>,
}

impl Place {
    fn now(state: &AppState) -> Self {
        let tally = state.agg.tally().filter(|t| t.obs_connected);
        Place {
            venue: state.grade.venue.view(&state.config.venue),
            tally: tally.map(|t| Tally {
                pgm: t.pgm,
                pvw: t.pvw,
            }),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Line<'a, T> {
    /// Of the look or press it comes from, so a write is a moment later than its line says.
    at_ms: u64,
    on: &'a [On],
    #[serde(flatten)]
    place: &'a Place,
    #[serde(flatten)]
    what: T,
}

#[derive(Serialize)]
struct Begins {
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'static str>,
}

/// One look at a camera.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Camera<'a> {
    camera: &'a str,
    on_air: Option<bool>,
    preview: bool,
    mode: GradeMode,
    strength: u8,
    status: GradeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    advice: Option<GradeAdvice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ride: Option<RideState>,
    /// The exposure, the white balance and the corrector, as the grader read them: from before its step.
    values: Option<Values>,
    /// Who found the face of the last measurement (shading#137).
    #[serde(skip_serializing_if = "Option::is_none")]
    faces: Option<FaceSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skin: Option<SkinReading>,
    /// The skin it steers to.
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<SkinReading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    picture: Option<Picture>,
    /// What it wants to change.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    changes: &'a [GradeChange],
}

/// What was written to a camera, or changed on it by a hand.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Written<'a> {
    camera: &'a str,
    on_air: Option<bool>,
    changes: &'a [GradeChange],
}

/// What a camera's line says beside its numbers.
#[derive(Clone, Copy, PartialEq)]
struct Said {
    status: (GradeStatus, GradeMode, u8),
    shown: (Air, bool),
}

/// What the last lines said.
#[derive(Default)]
struct Last {
    place: Option<Place>,
    /// When a line said a change of the lights.
    lights_ms: u64,
    cameras: HashMap<String, (Said, u64)>,
    /// The lines the queue had no room for, one after the other.
    lost: u64,
}

/// The record; the default one keeps nothing. Cheap to clone.
#[derive(Clone, Default)]
pub struct Situation {
    lines: Option<SyncSender<String>>,
    last: Arc<Mutex<Last>>,
}

impl Situation {
    /// A record in the file at `path`, or none.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return Self::default();
        };
        let (lines, queue) = sync_channel(QUEUE);
        tracing::info!(file = %path.display(), "situation: recorded");
        let thread = std::thread::Builder::new().name("situation".into());
        if let Err(e) = thread.spawn(move || keep(&path, &queue)) {
            tracing::error!(error = %e, "situation: no thread, nothing is recorded");
            return Self::default();
        }
        Situation {
            lines: Some(lines),
            last: Arc::default(),
        }
    }

    fn last(&self) -> MutexGuard<'_, Last> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hands a line over and never waits. Gives whether there was room for it.
    fn give(&self, last: &mut Last, line: &impl Serialize) -> bool {
        let Some(lines) = &self.lines else {
            return false;
        };
        let line = match serde_json::to_string(line) {
            Ok(line) => line,
            Err(e) => {
                tracing::error!(error = %e, "situation: a line cannot be written");
                return false;
            }
        };
        let room = lines.try_send(line).is_ok();
        if !room {
            if last.lost == 0 {
                tracing::warn!("situation: the disk is too slow or gone, lines are lost");
            }
            last.lost += 1;
        } else if last.lost > 0 {
            tracing::info!(lost = last.lost, "situation: recorded again");
            last.lost = 0;
        }
        room
    }
}

/// Writes the lines until the service ends.
fn keep(path: &Path, queue: &Receiver<String>) {
    let mut failing = false;
    for line in queue {
        match append(path, &line, MOST_BYTES) {
            Ok(()) if failing => {
                tracing::info!(file = %path.display(), "situation: the file takes lines again");
                failing = false;
            }
            Ok(()) => {}
            Err(e) => {
                if !failing {
                    tracing::warn!(file = %path.display(), error = %e, "situation: write failed, lines are lost");
                }
                failing = true;
            }
        }
    }
}

/// The file before the present one at `path`.
pub fn old(path: &Path) -> PathBuf {
    let mut old = path.as_os_str().to_owned();
    old.push(".1");
    old.into()
}

/// Adds `line` to the file at `path`. Before it passes `most` bytes it becomes the [`old`] one.
pub fn append(path: &Path, line: &str, most: u64) -> std::io::Result<()> {
    let open = || {
        let mut how = std::fs::OpenOptions::new();
        how.create(true).read(true).append(true).open(path)
    };
    let mut file = open()?;
    let mut size = file.metadata()?.len();
    if size > 0 && size + line.len() as u64 + 2 > most {
        // Windows moves no open file.
        drop(file);
        std::fs::rename(path, old(path))?;
        file = open()?;
        size = 0;
    }
    // A line that a power cut tore stays alone.
    let mut end = *b"\n";
    if size > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut end)?;
    }
    let lead = if end == *b"\n" { "" } else { "\n" };
    file.write_all(format!("{lead}{line}\n").as_bytes())
}

/// Looks at the scene, live, the lights and the switcher as long as the service runs.
pub fn start(state: &AppState) {
    if state.grade.situation.lines.is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(LOOK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            look(&state, wall_clock_ms());
        }
    });
}

/// One look at them.
pub fn look(state: &AppState, now: u64) {
    let record = &state.grade.situation;
    if record.lines.is_none() {
        return;
    }
    let place = Place::now(state);
    let mut last = record.last();
    let mut on = Vec::new();
    match &last.place {
        None => on.push(On::Word("start")),
        Some(was) => {
            let changed = [
                ("scene", was.venue.scene != place.venue.scene),
                ("live", was.venue.live != place.venue.live),
                ("tally", was.tally != place.tally),
            ];
            on.extend(changed.iter().filter(|c| c.1).map(|c| On::Word(c.0)));
            // Against the last line, so that a slow change is one too.
            let lights = match (&was.venue.lights, &place.venue.lights) {
                (Some(was), Some(lights)) => was.differs(lights),
                _ => false,
            };
            let due = !on.is_empty() || now.abs_diff(last.lights_ms) >= LIGHTS_MS;
            if lights && due {
                on.push(On::Word("lights"));
            }
        }
    }
    if on.is_empty() {
        return;
    }
    let version = last.place.is_none().then_some(env!("CARGO_PKG_VERSION"));
    let line = Line {
        at_ms: now,
        on: &on,
        place: &place,
        what: Begins { version },
    };
    // One that was lost is tried again.
    if record.give(&mut last, &line) {
        if on.contains(&On::Word("lights")) {
            last.lights_ms = now;
        }
        last.place = Some(place);
    }
}

/// The change of scene began a new look at the colours.
pub(super) fn looks(state: &AppState, now: u64) {
    let record = &state.grade.situation;
    if record.lines.is_none() {
        return;
    }
    let place = Place::now(state);
    let line = Line {
        at_ms: now,
        on: &[On::Word("look")],
        place: &place,
        what: Begins { version: None },
    };
    record.give(&mut record.last(), &line);
}

/// The grader looked at camera `id` and says `status`; `decided` = from what, and what it decided.
pub(super) fn saw(
    state: &AppState,
    id: &str,
    settings: &CameraGrade,
    status: GradeStatus,
    decided: Option<(&Input<'_>, &Decision)>,
    now: u64,
) {
    let record = &state.grade.situation;
    if record.lines.is_none() {
        return;
    }
    let said = Said {
        status: (status, settings.mode, settings.strength),
        shown: (air_now(state, id), in_preview(state, id)),
    };
    let skin = decided.and_then(|(input, _)| match input.view {
        View::Steady(skin) => Some(skin),
        View::Not(_) => None,
    });
    let changes = decided.map_or(&[][..], |(_, d)| &d.changes);
    let was = record.last().cameras.get(id).copied();
    let mut on = Vec::new();
    if was.is_none_or(|w| w.0.status != said.status) {
        on.push(On::Word("status"));
    }
    if was.is_some_and(|w| w.0.shown != said.shown) {
        on.push(On::Word("tally"));
    }
    if settings.mode == GradeMode::Auto && !changes.is_empty() {
        on.push(On::Word("decision"));
    }
    if on.is_empty() {
        let due = was.is_none_or(|w| now.abs_diff(w.1) >= EVERY_MS);
        if !due || skin.is_none() {
            return;
        }
        on.push(On::Word("time"));
    }
    let values = match decided {
        Some((input, _)) => Some(input.values.clone()),
        None => relay_state(state, id).as_ref().map(Values::of),
    };
    let camera = Camera {
        camera: id,
        on_air: said.shown.0.word(),
        preview: said.shown.1,
        mode: settings.mode,
        strength: settings.strength,
        status,
        scope: decided.map(|(input, _)| match input.scope {
            Scope::All => "all",
            Scope::Colours => "colours",
            Scope::Nothing => "nothing",
        }),
        advice: decided.and_then(|(_, d)| d.advice),
        ride: ride_state(state, id, settings),
        values,
        faces: state.previews.skin().source(id, now),
        skin,
        target: decided.map(|(input, _)| SkinReading {
            color: aim(input),
            ..input.target.skin
        }),
        picture: decided.and_then(|(input, _)| input.picture),
        changes,
    };
    let place = Place::now(state);
    let line = Line {
        at_ms: now,
        on: &on,
        place: &place,
        what: camera,
    };
    let mut last = record.last();
    if record.give(&mut last, &line) {
        last.cameras.insert(id.to_string(), (said, now));
    }
}

/// `changes` were made on camera `id`.
pub(super) fn wrote(
    state: &AppState,
    id: &str,
    on: On,
    on_air: Option<bool>,
    changes: &[GradeChange],
    now: u64,
) {
    let record = &state.grade.situation;
    if record.lines.is_none() {
        return;
    }
    let place = Place::now(state);
    let line = Line {
        at_ms: now,
        on: &[on],
        place: &place,
        what: Written {
            camera: id,
            on_air,
            changes,
        },
    };
    record.give(&mut record.last(), &line);
}
