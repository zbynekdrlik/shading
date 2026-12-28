//! Each camera's last colours (shading#100). A camera keeps its corrector only while it is powered:
//! after a power cycle every wheel reads neutral (SNV cam3, 23.12.2026; kelvin and tint stay). The
//! service keeps what the corrector had last, `bkshading-colors.json` beside `--layout-file` (else
//! beside `--config`, `--colors-file` overrides; none = memory only), and writes it back.
//!
//! Only colours the camera was seen to have are kept, so nothing is ever written that it did not
//! show before. A write through shading only says which parts may have changed: a reset stays a
//! reset, and a press on a camera that has lost its colours does not cost the rest of them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::color::{ColorSet, ContrastSet, WheelKind, WheelSet};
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

/// Writes to a camera that stays or goes neutral, until it goes away or shows colours that
/// somebody set outside shading. A confirmed press does not start the count anew: over Bluetooth its
/// answer is only what was written.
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

/// Every number of a corrector: four wheels of red, green, blue and luma, then the rest.
type Numbers = [Option<f64>; 21];

fn numbers(set: &ColorSet) -> Numbers {
    let mut out = [None; 21];
    for (kind, four) in WheelKind::ALL.iter().zip(out.as_chunks_mut::<4>().0) {
        if let Some(w) = set.wheel(*kind) {
            four.copy_from_slice(&[w.red, w.green, w.blue, w.luma]);
        }
    }
    out[16..].copy_from_slice(&[
        set.contrast.and_then(|c| c.adjust),
        set.contrast.and_then(|c| c.pivot),
        set.hue,
        set.saturation,
        set.luma_mix,
    ]);
    out
}

fn color_of(n: &Numbers) -> ColorSet {
    let mut out = ColorSet::default();
    for (kind, four) in WheelKind::ALL.iter().zip(n.as_chunks::<4>().0) {
        *out.wheel_mut(*kind) = Some(WheelSet {
            red: four[0],
            green: four[1],
            blue: four[2],
            luma: four[3],
        });
    }
    out.contrast = Some(ContrastSet {
        adjust: n[16],
        pivot: n[17],
    });
    (out.hue, out.saturation, out.luma_mix) = (n[18], n[19], n[20]);
    out
}

/// A camera shows -0.0025 as -0.003.
fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.0015
}

fn resting(v: f64, rest: f64) -> bool {
    (v - rest).abs() < 0.0005
}

fn at_rest(set: &ColorSet) -> bool {
    let rest = numbers(&ColorSet::neutral());
    let mut pairs = numbers(set).into_iter().zip(rest);
    pairs.all(|(v, r)| v.zip(r).is_none_or(|(v, r)| resting(v, r)))
}

/// The corrector as the camera reports it; `None` when it did not say every wheel.
fn read(state: &RelayState) -> Option<ColorSet> {
    let c = state.color.as_ref()?;
    let whole = WheelKind::ALL.iter().all(|k| c.wheel(*k).is_some()) && c.saturation.is_some();
    whole.then(|| ColorSet::of_state(c)).flatten()
}

/// A colour write that went out and whose result is not known for sure yet.
#[derive(Debug, Clone)]
struct Press {
    id: u64,
    set: Numbers,
}

impl Press {
    fn only_rests(&self) -> bool {
        let rest = numbers(&ColorSet::neutral());
        let mut pairs = self.set.iter().zip(rest);
        pairs.all(|(w, r)| w.zip(r).is_none_or(|(w, r)| resting(w, r)))
    }
}

/// What came of a colour write.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Outcome<'a> {
    /// The camera's state behind it: the parts written are read back.
    State(&'a RelayState),
    /// It surely never went out to the camera.
    NotSent,
    /// Queued in the relay, or failed on the way: a later reading tells.
    Unknown,
}

/// A camera's reading beside the colours that are kept.
enum Seen {
    /// These are its colours.
    Own,
    /// It lost them: every part it had is at rest, or (`owed`) is back already. What to write.
    Lost(Box<ColorSet>),
    /// Some parts are at rest, others are not: somebody put a wheel to rest outside shading, or the
    /// relay's first reading after a power cycle broke off and the rest of it is old.
    Mixed,
}

/// One camera's colours over time.
#[derive(Debug, Clone, Default)]
struct Keeper {
    /// The last colours the camera was seen with, while it had them.
    kept: Option<Kept>,
    /// The writes since the last look that counts, but for those the camera confirmed.
    presses: Vec<Press>,
    /// The parts of those it did: `kept` has them already, a view may not.
    fresh: [bool; 21],
    last_press: u64,
    /// The last colour write: when it went out, then when it was done.
    wrote_ms: Option<u64>,
    /// Since when the camera is seen without its colours.
    lost_ms: Option<u64>,
    /// It lost them and does not have all of them back.
    owed: bool,
    tries: u8,
    /// A [`Seen::Mixed`] reading, and since when it stands.
    mixed: Option<(ColorSet, u64)>,
}

