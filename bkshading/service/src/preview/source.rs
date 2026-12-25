//! The preview source seam — the trait behind which the stub test pattern and the
//! feature-gated real NDI receiver live.
//!
//! The DEFAULT (and the only source built on CI) is [`StubSource`], so the whole preview
//! pipeline compiles, runs and is verified with NO libndi and NO camera. With
//! `--features ndi`, [`build_default_source`] builds the real receiver instead; the rest of
//! the pipeline (decimate → encode → store → HTTP → web UI) is unchanged.

use std::time::Duration;

use crate::preview::frame::RawFrame;
use crate::preview::pattern::test_pattern_rgb;

/// A source of raw preview frames. Implementations run on their own OS thread (the capture
/// may block) and may block up to `timeout` waiting for a frame.
pub trait PreviewSource: Send {
    /// Human-readable source name (for logging).
    fn name(&self) -> &str;

    /// Block up to `timeout` for the next frame. `Ok(None)` = no frame yet (timeout), an event,
    /// a frame the worker does not keep, or a kept frame that could not be built (so
    /// `keep() == true` does not promise `Some`); `Err` = the source failed (the worker backs
    /// off and rebuilds it). Never panics.
    ///
    /// When a frame arrives that the source could build, it calls `keep` once, and builds a [`RawFrame`] only if it
    /// returns true. Otherwise it consumes the frame untouched. A 60 fps feed thinned to 3 fps
    /// must not pay for 57 copies and colour conversions per second (shading#3). `keep` is asked
    /// at arrival, not before the wait, so the kept cadence does not drift.
    fn next_frame(
        &mut self,
        timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>>;

    /// Whether the next frames should come in the source's full size instead of its preview one:
    /// only during a chart reading (shading#86). A source with one size has nothing to do.
    fn full(&mut self, _on: bool) {}
}

/// Default source: an animated test pattern at a fixed native rate. Gives the pipeline a
/// realistic ~30 fps input for the decimator to thin, so a running service shows a live,
/// visibly-updating preview block even with no NDI feed wired.
pub struct StubSource {
    name: String,
    width: u32,
    height: u32,
    native_fps: u64,
    tick: u64,
}

impl StubSource {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            width: 320,
            height: 180,
            native_fps: 30,
            tick: 0,
        }
    }
}

impl PreviewSource for StubSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn next_frame(
        &mut self,
        _timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        // Emit at the native rate so the worker's decimator sees a realistic input to thin.
        let interval = Duration::from_millis(1000 / self.native_fps.max(1));
        std::thread::sleep(interval);
        self.tick = self.tick.wrapping_add(1);
        if !keep() {
            return Ok(None);
        }
        let rgb = test_pattern_rgb(self.width, self.height, self.tick);
        Ok(Some(RawFrame::new(self.width, self.height, rgb)))
    }
}

/// No source (shading#116): the cameras send no NDI, and the switcher has no picture now. Waits as a
/// silent one does.
pub struct NoSource;

impl PreviewSource for NoSource {
    fn name(&self) -> &str {
        "none"
    }

    fn next_frame(
        &mut self,
        timeout: Duration,
        _keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        std::thread::sleep(timeout);
        Ok(None)
    }
}

/// The source of a camera while the switcher's picture has it not.
pub fn beside_the_switcher(
    source_name: &str,
    cfg: &crate::preview::PreviewConfig,
) -> anyhow::Result<Box<dyn PreviewSource>> {
    if cfg.ndi {
        build_default_source(source_name, cfg)
    } else {
        Ok(Box::new(NoSource))
    }
}

/// Build the preview source for `source_name` (an NDI source name from the camera config).
///
/// Without `ndi`: the [`StubSource`], or for a name `picture:<file>` that picture
/// ([`crate::preview::picture`]; the panel E2E shows a face to the skin helper this way). No
/// release is built without `ndi`, so neither ships. With `--features ndi`: the real NDI receiver at
/// low bandwidth; a connect failure is propagated so the worker backs off and retries (a
/// cambox NDI feed that comes and goes must self-heal) rather than silently faking a feed.
#[cfg(not(feature = "ndi"))]
pub fn build_default_source(
    source_name: &str,
    _cfg: &crate::preview::PreviewConfig,
) -> anyhow::Result<Box<dyn PreviewSource>> {
    if let Some(file) = source_name.strip_prefix("picture:") {
        return Ok(Box::new(crate::preview::picture::PictureSource::open(
            file,
        )?));
    }
    Ok(Box::new(StubSource::new(source_name)))
}

#[cfg(feature = "ndi")]
pub fn build_default_source(
    source_name: &str,
    cfg: &crate::preview::PreviewConfig,
) -> anyhow::Result<Box<dyn PreviewSource>> {
    Ok(Box::new(
        crate::preview::ndi_source::NdiPreviewSource::connect(source_name, cfg.fps, cfg.snapshot)?,
    ))
}
