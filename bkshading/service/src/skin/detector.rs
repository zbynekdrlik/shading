//! Finds faces with YuNet, run by tract. Taken from autofocus (`crates/af-face`), changed to take
//! a preview frame of any size. The picture goes in grey, so a coloured light does not hide a face.

use std::io::Cursor;
use std::sync::Arc;

use tract_onnx::prelude::*;

use crate::preview::frame::RawFrame;

/// The picture the network gets; a frame is made smaller (never larger) to fit in.
const WIDTH: usize = 320;
/// 180 lines of a 16:9 picture, padded: the network needs multiples of 32.
const HEIGHT: usize = 192;
const STRIDES: [usize; 3] = [8, 16, 32];
/// Below it there is no face. On cam5's test pictures (autofocus, 20.12.2026) every whole face
/// scored 0.78-0.90, a blurred half face about 0.3 and a picture without a face below 0.1.
const SCORE: f32 = 0.6;
/// Two boxes that share more than this part are the same face.
pub const SAME: f64 = 0.3;
/// A side of the four parts a wide picture is looked at in, in parts of its own. They share a fifth
/// of the picture, so a face too small for the whole one is not cut by all of them.
const PART: f64 = 0.6;
/// The width of the part a face is looked for in around its last place, in widths of the face: it may
/// have moved by three of them to either side.
const AROUND: f64 = 8.0;

static MODEL: &[u8] = include_bytes!("model/face_detection_yunet_2023mar.onnx");

/// A face in frame pixels. `x`, `y` is its middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Face {
    /// The same face in the same picture of another size.
    pub fn scaled(&self, from: (u32, u32), to: (u32, u32)) -> Face {
        let across = f64::from(to.0) / f64::from(from.0);
        let down = f64::from(to.1) / f64::from(from.1);
        Face {
            x: self.x * across,
            y: self.y * down,
            width: self.width * across,
            height: self.height * down,
        }
    }

    /// The shared part of two faces, `0..1` of both together.
    pub fn shared(&self, other: &Face) -> f64 {
        let overlap = |a: f64, aw: f64, b: f64, bw: f64| {
            ((a + aw / 2.0).min(b + bw / 2.0) - (a - aw / 2.0).max(b - bw / 2.0)).max(0.0)
        };
        let both = overlap(self.x, self.width, other.x, other.width)
            * overlap(self.y, self.height, other.y, other.height);
        both / (self.width * self.height + other.width * other.height - both)
    }
}

/// Output positions of one stride.
struct Outputs {
    stride: usize,
    class: usize,
    object: usize,
    bounds: usize,
}

pub struct Detector {
    model: Arc<TypedRunnableModel>,
    outputs: Vec<Outputs>,
}

impl Detector {
    pub fn new() -> Result<Self, String> {
        Self::load().map_err(|e| format!("face detector: {e:#}"))
    }

    fn load() -> TractResult<Self> {
        // The file fixes 640x640 in its inner shapes; the network itself does not need it.
        let model = tract_onnx::onnx()
            .with_ignore_value_info(true)
            .with_ignore_output_shapes(true)
            .model_for_read(&mut Cursor::new(MODEL))?;
        let names: Vec<String> = model
            .output_outlets()?
            .iter()
            .map(|&o| {
                let label = model.outlet_label(o);
                label.unwrap_or(&model.node(o.node).name).to_owned()
            })
            .collect();
        let position = |kind: &str, stride: usize| {
            let name = format!("{kind}_{stride}");
            let found = names.iter().position(|n| *n == name);
            found.ok_or_else(|| TractError::msg(format!("the model has no output {name}")))
        };
        let outputs = STRIDES
            .iter()
            .map(|&stride| {
                Ok(Outputs {
                    stride,
                    class: position("cls", stride)?,
                    object: position("obj", stride)?,
                    bounds: position("bbox", stride)?,
                })
            })
            .collect::<TractResult<_>>()?;
        let model = model
            .with_input_fact(0, f32::fact([1, 3, HEIGHT, WIDTH]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model, outputs })
    }

    /// The faces in `frame`, the surest first. One that shows none is looked at in four parts too: the
    /// network gets it so small that a face of a wide shot is lost (shading#137).
    pub fn find(&self, frame: &RawFrame) -> Result<Vec<Face>, String> {
        if !frame.is_valid() {
            return Err(format!("face detector: invalid frame {frame:?}"));
        }
        let whole = self.look(frame, (0, 0), (frame.width, frame.height))?;
        let size = [frame.width, frame.height].map(|v| (f64::from(v) * PART) as u32);
        if !whole.is_empty() || (size[0] as usize) < WIDTH {
            return Ok(whole);
        }
        let (right, down) = (frame.width - size[0], frame.height - size[1]);
        let mut found = Vec::new();
        for corner in [(0, 0), (right, 0), (0, down), (right, down)] {
            for face in self.look(frame, corner, (size[0], size[1]))? {
                add(&mut found, face);
            }
        }
        Ok(found)
    }

