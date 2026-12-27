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
use bkshading_proto::preset::not_applied_of;
use bkshading_proto::wire::SetRequest;

use super::look::Target;
use super::ride::{Input, Ride, Step, TICK_MS};
use super::run::{air_now, by_hand, in_preview, relay_state, Air};
use super::values::{self, change, same, Values, GAMMA_LUMA, SATURATION};
use crate::config::CameraConfig;
use crate::http::AppState;
use crate::preview::store::wall_clock_ms;

/// After a write that the camera did not take.
const RETRY_MS: u64 = 5_000;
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
    /// Where the wheel was when it began to move.
    from: Option<f64>,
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

    /// It begins anew with whatever the camera has then.
    fn forget(&self, id: &str) {
        self.lock().remove(id);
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
    pub(super) fn regraded(&self, id: &str, now: u64, saturation: f64, target: &Target) {
        if let Some(r) = self.lock().get_mut(id) {
            r.ride.regraded(now, saturation, target);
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

/// Starts the task of `cam`. While its ride is off that is one look at the settings per tick.
pub(super) fn start(state: &AppState, cam: &CameraConfig) {
    let (state, cam) = (state.clone(), cam.clone());
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(TICK_MS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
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
        return grader.rides.forget(id);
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
        return grader.rides.forget(id);
    };
    let Some(wheel) = values.get(GAMMA_LUMA) else {
        return;
    };
    let rest = match set.rest {
        Some(rest) => rest,
        None => {
            // Just switched on, maybe again after a hand.
            grader.rides.forget(id);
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
    let Some(look) = grader.store.doc().look(&grade.look) else {
        return;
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
        });
        if r.state.replace(d.state) != Some(d.state) {
            tracing::info!(camera = id, state = ?d.state, ?place, wheel, "ride: state");
        }
        let ended = if d.state == RideState::Moving {
            r.from.get_or_insert(wheel);
            None
        } else {
            r.from.take()
        };
        // A clock that stepped back does not hold it.
        let waits = r.next_ms > now && r.next_ms - now <= RETRY_MS;
        let step = d.step.filter(|_| !waits);
        (step, d.state == RideState::Stopped, ended)
    });
    if stopped {
        stop(state, id, wheel).await;
    } else if let Some(from) = ended {
        tracing::info!(camera = id, from, to = wheel, "ride: moved");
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

/// Somebody sends `req` to camera `id` through the service: with a wheel in it the ride stops before
/// that, so that no step of it lands on the hand's value.
pub(crate) async fn hand(state: &AppState, id: &str, req: &SetRequest) {
    let asked = req.color.as_ref().and_then(|c| c.gamma?.luma);
    let riding = state.grade.store.ride(id).is_some_and(|r| !r.stopped);
    let Some(asked) = asked.filter(|_| riding) else {
        return;
    };
    // A panel sends a whole wheel for one of its colours, with the luma it read a moment ago.
    let mut wheel = Values::default();
    wheel.set(GAMMA_LUMA, asked);
    let has = relay_state(state, id).and_then(|s| Values::of(&s).get(GAMMA_LUMA));
    if has.is_some_and(|has| same(GAMMA_LUMA, has, asked))
        || !state.grade.rides.own(id, &wheel).is_empty()
    {
        return;
    }
    stop(state, id, asked).await;
    let turn = state.grade.write_turn(id);
    // A relay that does not answer must not hold the person's write.
    let _ = tokio::time::timeout(LAST_STEP, turn.lock()).await;
}

/// Sends one step, under the camera's turn. Not saved and not in the panel's log: there are ten in a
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
    let started = Instant::now();
    let answer = state.agg.forward_set(cam, &request).await;
    let took_ms = started.elapsed().as_millis() as u64;
    let taken = match answer {
        // Queued: the next readings tell.
        Ok(None) => true,
        Ok(Some(rs)) => {
            let kept = !not_applied_of(&request, &rs.not_applied).is_empty();
            let mut foreign = grader
                .store
                .update(id, |c| c.takes(&Values::of(&rs), !kept));
            // A value the camera kept against the step is no hand's.
            foreign.retain(|f| !kept || !changes.iter().any(|c| c.key == f.key));
            if !foreign.is_empty() {
                by_hand(grader, id, foreign, now);
            }
            state.agg.publish_update(&state.live_tx, cam, rs);
            !kept
        }
        Err(_) => false,
    };
    tracing::debug!(camera = id, ?step, taken, took_ms, "ride: wrote");
    if !taken {
        tracing::warn!(camera = id, ?step, "ride: the camera did not take a step");
    }
    grader.rides.with(id, |r| {
        if taken {
            r.ride.wrote(now + took_ms, &step);
        }
        // A slow relay gets fewer steps, so there is a turn for the others too.
        r.next_ms = now + if taken { 2 * took_ms } else { RETRY_MS };
    });
}
