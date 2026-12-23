//! Each camera's last colours (shading#100). A camera keeps its corrector only while it is powered:
//! after a power cycle every wheel reads neutral (SNV cam3, 23.12.2026; kelvin and tint stay). The
//! service keeps what the corrector had last, `bkshading-colors.json` beside `--layout-file` (else
//! beside `--config`, `--colors-file` overrides; none = memory only), and writes it back.
//!
//! Neutral values somebody asked for through shading are kept as such, so a reset stays a reset.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::color::{ColorSet, WheelKind, COLOR_KEY, READ_BACK_EPS};
use bkshading_proto::wire::{Aggregate, RelayState, SetRequest};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::aggregator::Aggregator;
use crate::config::{CameraConfig, ServiceConfig};
use crate::json_file::{self, Found};
use crate::layout::atomic_write;
use crate::preview::store::wall_clock_ms;

/// The default file name, beside the layout file.
pub const DEFAULT_COLORS_FILE: &str = "bkshading-colors.json";

/// After a colour write the view may still show the values from before it, or from in between.
pub const QUIET_MS: u64 = 15_000;

/// How long the corrector must read neutral: a camera that just started may still be loading.
pub const SETTLE_MS: u64 = 3_000;

/// Writes to a camera that stays neutral, until it goes away or shows other colours.
pub const TRIES: u8 = 3;

/// After a failed save.
const SAVE_AGAIN: Duration = Duration::from_secs(30);

const TICK: Duration = Duration::from_secs(1);

/// Where the file goes (`power::service_file_path`).
pub fn colors_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    crate::power::service_file_path(explicit, layout_file, config, DEFAULT_COLORS_FILE)
}

/// What a camera's corrector had last.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// The model's name: another model under the same id does not get these colours.
    pub camera: Option<String>,
    pub color: ColorSet,
}

/// The numbers of `set`, `None` where it says nothing.
fn numbers(set: &ColorSet) -> Vec<Option<f64>> {
    let mut out = Vec::new();
    for kind in WheelKind::ALL {
        let w = set.wheel(kind);
        out.extend([
            w.and_then(|w| w.red),
            w.and_then(|w| w.green),
            w.and_then(|w| w.blue),
            w.and_then(|w| w.luma),
        ]);
    }
    out.extend([
        set.contrast.and_then(|c| c.adjust),
        set.contrast.and_then(|c| c.pivot),
        set.hue,
        set.saturation,
        set.luma_mix,
    ]);
    out
}

/// Whether each number `read` gives passes `ok` beside the same number of `other`.
fn each(read: &ColorSet, other: &ColorSet, ok: impl Fn(f64, f64, f64) -> bool) -> bool {
    let rest = numbers(&ColorSet::neutral());
    let pairs = numbers(read).into_iter().zip(numbers(other)).zip(rest);
    pairs.into_iter().all(|((v, o), r)| match (v, o, r) {
        (Some(v), Some(o), Some(r)) => ok(v, o, r),
        _ => true,
    })
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < READ_BACK_EPS / 10.0
}

/// Whether nothing in `set` differs from the corrector at rest.
fn at_rest(set: &ColorSet) -> bool {
    each(set, set, |v, _, rest| near(v, rest))
}

fn same(read: &ColorSet, kept: &ColorSet) -> bool {
    each(read, kept, |v, k, _| near(v, k))
}

/// Whether `read` is `kept` with some parts at rest: what a write that broke off leaves, or a press
/// on a camera that had lost its colours.
fn partly(read: &ColorSet, kept: &ColorSet) -> bool {
    !same(read, kept) && each(read, kept, |v, k, rest| near(v, k) || near(v, rest))
}

/// The corrector as the camera reports it; `None` when it did not say every wheel.
fn read(state: &RelayState) -> Option<ColorSet> {
    let c = state.color.as_ref()?;
    let whole = WheelKind::ALL.iter().all(|k| c.wheel(*k).is_some()) && c.saturation.is_some();
    whole.then(|| ColorSet::of_state(c)).flatten()
}

/// One colour write: what was kept before it, and with it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Asked {
    before: Option<Kept>,
    after: Option<Kept>,
}

/// What came of a colour write.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Outcome<'a> {
    /// The camera's state behind it.
    State(&'a RelayState),
    /// The relay took it; what became of it is in a later reading.
    Queued,
    /// It surely never went out to the camera.
    NotSent,
    /// It failed on the way: the camera may have taken it.
    Unknown,
}

