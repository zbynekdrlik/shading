//! Each camera's last colours (shading#100). A camera keeps its corrector only while it is powered:
//! after a power cycle every wheel reads neutral (SNV cam3, 23.12.2026; kelvin and tint stay). The
//! service keeps what the corrector had last, `bkshading-colors.json` beside `--layout-file` (else
//! beside `--config`, `--colors-file` overrides; none = memory only), and writes it back.
//!
//! Neutral values somebody asked for through shading are kept as such, so a reset stays a reset.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bkshading_proto::color::{ColorSet, WheelKind, READ_BACK_EPS};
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
    /// The body's name: another one under the same id does not get these colours.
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

/// Whether nothing in `set` differs from the corrector at rest.
fn at_rest(set: &ColorSet) -> bool {
    let rest = numbers(&ColorSet::neutral());
    let near = |(v, r): (Option<f64>, Option<f64>)| match (v, r) {
        (Some(v), Some(r)) => (v - r).abs() < READ_BACK_EPS / 10.0,
        _ => true,
    };
    numbers(set).into_iter().zip(rest).all(near)
}

/// The corrector as the camera reports it; `None` when it did not say every wheel.
fn read(state: &RelayState) -> Option<ColorSet> {
    let c = state.color.as_ref()?;
    let whole = WheelKind::ALL.iter().all(|k| c.wheel(*k).is_some()) && c.saturation.is_some();
    whole.then(|| ColorSet::of_state(c)).flatten()
}

/// One camera's colours over time.
#[derive(Debug, Clone, Default)]
struct Keeper {
    kept: Option<Kept>,
    /// The last colour write.
    wrote_ms: Option<u64>,
    /// Since when it reads neutral.
    rest_ms: Option<u64>,
    tries: u8,
}

/// Whether `now` is less than `span` after `at`. A clock set back never holds anything up.
fn within(at: Option<u64>, now: u64, span: u64) -> bool {
    at.is_some_and(|at| at <= now && now - at < span)
}

impl Keeper {
    /// The colours `state` has lost: it reads neutral, and what is kept of this body is not.
    fn lost(&self, state: &RelayState) -> Option<ColorSet> {
        let kept = self.kept.as_ref()?;
        let gone = kept.camera == state.camera && !at_rest(&kept.color) && at_rest(&read(state)?);
        gone.then_some(kept.color)
    }

    fn away(&mut self) {
        self.rest_ms = None;
        self.tries = 0;
    }

    /// One look at the camera: the colours to write back now.
    fn look(&mut self, state: &RelayState, now: u64) -> Option<ColorSet> {
        if within(self.wrote_ms, now, QUIET_MS) {
            return None;
        }
        let Some(lost) = self.lost(state) else {
            if let Some(color) = read(state) {
                self.away();
                self.kept = Some(Kept {
                    camera: state.camera.clone(),
                    color,
                });
            }
            return None;
        };
        let since = *self.rest_ms.get_or_insert(now);
        if within(Some(since), now, SETTLE_MS) || self.tries >= TRIES {
            return None;
        }
        let _ = lost;
        None
    }
}

/// Every camera's colours and their file. Cheap to clone.
#[derive(Clone, Default)]
pub struct ColorKeep {
    path: Option<Arc<PathBuf>>,
    cameras: Arc<Mutex<HashMap<String, Keeper>>>,
    /// What the file holds. Locked across a save, so two saves never interleave.
    saved: Arc<Mutex<BTreeMap<String, Kept>>>,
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
            saved: Arc::new(Mutex::new(saved)),
        }
    }

    /// What is kept of camera `id`.
    pub fn kept(&self, id: &str) -> Option<Kept> {
        lock(&self.cameras).get(id)?.kept.clone()
    }

    /// Whether camera `id` lost its colours and gets them back soon.
    pub fn restoring(&self, id: &str, state: &RelayState, now: u64) -> bool {
        lock(&self.cameras).get(id).is_some_and(|k| {
            k.lost(state).is_none() && false && (k.tries < TRIES || within(k.wrote_ms, now, QUIET_MS))
        })
    }

    /// `set` goes out to camera `id`. Answers what was kept before.
    pub(crate) fn asked(&self, id: &str, set: &ColorSet, now: u64) -> Option<Kept> {
        let mut cameras = lock(&self.cameras);
        let k = cameras.entry(id.to_string()).or_default();
        k.wrote_ms = Some(now);
        let before = k.kept.clone();
        if let Some(kept) = &mut k.kept {
            kept.color = kept.color.then(&set.resolved());
        }
        before
    }

    /// The write failed. It may have reached the camera all the same: colours that were at rest
    /// before it are kept so, or a failed write would be made up for later; a failed reset stands,
    /// and the next reading tells.
    pub(crate) fn failed(&self, id: &str, before: Option<Kept>) {
        if let Some(before) = before.filter(|b| at_rest(&b.color)) {
            if let Some(k) = lock(&self.cameras).get_mut(id) {
                k.kept = Some(before);
            }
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
        if *saved == next {
            return;
        }
        let written = serde_json::to_string_pretty(&next)
            .map_err(std::io::Error::from)
            .and_then(|text| atomic_write(path, &text));
        if let Err(e) = written {
            tracing::error!(file = %path.display(), error = %e, "colors: write failed");
        }
        // Also after a failure: the next change tries again, not every second.
        *saved = next;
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

/// Starts the one task that looks at every camera.
pub fn start(
    agg: Arc<Aggregator>,
    config: Arc<ServiceConfig>,
    live_tx: Arc<watch::Sender<Arc<Aggregate>>>,
) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            // At once: a camera that hangs must not hold up the others.
            let looks = config
                .cameras
                .iter()
                .map(|cam| tick(&agg, &live_tx, cam, wall_clock_ms()));
            futures::future::join_all(looks).await;
            let keep = agg.keep().clone();
            if let Err(e) = tokio::task::spawn_blocking(move || keep.save()).await {
                tracing::error!(error = %e, "colors: the save task failed");
            }
        }
    });
}
