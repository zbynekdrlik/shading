//! The REST relay's colour corrector (shading#83): lift, gamma, gain, offset, contrast, hue,
//! saturation and the luma mix (`colorCorrection/*`), and the explicit switch to a Blackmagic RAW
//! codec, the only codec family the corrector acts with.
//!
//! Its own lane beside the exposure path. The corrector is read at the read floor AFTER the
//! exposure read has been stored and its lock released, and a wheel drag (about ten writes a
//! second) never goes through the exposure write queue, so neither can hold the other up. Every
//! state the session hands out carries the lane's latest values ([`CameraSession::overlay_color`]).
//! The outside-change report watches only the exposure values, so a colour write cannot look like a
//! change made outside shading.
//!
//! Every endpoint is optional: one the camera does not serve (404/501) is asked once per link and
//! noted once at INFO.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use anyhow::Result;
use bkshading_proto::color::{
    is_raw, raw_codec_for, ColorRefused, ColorResource, ColorSet, ColorState, RawCodecAnswer,
    RawCodecRefusal, COLOR_KEY,
};
use bkshading_proto::preset::write_is_empty;
use bkshading_proto::rest::{self, Format, Record, SupportedFormats};
use bkshading_proto::wire::{NotAppliedReason, RelayState, SetRequest};
use serde_json::Value;

use super::rest::{
    camera_err, codec_body, CameraOffline, RestClient, RestError, WriteFailed, REST_TIMEOUT,
};
use super::{lock, not_served, ApplyOutcome, CameraSession, Link};

/// One colour `GET`'s budget. A camera on its own USB link answers in milliseconds, and
/// `GET /api/state` waits for these reads after its own 14 requests (the service gives it 1.5 s).
pub const COLOR_READ_TIMEOUT: Duration = Duration::from_millis(300);

/// How long the codec switch waits for the camera to report the new codec.
pub const CODEC_SETTLE: Duration = Duration::from_millis(3000);

const CODEC_POLL: Duration = Duration::from_millis(100);

/// What the lane knows about the linked camera.
#[derive(Default)]
struct Known {
    parts: ColorState,
    /// The link was lost, or a written value could not be read back: the next state reads the
    /// corrector even inside the read floor.
    unread: bool,
    /// The codec of the last format read.
    codec: Option<String>,
    not_served: BTreeSet<ColorResource>,
    /// Resources whose last read failed (one WARN per streak).
    failing: BTreeSet<ColorResource>,
    /// Why the last colour write was not (all) taken; cleared by the next read.
    refused: Option<NotAppliedReason>,
}

#[derive(Default)]
pub struct ColorLane {
    /// Serialises the lane's camera IO. Never taken while a session lock is held.
    io: Mutex<()>,
    /// Bumped when the link drops: an exchange that began on an older link stores nothing.
    generation: AtomicU64,
    /// A leaf lock: never held across camera IO.
    known: Mutex<Known>,
}

impl ColorLane {
    /// The link dropped: another camera may answer next.
    pub fn forget(&self) {
        let mut known = lock(&self.known);
        self.generation.fetch_add(1, Ordering::SeqCst);
        *known = Known {
            unread: true,
            ..Known::default()
        };
    }

    pub fn set_codec(&self, codec: Option<String>) {
        lock(&self.known).codec = codec;
    }