/// Whether `now` is less than `span` from `at`, either way: a write may be stamped behind the look
/// that meets it, and a clock set back by hours holds nothing up.
fn within(at: Option<u64>, now: u64, span: u64) -> bool {
    at.is_some_and(|at| now.abs_diff(at) < span)
}

impl Keeper {
    /// `now` with the parts that were not read as they are kept, or at rest when the last write to
    /// them asked for that (a whole look the camera shows nothing of is no reset, as in `seen`).
    fn filled(&self, now: &Numbers, kept: &Numbers) -> Numbers {
        let rest = numbers(&ColorSet::neutral());
        let all_rest = at_rest(&color_of(now));
        std::array::from_fn(|i| {
            let counts = |p: &&Press| !all_rest || p.only_rests();
            let last = self.presses.iter().rev().filter(counts);
            let last = last.filter_map(|p| p.set[i]).next();
            let reset = last.filter(|w| rest[i].is_some_and(|r| resting(*w, r)));
            now[i].or(reset).or(kept[i])
        })
    }

    /// What `state` says about the colours that are kept.
    fn seen(&self, state: &RelayState) -> Seen {
        let kept = self.kept.as_ref().filter(|k| k.camera == state.camera);
        let (Some(kept), Some(now)) = (kept, read(state)) else {
            return Seen::Own;
        };
        let all_rest = at_rest(&now);
        let (kept, now) = (numbers(&kept.color), numbers(&now));
        let rest = numbers(&ColorSet::neutral());
        let mut out = self.filled(&now, &kept);
        let (mut missing, mut held) = (false, false);
        for i in 0..now.len() {
            let (Some(k), Some(v), Some(r)) = (kept[i], now[i], rest[i]) else {
                continue;
            };
            let gone = resting(v, r) && !same(v, k);
            if self.presses.iter().any(|p| p.set[i].is_some()) {
                // Somebody put it to rest, or the camera took another value: that is what it has.
                // A whole look with parts at rest, none of which the camera shows, is no reset.
                let reset = |p: &Press| {
                    p.set[i].is_some_and(|w| resting(w, r)) && (!all_rest || p.only_rests())
                };
                if gone && !self.presses.iter().any(reset) {
                    out[i] = Some(k);
                    missing |= all_rest;
                }
            } else if gone {
                // A camera that has only what was just written to it has lost the rest.
                missing = true;
                out[i] = Some(k);
            } else if !same(v, k) {
                // Set outside shading.
                return Seen::Own;
            } else {
                held |= !resting(v, r) && !self.fresh[i];
            }
        }
        match (missing, held && !self.owed) {
            (false, _) => Seen::Own,
            (true, false) => Seen::Lost(Box::new(color_of(&out))),
            (true, true) => Seen::Mixed,
        }
    }

    fn away(&mut self) {
        self.lost_ms = None;
        self.tries = 0;
    }

    fn forget_presses(&mut self) {
        self.presses.clear();
        self.fresh = [false; 21];
    }

    fn asked(&mut self, set: &ColorSet, now: u64) -> u64 {
        self.wrote_ms = Some(now);
        self.last_press += 1;
        let set = numbers(&set.resolved());
        // One value after the other for the same parts, or for more of them (a ride, a drag): the
        // newest says it all. One that puts a part to rest stays, `seen` asks for it.
        let rest = numbers(&ColorSet::neutral());
        let covered = |p: &Press| {
            let mut pairs = p.set.iter().zip(set).zip(rest);
            pairs.all(|((old, new), r)| {
                (old.is_none() || new.is_some()) && !old.zip(r).is_some_and(|(v, r)| resting(v, r))
            })
        };
        self.presses.retain(|p| !covered(p));
        self.presses.push(Press {
            id: self.last_press,
            set,
        });
        self.last_press
    }

    fn done(&mut self, id: u64, outcome: Outcome<'_>, now: u64) {
        self.wrote_ms = Some(now);
        match outcome {
            Outcome::NotSent => self.presses.retain(|p| p.id != id),
            Outcome::State(state) => self.confirm(id, state),
            Outcome::Unknown => {}
        }
    }

