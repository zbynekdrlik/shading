//! The camera's display LUT state and the check against the venue's expectation (shading#47).
//!
//! 12.12.2026 the program had wrong colours because a camera's LUT was not the one the venue
//! uses. What a camera tells about its LUT:
//! - REST: `GET monitoring/display` names its displays (`HDMI`, `LCD`, ...) and
//!   `GET monitoring/{display}/displayLUT` says whether the display LUT is applied on that output
//!   (`{enabled}`). No REST path names WHICH LUT is loaded (Blackmagic "REST API for Blackmagic Cameras" developer manual).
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
    /// The Bluetooth 1.15 selected LUT: 0 none, 1 custom, 2 film to video, 3 film to extended
    /// video. `None` from a REST relay.
    #[serde(default)]
    pub selected: Option<i64>,
    /// Displays the camera lists whose `displayLUT` did not read this cycle (a failed GET). Not
    /// sent when empty. Tells a display the camera has but did not answer for from one it does
    /// not have at all (a misspelt `expected_display_lut` name, [`missing_displays`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<String>,
}

impl LutState {
    /// Nothing read at all (the relay then reports no `lut`).
    pub fn is_empty(&self) -> bool {
        self.displays.is_empty() && self.selected.is_none() && self.unread.is_empty()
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

/// Every expected display reads exactly its expected state (shading#47): the end of an alert
/// is "as expected again" only then. `false` when the state or any expected display is unknown.
pub fn lut_matches(expected: &BTreeMap<String, bool>, lut: Option<&LutState>) -> bool {
    lut.is_some_and(|lut| {
        expected
            .iter()
            .all(|(display, want)| display_enabled(lut, display) == Some(*want))
    })
}

/// The expected displays the camera does not have at all: neither read nor listed as unread
/// (shading#47). Such a name is never checked (a misspelt `HMDI`, an `HDMI` on a Bluetooth relay
/// that reports `ble`). Empty while the state is unknown.
pub fn missing_displays(expected: &BTreeMap<String, bool>, lut: Option<&LutState>) -> Vec<String> {
    let Some(lut) = lut else {
        return Vec::new();
    };
    expected
        .keys()
        .filter(|display| {
            display_enabled(lut, display).is_none()
                && !lut.unread.iter().any(|u| u.eq_ignore_ascii_case(display))
        })
        .cloned()
        .collect()
}

/// The kind of LUT a Bluetooth camera reports as selected (1.15 `selected`, shading#47). BLE names
/// the kind, never a custom LUT's file name (and REST names neither).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleLutKind {
    None,
    Custom,
    FilmToVideo,
    FilmToExtendedVideo,
}

impl BleLutKind {
    /// The kind of a 1.15 `selected` value (0 none, 1 custom, 2 film to video, 3 film to
    /// extended video); `None` for any other number (never a guessed kind).
    pub fn from_selected(selected: i64) -> Option<Self> {
        match selected {
            0 => Some(Self::None),
            1 => Some(Self::Custom),
            2 => Some(Self::FilmToVideo),
            3 => Some(Self::FilmToExtendedVideo),
            _ => None,
        }
    }

    /// Blackmagic's own name of the kind, as the camera's menu shows it.
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Custom => "Custom",
            Self::FilmToVideo => "Film to Video",
            Self::FilmToExtendedVideo => "Film to Extended Video",
        }
    }
}

/// The Bluetooth 1.15 Display LUT `[selected, enabled]` as a [`LutState`] under [`BLE_DISPLAY`].
/// A LUT counts as applied only when it is enabled AND one is selected (selected 0 = none: an
/// enabled "none" puts no LUT on the picture). `None` without both values.
pub fn ble_lut_state(selected: Option<i64>, enabled: Option<i64>) -> Option<LutState> {
    let (selected, enabled) = (selected?, enabled?);
    Some(LutState {
        displays: BTreeMap::from([(BLE_DISPLAY.to_string(), enabled != 0 && selected != 0)]),
        selected: Some(selected),
        unread: Vec::new(),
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
            selected: None,
            unread: Vec::new(),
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
    fn the_ble_lut_kinds_carry_blackmagics_names_and_nothing_is_guessed_47() {
        let names: Vec<_> = (0..4)
            .map(|n| BleLutKind::from_selected(n).map(BleLutKind::name))
            .collect();
        assert_eq!(
            names,
            vec![
                Some("None"),
                Some("Custom"),
                Some("Film to Video"),
                Some("Film to Extended Video")
            ]
        );
        assert_eq!(BleLutKind::from_selected(4), None);
        assert_eq!(BleLutKind::from_selected(-1), None);
    }

    #[test]
    fn the_wire_shape_is_camel_case_and_tolerant_47() {
        let s = rest(&[("HDMI", true)]);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"displays": {"HDMI": true}, "selected": null})
        );
        let back: LutState = serde_json::from_str("{}").unwrap();
        assert!(back.is_empty());
    }

    #[test]
    fn the_alert_ends_as_expected_only_when_every_display_reads_right_47() {
        let w = want(&[("HDMI", true), ("LCD", false)]);
        assert!(lut_matches(
            &w,
            Some(&rest(&[("HDMI", true), ("LCD", false)]))
        ));
        assert!(
            !lut_matches(&w, Some(&rest(&[("HDMI", true)]))),
            "LCD not read"
        );
        assert!(!lut_matches(
            &w,
            Some(&rest(&[("hdmi", true), ("LCD", true)]))
        ));
        assert!(!lut_matches(&w, None));
        assert!(lut_matches(&BTreeMap::new(), Some(&rest(&[]))));
    }

    #[test]
    fn a_display_the_camera_does_not_have_is_named_an_unread_one_is_not_47() {
        let w = want(&[("HMDI", true), ("HDMI", true), ("LCD", true)]);
        let mut s = rest(&[("HDMI", false)]);
        s.unread = vec!["lcd".into()];
        assert_eq!(missing_displays(&w, Some(&s)), vec!["HMDI".to_string()]);
        assert!(missing_displays(&w, None).is_empty());
        let ble = ble_lut_state(Some(1), Some(1)).unwrap();
        assert_eq!(
            missing_displays(&want(&[("HDMI", true), ("ble", true)]), Some(&ble)),
            vec!["HDMI".to_string()]
        );
        // `unread` is on the wire only when it carries a name.
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["unread"], serde_json::json!(["lcd"]));
        assert!(!LutState {
            unread: vec!["HDMI".into()],
            ..LutState::default()
        }
        .is_empty());
    }
}