    /// Whether the next state must read the corrector even inside the read floor.
    pub fn stale(&self) -> bool {
        lock(&self.known).unread
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Runs `f` on the memory unless the link dropped since `generation` was taken.
    fn note<T>(&self, generation: u64, f: impl FnOnce(&mut Known) -> T) -> Option<T> {
        let mut known = lock(&self.known);
        (self.generation() == generation).then(|| f(&mut known))
    }

    /// The corrector to report, `None` when the camera serves none of it or it is not read yet; and
    /// why the last write was not taken.
    fn view(&self) -> (Option<ColorState>, Option<NotAppliedReason>) {
        let known = lock(&self.known);
        let active = known.codec.as_deref().map(is_raw);
        let color = (!known.parts.is_empty()).then_some(ColorState {
            active,
            ..known.parts
        });
        (color, known.refused)
    }

    /// Reads `resources` that the camera is not known to lack and returns those it answered. Stops
    /// at the first one that gets no answer at all. A failed read keeps the last value.
    fn read(
        &self,
        client: &RestClient,
        generation: u64,
        resources: &[ColorResource],
    ) -> Vec<ColorResource> {
        let started = Instant::now();
        let mut fresh = Vec::new();
        let mut missing: Vec<&str> = Vec::new();
        for &r in resources {
            match self.note(generation, |k| k.not_served.contains(&r)) {
                None => return fresh,
                Some(true) => continue,
                Some(false) => {}
            }
            let result = client.get_json::<Value>(r.path());
            let error = match result {
                Ok(body) => {
                    let took = self.note(generation, |k| {
                        let took = k.parts.absorb(r, &body);
                        (took, took && k.failing.remove(&r))
                    });
                    match took {
                        None => return fresh,
                        Some((true, recovered)) => {
                            if recovered {
                                tracing::info!(
                                    endpoint = r.path(),
                                    "colour corrector read works again"
                                );
                            }
                            fresh.push(r);
                            continue;
                        }
                        Some((false, _)) => RestError::Decode(format!(
                            "{}: a number is missing in {body}",
                            r.path()
                        )),
                    }
                }
                Err(e) => e,
            };
            if not_served(&error) {
                missing.push(r.path());
                self.note(generation, |k| k.not_served.insert(r));
                continue;
            }
            if self.note(generation, |k| k.failing.insert(r)) == Some(true) {
                tracing::warn!(endpoint = r.path(), error = %error, "colour corrector read failed; its last value stays (logged once until it works)");
            }
            if matches!(error, RestError::Transport(_)) {
                break;
            }
        }
        if !missing.is_empty() {
            tracing::info!(camera = %client.addr, endpoints = ?missing, "the camera does not serve these colour corrector endpoints");
        }
        tracing::debug!(
            camera = %client.addr, resources = resources.len(),
            duration_ms = started.elapsed().as_millis() as u64, "colour corrector read"
        );
        fresh
    }
}

impl CameraSession {
    fn color_reader(&self, link: &Link) -> RestClient {
        RestClient::new(
            link.client.addr.clone(),
            COLOR_READ_TIMEOUT.min(link.client.timeout),
        )
    }

    /// The corrector's read, at the read floor or when it is [`ColorLane::stale`]. Skipped while a colour write holds the lane: the
    /// write reads its own values back.
    pub(super) fn read_color(&self) {
        let _io = match self.color.io.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let generation = self.color.generation();
        let Some(link) = lock(&self.link).clone() else {
            return;
        };
        self.color.note(generation, |k| {
            k.refused = None;
            // Also when a part then fails: it is asked again at the floor, not at every state.
            k.unread = false;
        });
        self.color
            .read(&self.color_reader(&link), generation, &ColorResource::ALL);
    }

    /// Puts the lane's latest values into a state about to be handed out.
    pub(super) fn overlay_color(&self, mut state: RelayState) -> RelayState {
        if !state.online {
            return state;
        }
        let (color, refused) = self.color.view();
        state.color = color;
        if let Some(reason) = refused {
            if !state.not_applied.iter().any(|k| k == COLOR_KEY) {
                state.not_applied.push(COLOR_KEY.into());
            }
            state.not_applied_reason.insert(COLOR_KEY.into(), reason);
        }
        state
    }

    /// `PUT /api/params` (the entry point): the exposure values go through the write queue as
    /// before, the colour through its own lane. Out-of-range colour refuses the whole request
    /// before any write.
    pub fn submit(self: &Arc<Self>, req: &SetRequest) -> Result<ApplyOutcome> {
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
            let count = self.write_color(color)?;
            return Ok(ApplyOutcome::Applied {
                count,
                state: Box::new(self.latest_state()),
            });
        }
        let outcome = self.submit_params(&params)?;
        // The exposure values are written: a colour that then fails is a value not applied, never
        // a failed request.
        let colored = self.write_color(color).unwrap_or_else(|e| {
            let reason = match e.downcast_ref::<RestError>() {
                Some(RestError::Status { .. }) => NotAppliedReason::CameraRefused,
                _ if e.is::<CameraOffline>() => NotAppliedReason::CameraOffline,
                _ => NotAppliedReason::CameraNotAnswering,
            };
            tracing::warn!(error = %e, "colour part of a SET not written");
            lock(&self.color.known).refused = Some(reason);
            0
        });
        Ok(match outcome {
            ApplyOutcome::Applied { count, state } => ApplyOutcome::Applied {
                count: count + colored,
                state: Box::new(self.overlay(*state)),
            },
            ApplyOutcome::Queued => ApplyOutcome::Queued,
        })
    }

