//! A camera's preview from the switcher's picture (shading#109), and over NDI while there is none.
//! Also over NDI, for its few seconds, comes the camera of a chart reading (shading#86): it asks for
//! the full size, and the switcher's picture has the cameras small.

use std::sync::Arc;
use std::time::Duration;

use crate::preview::frame::RawFrame;
use crate::preview::source::PreviewSource;
use crate::preview::wall::{Answer, Wall};

/// Makes the camera's own source, when it is needed.
type Other = Box<dyn Fn() -> anyhow::Result<Box<dyn PreviewSource>> + Send>;

pub struct SwitcherSource {
    wall: Arc<Wall>,
    /// How the switcher calls the camera.
    id: String,
    name: String,
    seen: u64,
    full: bool,
    make_other: Other,
    other: Option<Box<dyn PreviewSource>>,
}

impl SwitcherSource {
    /// `name` is the camera's NDI source, for example `CAM5 (usb)`: its first word is the name of its
    /// box, which vswitcher uses in small letters.
    pub fn new(wall: Arc<Wall>, name: &str, make_other: Other) -> Self {
        let camera = name.split_whitespace().next().unwrap_or_default();
        Self {
            wall,
            id: camera.to_lowercase(),
            name: name.into(),
            seen: 0,
            full: false,
            make_other,
            other: None,
        }
    }
}

impl PreviewSource for SwitcherSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn next_frame(
        &mut self,
        timeout: Duration,
        keep: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        let answer = if self.full {
            Answer::Elsewhere
        } else {
            self.wall.next(&self.id, &mut self.seen, timeout, keep)
        };
        match answer {
            Answer::Frame(frame) => {
                self.other = None;
                Ok(Some(frame))
            }
            Answer::Nothing => {
                self.other = None;
                Ok(None)
            }
            Answer::Elsewhere => {
                let other = match &mut self.other {
                    Some(other) => other,
                    none => none.insert((self.make_other)()?),
                };
                other.full(self.full);
                other.next_frame(timeout, keep)
            }
        }
    }

    fn full(&mut self, on: bool) {
        self.full = on;
    }
}
