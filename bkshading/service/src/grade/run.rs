//! The grader's IO (shading#90): one task per camera that asks for pictures, hands the readings to
//! the controller and writes its steps, and what the panel's presses do.
//!
//! **Who may write to a camera on air.** Only a person: every press goes through [`allowed`] first and
//! needs a confirmation when the camera is, or may be, on air. The automatic mode's own steps go out
//! through [`automatic_step`], and while the colours are locked ([`locked`]) only when a person has
//! asked for a new look at them ([`super::reassess`]) or, when that is switched on, once after a change of
//! scene ([`super::scene_look`]): the press, and the one that takes it back, need no confirmation,
//! because they are made for cameras on air.
//!
//! **A hand's change** shows as a value that neither the last reading nor the grader's last write
//! explains ([`Known::foreign`]). It does not stop the automatic mode (owner, 26.12.2026: on auto it
//! stays on auto): the grader measures afresh and goes on. Only the switch turns it off. A saturation
//! set by hand is from then on the most the grader sets, see [`CameraGrade::takes`].
//!
//! **One white.** The cameras on automatic share it ([`super::white`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::grade::{
    GradeAdvice, GradeBadge, GradeChange, GradeEvent, GradeMode, GradePress, GradePut,
    GradeRefusal, GradeReport, GradeStatus, Picture, RideState,
};
use bkshading_proto::preset::{has_tally_number, not_applied_of, TallyKnowledge};
use bkshading_proto::skin::SkinReading;
use bkshading_proto::wire::{RelayState, SetRequest};

use super::control::{aim, Input, Memory, Scope};
use super::look::{valid_name, Look, Offset};
use super::reassess::{self, Course};
use super::ride_run::{self, Rides};
use super::scene_look::{self, SceneLook};
use super::situation::{self, On, Situation};
use super::store::{CameraGrade, GradeStore, RideSet};
use super::values::{self, corrector_acts, neutral, Known, Values, KELVIN, SATURATION, TINT};
use super::venue::Venue;
use super::white::{Shift, White};
use crate::config::CameraConfig;
use crate::http::{tally_knowledge, AppState};
use crate::preview::store::wall_clock_ms;
use crate::skin::propose::{coloured_light, Balance};
use crate::skin::watch::DEMAND_MS;
use crate::tally::{tally_number, TallyState};

/// One look at a camera per this time: the pictures are measured no faster.
pub const TICK: Duration = Duration::from_millis(1_000);
/// After a write that failed, or that the camera did not take, automatic waits this long.
pub const RETRY_MS: u64 = 60_000;
/// Somebody who read a value and writes it back does so within this; a person who sees the step and
/// takes it back needs longer.
const LATE: Duration = Duration::from_secs(1);
/// A suggestion nobody has looked at for so long is of another light. Shorter, and it would be gone
/// after a look at another window.
const KEPT_MS: u64 = 600_000;

/// Whether a camera is on air.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Air {
    On,
    Off,
    /// No tally, a failing one, a camera without a number, or a scene that is not one camera: it is
    /// treated as on air.
    Unknown,
}

/// Whether camera `id` is on air by the tally. Off only when the tally says that ANOTHER camera is.
pub fn air(id: &str, knowledge: TallyKnowledge, tally: Option<&TallyState>) -> Air {
    let known = tally.filter(|t| t.obs_connected && knowledge == TallyKnowledge::Known);
    match (known, tally_number(id).filter(|_| has_tally_number(id))) {
        (Some(t), Some(n)) if t.pgm == n => Air::On,
        // Program 0 is "no single camera": this one may be a part of the scene.
        (Some(t), Some(_)) if t.pgm != 0 => Air::Off,
        _ => Air::Unknown,
    }
}

impl Air {
    /// As the wire says it.
    pub(crate) fn word(self) -> Option<bool> {
        match self {
            Air::On => Some(true),
            Air::Off => Some(false),
            Air::Unknown => None,
        }
    }
}

pub(crate) fn air_now(state: &AppState, id: &str) -> Air {
    air(id, tally_knowledge(state), state.agg.tally().as_ref())
}

/// Whether the automatic may write nothing to camera `id` now (owner, 27.12.2026: every write is seen
/// as a flicker), but for a reassessment ([`scope`]). While the venue is live, and for some minutes after,
/// that is so for all cameras. Without `[venue]` in the configuration nobody says that, and it is so for a
/// camera that is, or may be, in program or preview.
pub(super) fn locked(state: &AppState, id: &str) -> bool {
    if state.config.venue.poll_url().is_some() {
        return state.grade.venue.locks();
    }
    air_now(state, id) != Air::Off || in_preview(state, id)
}

pub(super) fn in_preview(state: &AppState, id: &str) -> bool {
    let next = state.agg.tally().map(|t| t.pvw).filter(|n| *n != 0);
    next.is_some() && next == tally_number(id)
}

