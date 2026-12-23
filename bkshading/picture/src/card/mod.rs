//! The graphics card's side: the program's work, and the test picture. Linux with an NVIDIA card,
//! through vstack's `card-share` and `card-encode`.

mod gpu;
mod serve;
mod test_picture;

pub use gpu::Gpu;
pub use serve::{serve, Encoding};
pub use test_picture::{draw, TestPicture};
