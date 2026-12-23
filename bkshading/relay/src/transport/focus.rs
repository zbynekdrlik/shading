//! The focus lane (shading#74): one focus command or focus read straight to the camera, for
//! autofocus.
//!
//! It shares no lock with the rest of the session that is held across camera IO:
//! - not the write gate (`SetQueue`), which an iris press keeps shut for seconds;
//! - not the read cache, which is held across a whole read cycle;
//! - not the session's `link` mutex, which is held while a camera is probed for. The lane keeps its
//!   own copy of the known camera ([`FocusLane::set_camera`]); without one it answers
//!   [`FocusError::NoCamera`] at once.
//!
//! Commands: one camera PUT at a time, and while it runs only the NEWEST waiting value is kept
//! ([`NewestSlot`]). A value that waited longer than [`FOCUS_MAX_WAIT`] is dropped, because an old
//! correction sent after a stall would pull the focus wrong. Reads (the position, and focus assist
//! in [`assist`]): callers that arrive while a camera read runs share its answer. A read and a
//! command never wait for each other.
//!
//! A focus failure never drops the camera link: [`FOCUS_TIMEOUT`] is far stricter than the deadline
//! of the session's own reads and writes, and those decide whether the camera is gone.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bkshading_proto::rest::{Focus, FOCUS};
use tokio::sync::oneshot;

use super::rest::{body_tail, RestClient, RestError};
use super::{lock, CameraSession};

mod assist;
pub use assist::AssistRead;
use assist::{AssistAnswer, AssistHealth};

/// One focus request's whole budget at the camera (the other requests get `REST_TIMEOUT`, 1 s).
pub const FOCUS_TIMEOUT: Duration = Duration::from_millis(300);

/// The longest a focus value may wait for its turn and still be sent.
pub const FOCUS_MAX_WAIT: Duration = Duration::from_millis(300);

/// How often the focus use is summed up in one INFO line while there is any.
pub const FOCUS_SUMMARY_PERIOD: Duration = Duration::from_secs(60);

/// The outcome of a focus command that did not fail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FocusPut {
    /// The camera took the value.
    Sent {
        normalised: f64,
        waited_ms: u64,
        camera_ms: u64,
    },
    /// A newer value replaced this one before it was sent.
    Superseded,
}

/// One direct read of the focus position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusRead {
    pub normalised: f64,
    pub camera_ms: u64,
}

/// Why a focus command or read failed.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusError {
    /// No camera is known (the relay is still looking for it). Nothing was sent.
    NoCamera,
    /// The value waited longer than the limit and was dropped. Nothing was sent.
    Stale { waited_ms: u64 },
    /// The camera refused, did not answer in time, or its answer lacks the value.
    Camera(RestError),
    /// The camera's firmware does not serve this endpoint (404/501).
    NotServed(&'static str),
    /// The relay's own failure (a request task that died).
    Internal(String),
}

impl fmt::Display for FocusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FocusError::NoCamera => f.write_str("no camera is known: nothing sent"),
            FocusError::Stale { waited_ms } => write!(
                f,
                "the focus value waited {waited_ms} ms and was dropped: nothing sent"
            ),
            FocusError::Camera(e) => write!(f, "camera request failed: {e}"),
            FocusError::NotServed(what) => write!(f, "this camera does not serve {what}"),
            FocusError::Internal(e) => write!(f, "focus request failed in the relay: {e}"),
        }
    }
}

impl std::error::Error for FocusError {}

/// The focus position a client may ask for: a finite number from 0 to 1. Pure.
pub fn valid_focus(v: f64) -> bool {
    (0.0..=1.0).contains(&v)
}

/// What [`NewestSlot::offer`] decided.
#[derive(Debug, PartialEq)]
enum Offer<T> {
    /// Nothing ran: the caller runs this one now.
    Run(T),
    /// One runs: the offered one waits, and the one it replaced (if any) is over.
    Waiting { replaced: Option<T> },
}

/// One running item and at most one waiting: a newer item replaces the waiting one. Pure.
#[derive(Debug)]
struct NewestSlot<T> {
    running: bool,
    waiting: Option<T>,
}

impl<T> NewestSlot<T> {
    fn new() -> Self {
        NewestSlot {
            running: false,
            waiting: None,
        }
    }

