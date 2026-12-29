//! The IO of the exposure ride (shading#130): per camera a task that takes the light on the face from
//! every picture, asks [`super::ride`] and writes its steps. The rules are there.
//!
//! It is the one thing that writes to a camera while the venue is live, also in program, and it writes
//! only the luma of the gamma wheel and the saturation that belongs to it. Every write takes the
//! camera's turn, like all others of the grader. It keeps apart from [`super::run`]: that one never
//! moves the wheel of a camera whose ride is on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::grade::RideState;
use bkshading_proto::wire::SetRequest;
use tokio::sync::OwnedMutexGuard;
use tokio::time::MissedTickBehavior;

use super::ride::{Input, Ride, Step, TICK_MS};
use super::run::{air_now, answered, in_preview, relay_state, Air};
use super::situation::{self, On};
use super::values::{self, change, same, Values, GAMMA_LUMA, SATURATION};
use crate::config::CameraConfig;
use crate::http::AppState;
use crate::preview::store::wall_clock_ms;

/// After a write that the camera did not take.
const RETRY_MS: u64 = 5_000;
/// The longest pause: a write that hung until its timeout, and the retry after it.
const PAUSE_MS: u64 = 20_000;
/// How long a hand's write waits for a step that is under way.
const LAST_STEP: Duration = Duration::from_millis(500);

/// What is known of one camera's ride. Lives only in memory.
#[derive(Default)]
struct Riding {
    ride: Ride,
    state: Option<RideState>,
    /// The last look at the switcher: in program or not, in preview.
    place: Option<(Air, bool)>,
    /// Whose face the last readings are.
    person: Option<u32>,
    /// No step before this time.
    next_ms: u64,
    moving: Option<Movement>,
}

/// The steps from one rest of the wheel to the next.
struct Movement {
    /// What the camera had before them.
    from: Values,
    /// `from` with every step sent so far.
    to: Values,
}

/// The rides of all cameras. Cheap to clone.
#[derive(Clone, Default)]
pub struct Rides(Arc<Mutex<HashMap<String, Riding>>>);

impl Rides {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Riding>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Riding) -> T) -> T {
        f(self.lock().entry(id.to_string()).or_default())
    }

    /// It begins anew with whatever the camera has then. Gives the movement under way.
    fn forget(&self, id: &str) -> Option<Movement> {
        self.lock().remove(id)?.moving
    }

    /// The keys of `values` that the ride of `id` explains, however late the reading is.
    pub(super) fn own(&self, id: &str, values: &Values) -> Vec<&'static str> {
        let rides = self.lock();
        let Some(r) = rides.get(id) else {
            return Vec::new();
        };
        let mut keys = vec![GAMMA_LUMA, SATURATION];
        keys.retain(|key| values.get(key).is_some_and(|v| r.ride.had(key, v)));
        keys
    }

    /// The grader wrote a saturation of its own.
    pub(super) fn regraded(&self, id: &str, now: u64, saturation: f64) {
        if let Some(r) = self.lock().get_mut(id) {
            r.ride.regraded(now, saturation);
        }
    }

    pub(super) fn state(&self, id: &str) -> RideState {
        let rides = self.lock();
        rides
            .get(id)
            .and_then(|r| r.state)
            .unwrap_or(RideState::Holding)
    }
}

/// The ride of `id` ends or begins anew.
fn forget(state: &AppState, id: &str, now: u64) {
    if let Some(movement) = state.grade.rides.forget(id) {
        moved(state, id, &movement, now);
    }
}

/// One line in the record for a whole movement, also for one that broke off. It says what was sent: what
/// the camera has by now can be a hand's.
fn moved(state: &AppState, id: &str, movement: &Movement, now: u64) {
    let changes = movement.from.changes_to(&movement.to);
    if !changes.is_empty() {
        let on_air = air_now(state, id).word();
        situation::wrote(state, id, On::Word("ride"), on_air, &changes, now);
    }
}

