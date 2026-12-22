//! What the chart's presses do (shading#86). Nothing here runs by itself: every reading and every
//! write is a person's press, a write goes out the grader's way ([`crate::grade::run`]: one write
//! to a camera at a time, a confirmation when it is or may be on air, a line in its log), and all
//! it can say is white balance and the corrector.

use bkshading_proto::chart::{
    ChartMatch, ChartRead, ChartReference, ChartReport, ChartRole, ChartStatus,
};
use bkshading_proto::grade::{GradeChange, GradeEvent, GradePress, GradeRefusal};

use super::solve::{matched, neutralised, same_colours, Shown, Solution, GOOD};
use super::store::{Before, CameraChart, Match, Reference};
use super::watch::{Now, Taken, KEEP_MS, NEEDED};
use crate::config::CameraConfig;
use crate::grade::look::Offset;
use crate::grade::run::{
    air_now, allowed, blocking, present, relay_state, same_changes, way_back, write,
};
use crate::grade::values::{change, corrector_acts, Values};
use crate::http::AppState;
use crate::preview::store::wall_clock_ms;
use crate::skin::propose::Balance;

/// Without a proposal a camera this near the reference may be kept as matched.
const KEEPS: f64 = 2.0 * GOOD;

/// `POST …/chart/read`.
pub async fn read(
    state: &AppState,
    cam: &CameraConfig,
    ask: ChartRead,
    now: u64,
) -> Result<(), GradeRefusal> {
    if cam.ndi_preview.is_none() {
        return Err(GradeRefusal::NoPreview);
    }
    let inside = |c: &[f64; 2]| c.iter().all(|v| (0.0..=1.0).contains(v));
    if ask.corners.is_some_and(|c| !c.iter().all(inside)) {
        return Err(GradeRefusal::Malformed);
    }
    let watch = state.previews.chart().clone();
    if let Some(corners) = ask.corners.filter(|_| watch.has_shots(&cam.id, now)) {
        let id = cam.id.clone();
        return blocking(move || {
            watch.point(&id, corners, now);
            Ok(())
        })
        .await;
    }
    let values = present(state, &cam.id)?;
    watch.start(&cam.id, values, ask.corners, now);
    // The pictures of a reading nobody comes back to do not stay.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(KEEP_MS + 30_000)).await;
        watch.expire(wall_clock_ms());
    });
    Ok(())
}

/// Everything a press and the panel need to know about a camera.
struct Look {
    status: ChartStatus,
    role: ChartRole,
    taken: Option<Taken>,
    running: usize,
    /// The camera's present values, while it answers.
    values: Option<Values>,
    reference: Option<Reference>,
    reference_moved: bool,
    /// For another camera than the reference, once it was read.
    solution: Option<Solution>,
    /// For the reference, or without one.
    neutral: Vec<GradeChange>,
}

fn look(state: &AppState, id: &str, now: u64) -> Look {
    let reference = state.chart.doc().reference;
    let relay = relay_state(state, id);
    let values = relay.as_ref().map(Values::of);
    let (mut status, taken, running) = match state.previews.chart().now(id, now) {
        Now::Idle => (ChartStatus::Idle, None, 0),
        Now::Running(n) => (ChartStatus::Reading, None, n),
        Now::Done(t) => {
            let status = t.result.as_ref().err().copied();
            (status.unwrap_or(ChartStatus::Read), Some(*t), NEEDED)
        }
    };
    if let (ChartStatus::Read, Some(t), Some(v)) = (status, &taken, &values) {
        if !same_colours(&t.values, v) {
            status = ChartStatus::Changed;
        }
    }
    let role = match &reference {
        None => ChartRole::First,
        Some(r) if r.camera == id => ChartRole::Reference,
        Some(_) => ChartRole::Other,
    };
    let reference_moved = reference.as_ref().is_some_and(|r| {
        relay_state(state, &r.camera).is_some_and(|s| !same_colours(&r.values, &Values::of(&s)))
    });
    let mut out = Look {
        status,
        role,
        running,
        values,
        reference,
        reference_moved,
        solution: None,
        neutral: Vec::new(),
        taken,
    };
    let range = Balance::of(relay.as_ref()).kelvin_range;
    if let (ChartStatus::Read, Some(t)) = (status, &out.taken) {
        if let Ok(reading) = &t.result {
            let shown = Shown {
                reading,
                values: &t.values,
            };
            match (&out.reference, role) {
                (Some(r), ChartRole::Other) if !reference_moved => {
                    let goal = Shown {
                        reading: &r.reading,
                        values: &r.values,
                    };
                    out.solution = Some(matched(&shown, &goal, range));
                }
                (_, ChartRole::Other) => {}
                _ => out.neutral = neutralised(&shown, range),
            }
        }
    }
    out
}

