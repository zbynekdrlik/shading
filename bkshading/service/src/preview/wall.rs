//! All cameras small in one picture of the switcher (shading#109), for the previews and for what is
//! measured in them. It comes raw from `bkshading-picture`, which takes it from the graphics card of
//! this machine, so nothing goes over the network. Where each camera is in it says vswitcher's API
//! ([`crate::view::switcher`]).
//!
//! The workers of the cameras ask ([`Wall::next`]) and the picture is fetched for all of them
//! together, no faster than the previews run. When nobody has asked for [`IDLE`], both connections
//! end, and the switcher stops drawing it.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_picture::message::{Message, RawHead};
use bkshading_picture::unix_ns;
use bkshading_proto::view::{Layout, Signal, Source};
use bytes::Bytes;
use tokio::sync::{watch, Notify};

use crate::preview::frame::RawFrame;

/// So long after the last question the connections end. The automatic grader asks once a second.
const IDLE: Duration = Duration::from_secs(5);
/// How long the first answers of both sides may take, before the cameras are taken from elsewhere.
const STARTING: Duration = Duration::from_secs(2);
/// A picture drawn longer ago is not given to somebody who has just come: a colour is measured some
/// time after a change of the camera ([`crate::skin::watch::SETTLE_MS`]), and most of that time has
/// to be left for the camera.
const FRESH_NS: i64 = 500_000_000;

/// Where a camera is in the picture, and whether it delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub delivers: bool,
}

/// The places of all cameras in a picture of `width` x `height`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    width: u32,
    height: u32,
    cameras: HashMap<String, Place>,
}

impl Places {
    /// `None` for a layout that does not hold together.
    pub fn of(layout: &Layout, sources: &[Source]) -> Option<Self> {
        if !layout.is_sound() {
            return None;
        }
        let mut cameras = HashMap::new();
        for area in &layout.areas {
            let (width, height) = (area.width / area.cols, area.height / area.rows);
            for (n, field) in (0..).zip(&area.fields) {
                let source = sources
                    .iter()
                    .find(|s| Some(&s.id) == field.source.as_ref());
                if let Some(source) = source {
                    let place = Place {
                        x: area.x + n % area.cols * width,
                        y: area.y + n / area.cols * height,
                        width,
                        height,
                        delivers: !matches!(source.signal, Signal::Lost | Signal::Off),
                    };
                    cameras.insert(source.id.clone(), place);
                }
            }
        }
        Some(Self {
            width: layout.width,
            height: layout.height,
            cameras,
        })
    }
}

/// What a worker gets.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Frame(RawFrame),
    /// Not now: the time is over, the worker does not want this one, or the switcher has no picture
    /// of this camera.
    Nothing,
    /// This camera has to be taken from elsewhere: there is no such picture, or it is not in it.
    Elsewhere,
}

/// What one of the two sides said: `None` = nothing yet, `Some(None)` = it has nothing.
type Said<T> = Option<Option<T>>;

struct Shown {
    head: RawHead,
    /// The whole message; the pixels are its end.
    message: Bytes,
    /// Counts all pictures of all connections.
    count: u64,
}

#[derive(Default)]
struct Inner {
    shown: Said<Shown>,
    places: Said<Places>,
    count: u64,
    /// The last question, `None` while nobody asks.
    asked: Option<Instant>,
    /// The first question after a time without any.
    woken: Option<Instant>,
}

pub struct Wall {
    inner: Mutex<Inner>,
    /// Something in `inner` is new.
    news: Condvar,
    /// A worker waits for the next picture.
    wish: Notify,
    /// 1 while somebody asks, for the two connections.
    takers: watch::Sender<usize>,
}

impl Default for Wall {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            news: Condvar::new(),
            wish: Notify::new(),
            takers: watch::channel(0).0,
        }
    }
}

