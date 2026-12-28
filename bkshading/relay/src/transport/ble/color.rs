//! The colour corrector over Bluetooth (shading#83), in a lane of its own beside the exposure, as
//! over REST ([`crate::transport::color`]).
//!
//! What the camera reported on this link is offered and written ([`ble_color`]); a camera that
//! reports nothing of it has no `color`. A wheel is dragged at about ten writes a second, faster than
//! a weak radio may take them: writes that wait are put together into one, the later value of each
//! part wins, and all of them get its result. The camera does not echo a write, so the written value
//! stands until the next state dump, as the exposure values do; it is never an outside change.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use anyhow::Result;
use bkshading_proto::ble_color::{ble_color, plan_ble_color, BleColorPlan};
use bkshading_proto::color::{ColorRefused, ColorSet, ColorState, COLOR_KEY};
use bkshading_proto::preset::write_is_empty;
use bkshading_proto::wire::{NotAppliedReason, RelayState, SetRequest};

use super::{hex, lock, ApplyOutcome, BleLinkError, BleSession, Pending};

/// What a batch was planned on (`None` = the camera reports no corrector), once it is written.
type Written = std::result::Result<Option<ColorState>, BleLinkError>;

/// Colour writes put together into one.
struct Batch {
    set: ColorSet,
    /// How many writes are in it, and when the first one came.
    writes: usize,
    asked: Instant,
    result: Arc<OnceLock<Written>>,
}

impl Batch {
    fn new() -> Self {
        Batch {
            set: ColorSet::default(),
            writes: 0,
            asked: Instant::now(),
            result: Arc::default(),
        }
    }
}

/// Lets reconnects start again after a colour write, also when it panicked.
struct Writing<'a>(&'a BleSession);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        lock(&self.0.shared.state).writing_color = false;
    }
}

#[derive(Default)]
pub(super) struct ColorLane {
    /// The writes that wait for the one on its way.
    waiting: Mutex<Option<Batch>>,
    /// Held while a batch is written.
    gate: Mutex<()>,
}

/// `set` planned on what the camera reports; refused when nothing of it can be written.
fn own_plan(
    set: &ColorSet,
    known: Option<&ColorState>,
) -> std::result::Result<BleColorPlan, ColorRefused> {
    known
        .map(|k| plan_ble_color(set, k))
        .filter(|p| !p.writes.is_empty())
        .ok_or(ColorRefused::NoCorrector)
}

fn name_color(state: &mut RelayState, reason: NotAppliedReason) {
    state.not_applied.push(COLOR_KEY.into());
    state.not_applied_reason.insert(COLOR_KEY.into(), reason);
}

impl BleSession {
    /// Writes a SET over BLE: the entry point of `PUT /api/params`. The exposure values go first; a
    /// colour that then fails is a value not applied, never a failed request. An out-of-range colour
    /// refuses the whole request before any write.
    pub fn submit(&self, req: &SetRequest) -> Result<ApplyOutcome> {
        let Some(color) = req.color.as_deref().filter(|c| !c.is_empty()) else {
            return self.submit_params(req);
        };
        color.validate().inspect_err(|e| {
            tracing::warn!(set = %color.summary(), error = %e, "colour SET refused before any write");
        })?;
        let params = SetRequest {
            color: None,
            ..req.clone()
        };
        if write_is_empty(&params) {
            let plan = self.write_color(color)?;
            let mut state = self.read_state();
            if plan.left_out {
                name_color(&mut state, NotAppliedReason::NotInChoices);
            }
            return Ok(ApplyOutcome::Applied {
                count: plan.writes.len(),
                state: Box::new(state),
            });
        }
        let ApplyOutcome::Applied { count, mut state } = self.submit_params(&params)? else {
            return Ok(ApplyOutcome::Queued);
        };
        let colored = match self.write_color(color) {
            Ok(plan) => {
                if plan.left_out {
                    name_color(&mut state, NotAppliedReason::NotInChoices);
                }
                plan.writes.len()
            }
            Err(e) => {
                tracing::warn!(error = %e, "colour part of a SET not written");
                let reason = match e.downcast_ref::<BleLinkError>() {
                    None => NotAppliedReason::NotInChoices,
                    Some(BleLinkError::Write(_)) => NotAppliedReason::CameraNotAnswering,
                    Some(_) => NotAppliedReason::CameraOffline,
                };
                name_color(&mut state, reason);
                0
            }
        };
        state.color = ble_color(&lock(&self.shared.state).model);
        Ok(ApplyOutcome::Applied {
            count: count + colored,
            state,
        })
    }

