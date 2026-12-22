//! The chart readings of every camera (shading#86). A reading lasts a few seconds: it starts with a
//! press, asks the preview for the best picture the camera's source has, looks for the chart in
//! [`NEEDED`] pictures and ends with the colours or a plain reason. Lives only in memory. All times
//! are the previews' wall clock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use bkshading_proto::chart::ChartStatus;

use super::find::{at_corners, find, Search};
use super::read::{judge, read, FrameRead, Reading};
use crate::grade::values::Values;
use crate::preview::encode::encode_jpeg;
use crate::preview::frame::RawFrame;

/// The pictures of a reading.
pub const NEEDED: usize = 5;
/// So many do as well when the time runs out.
const ENOUGH: usize = 3;
/// After the press: the camera's last change is still on its way, and so is the better picture.
pub const SETTLE_MS: u64 = 1_500;
/// A reading ends after this long with whatever it has.
pub const TIMEOUT_MS: u64 = 15_000;
/// The pictures in which nothing was found are kept so long for somebody to point at the corners.
/// Five full ones are about 31 MB, of one camera at a time.
pub const KEEP_MS: u64 = 120_000;
const JPEG_QUALITY: u8 = 80;

/// Four corners in parts of the picture.
pub type Corners = [[f64; 2]; 4];

/// One picture and what was found in it.
#[derive(Clone)]
struct Shot {
    frame: Arc<RawFrame>,
    found: Result<FrameRead, ChartStatus>,
    /// The same picture for the panel.
    jpeg: Option<Arc<Vec<u8>>>,
}

impl Shot {
    /// Takes a while: never under the lock.
    fn new(frame: &RawFrame, corners: Option<Corners>) -> Self {
        let jpeg = encode_jpeg(frame, JPEG_QUALITY)
            .inspect_err(|e| tracing::warn!(error = %e, "chart: no picture for the panel"));
        let frame = Arc::new(frame.clone());
        Shot::of(frame, corners, jpeg.ok().map(Arc::new))
    }

    fn of(frame: Arc<RawFrame>, corners: Option<Corners>, jpeg: Option<Arc<Vec<u8>>>) -> Self {
        let plane = match corners {
            Some(c) => {
                let (w, h) = (f64::from(frame.width), f64::from(frame.height));
                at_corners(&frame, c.map(|[x, y]| (x * w, y * h)))
                    .map(|f| f.plane)
                    .ok_or(ChartStatus::NotAChart)
            }
            None => match find(&frame) {
                Search::One(f) => Ok(f.plane),
                Search::Nothing => Err(ChartStatus::NotFound),
                Search::Several => Err(ChartStatus::Several),
            },
        };
        let found = plane.and_then(|p| read(&frame, &p).ok_or(ChartStatus::NotFound));
        Shot { frame, found, jpeg }
    }
}

/// A reading that ended.
#[derive(Debug, Clone)]
pub struct Taken {
    pub at_ms: u64,
    pub result: Result<Reading, ChartStatus>,
    pub corners: Option<Corners>,
    /// What the camera was set to.
    pub values: Values,
    /// The picture it was read in; `None` when there was none.
    pub jpeg: Option<Arc<Vec<u8>>>,
}

/// Whether a reading that began at `at` still runs. A clock that stepped back ends it as well.
fn runs(at: u64, now_ms: u64) -> bool {
    now_ms.checked_sub(at).is_some_and(|ms| ms < TIMEOUT_MS)
}

#[derive(Default)]
struct Session {
    /// While it runs: since when.
    since_ms: Option<u64>,
    /// Grows with every start: a picture looked at for an older one is dropped.
    round: u64,
    values: Values,
    corners: Option<Corners>,
    shots: Vec<Shot>,
    taken: Option<Taken>,
}

/// What a camera's reading is doing.
#[derive(Debug, Clone)]
pub enum Now {
    Idle,
    /// So many pictures are taken.
    Running(usize),
    Done(Box<Taken>),
}

/// Cheap to clone.
#[derive(Clone, Default)]
pub struct ChartWatch(Arc<Mutex<HashMap<String, Session>>>);

impl ChartWatch {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a reading of `cam`, which is set to `values`. With `corners` nothing is searched.
    pub fn start(&self, cam: &str, values: Values, corners: Option<Corners>, now_ms: u64) {
        let mut all = self.lock();
        for s in all.values_mut() {
            s.shots.clear();
        }
        let s = all.entry(cam.to_string()).or_default();
        *s = Session {
            since_ms: Some(now_ms),
            round: s.round + 1,
            values,
            corners,
            ..Session::default()
        };
    }

    /// Whether the pictures of the last reading are still here, so corners can be read in them.
    pub fn has_shots(&self, cam: &str, now_ms: u64) -> bool {
        self.expire(now_ms);
        let all = self.lock();
        all.get(cam)
            .is_some_and(|s| s.since_ms.is_none() && !s.shots.is_empty())
    }

