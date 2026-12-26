//! What shading has on the graphics card beside `wstack_view::card`: the previews, and the test
//! picture. Linux with an NVIDIA card.

mod memory;
mod previews;
mod test_picture;

pub use previews::give_previews;
pub use test_picture::{draw, TestPicture};
