//! The REST relay's recording on the camera's own card (shading#87): the state it reports and the
//! start and stop.
//!
//! Its own lane beside the exposure path, like the colour corrector's ([`super::color`]), with two
//! differences, because the owner has to be able to trust this value:
//! - it has its own read floor. The exposure cache is renewed by every write's read-back, so under
//!   steady writes (a drag, the automatic grader) a plain read may not come for minutes;
//! - a value that cannot be read any more is dropped at the second failure in a row, never kept.
//!
//! A start or a stop counts only after the camera itself says so. Nothing here starts or stops a
//! recording on its own.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use bkshading_proto::record::{
    cards, Card, Cards, RecordAnswer, RecordPress, RecordRefusal, RecordingState,
};
use bkshading_proto::rest::{self, Record, WorkingSet};
use bkshading_proto::wire::{OfflineReason, RelayState};

use super::color::COLOR_READ_TIMEOUT;
use super::rest::{RestClient, RestError};
use super::{lock, not_served, read_is_fresh, CameraSession, Link};

/// How long the camera may take to answer the start or the stop itself.
const PRESS_TIMEOUT: Duration = Duration::from_millis(3000);
/// How long it may take afterwards until it says that it records (or stopped).
pub const RECORD_SETTLE: Duration = Duration::from_millis(3000);
const SETTLE_POLL: Duration = Duration::from_millis(150);
/// How long a press waits for the one before it, or for a change of the camera's format.
const TURN_WAIT: Duration = Duration::from_millis(2000);
/// Failed reads in a row until a value counts as unknown.
const MISSES: u32 = 2;
/// After a failed read the camera is asked again this soon, not a whole read floor later: the
/// service raises its alarm after 6 s without a word.
const RETRY_MS: u64 = 2_000;

#[derive(Default)]
struct Known {
    recording: Option<bool>,
    card: Option<Card>,
    no_card: bool,
    read_at_ms: Option<u64>,
    /// Failed reads in a row, of the state and of the cards.
    misses: u32,
    card_misses: u32,
    /// The firmware serves no `transports/0/record`: asked once per link.
    not_served: bool,
    no_card_list: bool,
}

pub struct RecordLane {
    /// Serialises the lane's camera IO.
    io: Mutex<()>,
    /// Bumped when the link drops: an exchange that began on an older link stores nothing.
    generation: AtomicU64,
    /// A leaf lock: never held across camera IO.
    known: Mutex<Known>,
    pub(super) settle: Duration,
}

impl Default for RecordLane {
    fn default() -> Self {
        RecordLane {
            io: Mutex::default(),
            generation: AtomicU64::default(),
            known: Mutex::default(),
            settle: RECORD_SETTLE,
        }
    }
}

