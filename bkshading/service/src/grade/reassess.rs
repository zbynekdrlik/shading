//! "Prehodnotiť farby" (shading#90): while the colours are locked a person can open the lock with one
//! press, for all cameras on automatic together. They are measured for some seconds, go in small steps
//! to their common goal (white, tint and saturation only), and are locked again there or after
//! [`MOST_MS`]. In coloured light, or when no camera is sure of a face, nothing changes. One press takes
//! it back. After a change of scene it can begin by itself ([`super::scene_look`]).
//!
//! [`Course`] is pure; the automatic's own tick feeds it. All of it lives in memory: a restart locks.

use std::collections::{BTreeMap, HashMap};

use bkshading_proto::grade::{GradeEvent, GradeRefusal, GradeStatus, ReassessState, ReassessView};

use super::run::{air_now, its_own, locked, relay_state, write};
use super::scene_look::WITNESSES;
use super::values::{Values, KELVIN, SATURATION, TINT};
use crate::config::CameraConfig;
use crate::http::AppState;

/// So long it only measures.
const MEASURE_MS: u64 = 5_000;
/// So long it waits for a sure face: one that moves is known after half a minute.
const FACE_MS: u64 = 40_000;
/// Counted from the press.
const MOST_MS: u64 = 60_000;
/// Every camera must have had nothing to do for so long: one may move the common white again.
const SETTLED_MS: u64 = 3_000;

/// What a camera said last, and since when it has nothing to do.
struct Seen {
    status: GradeStatus,
    quiet: Option<u64>,
}

struct Run {
    began: u64,
    moving: bool,
    seen: HashMap<String, Seen>,
    /// The three values of each camera from before it, and whether a step went out since.
    before: BTreeMap<String, Values>,
    stepped: bool,
    /// Begun by a change of scene and not by a person.
    by_scene: bool,
}

#[derive(Default)]
pub struct Course {
    run: Option<Run>,
    ended: Option<ReassessState>,
    /// The last one ended with as many cameras where they should be as a look needs.
    whole: bool,
    /// Those of the last one that sent a step.
    before: BTreeMap<String, Values>,
}

/// Whether it stands on a calm, readable face in an honest light.
pub(super) fn sure(status: GradeStatus) -> bool {
    use GradeStatus as S;
    matches!(status, S::InLook | S::Locked | S::AtLimit | S::NotHelping)
}

/// Whether it got where it can.
fn there(status: GradeStatus) -> bool {
    sure(status) && status != GradeStatus::Locked
}

/// Whether more may come of it by itself in a moment.
fn under_way(status: GradeStatus) -> bool {
    use GradeStatus as S;
    matches!(
        status,
        S::Correcting | S::Measuring | S::Changing | S::WriteFailed
    )
}

/// `before` with the values of `group` that it does not have yet.
fn remember(
    mut before: BTreeMap<String, Values>,
    group: &[(String, Values)],
) -> BTreeMap<String, Values> {
    for (id, values) in group {
        let has = before.entry(id.clone()).or_default();
        for (key, v) in values.iter() {
            if has.get(key).is_none() {
                has.set(key, v);
            }
        }
    }
    before
}

impl Course {
    /// Whether the lock is open at `now`.
    pub fn moves(&self, now: u64) -> bool {
        let run = self.run.as_ref().filter(|r| r.moving);
        run.is_some_and(|r| now.saturating_sub(r.began) < MOST_MS)
    }

    pub(super) fn under_way(&self) -> bool {
        self.run.is_some()
    }

    /// Nothing under way, nothing to say and nothing to take back.
    fn at_rest(&self) -> bool {
        self.run.is_none() && self.ended.is_none() && self.before.is_empty()
    }

    /// One that is under way goes on, and is a person's once a person presses.
    pub(super) fn begin(&mut self, now: u64, by_scene: bool) {
        // One that is older has no camera left to feed it.
        let goes_on = |r: &Run| now.abs_diff(r.began) < MOST_MS;
        match self.run.as_mut().filter(|r| goes_on(r)) {
            Some(run) => run.by_scene &= by_scene,
            None => {
                self.run = Some(Run {
                    began: now,
                    moving: false,
                    seen: HashMap::new(),
                    before: BTreeMap::new(),
                    stepped: false,
                    by_scene,
                });
            }
        }
    }

