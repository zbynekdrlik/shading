//! The card's alert line (shading#46, shading#47), in Slovak: a red alert when the camera's shutter
//! or display LUT is not the one the service config expects, and the LAST camera value changed
//! outside shading (the camera body, a Bluetooth app, ATEM camera control), so a value never just
//! "jumps". Also the SYS pane's read-only LUT line (shading#47).

use bkshading_proto::lut::{lut_mismatches, BleLutKind, LutState, BLE_DISPLAY};
use bkshading_proto::wire::{CameraView, OutsideChange};

/// The red shutter alert (shading#47): `Uzávierka 1/60 — má byť 1/100`, `None` without a mismatch.
pub fn shutter_alert(cam: &CameraView) -> Option<String> {
    if !cam.shutter_mismatch {
        return None;
    }
    let read = cam.state.as_ref().and_then(|s| s.params.shutter)?;
    let expected = cam.expected_shutter?;
    Some(format!("Uzávierka 1/{read} — má byť 1/{expected}"))
}

fn on_off(on: bool) -> &'static str {
    if on {
        "zapnutá"
    } else {
        "vypnutá"
    }
}

/// `LUT na HDMI` for a named display, plain `LUT` for the Bluetooth handheld (no display names).
fn lut_where(display: &str) -> String {
    if display.eq_ignore_ascii_case(BLE_DISPLAY) {
        "LUT".to_string()
    } else {
        format!("LUT na {display}")
    }
}

