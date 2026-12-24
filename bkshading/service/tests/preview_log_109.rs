//! shading#109: the log says "connected again" only when a camera shows a picture again. Since the
//! previews come from the switcher's picture first, building a source always succeeds, and a camera
//! that is off was said to be connected again every seven seconds while a panel was open.
//!
//! A program of its own, not in `tests/it/`, for the reason in `lifecycle_44.rs`.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading::preview::decimate::Decimator;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::PreviewSource;
use bkshading::preview::store::PreviewStore;
use bkshading::preview::worker::{cycle, RepeatGate};
use bkshading::preview::PreviewConfig;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn count(&self, text: &str) -> usize {
        String::from_utf8_lossy(&self.0.lock().unwrap())
            .matches(text)
            .count()
    }
}

/// Gives `frames` pictures, then ends.
struct Feed {
    frames: u32,
}

impl PreviewSource for Feed {
    fn name(&self) -> &str {
        "feed"
    }
    fn next_frame(
        &mut self,
        _: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        if self.frames == 0 {
            anyhow::bail!("not found within 5s");
        }
        self.frames -= 1;
        Ok(keep().then(|| RawFrame::new(2, 2, vec![90; 12])))
    }
}

#[test]
fn a_camera_that_is_off_is_not_said_to_be_connected_again() {
    let log = Captured::default();
    let sink = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish(),
    );
    let cfg = PreviewConfig::default();
    let store = PreviewStore::new();
    let mut decim = Decimator::new(cfg.fps);
    let mut trouble = RepeatGate::default();
    let mut run = |frames| {
        let build = move |_: &str, _: &PreviewConfig| -> anyhow::Result<Box<dyn PreviewSource>> {
            Ok(Box::new(Feed { frames }))
        };
        cycle(
            "cam1",
            "CAM1 (usb)",
            &cfg,
            &store,
            build,
            &mut decim,
            &mut trouble,
        )
    };

    for _ in 0..4 {
        run(0);
    }
    assert_eq!(log.count("not found within 5s"), 1, "one warning");
    assert_eq!(log.count("connected again"), 0, "no picture came");

    assert!(run(3).recovered);
    assert_eq!(log.count("connected again"), 1, "said once, at the picture");
}