    fn offer(&mut self, item: T) -> Offer<T> {
        if self.running {
            Offer::Waiting {
                replaced: self.waiting.replace(item),
            }
        } else {
            self.running = true;
            Offer::Run(item)
        }
    }

    /// The running item is done: the next one to run, or nothing runs any more.
    fn next(&mut self) -> Option<T> {
        let next = self.waiting.take();
        self.running = next.is_some();
        next
    }
}

/// The focus use since the last summary line. Pure.
#[derive(Debug, Default)]
struct FocusWindow {
    puts: u32,
    superseded: u32,
    dropped: u32,
    failed: u32,
    reads: u32,
    reads_failed: u32,
    assist_reads: u32,
    assist_partial: u32,
    assist_failed: u32,
    camera_ms: Vec<u64>,
    waited_ms: Vec<u64>,
}

impl FocusWindow {
    fn add_put(&mut self, out: &PutAnswer) {
        self.puts += 1;
        match out {
            Ok(FocusPut::Superseded) => self.superseded += 1,
            Ok(FocusPut::Sent {
                waited_ms,
                camera_ms,
                ..
            }) => {
                self.camera_ms.push(*camera_ms);
                self.waited_ms.push(*waited_ms);
            }
            Err(FocusError::Stale { .. }) => self.dropped += 1,
            Err(_) => self.failed += 1,
        }
    }

    fn add_read(&mut self, out: &ReadAnswer) {
        self.reads += 1;
        self.reads_failed += u32::from(out.is_err());
    }

    fn add_assist(&mut self, health: AssistHealth) {
        self.assist_reads += 1;
        self.assist_partial += u32::from(health == AssistHealth::Partial);
        self.assist_failed += u32::from(health == AssistHealth::Failed);
    }
}

/// The median (the lower middle of an even count) and the maximum; `None` of nothing. Pure.
fn median_max(values: &mut [u64]) -> Option<(u64, u64)> {
    values.sort_unstable();
    let max = *values.last()?;
    Some((values[(values.len() - 1) / 2], max))
}

#[derive(Debug, PartialEq)]
enum Flip {
    Failed,
    Recovered,
}

/// Whether an outcome changes a path from working to failing or back. Pure.
fn flip(failing: &mut bool, failed: bool) -> Option<Flip> {
    let changed = *failing != failed;
    *failing = failed;
    changed.then_some(if failed {
        Flip::Failed
    } else {
        Flip::Recovered
    })
}

#[derive(Default)]
struct FocusLog {
    /// `Some` = the timer of its summary line runs ([`FocusLane::note`]).
    window: Option<FocusWindow>,
    puts_failing: bool,
    reads_failing: bool,
    assist: AssistHealth,
    focal_failing: bool,
    off_speed_failing: bool,
}

type PutAnswer = Result<FocusPut, FocusError>;
type ReadAnswer = Result<FocusRead, FocusError>;
/// The callers of one kind of camera read that runs now; empty = none runs.
type Readers<T> = Mutex<Vec<oneshot::Sender<Result<T, FocusError>>>>;

/// The known camera and what was read from it once.
#[derive(Clone)]
struct Known {
    /// Shares the session's connections, with the lane's own budget.
    client: RestClient,
    /// The display names (`monitoring/display`), read once while this camera is known. `None` = it
    /// serves no such list (shading#94).
    displays: Arc<OnceLock<Option<Vec<String>>>>,
}

struct Command {
    normalised: f64,
    received: Instant,
    reply: oneshot::Sender<PutAnswer>,
}

/// The focus commands and reads of one camera session. Every mutex here is a leaf: never held
/// across camera IO or an await.
pub struct FocusLane {
    /// The session's known camera, copied when the session finds it and cleared when it drops it.
    camera: Mutex<Option<Known>>,
    slot: Mutex<NewestSlot<Command>>,
    readers: Readers<FocusRead>,
    assist_readers: Readers<AssistRead>,
    log: Mutex<FocusLog>,
    timeout: Duration,
    max_wait: Duration,
}

impl FocusLane {
    pub fn new(timeout: Duration, max_wait: Duration) -> Self {
        FocusLane {
            camera: Mutex::new(None),
            slot: Mutex::new(NewestSlot::new()),
            readers: Mutex::new(Vec::new()),
            assist_readers: Mutex::new(Vec::new()),
            log: Mutex::new(FocusLog::default()),
            timeout,
            max_wait,
        }
    }

