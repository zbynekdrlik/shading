//! The skin helper (shading#85): finds the face in a camera's preview picture, reads the colour of
//! its skin and proposes the white balance that brings it to the target.
//!
//! - [`autofocus`]: the faces from the camera's autofocus, where it has one;
//! - [`detector`]: the face, by YuNet on tract;
//! - [`measure`]: the skin of one face in one picture, pure;
//! - [`propose`]: the target, the verdict and the step of kelvin and tint, pure;
//! - [`watch`]: per camera the demand, the readings of the last seconds and the followed face;
//! - [`reference`]: the venue's stored reference.
//!
//! The preview worker hands every raw frame to [`watch::SkinWatch::look`]; without a panel asking
//! ([`watch::SkinWatch::ask`]) that returns at once, and nothing is ever written to a camera here:
//! the panel writes a proposal the operator pressed through the ordinary params route.

pub mod autofocus;
pub mod detector;
pub mod measure;
pub mod propose;
pub mod reference;
pub mod watch;
