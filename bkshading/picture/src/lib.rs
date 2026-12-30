//! The shading picture on its way from the graphics card to the browser (shading#82).
//!
//! vswitcher draws the picture and shares it on the card. The program `bkshading-picture` (feature
//! `card`) encodes it and offers it on a unix socket, the service passes it on over a WebSocket, and
//! the page `/view` decodes it. The program is a process of its own because the graphics driver must
//! never share one with the service: when it dies, the operator loses the picture, not the cameras.
//!
//! All of that is `wstack-view`, which vswitcher's own page has too (shading#126); here is the program
//! around it, and what only shading has:
//!
//! - [`pattern`]: the moving test picture, as bytes;
//! - [`raw`]: what goes over the socket of the previews;
//! - `reader` and `server` (unix): the two ends of that socket;
//! - `card` (feature `card`, Linux): the previews and the test picture on the card.
//!
//! The small pictures of all cameras (`vswitcher/previews`, shading#109) go another way through the
//! same program: raw, over a socket of their own, one for each question, because they are measured.
//!
//! **The connection is the wish to watch.** The service connects while somebody watches and closes
//! when nobody does; the program works on the card only while it is connected.

pub mod pattern;
pub mod raw;

#[cfg(unix)]
pub mod reader;
#[cfg(unix)]
pub mod server;

#[cfg(all(target_os = "linux", feature = "card"))]
pub mod card;

/// Where the program listens when nothing else is said (`RuntimeDirectory=bkshading-picture`).
pub const DEFAULT_SOCKET: &str = "/run/bkshading-picture/picture.sock";

/// Where it gives the large picture of one source, when nothing else is said (shading#150).
pub const DEFAULT_BIG_SOCKET: &str = "/run/bkshading-picture/big.sock";

/// Where the program gives the previews' picture, when nothing else is said (shading#109).
pub const DEFAULT_PREVIEWS_SOCKET: &str = "/run/bkshading-picture/previews.sock";