/// Starts the task of `cam`. While its ride is off that is one look at the settings per tick.
pub(super) fn start(state: &AppState, cam: &CameraConfig) {
    let (state, cam) = (state.clone(), cam.clone());
    tokio::spawn(async move {
        // Between two looks of the grader's own task, so that they do not take turns from each other.
        let begin = tokio::time::Instant::now() + Duration::from_millis(TICK_MS / 2);
        let mut ticker = tokio::time::interval_at(begin, Duration::from_millis(TICK_MS));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            tick(&state, &cam, wall_clock_ms()).await;
        }
    });
}

/// One look at `now`.
pub async fn tick(state: &AppState, cam: &CameraConfig, now: u64) {
    let grader = &state.grade;
    let id = cam.id.as_str();
    let Some(set) = grader.store.ride(id).filter(|r| !r.stopped) else {
        return forget(state, id, now);
    };
    state.previews.ride_wants(id, now);
    let turn = grader.write_turn(id);
    let Ok(_turn) = turn.try_lock() else { return };
    // After an outage the camera has what the colour keeper gave it back, or what it had.
    let relay = relay_state(state, id).filter(|s| {
        let keep = state.agg.keep();
        state.agg.power().is_on() && !keep.restoring(id, s, now) && !keep.lost(id, s)
    });
    let Some(values) = relay.as_ref().map(Values::of) else {
        return forget(state, id, now);
    };
    let holds = || {
        grader
            .rides
            .with(id, |r| r.state = Some(RideState::Holding));
    };
    let Some(wheel) = values.get(GAMMA_LUMA) else {
        return holds();
    };
    let rest = match set.rest {
        Some(rest) => rest,
        None => {
            // Just switched on, maybe again after a hand.
            forget(state, id, now);
            grader.store.update(id, |c| {
                if let Some(ride) = &mut c.ride {
                    ride.rest = Some(wheel);
                }
            });
            grader.save().await;
            tracing::info!(camera = id, rest = wheel, "ride: on");
            wheel
        }
    };
    let grade = grader.store.camera(id);
    let Some(look) = grader.store.look(&grade.look) else {
        return holds();
    };
    let target = look.on_camera(grade.strength, state.chart.offset(id).as_ref());
    let place = (air_now(state, id), in_preview(state, id));
    let lights = state.previews.skin().lights(id, now);
    let (step, stopped, ended) = grader.rides.with(id, |r| {
        if r.place.replace(place).is_some_and(|before| before != place) {
            r.ride.cut();
        }
        for (at_ms, light, person) in lights {
            let same = r.person.replace(person).is_none_or(|p| p == person);
            r.ride.saw(at_ms, light, same);
        }
        let d = r.ride.decide(&Input {
            now_ms: now,
            values: &values,
            target: &target,
            rest,
            hand: grade.saturation,
        });
        if r.state.replace(d.state) != Some(d.state) {
            tracing::info!(camera = id, state = ?d.state, ?place, wheel, "ride: state");
        }
        let ended = if d.state == RideState::Moving {
            r.moving.get_or_insert_with(|| Movement {
                from: values.clone(),
                to: values.clone(),
            });
            None
        } else {
            r.moving.take()
        };
        // A clock that stepped back does not hold it.
        let waits = r.next_ms > now && r.next_ms - now <= PAUSE_MS;
        let step = d.step.filter(|_| !waits);
        (step, d.state == RideState::Stopped, ended)
    });
    if let Some(movement) = &ended {
        moved(state, id, movement, now);
    }
    if stopped {
        stop(state, id, wheel).await;
    } else if let Some(Movement { from, .. }) = ended {
        tracing::info!(
            camera = id,
            from = from.get(GAMMA_LUMA),
            to = wheel,
            "ride: moved"
        );
        // The single steps are not saved.
        grader.save().await;
    }
    if let Some(step) = step {
        write(state, cam, &values, step, now).await;
    }
}

/// A hand has the wheel now, until a person switches the ride on again.
async fn stop(state: &AppState, id: &str, wheel: f64) {
    let stopped = state.grade.store.update(id, |c| match &mut c.ride {
        Some(ride) if !ride.stopped => {
            ride.stopped = true;
            true
        }
        _ => false,
    });
    if stopped {
        tracing::info!(camera = id, wheel, "ride: stopped by a hand on the wheel");
        state.grade.save().await;
    }
}

