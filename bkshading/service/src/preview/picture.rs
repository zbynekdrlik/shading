//! A preview source that shows a picture file (shading#85), only in the build without `ndi`, which
//! no release uses. The file (binary PPM, "P6") is read again for every kept frame, so a test can
//! change what the camera sees while the service runs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

use crate::preview::frame::RawFrame;
use crate::preview::source::PreviewSource;

pub struct PictureSource {
    file: PathBuf,
    name: String,
}

impl PictureSource {
    /// An error when `file` is not such a picture now.
    pub fn open(file: &str) -> anyhow::Result<Self> {
        let source = PictureSource {
            file: file.into(),
            name: format!("picture {file}"),
        };
        load(&source.file)?;
        Ok(source)
    }
}

impl PreviewSource for PictureSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn next_frame(
        &mut self,
        timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        std::thread::sleep(timeout.min(Duration::from_millis(50)));
        if !keep() {
            return Ok(None);
        }
        load(&self.file).map(Some)
    }
}

fn load(file: &Path) -> anyhow::Result<RawFrame> {
    let bytes = std::fs::read(file).with_context(|| format!("picture {}", file.display()))?;
    parse_ppm(&bytes).with_context(|| format!("{} is not a P6 picture", file.display()))
}

/// A binary PPM without comments, 8 bits a channel.
fn parse_ppm(bytes: &[u8]) -> Option<RawFrame> {
    let mut parts = bytes.splitn(5, u8::is_ascii_whitespace);
    let mut word = || std::str::from_utf8(parts.next()?).ok();
    if word()? != "P6" {
        return None;
    }
    let (width, height) = (word()?.parse().ok()?, word()?.parse().ok()?);
    if word()? != "255" {
        return None;
    }
    Some(RawFrame::new(width, height, parts.next()?.to_vec())).filter(RawFrame::is_valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_is_read_again_for_every_frame_and_a_broken_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.ppm");
        let name = file.to_str().unwrap();
        assert!(PictureSource::open(name).is_err());
        std::fs::write(&file, b"P6\n2 1\n255\n\x0a\x20\x03456").unwrap();
        let mut source = PictureSource::open(name).unwrap();
        let mut next = |keep: bool| source.next_frame(Duration::ZERO, &mut || keep);
        assert_eq!(next(false).unwrap(), None);
        assert_eq!(next(true).unwrap().unwrap().rgb, b"\x0a\x20\x03456");
        std::fs::write(&file, b"P6\n1 1\n255\nabc").unwrap();
        assert_eq!(next(true).unwrap().unwrap().rgb, b"abc");
        std::fs::write(&file, b"P6\n2 2\n255\nabc").unwrap();
        assert!(next(true).is_err());
    }
}
