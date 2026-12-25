//! Live camera preview (issue 808, M2).
//!
//! Owner architecture (2026-08-20): the cambox publishes ONE NDI stream (consumed by strih
//! OBS AND this service); for the operator preview the service subscribes to the NDI
//! LOW-quality variant, thins it to a few fps, JPEG-encodes it, and serves the latest frame
//! over the existing HTTP surface into the web UI's 4+4 preview blocks. NDI→web reuses the
//! minimal receive pattern the presenter project and the appliance's own `src/ndi.rs` use.
//!
//! Layered so the pixel/decision logic is pure and CI-testable without libndi:
//! - pure core: [`frame`], [`pattern`], [`decimate`], [`encode`], [`convert`], [`store`],
//!   [`ndi_paths`] (cross-platform runtime discovery — the ordered candidate paths),
//!   [`shared_runtime`] (process-shared load-once runtime keeper — reconnect-safe lifecycle)
//! - runtime glue: [`source`] (trait + stub), [`worker`] (one OS thread per camera)
//! - `#[cfg(feature = "ndi")]` [`ndi_source`]: the real libndi receiver at bandwidth LOWEST
//!   (mirrors `src/ndi.rs`), in snapshot mode ([`snapshot`], shading#44: one receiver per preview
//!   tick for one frame, destroyed in between, because a kept one is sent every frame).
//! - with `[vswitcher]`: [`wall`], all cameras from the graphics card of this machine, and
//!   [`switcher_source`], which takes a camera from there and over NDI while it is not (shading#109).

pub mod convert;
pub mod decimate;
pub mod encode;
pub mod frame;
pub mod ndi_paths;
pub mod pattern;
pub mod shared_runtime;
pub mod snapshot;
pub mod source;
pub mod store;
pub mod switcher_source;
pub mod wall;
pub mod worker;

#[cfg(feature = "ndi")]
pub mod ndi_source;
#[cfg(not(feature = "ndi"))]
pub mod picture;

use std::sync::Arc;

use serde::Deserialize;

use crate::config::ServiceConfig;
use crate::preview::store::PreviewStore;
use crate::preview::switcher_source::SwitcherSource;
use crate::preview::wall::Wall;

fn default_fps() -> f64 {
    3.0
}
fn default_jpeg_quality() -> u8 {
    55
}
fn default_capture_timeout_ms() -> u64 {
    1000
}
fn default_reconnect_backoff_ms() -> u64 {
    2000
}
fn default_snapshot() -> bool {
    true
}
fn default_ndi() -> bool {
    true
}

/// Preview tuning (the `[preview]` config table). All fields have sensible defaults, so the
/// table is optional.
#[derive(Debug, Clone, Deserialize)]
pub struct PreviewConfig {
    /// Target preview frame rate (frames/sec). ~2–5 is plenty for shading (colour, not motion).
    #[serde(default = "default_fps")]
    pub fps: f64,
    /// JPEG quality 0–100 (lower = smaller frames; a preview needs no archival quality).
    #[serde(default = "default_jpeg_quality")]
    pub jpeg_quality: u8,
    /// How long one capture call blocks waiting for a frame before looping.
    #[serde(default = "default_capture_timeout_ms")]
    pub capture_timeout_ms: u64,
    /// Backoff before rebuilding a source that failed / ended.
    #[serde(default = "default_reconnect_backoff_ms")]
    pub reconnect_backoff_ms: u64,
    /// NDI snapshot mode (shading#44, v0.2.36; a receiver per tick since v0.2.37): create a
    /// receiver per preview tick, take one frame, destroy it, because a kept one is sent every
    /// frame. `false` = the continuous receiver of
    /// v0.2.35 (a rollback without a release, should the senders pay for the reconnects).
    #[serde(default = "default_snapshot")]
    pub snapshot: bool,
    /// Whether the cameras send NDI (shading#116). `false`, only with `[vswitcher]`: the previews come
    /// from the switcher's picture or not at all, no receiver is ever built, and the panel says so.
    #[serde(default = "default_ndi")]
    pub ndi: bool,
}

/// The shortest capture wait the worker uses, whatever the config says: a 0 ms wait on a feed
/// with no frames returns at once and spins a core (shading#3).
pub const MIN_CAPTURE_TIMEOUT_MS: u64 = 50;
/// The shortest rebuild backoff, for the same reason when a build fails at once (no libndi).
pub const MIN_RECONNECT_BACKOFF_MS: u64 = 200;

impl PreviewConfig {
    /// `capture_timeout_ms`, floored at [`MIN_CAPTURE_TIMEOUT_MS`].
    pub fn capture_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.capture_timeout_ms.max(MIN_CAPTURE_TIMEOUT_MS))
    }

    /// `reconnect_backoff_ms`, floored at [`MIN_RECONNECT_BACKOFF_MS`].
    pub fn reconnect_backoff(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.reconnect_backoff_ms.max(MIN_RECONNECT_BACKOFF_MS))
    }
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            fps: default_fps(),
            jpeg_quality: default_jpeg_quality(),
            capture_timeout_ms: default_capture_timeout_ms(),
            reconnect_backoff_ms: default_reconnect_backoff_ms(),
            snapshot: default_snapshot(),
            ndi: default_ndi(),
        }
    }
}