/// What the automatic may move on camera `id` at `now`.
fn scope(state: &AppState, id: &str, now: u64) -> Scope {
    if !locked(state, id) {
        Scope::All
    } else if state.grade.course().moves(now) {
        Scope::Colours
    } else {
        Scope::Nothing
    }
}

/// A person's press on a camera: on air only when they said that they know it.
pub(crate) fn allowed(state: &AppState, id: &str, confirm: bool) -> Result<Air, GradeRefusal> {
    match air_now(state, id) {
        Air::On if !confirm => Err(GradeRefusal::OnAir),
        Air::Unknown if !confirm => Err(GradeRefusal::MaybeOnAir),
        air => Ok(air),
    }
}

/// What the task last saw of a camera. Lives only in memory.
#[derive(Default)]
struct Live {
    memory: Memory,
    asked_ms: Option<u64>,
    status: Option<GradeStatus>,
    advice: Option<GradeAdvice>,
    reading: Option<SkinReading>,
    target: Option<SkinReading>,
    picture: Option<Picture>,
    /// Mode "propose" (shading#152): somebody has asked for a suggestion and there is none yet.
    looking: bool,
    /// What came of it: a proposal with its changes, or why there is nothing to change. It stays
    /// as it is until it is written or the next one is asked for.
    found: Option<(GradeStatus, Vec<GradeChange>)>,
    retry_ms: Option<u64>,
    /// The last own step and when it was sent, then when it was answered.
    stepped: Option<(Instant, Vec<GradeChange>)>,
}

impl Live {
    fn retarget(&mut self) {
        self.memory.retarget();
        self.found = None;
        self.target = None;
    }

    /// What mode "propose" says while it looks for nothing.
    fn rests(&self) -> GradeStatus {
        let found = self.found.as_ref();
        found.map_or(GradeStatus::Ready, |(status, _)| *status)
    }
}

/// Whether a search for a suggestion ends with this.
fn is_result(status: GradeStatus) -> bool {
    use GradeStatus as S;
    matches!(
        status,
        S::Proposal | S::InLook | S::AtLimit | S::NotHelping | S::NoWhiteBalance
    )
}

/// The grader's state. Cheap to clone.
#[derive(Clone, Default)]
pub struct Grader {
    pub store: GradeStore,
    pub venue: Venue,
    pub(super) situation: Situation,
    pub(super) rides: Rides,
    live: Arc<Mutex<HashMap<String, Live>>>,
    white: Arc<Mutex<White>>,
    course: Arc<Mutex<Course>>,
    scene_look: Arc<Mutex<SceneLook>>,
    /// One write to a camera at a time.
    writes: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Grader {
    pub fn new(store: GradeStore) -> Self {
        Grader {
            store,
            ..Self::default()
        }
    }

    /// With a record of what it sees, decides and writes.
    pub fn with_situation(self, situation: Situation) -> Self {
        Grader { situation, ..self }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Live>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn live<T>(&self, id: &str, f: impl FnOnce(&mut Live) -> T) -> T {
        f(self.lock().entry(id.to_string()).or_default())
    }

    pub(crate) fn write_turn(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self.writes.lock().unwrap_or_else(|e| e.into_inner());
        turns.entry(id.to_string()).or_default().clone()
    }

    fn white(&self) -> MutexGuard<'_, White> {
        self.white.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn course(&self) -> MutexGuard<'_, Course> {
        self.course.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Taken inside [`Self::course`], never the other way round.
    pub(super) fn scene_look(&self) -> MutexGuard<'_, SceneLook> {
        self.scene_look.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What camera `id` steers to is another now.
    pub(crate) fn retarget(&self, id: &str) {
        self.live(id, Live::retarget);
    }

    /// The light is another one from now on: what the cameras said of their colours before counts no more.
    pub(super) fn another_light(&self) {
        self.white().another_light();
        self.lock()
            .values_mut()
            .for_each(|l| l.memory.another_light());
    }

    pub(crate) fn retarget_all(&self) {
        self.lock().values_mut().for_each(Live::retarget);
    }

    /// The document goes to its file off the async workers.
    pub(super) async fn save(&self) -> bool {
        let store = self.store.clone();
        blocking(move || store.save().map_err(|_| GradeRefusal::Write))
            .await
            .is_ok()
    }

    /// `GET /api/grade`: every camera whose grader is not off.
    pub fn badges(&self) -> HashMap<String, GradeBadge> {
        let live = self.lock();
        let doc = self.store.doc();
        doc.cameras
            .into_iter()
            .filter(|(_, c)| c.mode != GradeMode::Off)
            .map(|(id, c)| {
                let seen = live.get(&id).and_then(|l| l.status);
                let badge = GradeBadge {
                    mode: c.mode,
                    status: shown(&c, seen),
                };
                (id, badge)
            })
            .collect()
    }
}

/// Whether to send a write of the params route. While the automatic runs, one that only repeats what
/// the camera has is not sent: a rig test's shading load writes every camera's kelvin every few
/// seconds, and an old reading would undo a step, or a change at the camera that the service has not
/// read yet. Everything else is sent whole.
pub(crate) fn worth_sending(state: &AppState, id: &str, req: &SetRequest) -> bool {
    let keys = values::keys_of(req);
    let grade = state.grade.store.camera(id);
    // While it learns, a lost write against an old reading would never show.
    if keys.is_empty() || !grade.runs() || grade.known.learning() {
        return true;
    }
    let Some(relay) = relay_state(state, id) else {
        return true;
    };
    let replaced = state.grade.live(id, |l| {
        let step = l.stepped.as_ref().filter(|s| s.0.elapsed() <= LATE);
        step.map(|s| s.1.clone()).unwrap_or_default()
    });
    let repeated = values::repeats(req, &Values::of(&relay), &replaced);
    let repeats = keys.iter().all(|key| repeated.contains(&key.as_str()));
    if repeats {
        tracing::debug!(
            camera = id,
            ?repeated,
            "grader: a write that changes nothing"
        );
    }
    !repeats
}

fn shown(c: &CameraGrade, seen: Option<GradeStatus>) -> GradeStatus {
    match c.mode {
        GradeMode::Off => GradeStatus::Off,
        GradeMode::Propose => seen.unwrap_or(GradeStatus::Ready),
        GradeMode::Auto => seen.unwrap_or(GradeStatus::Measuring),
    }
}

/// The camera's present state, while it answers.
pub(crate) fn relay_state(state: &AppState, id: &str) -> Option<RelayState> {
    let live = state.live.borrow();
    let view = live.cameras.iter().find(|c| c.id == id)?;
    view.state.clone().filter(|s| s.online)
}

/// What camera `id` reports, without the colours it lost ([`crate::keep`]): that they are gone is
/// nobody's change, and neither is their return. What `written` asked for counts.
pub(super) fn its_own(
    state: &AppState,
    id: &str,
    relay: &RelayState,
    written: &[GradeChange],
) -> Values {
    let values = Values::of(relay);
    if !state.agg.keep().lost(id, relay) {
        return values;
    }
    let mut keys = vec![KELVIN, TINT];
    keys.extend(written.iter().map(|c| c.key.as_str()));
    values.only(&keys)
}

/// Starts the task of every camera with a preview. A camera whose grader is off costs one look at
/// its settings a second.
pub fn start(state: &AppState) {
    for cam in &state.config.cameras {
        if cam.ndi_preview.is_none() {
            continue;
        }
        ride_run::start(state, cam);
        let (state, cam) = (state.clone(), cam.clone());
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                tick(&state, &cam, wall_clock_ms()).await;
            }
        });
    }
}