/// One camera's colours over time.
#[derive(Debug, Clone, Default)]
struct Keeper {
    kept: Option<Kept>,
    /// The last colour write: when it went out, then when it was done.
    wrote_ms: Option<u64>,
    /// Since when the camera is seen without its colours.
    lost_ms: Option<u64>,
    /// It lost them and does not have all of them back: a reading with a part of them is not learned.
    owed: bool,
    tries: u8,
    queued: Option<Asked>,
}

/// Whether `now` is less than `span` from `at`, either way: a write may be stamped behind the look
/// that meets it, and a clock set back by hours holds nothing up.
fn within(at: Option<u64>, now: u64, span: u64) -> bool {
    at.is_some_and(|at| now.abs_diff(at) < span)
}

fn refused(state: &RelayState) -> bool {
    state.not_applied.iter().any(|k| k == COLOR_KEY)
}

impl Keeper {
    /// The colours the camera has lost, as `state` shows it.
    fn lost(&self, state: &RelayState) -> Option<ColorSet> {
        let kept = self.kept.as_ref().filter(|k| k.camera == state.camera)?;
        let now = read(state)?;
        let gone = at_rest(&now) && !at_rest(&kept.color);
        (gone || (self.owed && partly(&now, &kept.color))).then_some(kept.color)
    }

    fn away(&mut self) {
        self.lost_ms = None;
        self.tries = 0;
    }

    /// The colours of `asked` are not the camera's: back to those before it, unless somebody wrote
    /// others since.
    fn take_back(&mut self, asked: Asked) {
        if self.kept == asked.after {
            self.kept = asked.before;
        }
    }

    fn done(&mut self, asked: Asked, outcome: Outcome<'_>, now: u64) {
        self.wrote_ms = Some(now);
        let kept = asked.after.as_ref().map(|k| k.color);
        match outcome {
            Outcome::State(state) => {
                let (Some(kept), Some(read)) = (kept, read(state)) else {
                    return;
                };
                if same(&read, &kept) {
                } else if refused(state) {
                    self.take_back(asked);
                } else if partly(&read, &kept) {
                    // It was switched off since the last look: the rest is still to come.
                    self.owed = true;
                }
            }
            Outcome::Queued => self.queued = Some(asked),
            Outcome::NotSent => self.take_back(asked),
            // At rest before it: a failed write must not be made up for later. Else it stands, a
            // reset too, and the next reading tells.
            Outcome::Unknown if asked.before.as_ref().is_some_and(|b| at_rest(&b.color)) => {
                self.take_back(asked)
            }
            Outcome::Unknown => {}
        }
    }

    /// One look at the camera: the colours to write back now.
    fn look(&mut self, state: &RelayState, now: u64) -> Option<ColorSet> {
        if within(self.wrote_ms, now, QUIET_MS) {
            return None;
        }
        if let Some(asked) = self.queued.take().filter(|_| refused(state)) {
            self.take_back(asked);
        }
        let Some(lost) = self.lost(state) else {
            self.learn(state);
            return None;
        };
        self.owed = true;
        let since = *self.lost_ms.get_or_insert(now);
        if within(Some(since), now, SETTLE_MS) || self.tries >= TRIES {
            return None;
        }
        self.tries += 1;
        Some(lost)
    }

    fn learn(&mut self, state: &RelayState) {
        let Some(color) = read(state) else { return };
        // Another model at rest under this id says nothing about the colours of the one before it.
        let other = |k: &Kept| k.camera != state.camera && !at_rest(&k.color);
        if at_rest(&color) && self.kept.as_ref().is_some_and(other) {
            return;
        }
        self.away();
        self.owed = false;
        self.kept = Some(Kept {
            camera: state.camera.clone(),
            color,
        });
    }
}

/// What the file holds, and when a save last failed.
#[derive(Default)]
struct Saved {
    doc: BTreeMap<String, Kept>,
    failed: Option<Instant>,
}

