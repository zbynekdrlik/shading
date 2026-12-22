//! Matching the cameras to each other with a ColorChecker Classic (shading#86).
//!
//! - [`fit`]: the linear algebra, pure;
//! - [`find`]: a picture to the places of the 24 patches, pure;
//! - [`read`]: the colours there, or why they cannot be used, pure;
//! - [`solve`]: two readings to the settings that make one camera show the chart like the other, pure;
//! - [`watch`]: the reading of a camera, a few seconds of its preview;
//! - [`store`]: the reference and the matches, over a restart;
//! - [`run`]: what the panel's presses do.

pub mod find;
pub mod fit;
pub mod read;
pub mod run;
pub mod solve;
pub mod store;
pub mod watch;
