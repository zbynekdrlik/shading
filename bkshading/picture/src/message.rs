//! What the program, the service and the page tell each other. Little endian throughout.
//!
//! A message to the page's side starts with its kind and [`FORMAT`]. The unix socket puts the length
//! (`u32`) in front of each; the WebSocket has messages of its own and needs none. A question the
//! other way ([`Ask`]) is one kind byte and at most one number.

use std::fmt;

/// Changes with the layout or the meaning of anything here: the program, the service and an open
/// page can be of different releases.
pub const FORMAT: u8 = 1;

/// The largest message a reader takes: a raw picture of 3840x2160, twice what the previews need.
pub const MAX_MESSAGE: usize = 34 << 20;

/// The bytes in front of a picture's stream.
pub const PICTURE_HEAD: usize = 32;

/// The bytes in front of a raw picture's pixels.
pub const RAW_HEAD: usize = 22;

const PICTURE: u8 = 1;
const STATUS: u8 = 2;
const CLOCK: u8 = 3;
const RAW: u8 = 4;

const KEY: u8 = 1;

/// The kind of stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
}

/// What is said about one picture of the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureHead {
    /// A decoder can start here.
    pub key: bool,
    pub codec: Codec,
    pub width: u16,
    pub height: u16,
    /// The writer's running number. A step of more than one is a picture that never got here.
    pub number: u64,
    /// When the picture was due on the writer's grid, Unix time in ns.
    pub grid_ns: i64,
    /// When its stream was finished, Unix time in ns.
    pub encoded_ns: i64,
}

/// What is said about one raw picture (shading#109).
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

/// How the way from the card stands, when it is not a picture that says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Being set up; nothing is known yet.
    Starting,
    /// The program does not answer on its socket.
    NoProgram,
    /// Nobody writes the picture: vswitcher does not run.
    NoWriter,
    /// The picture is there and cannot be taken or encoded; the detail says why.
    Refused,
    /// The shading service is switched off.
    ServiceOff,
    /// Pictures come.
    Live,
}

impl State {
    const ALL: [State; 6] = [
        State::Starting,
        State::NoProgram,
        State::NoWriter,
        State::Refused,
        State::ServiceOff,
        State::Live,
    ];

    fn code(self) -> u8 {
        self as u8
    }

    fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.code() == code)
    }
}

/// A message towards the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message<'a> {
    /// One picture: its head and its access unit (Annex B, a key picture with its parameter sets).
    Picture(PictureHead, &'a [u8]),
    /// One picture as it is on the card: RGBA, 8 bit, row by row without gaps. Only on the socket of
    /// the previews (shading#109), never to a page.
    Raw(RawHead, &'a [u8]),
    /// `detail` is technical and in English, for the log and a tooltip.
    Status(State, &'a str),
    /// The answer to [`Ask::Clock`]: the page's own number back, and the service's Unix time in ns.
    Clock { asked: u64, unix_ns: i64 },
}

/// What a message can be wrong in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// The other side is of another release.
    OtherFormat(u8),
    /// Not one of these messages.
    Malformed(&'static str),
    /// Longer than [`MAX_MESSAGE`].
    TooLong(usize),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::OtherFormat(theirs) => {
                write!(
                    f,
                    "the other side speaks format {theirs}, this one {FORMAT}"
                )
            }
            WireError::Malformed(what) => write!(f, "not a picture message: {what}"),
            WireError::TooLong(n) => {
                write!(f, "a message of {n} bytes, at most {MAX_MESSAGE} are taken")
            }
        }
    }
}

impl std::error::Error for WireError {}