    /// Whether a step may go out at `now`; if so, the way back is the one of this run from now on.
    pub(super) fn steps(&mut self, now: u64) -> bool {
        let may = self.moves(now);
        if let Some(run) = self.run.as_mut().filter(|_| may) {
            run.stepped = true;
            self.before = run.before.clone();
        }
        may
    }

    /// Ends a run that a change of scene began.
    pub(super) fn end_the_scenes(&mut self) {
        if self.run.as_ref().is_some_and(|r| r.by_scene) {
            self.end(ReassessState::Idle);
        }
    }

    fn end(&mut self, how: ReassessState) {
        self.run = None;
        self.ended = Some(how);
        tracing::info!(?how, "grader: the colours are locked again");
    }

    /// Camera `id` said `status` at `now`. `group` = all cameras on automatic with their values.
    pub fn saw(&mut self, id: &str, status: GradeStatus, now: u64, group: &[(String, Values)]) {
        let Some(run) = &mut self.run else { return };
        run.began = run.began.min(now);
        let since = run.seen.get(id).and_then(|s| s.quiet).unwrap_or(now);
        let quiet = (!under_way(status)).then_some(since.min(now));
        run.seen.insert(id.to_string(), Seen { status, quiet });
        let time = now - run.began;
        let seen: Vec<Option<&Seen>> = group.iter().map(|(id, _)| run.seen.get(id)).collect();
        let any = |f: fn(GradeStatus) -> bool| seen.iter().flatten().any(|s| f(s.status));
        let coloured = any(|s| s == GradeStatus::ColouredLight);
        if run.moving {
            // Also a camera that came only now.
            run.before = remember(std::mem::take(&mut run.before), group);
            if run.stepped {
                self.before = run.before.clone();
            }
            let settled = |s: &Option<&Seen>| {
                let quiet = s.and_then(|s| s.quiet);
                quiet.is_some_and(|at| now.saturating_sub(at) >= SETTLED_MS)
            };
            if coloured {
                self.end(ReassessState::ColouredLight);
            } else if any(there) && seen.iter().all(settled) {
                let right = seen.iter().flatten().filter(|s| there(s.status)).count();
                self.whole = right >= WITNESSES.min(group.len());
                self.end(ReassessState::Done);
            } else if time >= MOST_MS {
                self.end(ReassessState::Timeout);
            }
        } else if time < MEASURE_MS {
        } else if coloured {
            self.end(ReassessState::ColouredLight);
        } else if any(sure) {
            run.moving = true;
            run.seen.clear();
            run.before = remember(BTreeMap::new(), group);
            tracing::info!(before = ?run.before, "grader: the lock of the colours is open");
        } else if time >= FACE_MS {
            self.end(ReassessState::NoFace);
        }
    }

    fn state(&self) -> ReassessState {
        match &self.run {
            Some(run) if run.moving => ReassessState::Moving,
            Some(_) => ReassessState::Measuring,
            None => self.ended.unwrap_or_default(),
        }
    }
}

/// The configured cameras on automatic: one that is gone can still be in the file.
pub(super) fn on_auto(state: &AppState) -> Vec<&CameraConfig> {
    let doc = state.grade.store.doc();
    let runs = |c: &&CameraConfig| doc.cameras.get(&c.id).is_some_and(|g| g.runs());
    let cameras = state.config.cameras.iter();
    cameras
        .filter(|c| c.ndi_preview.is_some())
        .filter(runs)
        .collect()
}

/// Those of them that answer, with the colours a reassessment moves.
fn group(state: &AppState) -> Vec<(String, Values)> {
    let cameras = on_auto(state).into_iter();
    cameras
        .filter_map(|c| {
            let relay = relay_state(state, &c.id)?;
            let values = its_own(state, &c.id, &relay, &[]);
            Some((c.id.clone(), values.only(&[KELVIN, TINT, SATURATION])))
        })
        .collect()
}

fn any_locked(state: &AppState, group: &[(String, Values)]) -> bool {
    group.iter().any(|(id, _)| locked(state, id))
}

/// Whether a camera on automatic is locked, so that a new look does something.
pub(super) fn possible(state: &AppState) -> bool {
    any_locked(state, &group(state))
}