    /// The faces around the last place of `face`, in one look. Its size decides the size of the part.
    pub fn near(&self, frame: &RawFrame, face: &Face) -> Result<Vec<Face>, String> {
        if !frame.is_valid() {
            return Err(format!("face detector: invalid frame {frame:?}"));
        }
        // A smaller part than the network's picture is not seen any larger.
        let width = (face.width * AROUND).max(WIDTH as f64);
        let part = |middle: f64, side: f64, whole: u32| {
            let side = (side as u32).min(whole);
            let start = (middle - f64::from(side) / 2.0).max(0.0) as u32;
            (start.min(whole - side), side)
        };
        let (left, across) = part(face.x, width, frame.width);
        let (top, down) = part(face.y, width * HEIGHT as f64 / WIDTH as f64, frame.height);
        self.look(frame, (left, top), (across, down))
    }

    /// The faces in the part of `frame` of this `size` at `corner`.
    fn look(
        &self,
        frame: &RawFrame,
        corner: (u32, u32),
        size: (u32, u32),
    ) -> Result<Vec<Face>, String> {
        let (grey, scale) = shrink(frame, corner, size);
        let mut faces = self
            .run(&grey, scale)
            .map_err(|e| format!("face detector: {e:#}"))?;
        for face in &mut faces {
            face.x += f64::from(corner.0);
            face.y += f64::from(corner.1);
        }
        Ok(faces)
    }

    fn run(&self, grey: &[f32], scale: f64) -> TractResult<Vec<Face>> {
        let input = tract_ndarray::Array4::from_shape_fn((1, 3, HEIGHT, WIDTH), |(_, _, y, x)| {
            grey[y * WIDTH + x]
        });
        let results = self.model.run(tvec!(input.into_tensor().into()))?;
        let values = |i: usize| -> TractResult<Vec<f32>> {
            let view = results[i].to_plain_array_view::<f32>()?;
            Ok(view.iter().copied().collect())
        };
        let mut found = Vec::new();
        for o in &self.outputs {
            let (class, object, bounds) = (values(o.class)?, values(o.object)?, values(o.bounds)?);
            let columns = WIDTH / o.stride;
            let cells = class.iter().zip(&object).zip(bounds.as_chunks::<4>().0);
            for (i, ((&c, &b), rect)) in cells.enumerate() {
                let score = (c.clamp(0.0, 1.0) * b.clamp(0.0, 1.0)).sqrt();
                if score < SCORE {
                    continue;
                }
                let scale = o.stride as f64 * scale;
                let at = |cell: usize, offset: f32| (cell as f64 + f64::from(offset)) * scale;
                let face = Face {
                    x: at(i % columns, rect[0]),
                    y: at(i / columns, rect[1]),
                    width: f64::from(rect[2].exp()) * scale,
                    height: f64::from(rect[3].exp()) * scale,
                };
                found.push((score, face));
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut faces: Vec<Face> = Vec::new();
        for (_, face) in found {
            add(&mut faces, face);
        }
        Ok(faces)
    }
}

/// Adds `face` unless it is one of `faces`.
fn add(faces: &mut Vec<Face>, face: Face) {
    if faces.iter().all(|f| f.shared(&face) < SAME) {
        faces.push(face);
    }
}

/// The part of `frame` of this `size` at `corner` in grey, made smaller by averaging to fit
/// [`WIDTH`] x [`HEIGHT`] (the rest stays black), and how many frame pixels one of its pixels is.
fn shrink(frame: &RawFrame, corner: (u32, u32), size: (u32, u32)) -> (Vec<f32>, f64) {
    let (left, top) = (corner.0 as usize, corner.1 as usize);
    let (w, h) = (size.0 as usize, size.1 as usize);
    let line_of = frame.width as usize;
    let scale = (w as f64 / WIDTH as f64)
        .max(h as f64 / HEIGHT as f64)
        .max(1.0);
    let edge = |i: usize, end: usize| ((i as f64 * scale) as usize).min(end);
    let mut grey = vec![0.0; WIDTH * HEIGHT];
    for y in 0..HEIGHT {
        let rows = edge(y, h)..edge(y + 1, h);
        for x in 0..WIDTH {
            let columns = edge(x, w)..edge(x + 1, w);
            let count = rows.len() * columns.len();
            if count == 0 {
                continue;
            }
            let mut sum = 0u32;
            for row in rows.clone() {
                let start = (top + row) * line_of + left;
                let line = &frame.rgb[(start + columns.start) * 3..(start + columns.end) * 3];
                for p in line.as_chunks::<3>().0 {
                    // Rec.709 luma in 1/256.
                    sum += u32::from(p[0]) * 54 + u32::from(p[1]) * 183 + u32::from(p[2]) * 19;
                }
            }
            grey[y * WIDTH + x] = sum as f32 / (256.0 * count as f32);
        }
    }
    (grey, scale)
}