    /// The session found its camera (`Some`) or dropped it (`None`).
    pub(super) fn set_camera(&self, client: Option<&RestClient>) {
        *lock(&self.camera) = client.map(|c| Known {
            client: c.with_timeout(self.timeout),
            displays: Arc::default(),
        });
    }

    fn camera(&self) -> Result<Known, FocusError> {
        lock(&self.camera).clone().ok_or(FocusError::NoCamera)
    }

    fn client(&self) -> Result<RestClient, FocusError> {
        Ok(self.camera()?.client)
    }

    /// Sends `normalised` (already checked with [`valid_focus`]) to the camera, after the command
    /// that runs now and unless a newer one replaces it. Answers as soon as the camera does: no
    /// settle wait, no read-back.
    pub async fn put(self: &Arc<Self>, normalised: f64) -> Result<FocusPut, FocusError> {
        let received = Instant::now();
        if let Err(e) = self.camera() {
            let out = Err(e);
            self.note_put(&out);
            return out;
        }
        let (reply, answer) = oneshot::channel();
        let offer = lock(&self.slot).offer(Command {
            normalised,
            received,
            reply,
        });
        match offer {
            // Its own task: a caller that hangs up must not stop the lane with the slot taken.
            Offer::Run(cmd) => {
                tokio::spawn(Arc::clone(self).run(cmd));
            }
            Offer::Waiting { replaced: None } => {}
            Offer::Waiting {
                replaced: Some(old),
            } => {
                tracing::debug!(
                    normalised = old.normalised,
                    newer = normalised,
                    "focus value superseded"
                );
                let out = Ok(FocusPut::Superseded);
                self.note_put(&out);
                let _ = old.reply.send(out);
            }
        }
        answer
            .await
            .unwrap_or_else(|e| Err(FocusError::Internal(e.to_string())))
    }

    /// Sends `cmd`, then whatever waits, until nothing does.
    async fn run(self: Arc<Self>, mut cmd: Command) {
        loop {
            let me = Arc::clone(&self);
            let (normalised, received) = (cmd.normalised, cmd.received);
            let out = tokio::task::spawn_blocking(move || me.send(normalised, received))
                .await
                .unwrap_or_else(|e| Err(FocusError::Internal(e.to_string())));
            self.note_put(&out);
            // Before the answer: a caller that waits for it finds the lane free.
            let next = lock(&self.slot).next();
            let _ = cmd.reply.send(out);
            match next {
                Some(n) => cmd = n,
                None => return,
            }
        }
    }