/// The lock, or `None` when it is still taken after [`TURN_WAIT`].
fn lock_soon<'a>(m: &'a Mutex<()>) -> Option<MutexGuard<'a, ()>> {
    let deadline = Instant::now() + TURN_WAIT;
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(p)) => return Some(p.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

impl RecordLane {
    /// The link dropped: another camera may answer next.
    pub fn forget(&self) {
        let mut known = lock(&self.known);
        self.generation.fetch_add(1, Ordering::SeqCst);
        *known = Known::default();
    }

    /// Whether the next state has to ask the camera.
    fn due(&self, now_ms: u64, floor_ms: u64) -> bool {
        let known = lock(&self.known);
        let floor_ms = match known.misses {
            0 => floor_ms,
            _ => floor_ms.min(RETRY_MS),
        };
        !known.not_served && !read_is_fresh(known.read_at_ms, now_ms, floor_ms)
    }

    /// Runs `f` on the memory unless the link dropped since `generation` was taken.
    fn note(&self, generation: u64, f: impl FnOnce(&mut Known)) {
        let mut known = lock(&self.known);
        if self.generation.load(Ordering::SeqCst) == generation {
            f(&mut known);
        }
    }

    /// `None` whenever the camera does not say whether it records.
    fn view(&self) -> Option<RecordingState> {
        let known = lock(&self.known);
        let state = match known.recording? {
            true => RecordPress::Start.wants(),
            false => RecordPress::Stop.wants(),
        };
        Some(RecordingState {
            state,
            card: known.card.clone(),
            no_card: known.no_card,
        })
    }

    /// Asks whether the camera records. An answer without the flag is a failed read.
    fn read_recording(
        &self,
        client: &RestClient,
        generation: u64,
        now_ms: u64,
    ) -> Result<bool, RestError> {
        let read = client.get_json::<Record>(rest::RECORD).and_then(|r| {
            r.recording
                .ok_or_else(|| RestError::Decode("an answer without `recording`".into()))
        });
        self.note(generation, |k| {
            k.read_at_ms = Some(now_ms);
            match &read {
                Ok(recording) => {
                    if k.misses >= MISSES {
                        tracing::info!(camera = %client.addr, recording, "the camera says again whether it records");
                    } else if k.recording != Some(*recording) {
                        tracing::info!(camera = %client.addr, recording, "recording on the camera's card");
                    }
                    // A press asks a camera that did not serve it before as well.
                    (k.recording, k.misses, k.not_served) = (Some(*recording), 0, false);
                }
                Err(e) if not_served(e) => {
                    tracing::info!(camera = %client.addr, error = %e, "the camera does not serve its recording state");
                    k.not_served = true;
                    k.recording = None;
                }
                Err(e) => {
                    k.misses = k.misses.saturating_add(1);
                    if k.misses == MISSES {
                        tracing::warn!(camera = %client.addr, error = %e, "the camera does not say whether it records (logged once until it does)");
                    }
                    if k.misses >= MISSES {
                        k.recording = None;
                    }
                }
            }
        });
        read
    }

    /// Asks for the cards.
    fn read_cards(&self, client: &RestClient, generation: u64) -> Result<Cards, RestError> {
        if lock(&self.known).no_card_list {
            return Ok(Cards::Unknown);
        }
        let read = client
            .get_json::<WorkingSet>(rest::WORKING_SET)
            .map(|w| cards(&w));
        self.note(generation, |k| match &read {
            Ok(Cards::In { card, .. }) => {
                (k.card, k.no_card, k.card_misses) = (Some(card.clone()), false, 0);
            }
            Ok(Cards::NoCard) => (k.card, k.no_card, k.card_misses) = (None, true, 0),
            other => {
                if let Err(e) = other {
                    if not_served(e) {
                        tracing::info!(camera = %client.addr, error = %e, "the camera does not serve its list of cards");
                        k.no_card_list = true;
                    }
                }
                k.card_misses = k.card_misses.saturating_add(1);
                if k.card_misses >= MISSES || k.no_card_list {
                    if k.card_misses == MISSES {
                        tracing::warn!(camera = %client.addr, "the camera does not say what is on its card (logged once until it does)");
                    }
                    (k.card, k.no_card) = (None, false);
                }
            }
        });
        read
    }
}

impl CameraSession {
    /// Sets how long a start or stop waits for the camera to follow. Production keeps
    /// [`RECORD_SETTLE`]; tests shorten it.
    pub fn with_record_settle(mut self, settle: Duration) -> Self {
        self.record.settle = settle;
        self
    }

    /// The lane's read, at its own floor. Skipped while a press holds the lane: it reads the
    /// camera itself.
    pub(super) fn read_record(&self) {
        let now_ms = self.clock.now_ms();
        if !self.record.due(now_ms, self.min_read_interval_ms) {
            return;
        }
        let _io = match self.record.io.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let generation = self.record.generation.load(Ordering::SeqCst);
        let Some(link) = lock(&self.link).clone() else {
            return;
        };
        let client = RestClient::new(
            link.client.addr.clone(),
            COLOR_READ_TIMEOUT.min(link.client.timeout),
        );
        let read = self.record.read_recording(&client, generation, now_ms);
        if !matches!(read, Err(RestError::Transport(_))) {
            // Kept in the memory; a failure is counted there.
            let _ = self.record.read_cards(&client, generation);
        }
    }

    /// Puts the lane's latest values into a state about to be handed out.
    pub(super) fn overlay_record(&self, mut state: RelayState) -> RelayState {
        state.recording = state.online.then(|| self.record.view()).flatten();
        state
    }

    /// `POST /api/record/start` and `/stop`: does it, and answers only what the camera says after.
    pub fn record(&self, press: RecordPress) -> RecordAnswer {
        let started = Instant::now();
        let done = self.change_recording(press);
        let camera = lock(&self.link).as_ref().map(|l| l.client.addr.to_string());
        let duration_ms = started.elapsed().as_millis() as u64;
        let answer = match done {
            Ok(()) => {
                tracing::info!(?camera, ?press, duration_ms, "recording: done");
                RecordAnswer::done()
            }
            Err((why, camera_status)) => {
                tracing::warn!(
                    ?camera,
                    ?press,
                    ?why,
                    ?camera_status,
                    duration_ms,
                    "recording: not done"
                );
                RecordAnswer {
                    camera_status,
                    ..RecordAnswer::refused(why)
                }
            }
        };
        RecordAnswer {
            state: Some(Box::new(self.latest_state())),
            ..answer
        }
    }

    fn change_recording(&self, press: RecordPress) -> Result<(), (RecordRefusal, Option<u16>)> {
        let refuse = |why| Err((why, None));
        let Some(_io) = lock_soon(&self.record.io) else {
            return refuse(RecordRefusal::Busy);
        };
        // A codec or frame rate being changed must not meet a start. A stop never waits for one.
        let _format = match press {
            RecordPress::Start => match lock_soon(&self.format_io) {
                Some(g) => Some(g),
                None => return refuse(RecordRefusal::Busy),
            },
            RecordPress::Stop => None,
        };
        let generation = self.record.generation.load(Ordering::SeqCst);
        let link = self.link().map_err(|why| {
            let why = match why {
                OfflineReason::CameraNotAnswering => RecordRefusal::CameraNotAnswering,
                _ => RecordRefusal::CameraOffline,
            };
            (why, None)
        })?;
        let client = &link.client;
        let want = press == RecordPress::Start;
        match self.record_now(&link, generation) {
            Ok(now) if now == want => {
                return refuse(match press {
                    RecordPress::Start => RecordRefusal::AlreadyRecording,
                    RecordPress::Stop => RecordRefusal::NotRecording,
                })
            }
            Ok(_) => {}
            Err(e) => return Err(self.record_refusal(&e)),
        }
        if want {
            // A camera that does not say what card it has is asked to record all the same: what it
            // does is read back.
            match self.record.read_cards(client, generation) {
                Ok(Cards::NoCard) => return refuse(RecordRefusal::NoCard),
                Ok(Cards::In { all_full: true, .. }) => return refuse(RecordRefusal::CardFull),
                Err(e @ RestError::Transport(_)) => return Err(self.record_refusal(&e)),
                _ => {}
            }
        }
        tracing::info!(camera = %client.addr, ?press, "recording: asking the camera");
        let sent = send(client, press);
        let deadline = Instant::now() + self.record.settle;
        loop {
            let now = self.record_now(&link, generation);
            if now.as_ref().is_ok_and(|now| *now == want) {
                // The time left counts for what it does now.
                let _ = self.record.read_cards(client, generation);
                return Ok(());
            }
            // A camera that said no is not waited for; one that said nothing may still do it.
            let refused = matches!(sent, Err(RestError::Status { .. }));
            if refused || Instant::now() >= deadline {
                return Err(match (sent, now) {
                    (Err(RestError::Status { status, .. }), _) => {
                        (RecordRefusal::CameraRefused, Some(status))
                    }
                    (_, Err(e)) => self.record_refusal(&e),
                    (Err(_), Ok(_)) => (RecordRefusal::CameraNotAnswering, None),
                    (Ok(()), Ok(_)) => (RecordRefusal::CameraDidNotFollow, None),
                });
            }
            std::thread::sleep(SETTLE_POLL);
        }
    }

    fn record_now(&self, link: &Link, generation: u64) -> Result<bool, RestError> {
        let now_ms = self.clock.now_ms();
        self.record.read_recording(&link.client, generation, now_ms)
    }

    /// What a failed read means for a press.
    fn record_refusal(&self, e: &RestError) -> (RecordRefusal, Option<u16>) {
        match e {
            RestError::Transport(_) => {
                self.drop_link("a recording request got no answer");
                (RecordRefusal::CameraNotAnswering, None)
            }
            RestError::Status { status, .. } if !not_served(e) => {
                (RecordRefusal::CameraRefused, Some(*status))
            }
            _ => (RecordRefusal::NotSupported, None),
        }
    }
}

/// The command itself: the POST, or the deprecated PUT where the firmware has no POST.
fn send(client: &RestClient, press: RecordPress) -> Result<(), RestError> {
    let patient = RestClient::new(client.addr.clone(), client.timeout.max(PRESS_TIMEOUT));
    let path = match press {
        RecordPress::Start => rest::RECORD,
        RecordPress::Stop => rest::RECORD_STOP,
    };
    let answer = patient
        .request("POST", path, None)
        .map_err(RestError::Transport)?;
    match answer.status {
        200..=299 => Ok(()),
        404 | 405 => {
            tracing::info!(camera = %client.addr, status = answer.status, path, "no POST on this firmware: the deprecated PUT");
            let body = serde_json::json!({ "recording": press == RecordPress::Start }).to_string();
            patient.put(rest::RECORD, Some(&body)).map_err(|e| e.error)
        }
        status => Err(RestError::Status {
            status,
            body: answer.body,
        }),
    }
}
