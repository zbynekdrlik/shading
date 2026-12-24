//! The graphics card's side: the program's work, and the test picture. Linux with an NVIDIA card,
//! through vstack's `card-share` and `card-encode`.

mod gpu;
mod memory;
mod previews;
mod serve;
mod test_picture;

pub use gpu::Gpu;
pub use previews::give_previews;
pub use serve::{serve, Encoding};
pub use test_picture::{draw, TestPicture};
