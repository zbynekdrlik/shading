//! The service's end of the socket.

use std::io::{Error, ErrorKind, Result};
use std::path::Path;

use bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

use crate::message::{Ask, Message, WireError, MAX_MESSAGE};

/// Connects to the program, which starts to work with it. Dropping both ends stops it.
pub async fn connect(socket: &Path) -> Result<(Messages, Asks)> {
    let (from, to) = UnixStream::connect(socket).await?.into_split();
    let buffer = BytesMut::new();
    Ok((Messages { from, buffer }, Asks(to)))
}

/// What the program sends.
#[derive(Debug)]
pub struct Messages {
    from: OwnedReadHalf,
    buffer: BytesMut,
}

impl Messages {
    /// The next message, whole and checked; [`Message::decode`] reads it. An error ends the
    /// connection, also [`ErrorKind::UnexpectedEof`] when the program went. Can be cancelled
    /// without losing anything.
    pub async fn next(&mut self) -> Result<Bytes> {
        loop {
            if let Some(message) = self.whole()? {
                return Ok(message);
            }
            if self.from.read_buf(&mut self.buffer).await? == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
    }

    fn whole(&mut self) -> Result<Option<Bytes>> {
        let Some(length) = self.buffer.first_chunk::<4>() else {
            return Ok(None);
        };
        let length = u32::from_le_bytes(*length) as usize;
        let bad = |e: WireError| Error::new(ErrorKind::InvalidData, e);
        if length > MAX_MESSAGE {
            return Err(bad(WireError::TooLong(length)));
        }
        if self.buffer.len() < 4 + length {
            self.buffer.reserve(4 + length - self.buffer.len());
            return Ok(None);
        }
        self.buffer.advance(4);
        let message = self.buffer.split_to(length).freeze();
        Message::decode(&message).map_err(bad)?;
        Ok(Some(message))
    }
}

/// What the program is asked.
#[derive(Debug)]
pub struct Asks(OwnedWriteHalf);

impl Asks {
    /// A picture to start at, as soon as the program lets one through.
    pub async fn key(&mut self) -> Result<()> {
        self.0.write_all(&Ask::Key.encode()).await
    }

    /// So many bits a second from the next picture on, at most what the program makes there.
    pub async fn rate(&mut self, bits: u32) -> Result<()> {
        self.0.write_all(&Ask::Rate(bits).encode()).await
    }
}