    /// The last read state with the lane's values, without a camera read when there is an online
    /// one (a drag answers ten times a second).
    pub(super) fn latest_state(&self) -> RelayState {
        let cached = lock(&self.read_cache)
            .as_ref()
            .filter(|c| c.state.online)
            .map(|c| c.state.clone());
        match cached {
            Some(state) => self.overlay(state),
            None => {
                *lock(&self.read_cache) = None;
                self.read_state()
            }
        }
    }

    /// One `PUT` per touched resource, then its read-back. Returns the number of PUTs.
    fn write_color(&self, set: &ColorSet) -> Result<usize> {
        let plan = set.plan()?;
        let _io = lock(&self.color.io);
        // Before the link: values read over a link that drops meanwhile store nothing.
        let generation = self.color.generation();
        let link = self.link().map_err(|_| CameraOffline)?;
        tracing::info!(set = %set.summary(), writes = plan.len(), camera = %link.client.addr, "colour SET");
        let mut written: Vec<ColorResource> = Vec::new();
        let mut failed: Option<anyhow::Error> = None;
        for w in &plan {
            if w.optional
                && self
                    .color
                    .note(generation, |k| k.not_served.contains(&w.resource))
                    == Some(true)
            {
                continue;
            }
            let body = w.body.to_string();
            match link.client.put_quiet(w.resource.path(), &body) {
                Ok(()) => written.push(w.resource),
                Err(WriteFailed { error, .. }) if w.optional && not_served(&error) => {}
                Err(WriteFailed { error, request }) => {
                    let gone = matches!(error, RestError::Transport(_));
                    let what = if gone { "did not answer" } else { "refused" };
                    let msg = format!("camera {} {what} {request}: {error}", link.client.addr);
                    if gone {
                        self.drop_link("a colour write got no answer");
                        return Err(camera_err(error, msg));
                    }
                    failed = Some(camera_err(error, msg));
                    break;
                }
            }
        }
        // Also after a refusal: what was written before it is on the camera. A lane that knows
        // nothing yet (the link was just found) reads all of it, so no state shows half a corrector.
        let unread = self
            .color
            .note(generation, |k| k.unread || k.parts.is_empty())
            == Some(true);
        let back: &[ColorResource] = if unread {
            &ColorResource::ALL
        } else {
            &written
        };
        let fresh = self.color.read(&self.color_reader(&link), generation, back);
        let kept = self.color.note(generation, |k| {
            // Only what was read back can say the camera kept another value.
            let kept: Vec<&str> = written
                .iter()
                .filter(|r| fresh.contains(r))
                .filter(|r| !set.taken(**r, &k.parts))
                .map(|r| r.path())
                .collect();
            // A value that could not be read back is read again with the next state.
            k.unread = !written.iter().all(|r| fresh.contains(r));
            k.refused = (!kept.is_empty()).then_some(NotAppliedReason::CameraKeptValue);
            kept
        });
        if let Some(kept) = kept.filter(|k| !k.is_empty()) {
            tracing::warn!(endpoints = ?kept, set = %set.summary(), "colour write(s) NOT applied by the camera");
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(written.len()),
        }
    }

    /// `POST /api/color/raw-codec`: changes only the codec of the camera's format to a Blackmagic
    /// RAW one it lists for its current resolution and frame rate. Explicit, never a side effect of
    /// a colour write; never while the camera records, or when it does not say whether it does.
    pub fn switch_to_raw(&self) -> RawCodecAnswer {
        let link = match self.link() {
            Ok(l) => l,
            Err(_) => return RawCodecAnswer::refused(RawCodecRefusal::CameraOffline),
        };
        // A frame-rate write sends the whole format too: never both at once.
        let format_io = lock(&self.format_io);
        let answer = match self.change_codec(&link) {
            Ok(codec) => RawCodecAnswer::on(codec),
            Err(refusal) => {
                tracing::warn!(camera = %link.client.addr, refusal = ?refusal, "switch to Blackmagic RAW not made");
                return RawCodecAnswer::refused(refusal);
            }
        };
        drop(format_io);
        *lock(&self.read_cache) = None;
        RawCodecAnswer {
            state: Some(Box::new(self.read_state())),
            ..answer
        }
    }

    /// Forgets the link after a request without an answer, and the read cache with it: the next
    /// state is a real read, not the last one without its colours.
    pub(super) fn drop_link(&self, why: &str) {
        self.forget_link(why);
        *lock(&self.read_cache) = None;
    }