/// One look at a camera at `now`.
pub async fn tick(state: &AppState, cam: &CameraConfig, now: u64) {
    let grader = &state.grade;
    let id = cam.id.as_str();
    reassess::ends(state);
    scene_look::follow(state, now);
    let settings = grader.store.camera(id);
    let asked = grader.live(id, |l| {
        l.asked_ms
            .is_some_and(|at| at <= now && now - at <= DEMAND_MS)
    });
    match settings.mode {
        GradeMode::Off => return situation::saw(state, id, &settings, GradeStatus::Off, None, now),
        GradeMode::Propose if !asked => {
            grader.live(id, |l| {
                l.looking = false;
                if l.asked_ms.is_none_or(|at| now.abs_diff(at) > KEPT_MS) {
                    l.found = None;
                }
                l.status = None;
            });
            // As the cards say it then.
            situation::saw(state, id, &settings, GradeStatus::Measuring, None, now);
            return;
        }
        _ => {}
    }
    let wait = |status: GradeStatus| {
        let before = grader.live(id, |l| {
            l.memory.unsettle();
            l.advice = None;
            l.reading = None;
            l.picture = None;
            l.status.replace(status)
        });
        if before != Some(status) {
            tracing::info!(camera = id, ?status, "grader: waits");
        }
        situation::saw(state, id, &settings, status, None, now);
        reassess::saw(state, id, status, now);
        scene_look::saw(state, id, status, now);
    };
    if !state.agg.power().is_on() {
        return wait(GradeStatus::ServiceOff);
    }
    // The hand's change is looked for first: it counts whether or not there is a picture.
    let Some(relay) = relay_state(state, id) else {
        return wait(GradeStatus::CameraOffline);
    };
    // shading#100: back from a power cycle without its colours, which come back in a moment. Not a
    // change by hand.
    if state.agg.keep().restoring(id, &relay, now) {
        return wait(GradeStatus::Measuring);
    }
    let values = Values::of(&relay);
    if settings.mode == GradeMode::Auto {
        // The camera's state may be older than a write under way: then it is asked the next time.
        let turn = grader.write_turn(id);
        let Ok(_turn) = turn.try_lock() else { return };
        // The exposure ride may have written since the state was taken.
        if relay_state(state, id).as_ref() != Some(&relay) {
            return;
        }
        let reported = its_own(state, id, &relay, &[]);
        let ridden = grader.rides.own(id, &reported);
        let (foreign, moved) = grader.store.update(id, |c| {
            c.known.forget(&ridden);
            let before = c.known.now.clone();
            let foreign = if c.runs() {
                c.takes(&reported, true)
            } else {
                Vec::new()
            };
            // Not saved for the ride's sake, which moves all the time.
            let moved = |(key, v)| !ridden.contains(&key) && before.get(key) != Some(v);
            let moved = c.known.now.iter().any(moved);
            (foreign, moved)
        });
        if !foreign.is_empty() {
            by_hand(state, id, foreign, now);
        }
        if moved {
            grader.save().await;
        }
        state.previews.grade_wants(id, now);
    }
    let settings = grader.store.camera(id);
    let Some(look) = grader.store.doc().look(&settings.look) else {
        return wait(GradeStatus::NoLook);
    };
    let target = look.on_camera(settings.strength, state.chart.offset(id).as_ref());
    let balance = Balance::of(Some(&relay));
    let skin = state.previews.skin();
    let view = skin.ask(id, balance.now, now);
    if !state
        .previews
        .is_live(id, now, state.config.preview.max_frame_age_ms())
    {
        return wait(GradeStatus::NoPicture);
    }
    let picture = skin.picture(id, now);
    let auto = settings.mode == GradeMode::Auto;
    let white = auto.then(|| common_white(state, now)).flatten();
    if !auto && !grader.live(id, |l| l.looking) {
        let status = grader.live(id, |l| {
            l.reading = skin.reading(id, now);
            l.picture = picture;
            l.target.get_or_insert(target.skin);
            *l.status.insert(l.rests())
        });
        return situation::saw(state, id, &settings, status, None, now);
    }
    let input = Input {
        now_ms: now,
        view,
        picture,
        values: &values,
        corrector: corrector_acts(&values) == Some(true),
        kelvin_range: balance.kelvin_range,
        // A proposal is made for a press, which asks for a confirmation on air.
        scope: if auto {
            scope(state, id, now)
        } else {
            Scope::All
        },
        rides: auto && settings.ride.is_some(),
        target: &target,
        white,
    };
    let retry = grader.live(id, |l| {
        l.retry_ms
            .is_some_and(|at| at > now && at - now <= RETRY_MS)
    });
    let decision = grader.live(id, |l| {
        l.memory.follow(auto, settings.saturation);
        let mut d = l.memory.decide(&input);
        l.reading = skin.reading(id, now);
        l.target = Some(SkinReading {
            color: aim(&input),
            ..target.skin
        });
        l.picture = picture;
        l.advice = d.advice;
        if !auto {
            if !d.changes.is_empty() {
                d.status = GradeStatus::Proposal;
            }
            if is_result(d.status) {
                l.looking = false;
                l.found = Some((d.status, d.changes.clone()));
            }
        } else if retry {
            d.status = GradeStatus::WriteFailed;
            d.changes.clear();
        }
        if l.status != Some(d.status) {
            tracing::info!(camera = id, status = ?d.status, scope = ?input.scope, reading = ?l.reading, "grader: state");
        }
        l.status = Some(d.status);
        d
    });
    if let Some(wish) = grader.live(id, |l| l.memory.wish()) {
        grader.white().wish(id, wish, now);
    }
    let decided = Some((&input, &decision));
    situation::saw(state, id, &settings, decision.status, decided, now);
    if auto {
        reassess::saw(state, id, decision.status, now);
        scene_look::saw(state, id, decision.status, now);
    }
    if auto && !decision.changes.is_empty() {
        automatic_step(state, cam, decision.changes, input.scope, now).await;
    }
}

