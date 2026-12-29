//! The state of the skin helper per camera (shading#85): who asks, the readings of the last
//! seconds, the followed face.
//!
//! The preview worker offers every raw frame ([`SkinWatch::look`]); it is measured only while a
//! panel asks for that camera ([`SkinWatch::ask`]) and at most once in [`EVERY_MS`]. The network is
//! loaded at the first measurement that needs it: a camera whose autofocus answers is read where
//! that one sees the face ([`crate::skin::autofocus`]), and looked at here when it sees none. All times are the previews' wall clock.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use bkshading_proto::grade::Picture;
use bkshading_proto::skin::{
    FaceBox, FaceSource, SkinColor, SkinReading, SkinStatus, WhiteBalance,
};

use crate::grade::picture;
use crate::preview::frame::RawFrame;
use crate::skin::autofocus::{recent, Choice, Ear, Found, Heard};
use crate::skin::detector::{Detector, Face, SAME};
use crate::skin::measure::{face_light, median, read_skin};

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
/// A square older than this is not shown. Longer than the pause after a new white balance.
const SQUARE_MS: u64 = 4_000;
/// Half of the readings within this distance of the middle one, or the colour is still changing.
const STEADY: f64 = 0.03;
/// A face this many times wider or narrower than the followed one is somebody else.
const LIKE: f64 = 1.6;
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
    /// When the questions that still go on began.
    began_ms: u64,
    tried_ms: Option<u64>,
    outcomes: VecDeque<(u64, Outcome)>,
    /// The whole picture beside each outcome (shading#90).
    pictures: VecDeque<(u64, Picture)>,
    /// The followed face, and how many faces were in that picture.
    face: Option<(Face, usize)>,
    /// The width and height of the picture that face was in.
    size: Option<(u32, u32)>,
    balance: Option<WhiteBalance>,
    settled_ms: u64,
    /// Grows with every restart: a measurement that began before one is dropped.
    round: u64,
    /// The camera's autofocus, when it has one.
    autofocus: Option<Ear>,
    /// Who was to give the faces last.
    chosen: Option<FaceSource>,
    /// Whose faces the last measurement used, and when that was.
    source: Option<(u64, FaceSource)>,
    /// Where the face of the last measurement was, and when.
    square: Option<(u64, FaceBox)>,
    /// The same, moved along with the face in the pictures since.
    place: Option<(u64, FaceBox)>,
    /// How often the followed person was another one.
    person: u32,
    /// The exposure ride (shading#130): when it asked last, and the light on the face in each picture
    /// since, with the person.
    ridden_ms: Option<u64>,
    lights: VecDeque<(u64, Option<f64>, u32)>,
}

/// A measurement that is due.
struct Due {
    round: u64,
    followed: Option<(Face, usize)>,
    /// The size of its picture.
    size: Option<(u32, u32)>,
    /// The faces, when autofocus gave them.
    found: Option<Found>,
}

impl Camera {
    /// Whether somebody asks for this camera's readings.
    fn wanted(&mut self, now_ms: u64) -> bool {
        // A question from before a step back of the clock moves to the new time, so the step never
        // stretches the demand.
        self.asked_ms = self.asked_ms.map(|at| at.min(now_ms));
        self.asked_ms.is_some_and(|at| now_ms - at <= DEMAND_MS)
    }

    /// Whose faces are used now, and a line for the log when that changed; `None` = not known yet.
    fn choose(&mut self, now_ms: u64) -> Option<(Option<Found>, Option<String>)> {
        let (source, found, line) = match &self.autofocus {
            None => (FaceSource::Own, None, None),
            Some(ear) => match ear.choose(self.began_ms, now_ms) {
                Choice::Wait => return None,
                Choice::Autofocus(found) => {
                    let line = "autofocus gives the faces".to_string();
                    (FaceSource::Autofocus, Some(found), Some(line))
                }
                Choice::Own(why) => {
                    let line = format!("no faces from autofocus, looking for them here: {why}");
                    (FaceSource::Own, None, Some(line))
                }
            },
        };
        let changed = self.chosen.replace(source) != Some(source);
        Some((found, line.filter(|_| changed)))
    }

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
        if !c.wanted(now_ms) {
            c.began_ms = now_ms;
        }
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