    /// One camera PUT. Blocking.
    fn send(&self, normalised: f64, received: Instant) -> PutAnswer {
        let waited = received.elapsed();
        let waited_ms = waited.as_millis() as u64;
        if waited > self.max_wait {
            tracing::debug!(
                normalised,
                waited_ms,
                "focus value dropped: it waited too long"
            );
            return Err(FocusError::Stale { waited_ms });
        }
        let client = self.client()?;
        let body = serde_json::json!({ "normalised": normalised }).to_string();
        let started = Instant::now();
        let result = client.request("PUT", FOCUS, Some(&body));
        let camera_ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(resp) if (200..300).contains(&resp.status) => {
                tracing::debug!(
                    camera = %client.addr, normalised, waited_ms, camera_ms,
                    status = resp.status, "focus PUT"
                );
                Ok(FocusPut::Sent {
                    normalised,
                    waited_ms,
                    camera_ms,
                })
            }
            Ok(resp) => {
                tracing::debug!(
                    camera = %client.addr, normalised, waited_ms, camera_ms,
                    status = resp.status, answer = %body_tail(&resp.body), "focus PUT refused"
                );
                Err(FocusError::Camera(RestError::Status {
                    status: resp.status,
                    body: resp.body,
                }))
            }
            Err(e) => {
                tracing::debug!(
                    camera = %client.addr, normalised, waited_ms, camera_ms, error = %e,
                    "focus PUT got no answer"
                );
                Err(FocusError::Camera(RestError::Transport(e)))
            }
        }
    }

    /// The focus position now, from one direct camera GET (no read floor). Callers that arrive
    /// while that GET runs share it.
    pub async fn read(self: &Arc<Self>) -> Result<FocusRead, FocusError> {
        self.read_shared(
            |lane| &lane.readers,
            |lane| lane.get(),
            |lane, out| lane.note_read(out),
        )
        .await
    }

    /// Joins the read that runs now, or starts one: `get` on a blocking thread, `note` once, the
    /// answer to every caller in `readers`.
    async fn read_shared<T: Clone + Send + 'static>(
        self: &Arc<Self>,
        readers: fn(&Self) -> &Readers<T>,
        get: fn(&Self) -> Result<T, FocusError>,
        note: fn(&Arc<Self>, &Result<T, FocusError>),
    ) -> Result<T, FocusError> {
        if let Err(e) = self.camera() {
            let out = Err(e);
            note(self, &out);
            return out;
        }
        let (reply, answer) = oneshot::channel();
        let first = {
            let mut waiting = lock(readers(self));
            waiting.push(reply);
            waiting.len() == 1
        };
        if first {
            let me = Arc::clone(self);
            tokio::spawn(async move {
                let camera = Arc::clone(&me);
                let out = tokio::task::spawn_blocking(move || get(&camera))
                    .await
                    .unwrap_or_else(|e| Err(FocusError::Internal(e.to_string())));
                note(&me, &out);
                let waiting = std::mem::take(&mut *lock(readers(&me)));
                for r in waiting {
                    let _ = r.send(out.clone());
                }
            });
        }
        answer
            .await
            .unwrap_or_else(|e| Err(FocusError::Internal(e.to_string())))
    }

    /// One camera GET (the client logs it at debug). Blocking.
    fn get(&self) -> ReadAnswer {
        let client = self.client()?;
        let started = Instant::now();
        let focus: Focus = client.get_json(FOCUS).map_err(FocusError::Camera)?;
        let camera_ms = started.elapsed().as_millis() as u64;
        let normalised = focus.normalised.ok_or_else(|| {
            FocusError::Camera(RestError::Decode(format!("{FOCUS}: no normalised")))
        })?;
        Ok(FocusRead {
            normalised,
            camera_ms,
        })
    }

    fn note_put(self: &Arc<Self>, out: &PutAnswer) {
        let flipped = self.note(|log| {
            log.window.get_or_insert_default().add_put(out);
            if matches!(out, Ok(FocusPut::Superseded)) {
                // It never reached the camera: it says nothing about the path.
                return None;
            }
            flip(&mut log.puts_failing, out.is_err())
        });
        log_flip(
            "command",
            flipped,
            out.as_ref().err().map(|e| e.to_string()),
        );
    }

    fn note_read(self: &Arc<Self>, out: &ReadAnswer) {
        let flipped = self.note(|log| {
            log.window.get_or_insert_default().add_read(out);
            flip(&mut log.reads_failing, out.is_err())
        });
        log_flip("read", flipped, out.as_ref().err().map(|e| e.to_string()));
    }

    /// One line per change between whole, partial and failed reads.
    fn note_assist(self: &Arc<Self>, out: &AssistAnswer) {
        let health = AssistHealth::of(out);
        let error = match out {
            Ok(a) => (health == AssistHealth::Partial)
                .then(|| format!("not read: {}", a.unread.join(", "))),
            Err(e) => Some(e.to_string()),
        };
        let flipped = self.note(|log| {
            log.window.get_or_insert_default().add_assist(health);
            let before = std::mem::replace(&mut log.assist, health);
            (before != health).then_some(if health == AssistHealth::Whole {
                Flip::Recovered
            } else {
                Flip::Failed
            })
        });
        log_flip("focus assist read", flipped, error);
    }

    /// Records one outcome; the first one of a window starts the timer of its summary line.
    fn note(self: &Arc<Self>, record: impl FnOnce(&mut FocusLog) -> Option<Flip>) -> Option<Flip> {
        let (first, flipped) = {
            let mut log = lock(&self.log);
            (log.window.is_none(), record(&mut log))
        };
        if first {
            let me = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(FOCUS_SUMMARY_PERIOD).await;
                me.log_summary();
            });
        }
        flipped
    }

    fn log_summary(&self) {
        let Some(mut w) = lock(&self.log).window.take() else {
            return;
        };
        let (camera_median, camera_max) = median_max(&mut w.camera_ms).unzip();
        let (waited_median, waited_max) = median_max(&mut w.waited_ms).unzip();
        tracing::info!(
            puts = w.puts,
            sent = w.camera_ms.len(),
            superseded = w.superseded,
            dropped = w.dropped,
            failed = w.failed,
            camera_ms_median = camera_median,
            camera_ms_max = camera_max,
            waited_ms_median = waited_median,
            waited_ms_max = waited_max,
            reads = w.reads,
            reads_failed = w.reads_failed,
            assist_reads = w.assist_reads,
            assist_partial = w.assist_partial,
            assist_failed = w.assist_failed,
            "focus use in the last minute"
        );
    }
}