/// Somebody made the `changes` at camera `id`. They may lead anywhere, like a press.
fn by_hand(state: &AppState, id: &str, changes: Vec<GradeChange>, now: u64) {
    let grader = &state.grade;
    tracing::info!(
        camera = id,
        ?changes,
        "grader: changed by hand, measures afresh"
    );
    situation::wrote(state, id, On::Event(GradeEvent::Hand), None, &changes, now);
    grader.live(id, |l| l.memory = Memory::default());
    grader
        .store
        .update(id, |c| c.note(now, GradeEvent::Hand, None, changes));
}

/// The white all cameras on automatic have now, as a shift from their looks' own.
fn common_white(state: &AppState, now: u64) -> Option<Shift> {
    let doc = state.grade.store.doc();
    let place = |id: &str, c: &CameraGrade| {
        let values = Values::of(&relay_state(state, id)?);
        let offset = state.chart.offset(id);
        let own = doc.look(&c.look)?.on_camera(c.strength, offset.as_ref());
        let kelvin = values.get(KELVIN)?;
        Some(Shift {
            mired: 1e6 / kelvin - 1e6 / own.balance.kelvin as f64,
            tint: values.get(TINT)? - own.balance.tint as f64,
        })
    };
    let on_auto = doc.cameras.iter().filter(|(_, c)| c.runs());
    // A camera that is gone from the configuration can still be in the file.
    let on_auto = on_auto.filter(|(id, _)| state.config.cameras.iter().any(|c| c.id == **id));
    let group: Vec<(String, Option<Shift>)> =
        on_auto.map(|(id, c)| (id.clone(), place(id, c))).collect();
    let locked = group
        .iter()
        .all(|(id, _)| scope(state, id, now) == Scope::Nothing);
    state.grade.white().common(&group, locked, now)
}