impl Look {
    fn changes(&self) -> &[GradeChange] {
        self.solution.as_ref().map_or(&self.neutral, |s| &s.changes)
    }

    /// Whether the camera is near enough with nothing to write: "apply" keeps it as matched.
    fn fits(&self) -> bool {
        self.solution
            .as_ref()
            .is_some_and(|s| s.changes.is_empty() && s.error.mean <= KEEPS)
    }

    /// Whether `kept` says what the camera has beside the reference now.
    fn is_kept(&self, kept: Option<&Match>) -> bool {
        let (Some(r), Some(v)) = (&self.reference, &self.values) else {
            return false;
        };
        let now = Offset::between(&r.values, v);
        kept.zip(now).is_some_and(|(m, now)| m.offset.same(&now))
    }
}

/// `GET …/chart`.
pub fn report(state: &AppState, id: &str, now: u64) -> ChartReport {
    let l = look(state, id, now);
    let CameraChart {
        matched: kept,
        before,
    } = state.chart.camera(id);
    let automatic = state.grade.store.camera(id).runs();
    let reading = l.taken.as_ref().and_then(|t| t.result.as_ref().ok());
    let goal = l
        .reference
        .as_ref()
        .filter(|_| l.role == ChartRole::Other && reading.is_some());
    ChartReport {
        status: l.status,
        role: l.role,
        taken: l.running,
        needed: NEEDED,
        taken_ms: l
            .taken
            .as_ref()
            .filter(|t| t.jpeg.is_some())
            .map(|t| t.at_ms),
        corners: l.taken.as_ref().and_then(|t| t.corners),
        patches: reading.map(|r| r.patches.to_vec()).unwrap_or_default(),
        goal: goal.map(|r| r.reading.patches.to_vec()).unwrap_or_default(),
        ignored: reading.map(|r| r.ignored.clone()).unwrap_or_default(),
        reference: l.reference.as_ref().map(|r| ChartReference {
            camera: r.camera.clone(),
            taken_ms: r.taken_ms,
        }),
        reference_moved: l.reference_moved,
        error: l.solution.as_ref().map(|s| s.error),
        expected: l.solution.as_ref().map(|s| s.expected),
        proposal: l.changes().to_vec(),
        limited: l.solution.as_ref().is_some_and(|s| s.limited),
        advice: l.solution.as_ref().and_then(|s| s.advice),
        fits: l.fits(),
        keeps: l.fits() && !l.is_kept(kept.as_ref()),
        matched: kept.map(|m| ChartMatch {
            reference: m.reference,
            saved_ms: m.saved_ms,
            expected: m.expected,
        }),
        undo: before.is_some() && !automatic,
        automatic,
        on_air: air_now(state, id).word(),
        corrector: l.values.as_ref().and_then(corrector_acts),
    }
}

/// Changes the stored matches, off the async workers.
async fn change_store(
    state: &AppState,
    f: impl FnOnce(&mut super::store::ChartDoc) + Send + 'static,
) -> Result<(), GradeRefusal> {
    let store = state.chart.clone();
    blocking(move || store.change(f).map_err(|_| GradeRefusal::Write)).await
}

/// `POST …/chart/reference`: this camera's reading is what the others are matched to.
pub async fn reference(state: &AppState, id: &str, by: &str, now: u64) -> Result<(), GradeRefusal> {
    let l = look(state, id, now);
    let (ChartStatus::Read, Some(taken)) = (l.status, l.taken) else {
        return Err(GradeRefusal::NothingToDo);
    };
    let Ok(reading) = taken.result else {
        return Err(GradeRefusal::NothingToDo);
    };
    let new = Reference {
        camera: id.to_string(),
        taken_ms: taken.at_ms,
        reading,
        values: taken.values,
    };
    tracing::info!(camera = id, by, values = ?new.values, patches = ?new.reading.patches, "chart: reference");
    let done = change_store(state, |doc| doc.set_reference(new)).await;
    state.grade.retarget_all();
    done
}

