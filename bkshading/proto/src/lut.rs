//! The camera's display LUT state and the check against the venue's expectation (shading#47).
//!
//! 12.12.2026 the program had wrong colours because a camera's LUT was not the one the venue
//! uses. What a camera tells about its LUT:
//! - REST: `GET monitoring/display` names its displays (`HDMI`, `LCD`, ...) and
//!   `GET monitoring/{display}/displayLUT` says whether the display LUT is applied on that output
//!   (`{enabled}`); `GET presets/active` names the active preset. No REST path names WHICH LUT
//!   is loaded (Blackmagic "REST API for Blackmagic Cameras" developer manual).
//! - Bluetooth (the gimbal handheld only): 1.15 Display LUT `[selected, enabled]`, the selected
//!   LUT as a kind (none / custom / film to video / film to extended video), no name.
//!
//! So the check is "LUT on / off per display", the realistic failure; two different custom LUTs
//! that are both enabled cannot be told apart. Pure, no IO.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The display key a Bluetooth relay reports its 1.15 Display LUT under (BLE has no display
/// names). A venue expects it with `expected_display_lut = { ble = true }`.
pub const BLE_DISPLAY: &str = "ble";

/// A camera's display LUT state (`RelayState.lut`, shading#47, additive).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LutState {
    /// Whether the display LUT is applied, per display the camera names (`HDMI`, `LCD`, ...;
    /// [`BLE_DISPLAY`] from a Bluetooth relay). A display whose state did not read this cycle is
    /// missing, never `false`.
    #[serde(default)]
    pub displays: BTreeMap<String, bool>,
    /// The active preset (`presets/active`: a `.cset` file name, or `default`). Shown, never
    /// compared: the owner ruled it no proxy for the LUT (13.12.2026).
    #[serde(default)]
    pub preset: Option<String>,
    /// The Bluetooth 1.15 selected LUT: 0 none, 1 custom, 2 film to video, 3 film to extended
    /// video. `None` from a REST relay.
    #[serde(default)]
    pub selected: Option<i64>,
}

impl LutState {
    /// Nothing read at all (the relay then reports no `lut`).
    pub fn is_empty(&self) -> bool {
        self.displays.is_empty() && self.preset.is_none() && self.selected.is_none()
    }
}

/// One display whose LUT state is not the expected one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LutMismatch {
    /// The display as the config names it.
    pub display: String,
    /// What the camera reads.
    pub enabled: bool,
    /// What the config expects.
    pub expected: bool,
}

/// The read LUT state of `display`, its name matched without regard to case (`hdmi` = `HDMI`).
pub fn display_enabled(lut: &LutState, display: &str) -> Option<bool> {
    lut.displays
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(display))
        .map(|(_, on)| *on)
}

/// Every expected display whose read state differs (shading#47). Only when BOTH are known: no
/// expectation, no `lut` (an older relay, an offline camera) or a display the camera does not
/// report is no mismatch, like [`crate::wire::shutter_mismatch`].
pub fn lut_mismatches(
    expected: &BTreeMap<String, bool>,
    lut: Option<&LutState>,
) -> Vec<LutMismatch> {
    let Some(lut) = lut else {
        return Vec::new();
    };
    expected
        .iter()
        .filter_map(|(display, want)| {
            let enabled = display_enabled(lut, display)?;
            (enabled != *want).then(|| LutMismatch {
                display: display.clone(),
                enabled,
                expected: *want,
            })
        })
        .collect()
}

/// The Bluetooth 1.15 Display LUT `[selected, enabled]` as a [`LutState`] under [`BLE_DISPLAY`].
/// A LUT counts as applied only when it is enabled AND one is selected (selected 0 = none: an
/// enabled "none" puts no LUT on the picture). `None` without both values.
pub fn ble_lut_state(selected: Option<i64>, enabled: Option<i64>) -> Option<LutState> {
    let (selected, enabled) = (selected?, enabled?);
    Some(LutState {
        displays: BTreeMap::from([(BLE_DISPLAY.to_string(), enabled != 0 && selected != 0)]),
        preset: None,
        selected: Some(selected),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest(displays: &[(&str, bool)]) -> LutState {
        LutState {
            displays: displays
                .iter()
                .map(|(d, on)| (d.to_string(), *on))
                .collect(),
            preset: Some("default".into()),
            selected: None,
        }
    }

    fn want(displays: &[(&str, bool)]) -> BTreeMap<String, bool> {
        displays
            .iter()
            .map(|(d, on)| (d.to_string(), *on))
            .collect()
    }

    #[test]
    fn a_display_off_against_on_is_a_mismatch_47() {
        let m = lut_mismatches(
            &want(&[("HDMI", true)]),
            Some(&rest(&[("HDMI", false), ("LCD", true)])),
        );
        assert_eq!(
            m,
            vec![LutMismatch {
                display: "HDMI".into(),
                enabled: false,
                expected: true
            }]
        );
        let m = lut_mismatches(&want(&[("LCD", false)]), Some(&rest(&[("LCD", true)])));
        assert_eq!(m.len(), 1);
        assert!(m[0].enabled && !m[0].expected);
    }

    #[test]
    fn only_known_values_are_compared_47() {
        assert!(
            lut_mismatches(&want(&[("HDMI", true)]), Some(&rest(&[("HDMI", true)]))).is_empty()
        );
        assert!(lut_mismatches(&want(&[("HDMI", true)]), None).is_empty());
        assert!(
            lut_mismatches(&want(&[("HDMI", true)]), Some(&rest(&[("LCD", false)]))).is_empty()
        );
        assert!(lut_mismatches(&BTreeMap::new(), Some(&rest(&[("HDMI", false)]))).is_empty());
    }

    #[test]
    fn display_names_match_without_case_47() {
        let m = lut_mismatches(&want(&[("hdmi", true)]), Some(&rest(&[("HDMI", false)])));
        assert_eq!(m[0].display, "hdmi");
    }

    #[test]
    fn bluetooth_counts_a_lut_only_when_one_is_selected_and_enabled_47() {
        let on = ble_lut_state(Some(1), Some(1)).unwrap();
        assert_eq!(display_enabled(&on, BLE_DISPLAY), Some(true));
        assert_eq!(on.selected, Some(1));
        for (sel, en) in [(1, 0), (0, 1), (0, 0)] {
            let s = ble_lut_state(Some(sel), Some(en)).unwrap();
            assert_eq!(
                display_enabled(&s, BLE_DISPLAY),
                Some(false),
                "[{sel}, {en}]"
            );
        }
        assert_eq!(ble_lut_state(None, Some(1)), None);
        assert_eq!(ble_lut_state(Some(1), None), None);
    }

    #[test]
    fn the_wire_shape_is_camel_case_and_tolerant_47() {
        let s = rest(&[("HDMI", true)]);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"displays": {"HDMI": true}, "preset": "default", "selected": null})
        );
        let back: LutState = serde_json::from_str("{}").unwrap();
        assert!(back.is_empty());
    }
}