/// The automatic mode's own step, the only write without a person's press beside the exposure ride's.
/// `decided` = what it was allowed to move when it was made.
async fn automatic_step(
    state: &AppState,
    cam: &CameraConfig,
    changes: Vec<GradeChange>,
    decided: Scope,
    now: u64,
) {
    let turn = state.grade.write_turn(&cam.id);
    let _turn = turn.lock().await;
    let go = || {
        // Live may have begun, or the operator cut to this camera, since the decision.
        let may = scope(state, &cam.id, now) == decided && state.grade.store.camera(&cam.id).runs();
        if !may {
            return Err(GradeRefusal::NothingToDo);
        }
        // Before it is sent: also one that fails may reach the camera.
        if decided == Scope::Colours {
            // Somebody may have ended the look since the question above.
            if !state.grade.course().steps(now) {
                return Err(GradeRefusal::NothingToDo);
            }
            state.grade.scene_look().moved();
        }
        Ok(air_now(state, &cam.id))
    };
    // The next look at the camera shows what came of it.
    let _ = write(state, cam, changes, GradeEvent::Step, now, go).await;
}

/// Takes over what the camera has after a write of `changes`, a `step` of the service's own or a
/// person's press. Gives whether it kept another value against that.
pub(super) fn answered(
    state: &AppState,
    cam: &CameraConfig,
    changes: &[GradeChange],
    rs: RelayState,
    step: bool,
    now: u64,
) -> bool {
    let (grader, id) = (&state.grade, cam.id.as_str());
    // The relay names what its reading after the write shows otherwise. The values alone do not
    // tell: a newer press of somebody else can be in them already.
    let kept = !not_applied_of(&values::request(changes), &rs.not_applied).is_empty();
    // A value the camera kept against the step is no hand's.
    let own = |key: &str| kept && changes.iter().any(|c| c.key == key);
    let reported = its_own(state, id, &rs, changes);
    let mut foreign = grader.store.update(id, |c| {
        if step {
            c.takes(&reported, !own(SATURATION))
        } else {
            // A press is the last word itself.
            c.known.foreign(&reported);
            Vec::new()
        }
    });
    foreign.retain(|f| !own(&f.key));
    if !foreign.is_empty() {
        by_hand(state, id, foreign, now);
    }
    state.agg.publish_update(&state.live_tx, cam, rs);
    kept
}

/// Writes `changes` through the relay path every press takes. What is sent is stored first, so a
/// service that dies in between knows its own write at the next start. `go` is asked last, after every
/// wait: whether it may still go out, and whether the camera is on air.
pub(crate) async fn write(
    state: &AppState,
    cam: &CameraConfig,
    changes: Vec<GradeChange>,
    event: GradeEvent,
    now: u64,
    go: impl Fn() -> Result<Air, GradeRefusal>,
) -> Result<(), GradeRefusal> {
    let grader = &state.grade;
    let id = cam.id.as_str();
    let request = values::request(&changes);
    // Beside what was sent before: a slow camera may still show an earlier step late.
    let before = grader.store.update(id, |c| {
        let sent = c.known.sent.with(&changes);
        std::mem::replace(&mut c.known.sent, sent)
    });
    grader.save().await;
    let mut on_air = match go() {
        Ok(air) => air.word(),
        Err(why) => {
            grader.store.update(id, |c| c.known.sent = before);
            return Err(why);
        }
    };
    if event == GradeEvent::Step {
        grader.live(id, |l| l.stepped = Some((Instant::now(), changes.clone())));
    }
    // Stop and undo, which must leave the camera as they say, try once more.
    let mut again = matches!(event, GradeEvent::Restored | GradeEvent::Undone);
    // What a failure names: the values the camera did not take, else everything that was sent.
    let mut missing = Vec::new();
    let taken = loop {
        let result = state.agg.forward_set(cam, &request).await;
        // Also after a failure: the write may have reached the camera.
        state.previews.skin().restart(id, wall_clock_ms().max(now));
        let Ok(answer) = result else { break false };
        // Queued: the next readings tell.
        let Some(rs) = answer else { break true };
        let has = Values::of(&rs);
        let kept = answered(state, cam, &changes, rs, event == GradeEvent::Step, now);
        if !kept {
            break true;
        }
        missing = has.missing(&changes);
        if !again {
            break false;
        }
        again = false;
        // The camera may have come on air meanwhile.
        match go() {
            Ok(air) => on_air = air.word(),
            Err(_) => break false,
        }
        tracing::warn!(
            camera = id,
            ?missing,
            "grader: the camera kept other values, written once more"
        );
    };
    if let Some(c) = changes.iter().find(|c| taken && c.key == SATURATION) {
        grader.rides.regraded(id, now, c.to);
    }
    let logged: Vec<GradeChange> = if taken {
        // What is known to have changed; a whole set of values went out all the same.
        let changed = |c: &GradeChange| !values::same(&c.key, c.from, c.to);
        changes.into_iter().filter(changed).collect()
    } else if missing.is_empty() {
        changes
    } else {
        missing
    };
    let step = event == GradeEvent::Step;
    let done = if taken { event } else { GradeEvent::Failed };
    tracing::info!(camera = id, event = ?done, ?on_air,
        changes = %serde_json::to_string(&logged).unwrap_or_default(), "grader: wrote");
    situation::wrote(state, id, On::Event(done), on_air, &logged, now);
    grader.live(id, |l| {
        if taken {
            l.found = None;
            l.looking = false;
        }
        l.retry_ms = (!taken).then_some(now + RETRY_MS);
        if let (true, Some(last)) = (step, l.stepped.as_mut()) {
            last.0 = Instant::now();
        }
        match (taken, step) {
            (true, true) => l.memory.wrote(now),
            // A person's press may lead anywhere: it is measured afresh.
            (true, false) => {
                l.memory = Memory::default();
                l.status = None;
            }
            (false, _) => {
                l.memory.unsettle();
                l.status = Some(GradeStatus::WriteFailed);
            }
        }
    });
    grader
        .store
        .update(id, |c| c.note(now, done, on_air, logged));
    grader.save().await;
    taken.then_some(()).ok_or(GradeRefusal::NotWritten)
}

