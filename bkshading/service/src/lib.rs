//! `bkshading` service library surface (issue 808) — config, relay aggregation, and the
//! web/JSON HTTP layer. Split into a lib so the pure config parsing and camera-view
//! assembly are reachable from integration tests (`tests/it/service.rs`).

pub mod aggregator;
pub mod chart;
pub mod client_budget;
pub mod config;
pub mod grade;
pub mod http;
pub mod https;
pub mod json_file;
pub mod keep;
pub mod layout;
pub mod lifecycle;
pub mod memory;
pub mod monitor;
pub mod obs;
pub mod power;
pub mod presence;
pub mod presets;
pub mod preview;
pub mod record;
pub mod registry;
pub mod settings;
pub mod skin;
pub mod tally;
pub mod tls;
pub mod usage;
pub mod view;
