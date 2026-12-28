//! The view: each component renders `behave` rules and `store` state and wires the browser.

pub mod arrange;
pub mod bluetooth;
pub mod camera_block;
pub mod chart;
pub mod color;
pub mod control_info;
pub mod grade;
pub mod header;
pub mod presets;
pub mod preview;
pub mod settings;
pub mod skin;
pub mod stepper_row;
pub mod venue;

/// The word a status or mode has on the wire, for a `data-` attribute.
pub fn word(v: &impl serde::Serialize) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}