/// What the exposure ride of camera `id` does; `None` = it is off.
pub(super) fn ride_state(state: &AppState, id: &str, c: &CameraGrade) -> Option<RideState> {
    c.ride.filter(|_| c.runs()).map(|r| match r.stopped {
        true => RideState::Stopped,
        false => state.grade.rides.state(id),
    })
}

/// The state of camera `id` for a panel; asking keeps a proposing camera measured.
pub fn report(state: &AppState, id: &str, now: u64) -> GradeReport {
    let c = state.grade.store.camera(id);
    let values = relay_state(state, id).map(|s| Values::of(&s));
    let on_air = air_now(state, id).word();
    let skin = state.previews.skin();
    let (faces, face) = (skin.source(id, now), skin.square(id, now));
    let ride = ride_state(state, id, &c);
    state.grade.live(id, |l| {
        l.asked_ms = Some(now);
        let status = shown(&c, l.status);
        let proposal = l.found.as_ref().filter(|_| status == GradeStatus::Proposal);
        GradeReport {
            mode: c.mode,
            look: c.look.clone(),
            strength: c.strength,
            status,
            on_air,
            corrector: values.as_ref().and_then(corrector_acts),
            advice: l.advice,
            reading: l.reading,
            faces,
            face,
            target: l.target,
            picture: l.picture,
            ride,
            proposal: proposal.map(|p| p.1.clone()).unwrap_or_default(),
            undo: values.map(|v| way_back(&c.undo, &v)).unwrap_or_default(),
            log: c.log.clone(),
        }
    })
}

/// What a press of "undo" writes: the values from before, as far as the camera has others now.
pub(crate) fn way_back(undo: &[GradeChange], now: &Values) -> Vec<GradeChange> {
    now.changes_to(&Values::default().with(undo))
}

/// `PUT /api/cameras/<id>/grade`.
pub async fn set(
    state: &AppState,
    cam: &CameraConfig,
    put: GradePut,
    by: &str,
    now: u64,
) -> Result<(), GradeRefusal> {
    if cam.ndi_preview.is_none() {
        return Err(GradeRefusal::NoPreview);
    }
    if put.strength.is_some_and(|s| s > 100) {
        return Err(GradeRefusal::Malformed);
    }
    let grader = &state.grade;
    let (store, id, asked) = (grader.store.clone(), cam.id.clone(), put.clone());
    let changed = blocking(move || {
        store.change(|doc| {
            if let Some(look) = &asked.look {
                doc.look(look).ok_or(GradeRefusal::UnknownLook)?;
            }
            let chosen = asked.look.is_some();
            let c = doc.cameras.entry(id).or_default();
            let was = c.clone();
            c.mode = asked.mode.unwrap_or(c.mode);
            c.look = asked.look.unwrap_or(c.look.clone());
            c.strength = asked.strength.unwrap_or(c.strength);
            if chosen || c.strength != was.strength {
                c.saturation = None;
            }
            if c.mode != was.mode {
                // It begins with whatever the camera has now.
                c.known = Known::start();
                c.ride = c.ride.map(|_| RideSet::default());
            }
            if let Some(on) = asked.ride {
                // Pressed again while it runs it keeps its rest, else the wheel could go on for ever.
                let running = c.ride.filter(|r| !r.stopped);
                c.ride = on.then(|| running.unwrap_or_default());
            }
            if (c.mode, &c.look, c.strength) != (was.mode, &was.look, was.strength)
                || c.ride != was.ride
            {
                c.note(now, GradeEvent::Set, None, Vec::new());
            }
            Ok(c.mode != was.mode)
        })
    })
    .await;
    if put.mode == Some(GradeMode::Off) && changed == Err(GradeRefusal::Write) {
        // Off counts at once, whatever the disk says; the answer still tells of the failure.
        grader.store.update(&cam.id, |c| {
            c.mode = GradeMode::Off;
            c.note(now, GradeEvent::Set, None, Vec::new());
        });
        grader.live(&cam.id, |l| *l = Live::default());
    }
    let changed = changed?;
    tracing::info!(camera = %cam.id, by, ?put, "grader: set");
    grader.live(&cam.id, |l| {
        if changed {
            *l = Live::default();
        } else {
            l.retry_ms = None;
            l.retarget();
        }
    });
    Ok(())
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, GradeRefusal> + Send + 'static,
) -> Result<T, GradeRefusal> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|e| {
        tracing::error!(error = %e, "grader: the save task failed");
        Err(GradeRefusal::Write)
    })
}

