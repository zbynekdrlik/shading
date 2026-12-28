//! The integration tests of the relay, one program (shading#88): cargo links every file directly
//! under `tests/` into its own program with the whole crate in it. A new test file goes here, next
//! to this one, with its `mod` line below (without it the file is not compiled and its tests do not run;
//! `tests/python/test_rust_test_layout.py` checks). Run one file: `cargo test --test it <file>::`.
//!
//! `cargo test` runs all of them as threads of ONE process. A test that changes what the process
//! shares (environment, working directory, a tracing subscriber) stays directly under `tests/`,
//! with the reason in its header.

mod ble_admin_45;
mod ble_cam_fake;
mod ble_color_83;
mod ble_connection_45;
mod ble_fakes;
mod ble_iris_end_45;
mod ble_live_camera_45;
mod ble_transport_45;
mod color_83;
mod contract;
mod focus_74;
mod focus_94;
mod lens_memory_6;
mod lut_47;
mod not_applied_reason_17;
mod offline_reason_14;
mod one_connection_103;
mod outside_change_46;
mod record_87;
mod register_808;
mod rest_camera_6;
mod rig_status_54;
mod support;