impl Wall {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits up to `timeout` for a picture of `camera` that comes after the one `seen` counts, and
    /// cuts it out if `keep` says so. Blocks the thread.
    pub fn next(
        &self,
        camera: &str,
        seen: &mut u64,
        timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> Answer {
        let end = Instant::now() + timeout;
        let mut inner = self.lock();
        let now = Instant::now();
        let woken = *inner.woken.get_or_insert(now);
        inner.asked = Some(now);
        self.takers
            .send_if_modified(|n| std::mem::replace(n, 1) == 0);
        loop {
            let now = Instant::now();
            match (&inner.shown, &inner.places) {
                (Some(Some(shown)), Some(Some(places))) => {
                    let same = places.width == u32::from(shown.head.width)
                        && places.height == u32::from(shown.head.height);
                    let Some(place) = places.cameras.get(camera).filter(|_| same) else {
                        return Answer::Elsewhere;
                    };
                    let fresh = unix_ns() - shown.head.grid_ns < FRESH_NS;
                    let new = fresh && shown.count > *seen;
                    if new && place.delivers {
                        *seen = shown.count;
                        let (message, width, place) =
                            (shown.message.clone(), shown.head.width, *place);
                        // cutting takes a moment, and the others wait for the lock
                        drop(inner);
                        if !keep() {
                            return Answer::Nothing;
                        }
                        return Answer::Frame(cut(&message, width.into(), place));
                    }
                }
                (shown, places)
                    if matches!(shown, Some(None))
                        || matches!(places, Some(None))
                        || now - woken > STARTING =>
                {
                    // the wish stays: a program that is back brings a picture only when it is asked
                    if !matches!(shown, Some(Some(_))) {
                        self.wish.notify_one();
                    }
                    return Answer::Elsewhere;
                }
                _ => {}
            }
            self.wish.notify_one();
            let Some(left) = end.checked_duration_since(now).filter(|d| !d.is_zero()) else {
                return Answer::Nothing;
            };
            let waited = self.news.wait_timeout(inner, left);
            inner = waited.unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// 1 while somebody asks.
    pub(crate) fn takers(&self) -> &watch::Sender<usize> {
        &self.takers
    }

    /// Ends the asking after [`IDLE`]. Never returns.
    pub(crate) async fn watch_idle(&self) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut inner = self.lock();
            if inner.asked.is_some_and(|at| at.elapsed() > IDLE) {
                inner.asked = None;
                inner.woken = None;
                self.takers.send_replace(0);
            }
        }
    }

    /// Until a worker waits for a picture.
    pub(crate) async fn wished(&self) {
        self.wish.notified().await;
    }

    /// A picture came: a whole [`Message::Raw`] with this head.
    pub(crate) fn show(&self, head: RawHead, message: Bytes) {
        let mut inner = self.lock();
        inner.count += 1;
        inner.shown = Some(Some(Shown {
            head,
            message,
            count: inner.count,
        }));
        self.news.notify_all();
    }

    /// There is no picture (`Some`, with the reason), or nobody asks and nothing is known (`None`).
    pub(crate) fn no_picture(&self, why: Option<&str>) {
        let mut inner = self.lock();
        if let Some(why) = why.filter(|_| !matches!(inner.shown, Some(None))) {
            tracing::info!(why, "previews: no picture from the switcher, over NDI");
        }
        inner.shown = why.map(|_| None);
        self.news.notify_all();
    }

    /// What vswitcher says of the places: `Some(None)` = it has no such picture, or does not answer.
    pub(crate) fn places(&self, places: Option<Option<Places>>) {
        let mut inner = self.lock();
        if inner.places != places {
            if let Some(places) = &places {
                let cameras = places.as_ref().map(|p| {
                    let mut ids: Vec<_> = p.cameras.keys().collect();
                    ids.sort();
                    ids
                });
                tracing::info!(?cameras, "previews: the cameras in the switcher's picture");
            }
            inner.places = places;
            self.news.notify_all();
        }
    }
}

/// The part of the picture at `place`; both are of one size, see [`Wall::next`].
fn cut(message: &[u8], width: usize, place: Place) -> RawFrame {
    let Ok(Message::Raw(_, pixels)) = Message::decode(message) else {
        unreachable!("only `show` puts one here, and its caller has decoded it");
    };
    let (x, across) = (place.x as usize, place.width as usize);
    let mut rgb = Vec::with_capacity(across * place.height as usize * 3);
    for row in place.y as usize..(place.y + place.height) as usize {
        let line = &pixels[(row * width + x) * 4..][..across * 4];
        for [r, g, b, _] in line.as_chunks::<4>().0 {
            rgb.extend([*r, *g, *b]);
        }
    }
    RawFrame::new(place.width, place.height, rgb)
}
