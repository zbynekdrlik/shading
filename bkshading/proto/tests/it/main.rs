//! The integration tests of the wire types and the camera mapping, one program (shading#88): cargo links every file directly
//! under `tests/` into its own program with the whole crate in it. A new test file goes here, next
//! to this one, with its `mod` line below (without it the file is not compiled and its tests do not run;
//! `tests/python/test_rust_test_layout.py` checks). Run one file: `cargo test --test it <file>::`.
//!
//! `cargo test` runs all of them as threads of ONE process. A test that changes what the process
//! shares (environment, working directory, a tracing subscriber) stays directly under `tests/`,
//! with the reason in its header.

mod ble_ccp_45;
mod ble_color_83;
mod bluetooth_45;
mod chart_86;
mod coalesce_1309;
mod color_83;
mod control_14;
mod fps_sync;
mod grab_resolve;
mod grade_90;
mod layout_16;
mod lifecycle_44;
mod lights_136;
mod lut_47;
mod mapping;
mod not_applied_1343;
mod presence_68;
mod preset_69;
mod preview_live_808;
mod record_87;
mod rest_read_6;
mod scene_136;
mod settings_98;
mod skin_85;
mod status_cameras_72;
mod usage_43;
mod view_82;
mod ws_envelope;
