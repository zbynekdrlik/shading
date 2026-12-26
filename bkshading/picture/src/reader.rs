//! The service's end of the previews' socket. It reads the messages of the other ones too, for a
//! measurement (`examples/film.rs`).

use std::io::{Error, ErrorKind, Result};
use std::path::Path;

use bytes::{Buf, Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

use crate::raw::{ASK, MAX_MESSAGE};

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
    /// The next message, whole; [`Answer::decode`](crate::raw::Answer::decode) reads it. An error ends
    /// the connection, also [`ErrorKind::UnexpectedEof`] when the program went. Can be cancelled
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
        if length > MAX_MESSAGE {
            let why = format!("a message of {length} bytes, at most {MAX_MESSAGE} are taken");
            return Err(Error::new(ErrorKind::InvalidData, why));
        }
        if self.buffer.len() < 4 + length {
            self.buffer.reserve(4 + length - self.buffer.len());
            return Ok(None);
        }
        self.buffer.advance(4);
        Ok(Some(self.buffer.split_to(length).freeze()))
    }
}

/// What the program is asked.
#[derive(Debug)]
pub struct Asks(OwnedWriteHalf);

impl Asks {
    /// The next picture; on the other sockets one that a decoder can start at.
    pub async fn picture(&mut self) -> Result<()> {
        self.0.write_all(&[ASK]).await
    }
}