    /// Whether somebody asks for `cam`'s readings.
    pub fn wanted(&self, cam: &str, now_ms: u64) -> bool {
        self.lock().get_mut(cam).is_some_and(|c| c.wanted(now_ms))
    }

    /// `cam` has an autofocus, whose answers come through [`Self::heard`].
    pub fn listen(&self, cam: &str) {
        self.lock().entry(cam.to_string()).or_default().autofocus = Some(Ear::default());
    }

    /// What `cam`'s autofocus said to the question of `asked_ms`.
    pub fn heard(&self, cam: &str, asked_ms: u64, heard: Heard) {
        if let Some(ear) = self.lock().get_mut(cam).and_then(|c| c.autofocus.as_mut()) {
            ear.hear(asked_ms, heard);
        }
    }

    /// Whose faces the last measurement of `cam` used; `None` when it was not measured lately.
    pub fn source(&self, cam: &str, now_ms: u64) -> Option<FaceSource> {
        let (at, source) = self.lock().get(cam)?.source?;
        recent(at, now_ms, WINDOW_MS).then_some(source)
    }

    /// Where the face of the last measurement of `cam` is, whether its skin could be read or not.
    pub fn square(&self, cam: &str, now_ms: u64) -> Option<FaceBox> {
        let (at, square) = self.lock().get(cam)?.square?;
        recent(at, now_ms, SQUARE_MS).then_some(square)
    }

    /// The light on the face in every picture of `cam` since the last question, for the exposure ride.
    /// The question is the demand, as with [`Self::ask`].
    pub fn lights(&self, cam: &str, now_ms: u64) -> Vec<(u64, Option<f64>, u32)> {
        let mut cameras = self.lock();
        let c = cameras.entry(cam.to_string()).or_default();
        c.ridden_ms = Some(now_ms);
        c.lights.drain(..).collect()
    }

    /// The light on the face in the picture of `now_ms`; dropped when no ride asks.
    pub fn lit(&self, cam: &str, now_ms: u64, light: impl FnOnce() -> Option<f64>) {
        let person = self.lock().get_mut(cam).and_then(|c| {
            // A clock that stepped back never stretches the demand.
            c.ridden_ms = c.ridden_ms.map(|at| at.min(now_ms));
            let rides = c.ridden_ms.is_some_and(|at| now_ms - at <= DEMAND_MS);
            rides.then_some(c.person)
        });
        let Some(person) = person else { return };
        let light = light();
        tracing::debug!(cam, light, person, "skin: light on the face");
        if let Some(c) = self.lock().get_mut(cam) {
            c.lights.push_back((now_ms, light, person));
        }
    }