/// Once the automatic is off everywhere, works on its own again or the service is off, the values from
/// before are no way back for the next time.
pub(super) fn ends(state: &AppState) {
    if state.grade.course().at_rest() {
        return;
    }
    let group = group(state);
    // Cameras that are offline for a moment end nothing.
    let free = !group.is_empty() && !any_locked(state, &group);
    if on_auto(state).is_empty() || free || !state.agg.power().is_on() {
        *state.grade.course() = Course::default();
    }
}

/// What the look at camera `id` said, for a run under way.
pub(super) fn saw(state: &AppState, id: &str, status: GradeStatus, now: u64) {
    if state.grade.course().run.is_some() {
        let group = group(state);
        let whole = {
            let mut course = state.grade.course();
            course.saw(id, status, now, &group);
            std::mem::take(&mut course.whole)
        };
        if whole {
            state.grade.scene_look().moved();
        }
    }
}

pub fn view(state: &AppState) -> ReassessView {
    let possible = possible(state);
    let course = state.grade.course();
    ReassessView {
        state: course.state(),
        possible,
        undo: possible && (course.run.is_some() || !course.before.is_empty()),
    }
}

/// `POST /api/grade/reassess`. One that is under way goes on.
pub fn press(state: &AppState, by: &str, now: u64) -> Result<(), GradeRefusal> {
    if !possible(state) {
        return Err(GradeRefusal::NothingToDo);
    }
    tracing::info!(by, "grader: the colours are looked at anew");
    // Somebody presses because the light is another one.
    state.grade.another_light();
    let mut course = state.grade.course();
    state.grade.scene_look().used(now);
    course.begin(now, false);
    Ok(())
}

/// `POST /api/grade/reassess/undo`: ends one that has sent no step yet; else, also in the middle of
/// the steps, writes the values from before, each camera's in one write. It goes on when the one who asked
/// is gone. What a camera did not take can be asked again.
pub async fn undo(state: &AppState, by: &str, now: u64) -> Result<(), GradeRefusal> {
    if !possible(state) {
        return Err(GradeRefusal::NothingToDo);
    }
    let before = {
        let mut course = state.grade.course();
        if course.run.as_ref().is_some_and(|r| !r.stepped) {
            tracing::info!(by, "grader: no new look at the colours");
            // Nothing moved, so it is as after the run before.
            course.run = None;
            state.grade.scene_look().used(now);
            return Ok(());
        }
        if course.before.is_empty() {
            return Err(GradeRefusal::NothingToDo);
        }
        state.grade.scene_look().used(now);
        (course.run, course.ended) = (None, None);
        std::mem::take(&mut course.before)
    };
    tracing::info!(by, ?before, "grader: the colours from before go back");
    let state = state.clone();
    let writes = tokio::spawn(async move { give_all_back(&state, before, now).await });
    // A task that panicked has logged it.
    writes.await.unwrap_or(Err(GradeRefusal::NotWritten))
}

async fn give_all_back(
    state: &AppState,
    before: BTreeMap<String, Values>,
    now: u64,
) -> Result<(), GradeRefusal> {
    let writes = before.into_iter().map(|(id, values)| async move {
        let done = give_back(state, &id, &values, now).await;
        (id, values, done)
    });
    let mut answer = Ok(());
    for (id, values, done) in futures::future::join_all(writes).await {
        // One that is not locked any more is the automatic's again.
        if done == Err(GradeRefusal::NotWritten) {
            state.grade.course().before.insert(id, values);
            answer = done;
        }
    }
    let mut course = state.grade.course();
    if course.run.is_none() {
        course.ended = Some(match answer {
            Ok(()) => ReassessState::Undone,
            Err(_) => ReassessState::NotUndone,
        });
    }
    answer
}

async fn give_back(
    state: &AppState,
    id: &str,
    values: &Values,
    now: u64,
) -> Result<(), GradeRefusal> {
    let cam = state.config.cameras.iter().find(|c| c.id == id);
    let cam = cam.ok_or(GradeRefusal::UnknownCamera)?;
    // A step that was under way finishes first.
    let turn = state.grade.write_turn(id);
    let _turn = turn.lock().await;
    let has = relay_state(state, id).ok_or(GradeRefusal::NotWritten)?;
    let changes = Values::of(&has).whole_to(values);
    // An automatic that is not locked would only undo it.
    let go = || {
        let may = locked(state, id);
        may.then(|| air_now(state, id))
            .ok_or(GradeRefusal::NothingToDo)
    };
    write(state, cam, changes, GradeEvent::Undone, now, go).await
}