/// Every camera's colours and their file. Cheap to clone.
#[derive(Clone, Default)]
pub struct ColorKeep {
    path: Option<Arc<PathBuf>>,
    cameras: Arc<Mutex<HashMap<String, Keeper>>>,
    /// Locked across a save, so two saves never interleave.
    saved: Arc<Mutex<Saved>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl ColorKeep {
    /// The colours at `path` (loaded now), or in memory only.
    pub fn open(path: Option<PathBuf>) -> Self {
        let (path, saved) = match path {
            Some(p) => match json_file::read::<BTreeMap<String, Kept>>(&p, "colors") {
                Found::Doc(doc) => (Some(p), doc),
                Found::Nothing => (Some(p), BTreeMap::new()),
                Found::Unreadable => (None, BTreeMap::new()),
            },
            None => (None, BTreeMap::new()),
        };
        let keeper = |kept: &Kept| Keeper {
            kept: Some(kept.clone()),
            ..Keeper::default()
        };
        let cameras = saved.iter().map(|(id, k)| (id.clone(), keeper(k)));
        ColorKeep {
            path: path.map(Arc::new),
            cameras: Arc::new(Mutex::new(cameras.collect())),
            saved: Arc::new(Mutex::new(Saved {
                doc: saved,
                failed: None,
            })),
        }
    }

    /// What is kept of camera `id`.
    pub fn kept(&self, id: &str) -> Option<Kept> {
        lock(&self.cameras).get(id)?.kept.clone()
    }

    /// Whether camera `id` lost its colours and gets them back soon.
    pub fn restoring(&self, id: &str, state: &RelayState, now: u64) -> bool {
        lock(&self.cameras).get(id).is_some_and(|k| {
            k.lost(state).is_some() && (k.tries < TRIES || within(k.wrote_ms, now, QUIET_MS))
        })
    }

    /// `set` goes out to camera `id`; [`ColorKeep::done`] takes the answer back.
    pub(crate) fn asked(&self, id: &str, set: &ColorSet, now: u64) -> Asked {
        let mut cameras = lock(&self.cameras);
        let k = cameras.entry(id.to_string()).or_default();
        k.wrote_ms = Some(now);
        k.queued = None;
        let before = k.kept.clone();
        if let Some(kept) = &mut k.kept {
            kept.color = kept.color.then(&set.resolved());
        }
        Asked {
            before,
            after: k.kept.clone(),
        }
    }

    /// What came of the write `asked`, at `now`.
    pub(crate) fn done(&self, id: &str, asked: Asked, outcome: Outcome<'_>, now: u64) {
        if let Some(k) = lock(&self.cameras).get_mut(id) {
            k.done(asked, outcome, now);
        }
    }

    fn look(&self, id: &str, state: Option<&RelayState>, now: u64) -> Option<ColorSet> {
        let mut cameras = lock(&self.cameras);
        let k = cameras.entry(id.to_string()).or_default();
        match state.filter(|s| s.online) {
            Some(state) => k.look(state, now),
            None => {
                k.away();
                None
            }
        }
    }

    /// Writes the file when it holds something else.
    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut saved = lock(&self.saved);
        let next: BTreeMap<String, Kept> = lock(&self.cameras)
            .iter()
            .filter_map(|(id, k)| Some((id.clone(), k.kept.clone()?)))
            .collect();
        if saved.doc == next || saved.failed.is_some_and(|at| at.elapsed() < SAVE_AGAIN) {
            return;
        }
        let written = serde_json::to_string_pretty(&next)
            .map_err(std::io::Error::from)
            .and_then(|text| atomic_write(path, &text));
        saved.failed = match written {
            Ok(()) => {
                saved.doc = next;
                None
            }
            Err(e) => {
                tracing::error!(file = %path.display(), error = %e, "colors: write failed");
                Some(Instant::now())
            }
        };
    }
}

/// One look at camera `cam` at `now`: learns its colours, or gives them back.
pub async fn tick(
    agg: &Aggregator,
    live_tx: &watch::Sender<Arc<Aggregate>>,
    cam: &CameraConfig,
    now: u64,
) {
    if !agg.power().is_on() {
        return;
    }
    let state = {
        let live = live_tx.borrow();
        let view = live.cameras.iter().find(|c| c.id == cam.id);
        view.and_then(|v| v.state.clone())
    };
    let Some(color) = agg.keep().look(&cam.id, state.as_ref(), now) else {
        return;
    };
    tracing::warn!(camera = %cam.id, "colors: the camera lost its colours (a power cycle), writing them back");
    let request = SetRequest {
        color: Some(Box::new(color)),
        ..SetRequest::default()
    };
    // `forward_set` logs what came of it.
    if let Ok(Some(rs)) = agg.forward_set(cam, &request).await {
        agg.publish_update(live_tx, cam, rs);
    }
}

/// Starts a task per camera: one that hangs must not hold up the others.
pub fn start(
    agg: Arc<Aggregator>,
    config: Arc<ServiceConfig>,
    live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
) {
    for cam in &config.cameras {
        let (agg, live_tx, cam) = (agg.clone(), live_tx.clone(), cam.clone());
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                tick(&agg, &live_tx, &cam, wall_clock_ms()).await;
                let keep = agg.keep().clone();
                if let Err(e) = tokio::task::spawn_blocking(move || keep.save()).await {
                    tracing::error!(error = %e, "colors: the save task failed");
                }
            }
        });
    }
}
