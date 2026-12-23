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

/// Where the program listens when nothing else is said (`RuntimeDirectory=bkshading-picture`).
pub const DEFAULT_SOCKET: &str = "/run/bkshading-picture/picture.sock";