    /// Marks `cam` as being measured now, if it is due.
    fn begin(&self, cam: &str, now_ms: u64) -> Option<Due> {
        let mut cameras = self.lock();
        let c = cameras.get_mut(cam)?;
        if !c.wanted(now_ms) {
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
        let (found, changed) = c.choose(now_ms)?;
        if let Some(line) = changed {
            tracing::info!(cam, "skin: {line}");
        }
        c.tried_ms = Some(now_ms);
        c.forget_old(now_ms);
        // A face from a picture long ago says nothing about who is there now.
        if c.outcomes.iter().all(|o| o.1.is_err()) {
            c.face = None;
        }
        Some(Due {
            round: c.round,
            followed: c.face,
            size: c.size,
            found,
        })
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
        let measured = self.read(cam, frame, now_ms);
        self.lit(cam, now_ms, || {
            let last = self.place(cam, now_ms)?;
            let (width, height) = (f64::from(frame.width), f64::from(frame.height));
            let face = Face {
                x: (last.x + last.width / 2.0) * width,
                y: (last.y + last.height / 2.0) * height,
                width: last.width * width,
                height: last.height * height,
            };
            // The last place can be a second old, and beside the head there is only its jacket. A
            // head turned away is not found; then the last place has to do.
            let near = self
                .detector()
                .and_then(|d| d.near(frame, &face))
                .unwrap_or_default();
            let Some(here) = nearest(&near, &face) else {
                return face_light(frame, &face);
            };
            if let Some(c) = self.lock().get_mut(cam) {
                c.place = Some((now_ms, square(&here, frame)));
            }
            face_light(frame, &here)
        });
        measured
    }

    /// Where the followed face was last: in the last measurement, or in a picture after it.
    fn place(&self, cam: &str, now_ms: u64) -> Option<FaceBox> {
        let (at, place) = self.lock().get(cam)?.place?;
        recent(at, now_ms, SQUARE_MS).then_some(place)
    }

    fn read(&self, cam: &str, frame: &RawFrame, now_ms: u64) -> bool {
        let size = (frame.width, frame.height);
        self.measure(cam, now_ms, Some(size), |due| {
            // the same camera comes in another size from the switcher than over NDI (shading#109)
            let followed = due.followed.map(|(face, count)| {
                let from = due.size.unwrap_or(size);
                (face.scaled(from, size), count)
            });
            let (mut faces, mut locked, hidden) = match &due.found {
                Some(_) if !frame.is_valid() => {
                    tracing::warn!(cam, ?frame, "skin: invalid frame");
                    (Err(format!("invalid frame {frame:?}")), None, false)
                }
                Some(found) => (Ok(found.on(frame)), found.locked, found.hidden),
                None => (self.faces(frame), None, false),
            };
            let mut source = match &due.found {
                Some(_) => FaceSource::Autofocus,
                None => FaceSource::Own,
            };
            // Autofocus shows no face to read, which does not mean that there is none (shading#137).
            let unseen = |f: &Vec<Face>| hidden || f.is_empty();
            if source == FaceSource::Autofocus && faces.as_ref().is_ok_and(unseen) {
                let place = locked.and_then(|i| faces.as_ref().ok()?.get(i).copied());
                faces = self.faces(frame).map(|mut own| {
                    // Nobody else is read in the place of the person it follows.
                    own.retain(|f| place.is_none_or(|p| f.shared(&p) > SAME));
                    own
                });
                locked = None;
                if faces.as_ref().is_ok_and(|own| !own.is_empty()) {
                    source = FaceSource::Own;
                }
            }
            let seen = faces.as_ref().ok();
            let pick = seen.and_then(|f| follow(f, locked, followed.as_ref()));
            let square = pick.as_ref().map(|p| square(&p.face, frame));
            let seen = Seen {
                skin: match (&faces, &pick) {
                    (Err(_), _) => Err(SkinStatus::Failed),
                    (Ok(_), None) => Err(SkinStatus::NoFace),
                    (Ok(_), Some(p)) => read_skin(frame, &p.face),
                },
                face: pick.map(|p| (p.face, p.same)),
                faces,
                picture: picture::measure(frame),
            };
            (seen, square, source)
        })
    }

    /// [`Self::look`] with the measurement given.
    pub fn look_with(
        &self,
        cam: &str,
        now_ms: u64,
        measure: impl FnOnce(Option<&(Face, usize)>) -> Seen,
    ) -> bool {
        self.measure(cam, now_ms, None, |due| {
            let source = match due.found {
                Some(_) => FaceSource::Autofocus,
                None => FaceSource::Own,
            };
            (measure(due.followed.as_ref()), None, source)
        })
    }

    /// When a measurement is due, which readings count and whose they are is decided here.
    fn measure(
        &self,
        cam: &str,
        now_ms: u64,
        size: Option<(u32, u32)>,
        measure: impl FnOnce(&Due) -> (Seen, Option<FaceBox>, FaceSource),
    ) -> bool {
        let Some(due) = self.begin(cam, now_ms) else {
            return false;
        };
        let started = std::time::Instant::now();
        let (seen, square, source) = measure(&due);
        tracing::debug!(cam, ?source, skin = ?seen.skin, picture = ?seen.picture, took = ?started.elapsed(), "skin: measured");
        let mut cameras = self.lock();
        let Some(c) = cameras.get_mut(cam) else {
            return true;
        };
        let before = c.source.replace((now_ms, source));
        if due.found.is_some() && before.is_some_and(|b| b.1 != source) {
            tracing::info!(
                cam,
                ?source,
                "skin: autofocus answers, this is who found the face"
            );
        }
        // The square is true whatever became of the readings meanwhile.
        c.square = square.map(|s| (now_ms, s));
        c.place = c.square;
        if c.round != due.round {
            return true;
        }
        if let (Some((face, same)), Ok(faces)) = (seen.face, &seen.faces) {
            if !same {
                c.person += 1;
                c.restart();
            }
            c.face = Some((face, faces.len()));
            c.size = size;
        }
        if let Some(p) = seen.picture {
            c.pictures.push_back((now_ms, p));
        }
        c.add(now_ms, seen.skin);
        true
    }

    /// Loaded at the first question.
    fn detector(&self) -> Result<&Detector, String> {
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
        detector.as_ref().map_err(Clone::clone)
    }

    fn faces(&self, frame: &RawFrame) -> Result<Vec<Face>, String> {
        let found = self.detector()?.find(frame);
        if let Err(e) = &found {
            tracing::warn!(error = %e, "skin: measurement failed");
        }
        found
    }
}

/// The one of `faces` in the picture after `last`: the nearest of a like size.
fn nearest(faces: &[Face], last: &Face) -> Option<Face> {
    let away = |f: &Face| (f.x - last.x).hypot(f.y - last.y);
    let like = |f: &&Face| f.width < last.width * LIKE && last.width < f.width * LIKE;
    let near = faces.iter().filter(like);
    near.min_by(|a, b| away(a).total_cmp(&away(b))).copied()
}

/// `face` in parts of `frame`, cut at its edges.
fn square(face: &Face, frame: &RawFrame) -> FaceBox {
    let side = |middle: f64, size: f64, whole: u32| {
        let part = |at: f64| (at / f64::from(whole)).clamp(0.0, 1.0);
        let start = part(middle - size / 2.0);
        (start, part(middle + size / 2.0) - start)
    };
    let (x, width) = side(face.x, face.width, frame.width);
    let (y, height) = side(face.y, face.height, frame.height);
    FaceBox {
        x,
        y,
        width,
        height,
    }
}

struct Pick {
    face: Face,
    /// The person followed so far.
    same: bool,
}

/// The face to read: the one autofocus is locked on. Without a lock the followed one while its box
/// overlaps, or while there was and is only one face (a person walks further than a box in a
/// second); else the largest. By the same rule a locked face is the person followed so far.
fn follow(faces: &[Face], locked: Option<usize>, followed: Option<&(Face, usize)>) -> Option<Pick> {
    let open = match locked {
        Some(i) => faces.get(i..=i)?,
        None => faces,
    };
    if let Some((last, count)) = followed {
        let nearest = open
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
    let largest = open.iter().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    Some(Pick {
        face: *largest,
        same: followed.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::autofocus::parse;

    #[test]
    fn a_change_of_the_source_is_one_log_line() {
        let faces = br#"{"activity": "noface", "faces": [], "locked": null}"#;
        let mut camera = Camera {
            autofocus: Some(Ear::default()),
            ..Camera::default()
        };
        let mut lines = Vec::new();
        for (i, answer) in [&faces[..], faces, b"{", b"{", b"[", faces]
            .iter()
            .enumerate()
        {
            let now = 1_000_000 + i as u64 * 1000;
            camera.autofocus.as_mut().unwrap().hear(now, parse(answer));
            lines.push(camera.choose(now).unwrap().1);
        }
        let said: Vec<bool> = lines.iter().map(Option::is_some).collect();
        assert_eq!(said, [true, false, true, false, false, true]);
        let why = lines[2].as_ref().unwrap();
        assert!(why.contains("not understood"), "{why}");
        // A camera without an autofocus has nothing to say.
        assert_eq!(Camera::default().choose(1_000_000).unwrap().1, None);
    }
}