impl<'a> Message<'a> {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Message::Picture(head, stream) => {
                let mut out = Vec::with_capacity(PICTURE_HEAD + stream.len());
                let codec = match head.codec {
                    Codec::H264 => 1,
                    Codec::H265 => 2,
                };
                out.extend([PICTURE, FORMAT, if head.key { KEY } else { 0 }, codec]);
                out.extend(head.width.to_le_bytes());
                out.extend(head.height.to_le_bytes());
                out.extend(head.number.to_le_bytes());
                out.extend(head.grid_ns.to_le_bytes());
                out.extend(head.encoded_ns.to_le_bytes());
                out.extend_from_slice(stream);
                out
            }
            Message::Raw(head, pixels) => {
                let mut out = Vec::with_capacity(RAW_HEAD + pixels.len());
                out.extend([RAW, FORMAT]);
                out.extend(head.width.to_le_bytes());
                out.extend(head.height.to_le_bytes());
                out.extend(head.number.to_le_bytes());
                out.extend(head.grid_ns.to_le_bytes());
                out.extend_from_slice(pixels);
                out
            }
            Message::Status(state, detail) => {
                let mut out = vec![STATUS, FORMAT, state.code()];
                out.extend_from_slice(detail.as_bytes());
                out
            }
            Message::Clock { asked, unix_ns } => {
                let mut out = vec![CLOCK, FORMAT];
                out.extend(asked.to_le_bytes());
                out.extend(unix_ns.to_le_bytes());
                out
            }
        }
    }

    pub fn decode(bytes: &'a [u8]) -> Result<Self, WireError> {
        let [kind, format, rest @ ..] = bytes else {
            return Err(WireError::Malformed("shorter than its kind"));
        };
        if *format != FORMAT {
            return Err(WireError::OtherFormat(*format));
        }
        match *kind {
            PICTURE => {
                let short = WireError::Malformed("a picture shorter than its head");
                let (head, stream) = rest.split_at_checked(PICTURE_HEAD - 2).ok_or(short)?;
                let codec = match head[1] {
                    1 => Codec::H264,
                    2 => Codec::H265,
                    _ => return Err(WireError::Malformed("an unknown codec")),
                };
                let head = PictureHead {
                    key: head[0] & KEY != 0,
                    codec,
                    width: u16::from_le_bytes([head[2], head[3]]),
                    height: u16::from_le_bytes([head[4], head[5]]),
                    number: u64::from_le_bytes(eight(&head[6..])?),
                    grid_ns: i64::from_le_bytes(eight(&head[14..])?),
                    encoded_ns: i64::from_le_bytes(eight(&head[22..])?),
                };
                Ok(Message::Picture(head, stream))
            }
            RAW => {
                let short = WireError::Malformed("a raw picture shorter than its head");
                let (head, pixels) = rest.split_at_checked(RAW_HEAD - 2).ok_or(short)?;
                let head = RawHead {
                    width: u16::from_le_bytes([head[0], head[1]]),
                    height: u16::from_le_bytes([head[2], head[3]]),
                    number: u64::from_le_bytes(eight(&head[4..])?),
                    grid_ns: i64::from_le_bytes(eight(&head[12..])?),
                };
                if pixels.len() != head.pixels() {
                    return Err(WireError::Malformed("a raw picture of another size"));
                }
                Ok(Message::Raw(head, pixels))
            }
            STATUS => {
                let (code, detail) = rest
                    .split_first()
                    .ok_or(WireError::Malformed("a status without its state"))?;
                let state =
                    State::from_code(*code).ok_or(WireError::Malformed("an unknown state"))?;
                let detail = std::str::from_utf8(detail)
                    .map_err(|_| WireError::Malformed("a detail that is no text"))?;
                Ok(Message::Status(state, detail))
            }
            CLOCK if rest.len() == 16 => Ok(Message::Clock {
                asked: u64::from_le_bytes(eight(rest)?),
                unix_ns: i64::from_le_bytes(eight(&rest[8..])?),
            }),
            _ => Err(WireError::Malformed("an unknown kind")),
        }
    }

    /// Whether `bytes` are a picture. Only looks at the head.
    pub fn is_picture(bytes: &[u8]) -> bool {
        matches!(bytes, [PICTURE, FORMAT, ..])
    }

    /// Whether `bytes` are a picture a decoder can start at. Only looks at the head.
    pub fn is_key(bytes: &[u8]) -> bool {
        matches!(bytes, [PICTURE, FORMAT, flags, ..] if flags & KEY != 0)
    }
}

fn numbered(kind: u8, number: &[u8]) -> Vec<u8> {
    [&[kind], number].concat()
}

/// The first eight bytes.
fn eight(bytes: &[u8]) -> Result<[u8; 8], WireError> {
    bytes
        .first_chunk()
        .copied()
        .ok_or(WireError::Malformed("a number cut short"))
}

/// What the page asks the service, and the service the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// A picture to start at: the one asking has just come, or lost some. On the socket of the
    /// previews: the next picture; none comes that was not asked for.
    Key,
    /// The service's clock. The number comes back with the answer ([`Message::Clock`]).
    Clock(u64),
    /// No question: the picture with this number has arrived at the page. The service learns from it
    /// how much is still on the way (shading#118). 0, which no picture has: this page will do so.
    Seen(u64),
    /// Only to the program: so many bits a second from the next picture on.
    Rate(u32),
}

impl Ask {
    pub fn encode(self) -> Vec<u8> {
        match self {
            Ask::Key => vec![b'K'],
            Ask::Clock(asked) => numbered(b'C', &asked.to_le_bytes()),
            Ask::Seen(number) => numbered(b'S', &number.to_le_bytes()),
            Ask::Rate(bits) => numbered(b'R', &bits.to_le_bytes()),
        }
    }

    /// How many bytes follow this kind byte; `None` = there is no such kind.
    pub fn bytes_after(kind: u8) -> Option<usize> {
        match kind {
            b'K' => Some(0),
            b'C' | b'S' => Some(8),
            b'R' => Some(4),
            _ => None,
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        match bytes {
            [b'K'] => Ok(Ask::Key),
            [b'C', number @ ..] if number.len() == 8 => {
                Ok(Ask::Clock(u64::from_le_bytes(eight(number)?)))
            }
            [b'S', number @ ..] if number.len() == 8 => {
                Ok(Ask::Seen(u64::from_le_bytes(eight(number)?)))
            }
            &[b'R', a, b, c, d] => Ok(Ask::Rate(u32::from_le_bytes([a, b, c, d]))),
            _ => Err(WireError::Malformed("an unknown question")),
        }
    }
}