    /// The exposure packets that wait for the radio, and the colour writes put together so far (for
    /// the tests).
    #[doc(hidden)]
    pub fn waiting(&self) -> (usize, usize) {
        let colours = lock(&self.color.waiting).as_ref().map_or(0, |b| b.writes);
        (self.radio.exposure_waiting(), colours)
    }

    /// The corrector as it is known now, `None` while a link or its first dump is on its way.
    fn known_color(&self) -> Option<Option<ColorState>> {
        let s = lock(&self.shared.state);
        let first_dump = s.dump.as_ref().is_some_and(|d| d.fresh);
        (s.link_usable() && s.has_state() && !first_dump).then(|| ble_color(&s.model))
    }

    /// Writes `set`, alone or together with the writes that wait with it, and returns its own part.
    fn write_color(&self, set: &ColorSet) -> Result<BleColorPlan> {
        // A camera without a corrector is told at once, also while it reconnects.
        if let Some(known) = self.known_color() {
            own_plan(set, known.as_ref())?;
        }
        let result = {
            let mut waiting = lock(&self.color.waiting);
            let batch = waiting.get_or_insert_with(Batch::new);
            batch.set = batch.set.then(set);
            batch.writes += 1;
            batch.result.clone()
        };
        let _gate = lock(&self.color.gate);
        if result.get().is_none() {
            // Nobody took the batch meanwhile, so it is the one that waits. Taken in a statement of
            // its own: the lock must be free while it is written, or nobody could join the next one.
            let batch = lock(&self.color.waiting).take();
            if let Some(batch) = batch {
                let _ = batch.result.set(self.write_batch(&batch));
            }
        }
        let known = match result.get() {
            Some(written) => written.clone()?,
            // Only after a panic in the writer.
            None => return Err(BleLinkError::Write("the colour write broke off".into()).into()),
        };
        Ok(own_plan(set, known.as_ref())?)
    }

    fn write_batch(&self, batch: &Batch) -> Written {
        let set = &batch.set;
        let link = lock(&self.link).clone().ok_or(BleLinkError::NotConnected)?;
        let known = {
            let mut s = self.wait_for_link(batch.asked)?;
            let Some(known) = ble_color(&s.model) else {
                return Ok(None);
            };
            s.writing_color = true;
            known
        };
        let started = Instant::now();
        let plan = plan_ble_color(set, &known);
        let sent = {
            let _writing = Writing(self);
            self.send_colors(&*link, &plan)
        };
        let ms = started.elapsed().as_millis() as u64;
        match &sent {
            Ok(()) => tracing::info!(
                set = %set.summary(), asked = batch.writes, writes = plan.writes.len(), left_out = plan.left_out, ms,
                "Bluetooth colour SET written, unconfirmed until the camera's next state dump"
            ),
            Err(e) => {
                tracing::warn!(set = %set.summary(), error = %e, ms, "Bluetooth colour SET failed")
            }
        }
        sent.map(|()| Some(known))
    }

    fn send_colors(
        &self,
        link: &dyn super::BleLink,
        plan: &BleColorPlan,
    ) -> std::result::Result<(), BleLinkError> {
        for (i, cmd) in plan.writes.iter().enumerate() {
            let packet = cmd
                .encode()
                .map_err(|e| BleLinkError::Write(e.to_string()))?;
            self.radio.color(link, &packet).map_err(|e| match e {
                BleLinkError::NotConnected if i > 0 => BleLinkError::LostAfterWrite,
                e => e,
            })?;
            tracing::debug!(param = %cmd.param, packet = %hex(&packet), "Bluetooth colour packet");
            let mut s = lock(&self.shared.state);
            if s.model.get(cmd.param).is_none() {
                // The link was lost meanwhile: a value kept now would unlock the part for whatever
                // camera comes next.
                return Err(BleLinkError::LostAfterWrite);
            }
            s.model.apply(cmd);
            let now = Instant::now();
            s.pending.insert(
                cmd.param,
                Pending {
                    wrote: Some(cmd.value.clone()),
                    at: now,
                    step: None,
                    from: None,
                    early: None,
                },
            );
            s.last_color_write = Some(now);
        }
        Ok(())
    }
}
