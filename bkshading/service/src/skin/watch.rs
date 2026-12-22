//! The state of the skin helper per camera (shading#85): who asks, the readings of the last
//! seconds, the followed face.
//!
//! The preview worker offers every raw frame ([`SkinWatch::look`]); it is measured only while a
//! panel asks for that camera ([`SkinWatch::ask`]) and at most once in [`EVERY_MS`]. The network is
//! loaded at the first measurement. All times are the previews' wall clock.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use bkshading_proto::grade::Picture;
use bkshading_proto::skin::{SkinColor, SkinReading, SkinStatus, WhiteBalance};

use crate::grade::picture;
use crate::preview::frame::RawFrame;
use crate::skin::detector::{Detector, Face, SAME};
use crate::skin::measure::{median, read_skin};

/// How long after the last question a camera is still measured. The panel asks once a second.
pub const DEMAND_MS: u64 = 4_000;
/// At most one measurement per camera in this time (a little under a second, so a 3 fps preview
/// does not stretch it to four frames).
pub const EVERY_MS: u64 = 900;
/// The readings that count.
const WINDOW_MS: u64 = 7_000;
/// So many readings make a verdict.
pub const NEEDED: usize = 3;
/// After a change of the white balance the pictures under way still show the old one.
pub const SETTLE_MS: u64 = 1_500;
/// Half of the readings within this distance of the middle one, or the colour is still changing.
const STEADY: f64 = 0.03;
/// So many failures in a row are the state; fewer are a turned head.
const FAILURES: usize = 2;

/// What the readings of one camera say now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum View {
    Steady(SkinReading),
    /// Nothing to judge: `Measuring`, or why the picture cannot be read.
    Not(SkinStatus),
}

pub type Outcome = Result<SkinReading, SkinStatus>;

#[derive(Default)]
struct Camera {
    asked_ms: Option<u64>,
    tried_ms: Option<u64>,
    outcomes: VecDeque<(u64, Outcome)>,
    /// The whole picture beside each outcome (shading#90).
    pictures: VecDeque<(u64, Picture)>,
    /// The followed face, and how many faces were in that picture.
    face: Option<(Face, usize)>,
    balance: Option<WhiteBalance>,
    settled_ms: u64,
    /// Grows with every restart: a measurement that began before one is dropped.
    round: u64,
}

impl Camera {
    fn restart(&mut self) {
        self.outcomes.clear();
        self.pictures.clear();
        self.round += 1;
    }

    fn add(&mut self, at_ms: u64, outcome: Outcome) {
        self.outcomes.push_back((at_ms, outcome));
        self.forget_old(at_ms);
    }

    /// Drops the outcomes that no longer count (those of a clock that stepped back too).
    fn forget_old(&mut self, now_ms: u64) {
        let counts = |at: u64| at <= now_ms && now_ms - at <= WINDOW_MS;
        self.outcomes.retain(|(at, _)| counts(*at));
        self.pictures.retain(|(at, _)| counts(*at));
    }

    fn view(&self) -> View {
        let readings: Vec<SkinReading> = self.outcomes.iter().filter_map(|o| o.1.ok()).collect();
        let failed = self.outcomes.iter().rev().take_while(|o| o.1.is_err());
        if let Some((_, Err(why))) = self.outcomes.back() {
            if readings.is_empty() || failed.count() >= FAILURES {
                return View::Not(*why);
            }
        }
        if readings.len() < NEEDED {
            return View::Not(SkinStatus::Measuring);
        }
        middle(&readings).map_or(View::Not(SkinStatus::Measuring), View::Steady)
    }
}

/// The median reading; `None` while the readings are too far apart.
fn middle(readings: &[SkinReading]) -> Option<SkinReading> {
    let of = |part: fn(&SkinReading) -> f64| median(readings.iter().map(part).collect());
    let color = SkinColor::from_cb_cr(of(|r| r.color.cb_cr().0)?, of(|r| r.color.cb_cr().1)?);
    let spread = median(readings.iter().map(|r| r.color.distance(&color)).collect())?;
    (spread <= STEADY).then_some(SkinReading {
        color,
        brightness: of(|r| r.brightness)?,
    })
}

/// What one frame showed.
#[derive(Debug, Clone)]
pub struct Seen {
    pub faces: Result<Vec<Face>, String>,
    /// The skin of the face that was read, or why there is none.
    pub skin: Outcome,
    /// The face that was read, and whether it is the person followed so far.
    pub face: Option<(Face, bool)>,
    pub picture: Option<Picture>,
}

/// The helper's measurements. Cheap to clone.
#[derive(Clone, Default)]
pub struct SkinWatch {
    cameras: Arc<Mutex<HashMap<String, Camera>>>,
    detector: Arc<OnceLock<Result<Detector, String>>>,
}

impl SkinWatch {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Camera>> {
        self.cameras.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A panel shows the helper for `cam`, whose white balance is now `balance`: what its readings
    /// say. The camera is measured for [`DEMAND_MS`] from now.
    pub fn ask(&self, cam: &str, balance: Option<WhiteBalance>, now_ms: u64) -> View {
        let mut cameras = self.lock();
        let c = cameras.entry(cam.to_string()).or_default();
        c.asked_ms = Some(now_ms);
        if c.balance != balance {
            // The old readings belong to the old white balance. One that only stopped being
            // reported is not a change.
            if balance.is_some() {
                if c.balance.is_some() {
                    c.settled_ms = now_ms + SETTLE_MS;
                    c.restart();
                }
                c.balance = balance;
            }
        }
        c.forget_old(now_ms);
        c.view()
    }