/// `POST …/chart/apply`: writes the proposal on the screen and keeps the camera's match.
pub async fn apply(
    state: &AppState,
    cam: &CameraConfig,
    press: &GradePress,
    now: u64,
) -> Result<(), GradeRefusal> {
    let id = cam.id.as_str();
    let turn = state.grade.write_turn(id);
    let _turn = turn.lock().await;
    let l = look(state, id, now);
    let values = l.values.clone().ok_or(GradeRefusal::NotWritten)?;
    let changes = l.changes().to_vec();
    if l.status != ChartStatus::Read
        || !same_changes(&press.proposal, &changes)
        || (changes.is_empty() && !l.fits())
    {
        return Err(GradeRefusal::NothingToDo);
    }
    if !changes.is_empty() {
        allowed(state, id, press.confirm)?;
    }
    let new = match (&l.reference, &l.solution) {
        (Some(r), Some(s)) => {
            let to = values.with(&changes);
            let offset = Offset::between(&r.values, &to).ok_or(GradeRefusal::NoValues)?;
            Some(Match {
                reference: r.camera.clone(),
                saved_ms: now,
                expected: s.expected,
                offset,
            })
        }
        _ => None,
    };
    let old = state.chart.camera(id);
    let before = Before {
        changes: changes
            .iter()
            .map(|c| change(&c.key, c.to, c.from))
            .collect(),
        matched: old.matched.clone(),
    };
    // Remembered first: a write whose answer got lost may still have reached the camera.
    let key = id.to_string();
    let undo = Some(before);
    let _ = change_store(state, move |doc| {
        doc.cameras.entry(key).or_default().before = undo;
    })
    .await;
    if !changes.is_empty() {
        let go = || allowed(state, id, press.confirm);
        let done = write(state, cam, changes, GradeEvent::Matched, now, go).await;
        if let Err(why) = done {
            if why != GradeRefusal::NotWritten {
                let key = id.to_string();
                let _ = change_store(state, move |doc| {
                    doc.cameras.entry(key).or_default().before = old.before;
                    doc.drop_void();
                })
                .await;
            }
            return Err(why);
        }
    }
    tracing::info!(camera = id, matched = ?new, "chart: applied");
    let key = id.to_string();
    let done = change_store(state, move |doc| {
        doc.cameras.entry(key).or_default().matched = new;
        // Somebody may have chosen another reference during the write.
        doc.drop_void();
    })
    .await;
    state.grade.retarget(id);
    done
}

/// `POST …/chart/undo`: the values and the match from before the last "apply".
pub async fn undo(
    state: &AppState,
    cam: &CameraConfig,
    confirm: bool,
    now: u64,
) -> Result<(), GradeRefusal> {
    let id = cam.id.as_str();
    let turn = state.grade.write_turn(id);
    let _turn = turn.lock().await;
    let before = state.chart.camera(id).before;
    let before = before.ok_or(GradeRefusal::NothingToDo)?;
    // Under a running automatic mode the two would work against each other.
    if state.grade.store.camera(id).runs() {
        return Err(GradeRefusal::NothingToDo);
    }
    let values = present(state, id)?;
    if !way_back(&before.changes, &values).is_empty() {
        allowed(state, id, confirm)?;
        // All of them: the last reading may be older than what somebody turned at the camera.
        let changes = values.whole_to(&Values::default().with(&before.changes));
        let go = || allowed(state, id, confirm);
        write(state, cam, changes, GradeEvent::Undone, now, go).await?;
    }
    let key = id.to_string();
    let done = change_store(state, move |doc| {
        let c = doc.cameras.entry(key).or_default();
        c.matched = before.matched;
        c.before = None;
        doc.drop_void();
    })
    .await;
    state.grade.retarget(id);
    done
}

/// `POST …/chart/forget`: the camera counts as not matched; its values stay. On the reference
/// camera everything is forgotten.
pub async fn forget(state: &AppState, id: &str, by: &str) -> Result<(), GradeRefusal> {
    tracing::info!(camera = id, by, "chart: forgotten");
    let key = id.to_string();
    let done = change_store(state, move |doc| doc.forget(&key)).await;
    state.grade.retarget_all();
    done
}