/// The camera's present values, for a press.
pub(crate) fn present(state: &AppState, id: &str) -> Result<Values, GradeRefusal> {
    let relay = relay_state(state, id).ok_or(GradeRefusal::NotWritten)?;
    Ok(Values::of(&relay))
}

/// `POST …/grade/suggest`: looks for one suggestion, in place of the last one.
pub fn suggest(state: &AppState, id: &str, now: u64) -> Result<(), GradeRefusal> {
    if state.grade.store.camera(id).mode != GradeMode::Propose {
        return Err(GradeRefusal::NothingToDo);
    }
    state.grade.live(id, |l| {
        *l = Live {
            asked_ms: Some(now),
            looking: true,
            status: Some(GradeStatus::Measuring),
            reading: l.reading,
            target: l.target,
            picture: l.picture,
            ..Live::default()
        }
    });
    Ok(())
}

/// `POST …/grade/apply`: writes the proposal on the screen, whatever the camera has by now.
pub async fn apply(
    state: &AppState,
    cam: &CameraConfig,
    press: &GradePress,
    now: u64,
) -> Result<(), GradeRefusal> {
    let grader = &state.grade;
    let turn = grader.write_turn(&cam.id);
    let _turn = turn.lock().await;
    allowed(state, &cam.id, press.confirm)?;
    let values = present(state, &cam.id)?;
    let found = grader.live(&cam.id, |l| l.found.clone());
    let shown = found.map(|(_, changes)| changes).filter(|changes| {
        !changes.is_empty()
            && (press.proposal.is_empty() || same_changes(&press.proposal, changes))
            && grader.store.camera(&cam.id).mode == GradeMode::Propose
    });
    let changes: Vec<GradeChange> = shown
        .ok_or(GradeRefusal::NothingToDo)?
        .iter()
        .map(|c| values::change(&c.key, values.get(&c.key).unwrap_or(c.from), c.to))
        .collect();
    let back: Vec<GradeChange> = changes
        .iter()
        .map(|c| values::change(&c.key, c.to, c.from))
        .collect();
    // Remembered first: a write whose answer got lost may still have reached the camera.
    let before = grader
        .store
        .update(&cam.id, |c| std::mem::replace(&mut c.undo, back));
    let go = || allowed(state, &cam.id, press.confirm);
    let done = write(state, cam, changes, GradeEvent::Applied, now, go).await;
    if done.is_err_and(|why| why != GradeRefusal::NotWritten) {
        grader.store.update(&cam.id, |c| c.undo = before);
    }
    done
}

/// Whether the panel shows `changes`: a number may come back from JSON with another last digit.
pub(crate) fn same_changes(shown: &[GradeChange], changes: &[GradeChange]) -> bool {
    let one = |(a, b): (&GradeChange, &GradeChange)| {
        let same = |x, y| values::same(&a.key, x, y);
        a.key == b.key && same(a.from, b.from) && same(a.to, b.to)
    };
    shown.len() == changes.len() && shown.iter().zip(changes).all(one)
}

/// `POST …/grade/undo`: the values from before the last applied proposal.
pub async fn undo(
    state: &AppState,
    cam: &CameraConfig,
    confirm: bool,
    now: u64,
) -> Result<(), GradeRefusal> {
    let grader = &state.grade;
    let turn = grader.write_turn(&cam.id);
    let _turn = turn.lock().await;
    allowed(state, &cam.id, confirm)?;
    let values = present(state, &cam.id)?;
    let settings = grader.store.camera(&cam.id);
    // Under a running automatic mode the two would work against each other.
    if way_back(&settings.undo, &values).is_empty() || settings.runs() {
        return Err(GradeRefusal::NothingToDo);
    }
    // All of them: the last reading may be older than what somebody turned at the camera.
    let changes = values.whole_to(&Values::default().with(&settings.undo));
    let go = || allowed(state, &cam.id, confirm);
    write(state, cam, changes, GradeEvent::Undone, now, go).await
}