    /// The steady reading of `cam`, without asking for more.
    pub fn reading(&self, cam: &str, now_ms: u64) -> Option<SkinReading> {
        let mut cameras = self.lock();
        let c = cameras.get_mut(cam)?;
        c.forget_old(now_ms);
        match c.view() {
            View::Steady(r) => Some(r),
            View::Not(_) => None,
        }
    }

    /// Whether the network was loaded (nobody asked yet = no).
    pub fn loaded(&self) -> bool {
        self.detector.get().is_some()
    }

    /// Marks `cam` as being measured now, if it is due: the round and the followed face.
    fn begin(&self, cam: &str, now_ms: u64) -> Option<(u64, Option<(Face, usize)>)> {
        let mut cameras = self.lock();
        let c = cameras.get_mut(cam)?;
        // A question from before a step back of the clock moves to the new time, so the step never
        // stretches the demand.
        let asked = c.asked_ms?.min(now_ms);
        c.asked_ms = Some(asked);
        if now_ms - asked > DEMAND_MS {
            return None;
        }
        // A settle time further ahead than it can be is one from before a step of the clock.
        let settling = now_ms < c.settled_ms && c.settled_ms - now_ms <= SETTLE_MS;
        let recent = c
            .tried_ms
            .is_some_and(|at| at <= now_ms && now_ms - at < EVERY_MS);
        if settling || recent {
            return None;
        }
        c.tried_ms = Some(now_ms);
        c.forget_old(now_ms);
        // A face from a picture long ago says nothing about who is there now.
        if c.outcomes.iter().all(|o| o.1.is_err()) {
            c.face = None;
        }
        Some((c.round, c.face))
    }

    /// Something other than the white balance changed the picture of `cam`: the readings start
    /// again, once the pictures under way are through.
    pub fn restart(&self, cam: &str, now_ms: u64) {
        if let Some(c) = self.lock().get_mut(cam) {
            c.settled_ms = now_ms + SETTLE_MS;
            c.restart();
        }
    }

    /// The numbers of `cam`'s whole picture over the last seconds; `None` with too few of them.
    pub fn picture(&self, cam: &str, now_ms: u64) -> Option<Picture> {
        let mut cameras = self.lock();
        let c = cameras.get_mut(cam)?;
        c.forget_old(now_ms);
        let pictures: Vec<Picture> = c.pictures.iter().map(|p| p.1).collect();
        (pictures.len() >= NEEDED)
            .then(|| picture::middle(&pictures))
            .flatten()
    }

    /// The preview worker's raw frame of `cam`: measured when somebody asks and it is time, else
    /// nothing happens. Whether it was measured.
    pub fn look(&self, cam: &str, frame: &RawFrame, now_ms: u64) -> bool {
        self.look_with(cam, now_ms, |followed| {
            let faces = self.faces(frame);
            let pick = faces.as_ref().ok().and_then(|f| follow(f, followed));
            Seen {
                skin: match (&faces, &pick) {
                    (Err(_), _) => Err(SkinStatus::Failed),
                    (Ok(_), None) => Err(SkinStatus::NoFace),
                    (Ok(_), Some(p)) => read_skin(frame, &p.face),
                },
                face: pick.map(|p| (p.face, p.same)),
                faces,
                picture: picture::measure(frame),
            }
        })
    }

    /// [`Self::look`] with the measurement given: when it is due, which readings count and whose
    /// they are is decided here.
    pub fn look_with(
        &self,
        cam: &str,
        now_ms: u64,
        measure: impl FnOnce(Option<&(Face, usize)>) -> Seen,
    ) -> bool {
        let Some((round, followed)) = self.begin(cam, now_ms) else {
            return false;
        };
        let started = std::time::Instant::now();
        let seen = measure(followed.as_ref());
        tracing::debug!(cam, skin = ?seen.skin, picture = ?seen.picture, took = ?started.elapsed(), "skin: measured");
        let mut cameras = self.lock();
        let Some(c) = cameras.get_mut(cam).filter(|c| c.round == round) else {
            return true;
        };
        if let (Some((face, same)), Ok(faces)) = (seen.face, &seen.faces) {
            if !same {
                c.restart();
            }
            c.face = Some((face, faces.len()));
        }
        if let Some(p) = seen.picture {
            c.pictures.push_back((now_ms, p));
        }
        c.add(now_ms, seen.skin);
        true
    }

    fn faces(&self, frame: &RawFrame) -> Result<Vec<Face>, String> {
        let detector = self.detector.get_or_init(|| {
            let started = std::time::Instant::now();
            let made = Detector::new();
            match &made {
                Ok(_) => {
                    tracing::info!(took = ?started.elapsed(), "skin: the face detector is loaded")
                }
                Err(e) => {
                    tracing::error!(error = %e, "skin: no face detector, nothing is measured")
                }
            }
            made
        });
        let found = detector.as_ref().map_err(Clone::clone)?.find(frame);
        if let Err(e) = &found {
            tracing::warn!(error = %e, "skin: measurement failed");
        }
        found
    }
}

struct Pick {
    face: Face,
    /// The person followed so far.
    same: bool,
}

/// The face to read: the followed one while its box overlaps, or while there was and is only one
/// face (a person walks further than a box in a second); else the largest.
fn follow(faces: &[Face], followed: Option<&(Face, usize)>) -> Option<Pick> {
    if let Some((last, count)) = followed {
        let nearest = faces
            .iter()
            .max_by(|a, b| a.shared(last).total_cmp(&b.shared(last)))
            .filter(|f| f.shared(last) > SAME || (*count == 1 && faces.len() == 1));
        if let Some(face) = nearest {
            return Some(Pick {
                face: *face,
                same: true,
            });
        }
    }
    let area = |f: &Face| f.width * f.height;
    let largest = faces.iter().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    Some(Pick {
        face: *largest,
        same: followed.is_none(),
    })
}