    /// The refusal a failed request of the switch means.
    fn codec_refusal(&self, e: &RestError) -> RawCodecRefusal {
        if matches!(e, RestError::Transport(_)) {
            self.drop_link("a codec request got no answer");
            RawCodecRefusal::CameraNotAnswering
        } else {
            RawCodecRefusal::CameraRefused
        }
    }

    /// The switch itself: the codec the camera is on afterwards, or why it was not changed.
    fn change_codec(&self, link: &Link) -> std::result::Result<String, RawCodecRefusal> {
        let client = &link.client;
        let current: Value = client
            .get_json(rest::FORMAT)
            .map_err(|e| self.codec_refusal(&e))?;
        let format: Format =
            serde_json::from_value(current.clone()).map_err(|_| RawCodecRefusal::CameraRefused)?;
        if let Some(codec) = format.codec.clone().filter(|c| is_raw(c)) {
            return Ok(codec);
        }
        let supported: SupportedFormats = client
            .get_json(rest::SUPPORTED_FORMATS)
            .map_err(|e| self.codec_refusal(&e))?;
        let target = raw_codec_for(&format, &supported).ok_or(RawCodecRefusal::NoRawCodec)?;
        // Right before the write, so a recording started meanwhile is seen.
        match client.get_json::<Record>(rest::RECORD) {
            Ok(Record {
                recording: Some(false),
            }) => {}
            Ok(Record {
                recording: Some(true),
            }) => return Err(RawCodecRefusal::Recording),
            Ok(Record { recording: None }) => return Err(RawCodecRefusal::RecordingUnknown),
            Err(e @ RestError::Transport(_)) => return Err(self.codec_refusal(&e)),
            Err(e) => {
                tracing::warn!(endpoint = rest::RECORD, error = %e, "the camera does not say whether it records");
                return Err(RawCodecRefusal::RecordingUnknown);
            }
        }
        tracing::info!(camera = %client.addr, from = ?format.codec, to = %target, "switching the camera to Blackmagic RAW (asked for in the panel)");
        // A format change may move the shutter or the ISO on the camera: shading did it, so it is
        // no change from outside.
        lock(&self.drift).forget();
        let result = client.put(rest::FORMAT, Some(&codec_body(&current, &target)));
        let settled = match result {
            Ok(()) => self.wait_for_raw(client),
            Err(WriteFailed { error, .. }) => Err(self.codec_refusal(&error)),
        };
        lock(&self.drift).forget();
        settled
    }

    /// Waits until the camera reports a Blackmagic RAW codec. It may miss a few answers while it
    /// changes the format.
    fn wait_for_raw(&self, client: &RestClient) -> std::result::Result<String, RawCodecRefusal> {
        let deadline = Instant::now() + CODEC_SETTLE;
        loop {
            let read = client.get_json::<Format>(rest::FORMAT);
            if let Some(codec) = read.as_ref().ok().and_then(|f| f.codec.clone()) {
                if is_raw(&codec) {
                    tracing::info!(camera = %client.addr, codec = %codec, "the camera is on Blackmagic RAW");
                    return Ok(codec);
                }
            }
            if Instant::now() >= deadline {
                return Err(match read {
                    Ok(_) => RawCodecRefusal::CameraKeptCodec,
                    Err(e) => self.codec_refusal(&e),
                });
            }
            std::thread::sleep(CODEC_POLL);
        }
    }
}

/// A Bluetooth camera has no corrector shading writes yet (shading#83): its colour part of a SET is
/// left out of the write and named, a colour-only SET is refused.
pub fn without_color(
    req: &SetRequest,
    submit: impl FnOnce(&SetRequest) -> Result<ApplyOutcome>,
) -> Result<ApplyOutcome> {
    if req.color.is_none() {
        return submit(req);
    }
    if let Some(color) = &req.color {
        color.validate()?;
    }
    let params = SetRequest {
        color: None,
        ..req.clone()
    };
    if write_is_empty(&params) {
        return Err(ColorRefused::NoCorrector.into());
    }
    Ok(match submit(&params)? {
        ApplyOutcome::Applied { count, mut state } => {
            state.not_applied.push(COLOR_KEY.into());
            state
                .not_applied_reason
                .insert(COLOR_KEY.into(), NotAppliedReason::NotInChoices);
            ApplyOutcome::Applied { count, state }
        }
        queued => queued,
    })
}

const _: () = assert!(COLOR_READ_TIMEOUT.as_millis() < REST_TIMEOUT.as_millis());