/// One line per change between working and failing, never one per command (up to 10/s).
fn log_flip(what: &str, flipped: Option<Flip>, error: Option<String>) {
    match (flipped, error) {
        (Some(Flip::Failed), Some(e)) => tracing::warn!(what, error = %e, "focus path failing"),
        (Some(Flip::Recovered), _) => tracing::info!(what, "focus path works again"),
        _ => {}
    }
}

impl CameraSession {
    /// The focus commands and reads of this camera (shading#74).
    pub fn focus(&self) -> &Arc<FocusLane> {
        &self.focus
    }

    /// Sets the focus lane's two limits. Production keeps [`FOCUS_TIMEOUT`] and
    /// [`FOCUS_MAX_WAIT`]; tests change them.
    pub fn with_focus_limits(mut self, timeout: Duration, max_wait: Duration) -> Self {
        self.focus = Arc::new(FocusLane::new(timeout, max_wait));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_are_the_agreed_300_ms_74() {
        assert_eq!(FOCUS_TIMEOUT.as_millis(), 300);
        assert_eq!(FOCUS_MAX_WAIT.as_millis(), 300);
    }

    #[test]
    fn a_focus_position_is_a_finite_number_from_0_to_1_74() {
        for ok in [0.0, 0.5, 1.0] {
            assert!(valid_focus(ok), "{ok}");
        }
        for bad in [-0.001, 1.001, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!valid_focus(bad), "{bad}");
        }
    }

    #[test]
    fn the_slot_keeps_only_the_newest_waiting_item_74() {
        let mut s = NewestSlot::new();
        assert_eq!(s.offer(1), Offer::Run(1));
        assert_eq!(s.offer(2), Offer::Waiting { replaced: None });
        assert_eq!(s.offer(3), Offer::Waiting { replaced: Some(2) });
        assert_eq!(s.next(), Some(3));
        // 3 runs now, so 4 waits.
        assert_eq!(s.offer(4), Offer::Waiting { replaced: None });
        assert_eq!(s.next(), Some(4));
        assert_eq!(s.next(), None);
        assert_eq!(s.offer(5), Offer::Run(5));
    }

    #[test]
    fn median_and_max_of_the_minute_74() {
        assert_eq!(median_max(&mut []), None);
        assert_eq!(median_max(&mut [7]), Some((7, 7)));
        assert_eq!(median_max(&mut [9, 1, 5]), Some((5, 9)));
        assert_eq!(median_max(&mut [4, 1, 9, 2]), Some((2, 9)));
    }

    #[test]
    fn the_window_counts_every_outcome_once_74() {
        let mut w = FocusWindow::default();
        w.add_put(&Ok(FocusPut::Sent {
            normalised: 0.5,
            waited_ms: 3,
            camera_ms: 4,
        }));
        w.add_put(&Ok(FocusPut::Superseded));
        w.add_put(&Err(FocusError::Stale { waited_ms: 301 }));
        w.add_put(&Err(FocusError::NoCamera));
        w.add_read(&Err(FocusError::NoCamera));
        w.add_read(&Ok(FocusRead {
            normalised: 0.5,
            camera_ms: 2,
        }));
        assert_eq!((w.puts, w.superseded, w.dropped, w.failed), (4, 1, 1, 1));
        assert_eq!((w.reads, w.reads_failed), (2, 1));
        assert_eq!((w.camera_ms, w.waited_ms), (vec![4], vec![3]));
    }

    #[test]
    fn only_a_change_is_a_transition_74() {
        let mut failing = false;
        assert_eq!(flip(&mut failing, false), None);
        assert_eq!(flip(&mut failing, true), Some(Flip::Failed));
        assert_eq!(flip(&mut failing, true), None);
        assert_eq!(flip(&mut failing, false), Some(Flip::Recovered));
        assert_eq!(flip(&mut failing, false), None);
    }
}