/// `POST …/grade/stop`: switches the grader off at once, then writes the look's own values. On air
/// the second half needs the confirmation; the grader is off either way.
pub async fn stop(
    state: &AppState,
    cam: &CameraConfig,
    confirm: bool,
    by: &str,
    now: u64,
) -> Result<(), GradeRefusal> {
    let settings = state.grade.store.camera(&cam.id);
    // In memory first: no step begins after this line, even when the file cannot be written.
    state
        .grade
        .store
        .update(&cam.id, |c| c.mode = GradeMode::Off);
    state.grade.live(&cam.id, |l| *l = Live::default());
    if settings.mode != GradeMode::Off {
        tracing::info!(camera = %cam.id, by, "grader: stopped");
        state.grade.store.update(&cam.id, |c| {
            c.note(now, GradeEvent::Set, None, Vec::new());
        });
    }
    let saved = state.grade.save().await;
    // A step that was under way finishes before the look goes out.
    let turn = state.grade.write_turn(&cam.id);
    let _turn = turn.lock().await;
    let values = present(state, &cam.id)?;
    let look = state.grade.store.doc().look(&settings.look);
    let changes = restore(
        &look.ok_or(GradeRefusal::UnknownLook)?,
        settings.strength,
        state.chart.offset(&cam.id).as_ref(),
        &values,
    );
    if changes.is_empty() {
        return Err(GradeRefusal::NoValues);
    }
    let go = || allowed(state, &cam.id, confirm);
    write(state, cam, changes, GradeEvent::Restored, now, go).await?;
    // The camera has the look's own again.
    state.grade.store.update(&cam.id, |c| c.saturation = None);
    state.grade.save().await;
    // Off in memory only: a restart would bring the automatic mode back.
    saved.then_some(()).ok_or(GradeRefusal::Write)
}

/// From the camera's values to the look's own (with the camera's `offset`), also those that `now`
/// shows as right already: it may be an old reading. The corrector only where it acts.
pub fn restore(
    look: &Look,
    strength: u8,
    offset: Option<&Offset>,
    now: &Values,
) -> Vec<GradeChange> {
    let target = look.on_camera(strength, offset);
    let mut to = if corrector_acts(now) == Some(true) {
        target.corrector
    } else {
        Values::default()
    };
    to.set(KELVIN, target.balance.kelvin as f64);
    to.set(TINT, target.balance.tint as f64);
    now.whole_to(&to)
}

/// `PUT /api/looks/<name>`: a look from what camera `cam` has and shows now.
pub async fn save_look(
    state: &AppState,
    name: &str,
    cam: &CameraConfig,
    by: &str,
    now: u64,
) -> Result<(), GradeRefusal> {
    let name = valid_name(name).ok_or(GradeRefusal::InvalidName)?;
    let skin = state.previews.skin();
    let (Some(reading), Some(picture)) = (skin.reading(&cam.id, now), skin.picture(&cam.id, now))
    else {
        return Err(GradeRefusal::NoReading);
    };
    if coloured_light(&reading) {
        return Err(GradeRefusal::ColouredLight);
    }
    let relay = relay_state(state, &cam.id).ok_or(GradeRefusal::NoValues)?;
    let balance = Balance::of(Some(&relay))
        .now
        .ok_or(GradeRefusal::NoValues)?;
    let values = Values::of(&relay);
    // Wheels that do not act are no part of the picture somebody liked.
    let mut corrector = neutral();
    let acts = corrector_acts(&values) == Some(true);
    if acts {
        for (key, _) in neutral().iter() {
            if let Some(v) = values.get(key) {
                corrector.set(key, v);
            }
        }
    }
    let look = Look {
        name,
        camera: Some(cam.id.clone()),
        saved_at_ms: Some(now),
        balance,
        corrector,
        skin: reading,
        black: picture.black,
    };
    // Every camera gets this look, so what only this one needs is no part of it.
    let offset = state.chart.offset(&cam.id);
    let offset = offset.map(|o| if acts { o } else { o.balance_only() });
    let look = look.without(offset.as_ref());
    tracing::info!(by, ?look, "grader: look saved");
    let store = state.grade.store.clone();
    let id = cam.id.clone();
    blocking(move || {
        store.change(|doc| {
            let name = look.name.clone();
            doc.save_look(look)?;
            let these = doc.cameras.iter_mut();
            for (_, c) in these.filter(|(other, c)| **other == id || c.look == name) {
                c.saturation = None;
            }
            Ok(())
        })
    })
    .await?;
    state.grade.retarget_all();
    Ok(())
}

/// `DELETE /api/looks/<name>`.
pub async fn delete_look(
    state: &AppState,
    name: String,
    from: String,
    by: &str,
) -> Result<(), GradeRefusal> {
    tracing::info!(by, name, "grader: look removal asked for");
    let store = state.grade.store.clone();
    let camera = from.clone();
    blocking(move || store.change(|doc| doc.delete_look(&name, &from))).await?;
    // It may have gone over to the default look: a proposal for the old one is void.
    state.grade.retarget(&camera);
    Ok(())
}
