//! The shading picture on its way from the graphics card to the browser (shading#82).
//!
//! vswitcher draws the picture and shares it on the card. The program `bkshading-picture` (feature
//! `card`) encodes it and offers it on a unix socket, the service passes it on over a WebSocket, and
//! the page `/view` decodes it. The program is a process of its own because the graphics driver must
//! never share one with the service: when it dies, the operator loses the picture, not the cameras.
//!
//! - [`message`]: what goes over both ways, the same bytes on the socket and in the WebSocket;
//! - [`codec`]: what a browser's decoder has to be told about a stream;
//! - [`pattern`]: the moving test picture, as bytes;
//! - `reader` and `server` (unix): the two ends of the socket;
//! - `card` (feature `card`, Linux): the share, the encoder and the test picture on the card.
//!
//! The small pictures of all cameras (`vswitcher/previews`, shading#109) go another way through the
//! same program: raw, over a socket of their own, one for each question, because they are measured.
//!
//! **The connection is the wish to watch.** The service connects while somebody watches and closes
//! when nobody does; the program works on the card only while it is connected.

pub mod codec;
pub mod message;
pub mod pattern;

#[cfg(unix)]
pub mod reader;
#[cfg(unix)]
pub mod server;

#[cfg(all(target_os = "linux", feature = "card"))]
pub mod card;

/// Unix time in ns, which every time in a message is. Not for the page: a browser's Rust has no
/// clock of its own.
pub fn unix_ns() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_nanos()).unwrap_or(i64::MAX)
}

/// Where the program listens when nothing else is said (`RuntimeDirectory=bkshading-picture`).
pub const DEFAULT_SOCKET: &str = "/run/bkshading-picture/picture.sock";

/// Where the program gives the previews' picture, when nothing else is said (shading#109).
pub const DEFAULT_PREVIEWS_SOCKET: &str = "/run/bkshading-picture/previews.sock";

/// Where the program gives the same picture in fewer bits, for viewers whose line does not carry the
/// whole stream (shading#118): beside `socket`.
pub fn small_socket(socket: &std::path::Path) -> std::path::PathBuf {
    socket.with_file_name("picture-small.sock")
}

/// The most bits a second of that stream. The service asks for fewer ([`message::Ask::Rate`]).
pub const SMALL_RATE: u32 = 24_000_000;