/// Somebody sends `req` to camera `id` through the service. A colour waits for a step of the ride that is
/// under way, and no other begins until the caller drops what this gives. Another brightness of the
/// wheel than the camera has stops the ride, another saturation is kept as a hand's.
pub(crate) async fn hand(
    state: &AppState,
    id: &str,
    req: &SetRequest,
) -> Option<OwnedMutexGuard<()>> {
    let color = req.color.as_ref()?;
    state.grade.store.ride(id).filter(|r| !r.stopped)?;
    let turn = state.grade.write_turn(id).lock_owned();
    // A relay that does not answer must not hold the person's write.
    let turn = tokio::time::timeout(LAST_STEP, turn).await.ok();
    let color = color.resolved();
    let asked = color.gamma.and_then(|wheel| wheel.luma);
    let has = relay_state(state, id).map(|s| Values::of(&s));
    let other = |key: &str, asked: &f64| {
        let has = has.as_ref().and_then(|v| v.get(key));
        !has.is_some_and(|has| same(key, has, *asked))
    };
    // The grader itself would take a value the ride had a moment ago for the ride's.
    if let Some(asked) = color.saturation.filter(|v| other(SATURATION, v)) {
        let store = &state.grade.store;
        let before = store.update(id, |c| c.saturation.replace(asked));
        // Not for every message of a drag.
        if before.is_none() {
            state.grade.save().await;
        }
    }
    if let Some(asked) = asked.filter(|v| other(GAMMA_LUMA, v)) {
        stop(state, id, asked).await;
    }
    turn
}

/// Sends one step, under the camera's turn. Not saved and not in the panel's log: there are twenty in a
/// second.
async fn write(state: &AppState, cam: &CameraConfig, has: &Values, step: Step, now: u64) {
    let grader = &state.grade;
    let id = cam.id.as_str();
    // A hand may have come since the decision.
    if grader.store.ride(id).is_none_or(|r| r.stopped) {
        return;
    }
    let to = [
        (GAMMA_LUMA, Some(step.gamma)),
        (SATURATION, step.saturation),
    ];
    let changes: Vec<_> = to
        .into_iter()
        .filter_map(|(key, to)| Some(change(key, has.get(key)?, to?)))
        .filter(|c| c.from != c.to)
        .collect();
    let request = values::request(&changes);
    grader
        .store
        .update(id, |c| c.known.sent = c.known.sent.with(&changes));
    grader.rides.with(id, |r| {
        r.ride.sends(now, &step);
        if let Some(movement) = &mut r.moving {
            movement.to = movement.to.with(&changes);
        }
    });
    let started = Instant::now();
    let answer = state.agg.forward_set(cam, &request).await;
    let took_ms = started.elapsed().as_millis() as u64;
    let taken = match answer {
        // Queued: the next readings tell.
        Ok(None) => true,
        Ok(Some(rs)) => {
            let wheel = Values::of(&rs).get(GAMMA_LUMA);
            // Without its saturation it is still a step.
            !answered(state, cam, &changes, rs, true, now)
                || wheel.is_some_and(|v| same(GAMMA_LUMA, v, step.gamma))
        }
        // It may be in the camera all the same: the next readings tell that too.
        Err(_) => false,
    };
    tracing::debug!(camera = id, ?step, taken, took_ms, "ride: wrote");
    if !taken {
        tracing::warn!(camera = id, ?step, "ride: the camera did not take a step");
    }
    grader.rides.with(id, |r| {
        let done = now + took_ms;
        if taken {
            r.ride.wrote(done);
        }
        // A slow relay gets fewer steps, so there is a turn for the others too.
        r.next_ms = done
            + match taken {
                // It leaves time enough between two looks.
                true if took_ms < TICK_MS => 0,
                true => took_ms.min(RETRY_MS),
                false => RETRY_MS,
            };
    });
}
