//! The integration tests of the service, one program (shading#88): cargo links every file directly
//! under `tests/` into its own program with the whole crate in it. A new test file goes here, next
//! to this one, with its `mod` line below (without it the file is not compiled and its tests do not run;
//! `tests/python/test_rust_test_layout.py` checks). Run one file: `cargo test --test it <file>::`.
//!
//! `cargo test` runs all of them as threads of ONE process. A test that changes what the process
//! shares (environment, working directory, a tracing subscriber) stays directly under `tests/`,
//! with the reason in its header.

mod bluetooth_45;
mod chart_find_86;
mod chart_pictures;
mod chart_read_86;
mod chart_run_86;
mod chart_solve_86;
mod check_config;
mod color_83;
mod control_14;
mod fake_vswitcher;
mod fresh_view_27;
mod grade_90;
mod grade_live_129;
mod grade_reassess_90;
mod grade_ride_130;
mod grade_ride_run_130;
mod grade_run_90;
mod keep_100;
mod layout_16;
mod lights_136;
mod live_141;
mod lut_alert_47;
mod memory_114;
mod not_applied_reason_17;
mod presence_68;
mod presets_69;
mod preview;
mod preview_cpu_3;
mod preview_demand_19;
mod preview_uyvy_709_34;
mod previews_109;
mod record_87;
mod recordings_136;
mod recordings_3112;
mod relay_register_808;
mod rig_status_54;
mod scene_136;
mod scene_look_136;
mod service;
mod settings_98;
mod shutter_alert_47;
mod situation_136;
mod skin_85;
mod skin_autofocus_90;
mod skin_light_130;
mod skin_pictures;
mod skin_watch_85;
mod status_address_28;
mod status_cameras_72;
mod tally_25;
mod tls_41;
mod usage_43;
mod view_82;
mod view_layout_82;
mod view_line_118;
mod view_listen_148;