/// The smallest freshness bound for a stored preview frame, in ms (issue 808).
///
/// A preview frame older than the bound counts as STALE: the HTTP endpoint answers
/// `204 No Content` instead of serving it and the panel shows its placeholder. 3 s is long enough
/// that the low-bandwidth NDI stream's normal arrival jitter, plus one dropped decimation slot,
/// never flickers a live preview to the placeholder. It is short enough that an operator sees a
/// stopped feed within a few seconds, instead of a frozen picture that still looks live.
pub const PREVIEW_MAX_AGE_FLOOR_MS: u64 = 3000;

/// How many preview frame periods a live feed may stay quiet before it counts as stopped
/// (issue 808).
///
/// The worker stores at most one frame per decimation period (`1000 / fps` ms, the
/// [`decimate::Decimator`] interval), so five missed periods is a feed that has stopped, not one
/// that is late. This term only beats the floor at a slow preview rate (below ~1.7 fps).
pub const PREVIEW_MAX_AGE_FRAME_PERIODS: u64 = 5;

impl PreviewConfig {
    /// The freshness bound for this camera set's preview frames, in ms (issue 808):
    /// `max(PREVIEW_MAX_AGE_FLOOR_MS, PREVIEW_MAX_AGE_FRAME_PERIODS x frame period,
    /// 2 x capture_timeout_ms)`.
    ///
    /// The capture term covers one capture call that times out on a hiccup: the worker loops and
    /// keeps waiting, so a single timed-out call must not flip a live preview off. The frame
    /// period comes from the same [`decimate::Decimator`] the worker thins with, so a
    /// non-positive fps floors to 1 fps here exactly as it does there. At the defaults (3 fps,
    /// 1000 ms timeout) the floor wins: 3000 ms. Pure.
    pub fn max_frame_age_ms(&self) -> u64 {
        let period = decimate::Decimator::new(self.fps).min_interval_ms();
        PREVIEW_MAX_AGE_FLOOR_MS
            .max(period.saturating_mul(PREVIEW_MAX_AGE_FRAME_PERIODS))
            .max(self.capture_timeout_ms.saturating_mul(2))
    }
}

/// How long after the last viewer the NDI preview receivers stay connected, in ms (shading#19).
///
/// A visible panel calls `POST /api/preview/viewer` every 2 s and fetches frames ~3 times a
/// second, so 10 s rides out a few lost calls. A connected receiver costs ~5-6 % of a core for
/// the SDK's decode of the 60 fps proxy whether or not a frame is kept (measured on strih-pp,
/// 19.11.2026), so with nobody watching the workers disconnect and park.
pub const PREVIEW_DEMAND_MS: u64 = 10_000;

/// How often a parked worker looks whether a viewer came back, in ms (shading#19).
pub const PREVIEW_DEMAND_POLL_MS: u64 = 250;

/// Spawn a preview worker for every camera that has an `ndi_preview` source name, returning
/// the shared store the HTTP layer reads. A camera without a preview name (a handheld with no
/// feed) gets no worker — its block stays params-only. The store wants frames only while a
/// viewer was seen within [`PREVIEW_DEMAND_MS`] (shading#19).
///
/// With `wall` a camera comes from the switcher's picture while it is in it (shading#109).
pub fn start_all(config: &ServiceConfig, wall: Option<&Arc<Wall>>) -> PreviewStore {
    let store = PreviewStore::on_demand(PREVIEW_DEMAND_MS);
    if !config.preview.ndi {
        tracing::info!("previews: from the switcher only, the cameras send no NDI ([preview] ndi)");
    }
    for cam in &config.cameras {
        if let Some(name) = &cam.ndi_preview {
            let wall = wall.cloned();
            let build = move |name: &str, cfg: &PreviewConfig| match &wall {
                None => source::build_default_source(name, cfg),
                Some(wall) => {
                    let (ndi, cfg) = (name.to_owned(), cfg.clone());
                    let other = move || match cfg.ndi {
                        true => source::build_default_source(&ndi, &cfg),
                        false => Ok(Box::new(source::NoSource) as Box<dyn source::PreviewSource>),
                    };
                    let source = SwitcherSource::new(wall.clone(), name, Box::new(other));
                    Ok(Box::new(source) as Box<dyn source::PreviewSource>)
                }
            };
            worker::spawn_preview(
                cam.id.clone(),
                name.clone(),
                config.preview.clone(),
                store.clone(),
                build,
            );
        }
    }
    store
}
