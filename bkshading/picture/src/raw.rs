//! The previews' picture (shading#109) on its socket. The program sends [`Answer`]s, each with its
//! length (`u32`) in front, and the service asks for each picture with [`ASK`]. Little endian.
//!
//! A status is the one of `wstack-view`, and a picture starts as its messages do, with a kind that
//! it does not have.

use wstack_view::message::{Message, State, WireError, FORMAT};

/// The service wants the next picture; none comes that was not asked for.
pub const ASK: u8 = b'K';

/// The largest message a reader takes: a picture of 3840x2160, twice what the previews need.
pub const MAX_MESSAGE: usize = 34 << 20;

/// The bytes in front of a picture's pixels.
pub const HEAD: usize = 22;

const RAW: u8 = 4;

/// What is said about one picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawHead {
    pub width: u16,
    pub height: u16,
    /// The writer's running number.
    pub number: u64,
    /// When the picture was due on the writer's grid, Unix time in ns.
    pub grid_ns: i64,
}

impl RawHead {
    /// The bytes of its pixels.
    pub fn pixels(&self) -> usize {
        usize::from(self.width) * usize::from(self.height) * 4
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer<'a> {
    /// One picture as it is on the card: RGBA, 8 bit, row by row without gaps.
    Picture(RawHead, &'a [u8]),
    /// How the way from the card stands. The words are technical and in English.
    Status(State, &'a str),
}

impl<'a> Answer<'a> {
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Answer::Picture(head, pixels) => {
                let mut out = Vec::with_capacity(HEAD + pixels.len());
                out.extend([RAW, FORMAT]);
                out.extend(head.width.to_le_bytes());
                out.extend(head.height.to_le_bytes());
                out.extend(head.number.to_le_bytes());
                out.extend(head.grid_ns.to_le_bytes());
                out.extend_from_slice(pixels);
                out
            }
            Answer::Status(state, detail) => Message::Status(state, detail).encode(),
        }
    }

    pub fn decode(bytes: &'a [u8]) -> Result<Self, WireError> {
        let [RAW, FORMAT, rest @ ..] = bytes else {
            return match Message::decode(bytes)? {
                Message::Status(state, detail) => Ok(Answer::Status(state, detail)),
                _ => Err(WireError::Malformed("not of the previews")),
            };
        };
        let short = WireError::Malformed("a raw picture shorter than its head");
        let (head, pixels) = rest.split_at_checked(HEAD - 2).ok_or(short)?;
        let eight = |at: usize| std::array::from_fn(|n| head[at + n]);
        let head = RawHead {
            width: u16::from_le_bytes([head[0], head[1]]),
            height: u16::from_le_bytes([head[2], head[3]]),
            number: u64::from_le_bytes(eight(4)),
            grid_ns: i64::from_le_bytes(eight(12)),
        };
        if pixels.len() != head.pixels() {
            return Err(WireError::Malformed("a raw picture of another size"));
        }
        Ok(Answer::Picture(head, pixels))
    }
}
