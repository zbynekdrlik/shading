//! The graphics card's side: the program's work, and the test picture. Linux with an NVIDIA card,
//! through vstack's `card-share` and `card-encode`.

mod gpu;
mod serve;
mod test_picture;

pub use gpu::Gpu;
pub use serve::{serve, Encoding};
pub use test_picture::{draw, TestPicture};

use std::time::{SystemTime, UNIX_EPOCH};

/// Unix time in ns: vswitcher stamps its pictures with it, on this same machine.
pub fn unix_ns() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_nanos()).unwrap_or(i64::MAX)
}
