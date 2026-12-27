//! The automatic colour grader (shading#90): it keeps a camera's picture in a look somebody
//! approved once, by itself or as a proposal.
//!
//! - [`values`]: the camera's settings by name: what the grader moves;
//! - [`picture`]: the whole picture in numbers, pure;
//! - [`look`]: what a look asks for, pure;
//! - [`control`]: readings and look to a bounded step, or a reason to hold, pure;
//! - [`white`]: the one white all cameras on automatic have, pure;
//! - [`reassess`]: one press opens the lock for all cameras for a moment;
//! - [`venue`]: whether the venue is live, asked of Companion;
//! - [`store`]: mode, look, strength and the last known values per camera, kept over a restart;
//! - [`run`]: the IO of the grader itself: demand for pictures and writes.
//!
//! The grader never writes aperture, ISO, shutter or codec: [`values::request`] cannot express them.

pub mod control;
pub mod look;
pub mod picture;
pub mod reassess;
pub mod run;
pub mod store;
pub mod values;
pub mod venue;
pub mod white;