    /// The camera reads back what write `id` asked for: it has these colours. Only for a write that
    /// stands alone; what several left behind is for the next look.
    fn confirm(&mut self, id: u64, state: &RelayState) {
        let ([press], Some(kept)) = (&self.presses[..], &mut self.kept) else {
            return;
        };
        let Some(now) = read(state).filter(|_| press.id == id && kept.camera == state.camera)
        else {
            return;
        };
        let (now, mut have) = (numbers(&now), numbers(&kept.color));
        let mut fresh = self.fresh;
        for (i, asked) in press.set.iter().enumerate() {
            let Some(asked) = asked else { continue };
            match now[i] {
                Some(v) if same(v, *asked) => (have[i], fresh[i]) = (Some(v), true),
                _ => return,
            }
        }
        kept.color = color_of(&have);
        self.fresh = fresh;
        self.presses.clear();
    }

    /// One look at the camera: the colours to write back now.
    fn look(&mut self, state: &RelayState, now: u64) -> Option<ColorSet> {
        if within(self.wrote_ms, now, QUIET_MS) {
            return None;
        }
        let lost = match self.seen(state) {
            Seen::Lost(color) => *color,
            Seen::Own => {
                self.learn(state);
                return None;
            }
            Seen::Mixed => {
                // The relay reads the camera anew well within this time.
                let color = read(state)?;
                let since = match self.mixed {
                    Some((before, since)) if before == color => since,
                    _ => now,
                };
                self.mixed = Some((color, since));
                if !within(Some(since), now, QUIET_MS) {
                    self.learn(state);
                }
                return None;
            }
        };
        self.mixed = None;
        self.owed = true;
        self.forget_presses();
        if let Some(kept) = &mut self.kept {
            kept.color = lost;
        }
        let since = *self.lost_ms.get_or_insert(now);
        if within(Some(since), now, SETTLE_MS) || self.tries >= TRIES {
            return None;
        }
        self.tries += 1;
        self.wrote_ms = Some(now);
        Some(lost)
    }

    fn learn(&mut self, state: &RelayState) {
        let Some(mut color) = read(state) else {
            return;
        };
        let mut as_kept = false;
        if let Some(kept) = self.kept.as_ref().filter(|k| k.camera == state.camera) {
            let have = numbers(&kept.color);
            color = color_of(&self.filled(&numbers(&color), &have));
            let mut pairs = numbers(&color).into_iter().zip(have);
            as_kept = pairs.all(|(v, k)| v.zip(k).is_none_or(|(v, k)| same(v, k)));
        }
        self.forget_presses();
        // Another model at rest under this id says nothing about the colours of the one before it.
        let other = |k: &Kept| k.camera != state.camera && !at_rest(&k.color);
        if at_rest(&color) && self.kept.as_ref().is_some_and(other) {
            return;
        }
        // A relay on Bluetooth shows what it wrote until the camera says it did not take it
        // (shading#83), so colours that only came back do not start the count anew.
        let tries = if as_kept { self.tries } else { 0 };
        self.away();
        self.tries = tries;
        self.owed = false;
        self.mixed = None;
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
            // The service may have stopped before a restore was finished.
            owed: true,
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

    /// Whether camera `id` lost its colours, or may have, and gets them back soon.
    pub fn restoring(&self, id: &str, state: &RelayState, now: u64) -> bool {
        lock(&self.cameras).get(id).is_some_and(|k| {
            match k.seen(state) {
                Seen::Own => false,
                Seen::Lost(_) => k.tries < TRIES || within(k.wrote_ms, now, QUIET_MS),
                // Not for long: it is the look then, or a loss.
                Seen::Mixed => true,
            }
        })
    }

    /// Whether camera `id` shows the colours of a camera that lost its own, also when it does not take
    /// them back.
    pub fn lost(&self, id: &str, state: &RelayState) -> bool {
        let cameras = lock(&self.cameras);
        let k = cameras.get(id);
        k.is_some_and(|k| matches!(k.seen(state), Seen::Lost(_)))
    }

    /// `set` goes out to camera `id`; [`ColorKeep::done`] takes the answer to the number returned.
    pub(crate) fn asked(&self, id: &str, set: &ColorSet, now: u64) -> u64 {
        let mut cameras = lock(&self.cameras);
        cameras.entry(id.to_string()).or_default().asked(set, now)
    }

    /// What came of the write `press`, at `now`. A caller that went away never says: the write
    /// counts as unknown.
    pub(crate) fn done(&self, id: &str, press: u64, outcome: Outcome<'_>, now: u64) {
        if let Some(k) = lock(&self.cameras).get_mut(id) {
            k.done(press, outcome, now);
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
    // Not a press: past `forward_set`, which would count it as one. `send_set` logs what came of it.
    if let Ok(Some(rs)) = agg.send_set(cam, &request).await {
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
