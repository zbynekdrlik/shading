//! The automatic colour grader (shading#90): it keeps a camera's picture in a look somebody
//! approved once, by itself or as a proposal.
//!
//! - [`values`]: the camera's settings by name: what the grader moves;
//! - [`picture`]: the whole picture in numbers, pure;
//! - [`look`]: what a look asks for, pure;
//! - [`control`]: readings and look to a bounded step, or a reason to hold, pure;
//! - [`white`]: the one white all cameras on automatic have, pure;
//! - [`ride`]: the exposure follows the face of a speaker who walks, pure;
//! - [`ride_run`]: its IO, the only writes while live;
//! - [`reassess`]: one press opens the lock for all cameras for a moment;
//! - [`scene_look`]: the same once by itself after a change of scene;
//! - [`venue`]: whether the venue is live and its scene, asked of Companion;
//! - [`situation`]: the record of what was seen, decided and written, which changes nothing;
//! - [`store`]: mode, look, strength and the last known values per camera, kept over a restart;
//! - [`run`]: the IO of the grader itself: demand for pictures and writes.
//!
//! The grader never writes aperture, ISO, shutter or codec: [`values::request`] cannot express them.

pub mod control;
pub mod look;
pub mod picture;
pub mod reassess;
pub mod ride;
pub mod ride_run;
pub mod run;
pub mod scene_look;
pub mod situation;
pub mod store;
pub mod values;
pub mod venue;
pub mod white;