/// The red LUT alert (shading#47): `LUT na HDMI vypnutá — má byť zapnutá`, one part per display
/// that differs (` · ` between), `None` without a mismatch.
pub fn lut_alert(cam: &CameraView) -> Option<String> {
    if !cam.lut_mismatch {
        return None;
    }
    let lut = cam.state.as_ref().and_then(|s| s.lut.as_ref());
    let parts: Vec<String> = lut_mismatches(&cam.expected_display_lut, lut)
        .iter()
        .map(|m| {
            format!(
                "{} {} — má byť {}",
                lut_where(&m.display),
                on_off(m.enabled),
                on_off(m.expected)
            )
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The Bluetooth 1.15 selected LUT for the operator (shading#47): the kind by the name the
/// camera's menu shows (`Film to Video`), `vlastná` for a custom LUT (BLE never names its file),
/// `žiadna` for none; an unknown number as itself.
fn selected_text(selected: i64) -> String {
    match BleLutKind::from_selected(selected) {
        Some(BleLutKind::None) => "žiadna".to_string(),
        Some(BleLutKind::Custom) => "vlastná".to_string(),
        Some(kind) => kind.name().to_string(),
        None => format!("č. {selected}"),
    }
}

/// The SYS pane's read-only LUT line (shading#47), always a text: `LUT: HDMI zapnutá, LCD vypnutá`
/// (REST: on/off per display, the camera sends no LUT name); Bluetooth `LUT: Film to Video,
/// zapnutá`; `LUT: nevie zistiť` when no display's LUT state was read (no `lut`, a 6K that 404s,
/// every display unread). Never a preset: a preset is not a LUT (owner 16.12.2026).
pub fn lut_info(lut: Option<&LutState>) -> String {
    let displays: Vec<String> = lut
        .map(|lut| {
            lut.displays
                .iter()
                .map(|(d, on)| {
                    if d.eq_ignore_ascii_case(BLE_DISPLAY) {
                        match lut.selected {
                            Some(sel) => format!("{}, {}", selected_text(sel), on_off(*on)),
                            None => on_off(*on).to_string(),
                        }
                    } else {
                        format!("{d} {}", on_off(*on))
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if displays.is_empty() {
        "LUT: nevie zistiť".to_string()
    } else {
        format!("LUT: {}", displays.join(", "))
    }
}

/// The newest outside change the camera's relay reported (shading#46).
pub fn last_outside_change(cam: &CameraView) -> Option<&OutsideChange> {
    cam.state.as_ref().and_then(|s| s.outside_changes.last())
}

/// One value of an outside change, the way the card shows it: `f/3.7`, `1/100`, `5600 K`, `1250`.
fn value_text(key: &str, v: f64) -> String {
    match key {
        "aperture" => format!("f/{v:.1}"),
        "shutter" => format!("1/{}", v as i64),
        "kelvin" => format!("{} K", v as i64),
        _ => format!("{}", v as i64),
    }
}

/// The Slovak name of a watched value.
fn key_label(key: &str) -> &str {
    match key {
        "aperture" => "clona",
        "iso" => "ISO",
        "shutter" => "uzávierka",
        "kelvin" => "biely bod",
        "tint" => "tint",
        other => other,
    }
}

/// `clona f/4.0 → f/3.7` for one change.
pub fn change_text(c: &OutsideChange) -> String {
    format!(
        "{} {} → {}",
        key_label(&c.key),
        value_text(&c.key, c.from),
        value_text(&c.key, c.to)
    )
}

/// How long ago, from the relay's monotonic `ageMs`: `pred chvíľou`, `pred 3 min`, `pred 1 h 07 min`.
/// The age is as old as the relay's last read (the read floor, ~10 s), so seconds are not shown.
pub fn age_text(age_ms: u64) -> String {
    let min = age_ms / 60_000;
    match min {
        0 => "pred chvíľou".to_string(),
        1..=59 => format!("pred {min} min"),
        _ => format!("pred {} h {:02} min", min / 60, min % 60),
    }
}

/// When the change happened, the way the card says it: its age (`ageMs`, the relay's monotonic
/// clock), or for a relay that does not send it, `clock(atMs)` = the relay's wall-clock time in the
/// browser's local time (`o 18:36:01`). A handheld SBC has no RTC, so the age is preferred.
pub fn when_text(c: &OutsideChange, clock: impl Fn(u64) -> String) -> String {
    match c.age_ms {
        Some(age) => age_text(age),
        None => format!("o {}", clock(c.at_ms)),
    }
}

/// The card's line for the last outside change: `Zmenené mimo shadingu pred 3 min: ISO 1250 → 1000`
/// (`when` from [`when_text`]).
pub fn outside_change_line(c: &OutsideChange, when: &str) -> String {
    format!("Zmenené mimo shadingu {when}: {}", change_text(c))
}

/// `HH:MM:SS`.
pub fn clock_text(h: u32, m: u32, s: u32) -> String {
    format!("{h:02}:{m:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::wire::{RelayState, Transport};

    fn view(shutter: Option<i64>, expected: Option<i64>, mismatch: bool) -> CameraView {
        let mut st = RelayState::offline("0.2.19");
        st.online = true;
        st.params.shutter = shutter;
        CameraView {
            id: "cam6".into(),
            label: "Cam 6".into(),
            transport: Transport::CamboxRelay,
            has_preview: false,
            preview_live: false,
            reachable: true,
            relay_refused: false,
            grab_fps: None,
            grab_fps_desync: false,
            fps_sync: Default::default(),
            fps_align_settable: false,
            state: Some(st),
            registration: None,
            address: None,
            tally: None,
            control: Default::default(),
            expected_shutter: expected,
            shutter_mismatch: mismatch,
            expected_display_lut: Default::default(),
            lut_mismatch: false,
            record: None,
        }
    }

    fn lut(displays: &[(&str, bool)], selected: Option<i64>) -> LutState {
        LutState {
            displays: displays
                .iter()
                .map(|(d, on)| (d.to_string(), *on))
                .collect(),
            selected,
            unread: Vec::new(),
        }
    }

    fn lut_view(read: LutState, expected: &[(&str, bool)], mismatch: bool) -> CameraView {
        let mut cam = view(Some(100), Some(100), false);
        cam.state.as_mut().unwrap().lut = Some(read);
        cam.expected_display_lut = expected
            .iter()
            .map(|(d, on)| (d.to_string(), *on))
            .collect();
        cam.lut_mismatch = mismatch;
        cam
    }

    #[test]
    fn the_lut_alert_names_the_display_and_both_states_47() {
        let cam = lut_view(
            lut(&[("HDMI", false), ("LCD", true)], None),
            &[("HDMI", true)],
            true,
        );
        assert_eq!(
            lut_alert(&cam).as_deref(),
            Some("LUT na HDMI vypnutá — má byť zapnutá")
        );
        let cam = lut_view(
            lut(&[("HDMI", true), ("LCD", true)], None),
            &[("HDMI", false), ("LCD", false)],
            true,
        );
        assert_eq!(
            lut_alert(&cam).as_deref(),
            Some("LUT na HDMI zapnutá — má byť vypnutá · LUT na LCD zapnutá — má byť vypnutá")
        );
        let cam = lut_view(lut(&[("ble", false)], Some(0)), &[("ble", true)], true);
        assert_eq!(
            lut_alert(&cam).as_deref(),
            Some("LUT vypnutá — má byť zapnutá")
        );
    }

    #[test]
    fn no_lut_alert_without_the_services_mismatch_47() {
        let cam = lut_view(lut(&[("HDMI", true)], None), &[("HDMI", true)], false);
        assert_eq!(lut_alert(&cam), None);
        // The service's flag decides; a flag with nothing to name shows nothing.
        let cam = lut_view(lut(&[("HDMI", true)], None), &[("HDMI", true)], true);
        assert_eq!(lut_alert(&cam), None);
    }

    #[test]
    fn the_sys_lut_line_shows_what_the_camera_reads_47() {
        assert_eq!(
            lut_info(Some(&lut(&[("HDMI", true), ("LCD", false)], None))),
            "LUT: HDMI zapnutá, LCD vypnutá"
        );
        // Live cam4 18.12.2026: 1.15 selected 2, enabled.
        assert_eq!(
            lut_info(Some(&lut(&[("ble", true)], Some(2)))),
            "LUT: Film to Video, zapnutá"
        );
        assert_eq!(
            lut_info(Some(&lut(&[("ble", true)], Some(3)))),
            "LUT: Film to Extended Video, zapnutá"
        );
        assert_eq!(
            lut_info(Some(&lut(&[("ble", true)], Some(1)))),
            "LUT: vlastná, zapnutá"
        );
        assert_eq!(
            lut_info(Some(&lut(&[("ble", false)], Some(0)))),
            "LUT: žiadna, vypnutá"
        );
        assert_eq!(
            lut_info(Some(&lut(&[("ble", false)], Some(9)))),
            "LUT: č. 9, vypnutá"
        );
        // Nothing read: the operator is told it cannot be read, never a blank.
        let mut unread = lut(&[], None);
        unread.unread = vec!["HDMI".into()];
        assert_eq!(lut_info(Some(&unread)), "LUT: nevie zistiť");
        assert_eq!(lut_info(Some(&lut(&[], None))), "LUT: nevie zistiť");
        assert_eq!(lut_info(None), "LUT: nevie zistiť");
    }

    fn change(key: &str, from: f64, to: f64) -> OutsideChange {
        OutsideChange {
            key: key.into(),
            from,
            to,
            at_ms: 1,
            age_ms: None,
        }
    }

    #[test]
    fn the_shutter_alert_names_both_values_47() {
        assert_eq!(
            shutter_alert(&view(Some(60), Some(100), true)).as_deref(),
            Some("Uzávierka 1/60 — má byť 1/100")
        );
        assert_eq!(shutter_alert(&view(Some(100), Some(100), false)), None);
        assert_eq!(shutter_alert(&view(Some(60), None, false)), None);
    }

    #[test]
    fn the_last_outside_change_is_the_newest_46() {
        let mut cam = view(Some(100), None, false);
        assert!(last_outside_change(&cam).is_none());
        let st = cam.state.as_mut().unwrap();
        st.outside_changes = vec![change("aperture", 4.0, 3.7), change("iso", 1250.0, 1000.0)];
        assert_eq!(last_outside_change(&cam).unwrap().key, "iso");
    }

    #[test]
    fn each_value_reads_in_slovak_46() {
        assert_eq!(
            change_text(&change("aperture", 4.0, 3.7)),
            "clona f/4.0 → f/3.7"
        );
        assert_eq!(
            change_text(&change("iso", 1250.0, 1000.0)),
            "ISO 1250 → 1000"
        );
        assert_eq!(
            change_text(&change("shutter", 100.0, 60.0)),
            "uzávierka 1/100 → 1/60"
        );
        assert_eq!(
            change_text(&change("kelvin", 5600.0, 4800.0)),
            "biely bod 5600 K → 4800 K"
        );
        assert_eq!(change_text(&change("tint", 0.0, 3.0)), "tint 0 → 3");
        assert_eq!(
            outside_change_line(&change("iso", 1250.0, 1000.0), "pred 3 min"),
            "Zmenené mimo shadingu pred 3 min: ISO 1250 → 1000"
        );
    }

    #[test]
    fn the_time_is_the_relay_age_else_its_clock_46() {
        assert_eq!(age_text(0), "pred chvíľou");
        assert_eq!(age_text(59_999), "pred chvíľou");
        assert_eq!(age_text(180_000), "pred 3 min");
        assert_eq!(age_text(3_599_999), "pred 59 min");
        assert_eq!(age_text(4_020_000), "pred 1 h 07 min");
        let clock = |ms: u64| {
            assert_eq!(ms, 1);
            clock_text(18, 36, 1)
        };
        let mut c = change("iso", 1250.0, 1000.0);
        assert_eq!(when_text(&c, clock), "o 18:36:01");
        c.age_ms = Some(120_000);
        assert_eq!(when_text(&c, clock), "pred 2 min");
    }
}