    /// Reads the pictures of the last reading at `corners`. Takes a while: off the async workers.
    pub fn point(&self, cam: &str, corners: Corners, now_ms: u64) {
        let Some((round, shots)) = self
            .lock()
            .get(cam)
            .map(|s| (s.round, s.shots.clone()))
            .filter(|s| !s.1.is_empty())
        else {
            return;
        };
        let shots = shots
            .into_iter()
            .map(|s| Shot::of(s.frame, Some(corners), s.jpeg))
            .collect();
        if let Some(s) = self.lock().get_mut(cam).filter(|s| s.round == round) {
            s.shots = shots;
            s.finish(now_ms);
        }
    }

    /// Whether `cam` is being read now: its preview is wanted, as good as it gets.
    pub fn reading(&self, cam: &str, now_ms: u64) -> bool {
        self.lock()
            .get(cam)
            .and_then(|s| s.since_ms)
            .is_some_and(|at| runs(at, now_ms))
    }

    /// The preview worker offers a frame of `cam`.
    pub fn look(&self, cam: &str, frame: &RawFrame, now_ms: u64) {
        if !frame.is_valid() {
            return;
        }
        let settled = |s: &&Session| {
            let since = s.since_ms.and_then(|at| now_ms.checked_sub(at));
            since.is_some_and(|ms| (SETTLE_MS..TIMEOUT_MS).contains(&ms))
        };
        let due = self
            .lock()
            .get(cam)
            .filter(settled)
            .map(|s| (s.round, s.corners));
        let Some((round, corners)) = due else { return };
        let shot = Shot::new(frame, corners);
        let mut all = self.lock();
        let Some(s) = all
            .get_mut(cam)
            .filter(|s| s.round == round && s.since_ms.is_some())
        else {
            return;
        };
        // The better picture came only now: the ones from before it are no part of the reading.
        let size = |f: &RawFrame| (f.width, f.height);
        s.shots.retain(|o| size(&o.frame) == size(frame));
        s.shots.push(shot);
        if s.shots.len() >= NEEDED {
            s.finish(now_ms);
        }
    }

    /// What `cam`'s reading is doing at `now_ms`; one whose time is over ends here.
    pub fn now(&self, cam: &str, now_ms: u64) -> Now {
        let mut all = self.lock();
        let Some(s) = all.get_mut(cam) else {
            return Now::Idle;
        };
        if let Some(at) = s.since_ms {
            if runs(at, now_ms) {
                return Now::Running(s.shots.len());
            }
            s.finish(now_ms);
        }
        let taken = s.taken.clone().map(Box::new);
        taken.map_or(Now::Idle, Now::Done)
    }

    /// Ends the readings whose time is over and drops the pictures nobody pointed at.
    pub fn expire(&self, now_ms: u64) {
        for s in self.lock().values_mut() {
            // It was over then, not when somebody looks.
            if let Some(at) = s.since_ms.filter(|at| !runs(*at, now_ms)) {
                s.finish(now_ms.min(at + TIMEOUT_MS));
            }
            let old = |t: &Taken| now_ms.saturating_sub(t.at_ms) >= KEEP_MS;
            if s.since_ms.is_none() && s.taken.as_ref().is_none_or(old) {
                s.shots.clear();
            }
        }
    }
}

impl Session {
    fn finish(&mut self, now_ms: u64) {
        self.since_ms = None;
        let good: Vec<FrameRead> = self
            .shots
            .iter()
            .filter_map(|s| s.found.as_ref().ok().cloned())
            .collect();
        let result = if self.shots.len() < ENOUGH {
            Err(ChartStatus::NoPicture)
        } else if 2 * good.len() > self.shots.len() {
            judge(&good)
        } else {
            // What most of the pictures without a chart say.
            let of = |why: ChartStatus| {
                let same = self.shots.iter().filter(|s| s.found == Err(why)).count();
                (same, why)
            };
            let all = [
                ChartStatus::NotFound,
                ChartStatus::NotAChart,
                ChartStatus::Several,
            ];
            Err(all
                .map(of)
                .into_iter()
                .max_by_key(|w| w.0)
                .unwrap_or_default()
                .1)
        };
        // The newest one with the chart in it, else the newest.
        let shown = self.shots.iter().rev().find(|s| s.found.is_ok());
        let shown = shown.or(self.shots.last());
        self.taken = Some(Taken {
            at_ms: now_ms,
            corners: shown.and_then(|s| Some(s.found.as_ref().ok()?.corners())),
            jpeg: shown.and_then(|s| s.jpeg.clone()),
            values: self.values.clone(),
            result,
        });
        let point = [
            ChartStatus::NotFound,
            ChartStatus::NotAChart,
            ChartStatus::Several,
        ];
        let kept =
            matches!(&self.taken, Some(Taken { result: Err(why), .. }) if point.contains(why));
        if !kept {
            self.shots.clear();
        }
        tracing::info!(result = ?self.taken.as_ref().map(|t| t.result.as_ref().map(|r| r.ignored.clone())),
            corners = ?self.taken.as_ref().and_then(|t| t.corners), "chart: read");
    }
}
