//! Why a camera cannot be controlled, and what the operator should switch on (shading#14): the
//! block's warning badge and the popup, in plain Slovak, and one short sentence of the same for
//! `cameras.<id>.problems` in `GET /api/status` (shading#155, dcontroller's Map shows it). The texts
//! live here only; the panel and the service both read them through [`info_of`].

use crate::bluetooth::RelayTransport;
use crate::wire::{CameraView, ControlStatus, OfflineReason, Transport};

/// One status's texts. `cause` and `problem` may hold `{version}` (the relay's version).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub badge: &'static str,
    pub title: &'static str,
    pub cause: &'static str,
    pub step: &'static str,
    /// The same in one short sentence for a reader outside the panel (shading#155): which device,
    /// and what to switch on or plug in. No badge sign, no full stop.
    pub problem: &'static str,
}

/// Every status that shows a warning (all but `Ok`).
pub const ALL_NOT_OK: [ControlStatus; 6] = [
    ControlStatus::RelayUnreachable,
    ControlStatus::RelayTooOld,
    ControlStatus::NoCameraLink,
    ControlStatus::CameraNotAnswering,
    ControlStatus::RestOff,
    ControlStatus::CameraOffline,
];

/// How the rare "remote control not allowed" case is switched on (owner 27.11.2026, shading#14):
/// said the owner's way, never "Web media manager" (nobody understands it).
const PERMISSION_STEP: &str = "Povolenie riadenia sa zapína raz, cez notebook pripojený USB-C káblom do kamery (program Blackmagic Camera Setup). Býva to pri novej kamere; povedz to technikovi.";
const NOT_ANSWERING_STEP: &str = "Počkaj chvíľu, kým sa kamera zapne. Ak to trvá dlhšie ako minútu, vypni a zapni kameru. Ak nepomôže ani to, kamera asi nemá povolené riadenie: zapína sa raz, cez notebook pripojený USB-C káblom do kamery.";

const ORANGE_OFFLINE: Info = Info {
    badge: "⚠ Orange nie je online",
    title: "Orange pri kamere nie je online",
    cause: "Panel sa nespojí s Orange (malý počítač na kamere, cez ktorý panel kameru ovláda). Orange je vypnutý, nie je v sieti, alebo na ňom nebeží relay.",
    step: "Zapni Orange pri kamere a skontroluj, či je v sieti. Ak je zapnutý, reštartuj ho.",
    problem: "Orange (malý počítač pri kamere) je vypnutý alebo nie je na Wi-Fi",
};
const ORANGE_NO_CAMERA: Info = Info {
    badge: "⚠ Orange nemá USB-C do kamery",
    title: "Orange nevidí kameru",
    cause: "Orange beží, ale kameru nevidí: USB-C kábel medzi Orange a kamerou nie je zapojený, alebo je kamera vypnutá.",
    step: "Zapni kameru a zapoj USB-C kábel medzi Orange a kamerou (aj znova).",
    problem: "kamera je vypnutá alebo nemá zapojený USB-C kábel do Orange",
};
/// An Orange on Bluetooth (shading#45) has no USB-C to the camera: its missing link is the radio.
const ORANGE_NO_BLUETOOTH: Info = Info {
    badge: "⚠ Orange nemá Bluetooth spojenie s kamerou",
    title: "Orange sa nespojil s kamerou cez Bluetooth",
    cause: "Orange je prepnutý na Bluetooth, ale s kamerou sa nespojil: kamera je vypnutá, má vypnutý Bluetooth, je od Orange ďalej ako asi 30 cm, alebo ešte nie je spárovaná.",
    step: "Zapni kameru a v jej menu Setup zapni Bluetooth. Ak to nepomôže, spáruj ju znova tlačidlom Bluetooth v riadku pod názvom kamery.",
    problem: "kamera je vypnutá, má vypnutý Bluetooth alebo je od Orange ďaleko",
};
const CAMBOX_OFFLINE: Info = Info {
    badge: "⚠ Cambox nie je online",
    title: "Cambox pri kamere nie je online",
    cause: "Panel sa nespojí s camboxom (počítač pri kamere, cez ktorý panel kameru ovláda). Cambox je vypnutý, nie je v sieti, alebo na ňom nebeží relay.",
    step: "Skontroluj, či je cambox zapnutý a pripojený do siete. Ak je zapnutý, reštartuj ho.",
    problem: "cambox pri kamere je vypnutý alebo nie je v sieti",
};
const CAMBOX_NO_RELAY: Info = Info {
    badge: "⚠ V camboxe nebeží relay",
    title: "Cambox odpovedá, ale nebeží v ňom relay",
    cause: "Cambox odpovedá v sieti, ale nebeží v ňom relay (program, cez ktorý panel kameru ovláda). Možno sa ešte zapína; v testovacom režime býva relay vypnutý zámerne.",
    step: "Počkaj minútu. Ak to nepomôže, povedz technikovi, nech zapne relay v tomto camboxe.",
    problem: "cambox beží, ale nebeží v ňom relay (program na ovládanie kamery)",
};
const ORANGE_NO_RELAY: Info = Info {
    badge: "⚠ Na Orange nebeží relay",
    title: "Orange odpovedá, ale nebeží na ňom relay",
    cause: "Orange odpovedá v sieti, ale nebeží na ňom relay (program, cez ktorý panel kameru ovláda). Možno sa ešte zapína.",
    step: "Počkaj minútu. Ak to nepomôže, reštartuj Orange. Ak ani potom, povedz to technikovi.",
    problem: "Orange beží, ale nebeží na ňom relay (program na ovládanie kamery)",
};
const CAMBOX_NO_CAMERA: Info = Info {
    badge: "⚠ Kamera nie je pripojená do camboxu",
    title: "Cambox nevidí kameru",
    cause: "Cambox beží, ale kameru nevidí: USB-C kábel medzi kamerou a camboxom nie je zapojený, alebo je kamera vypnutá.",
    step: "Zapni kameru a zapoj USB-C kábel medzi kamerou a camboxom (aj znova).",
    problem: "kamera je vypnutá alebo nemá zapojený USB-C kábel do camboxu",
};

/// The texts of `status` for a camera reached through `transport` (owner 27.11.2026,
/// shading#14: the warning names the device at the camera, the Orange of a handheld or the
/// cambox); `None` for a camera that can be controlled. `EthernetRest` (no box, future) reads
/// like a cambox.
pub fn info_for(status: ControlStatus, transport: Transport) -> Option<Info> {
    let orange = transport == Transport::SbcRelay;
    Some(match status {
        ControlStatus::Ok => return None,
        ControlStatus::RelayUnreachable if orange => ORANGE_OFFLINE,
        ControlStatus::RelayUnreachable => CAMBOX_OFFLINE,
        // A relay without a reason (CameraOffline) is in practice the missing USB-C link.
        ControlStatus::NoCameraLink | ControlStatus::CameraOffline if orange => ORANGE_NO_CAMERA,
        ControlStatus::NoCameraLink | ControlStatus::CameraOffline => CAMBOX_NO_CAMERA,
        ControlStatus::RelayTooOld => Info {
            badge: "⚠ Starý relay — kamera sa nedá ovládať",
            title: "Relay pri kamere je príliš starý",
            cause: "Relay pri kamere má verziu {version}. Táto verzia ešte nevie ovládať kameru cez jej rozhranie (REST); treba verziu 0.2.0 alebo novšiu.",
            step: "Na tento box treba nasadiť nový relay. Povedz to technikovi (nasadzuje ho camera-box).",
            problem: "relay pri kamere má starú verziu {version}, treba naň nasadiť novú",
        },
        ControlStatus::CameraNotAnswering => Info {
            badge: "⚠ Kamera neodpovedá",
            title: "Kamera je pripojená, ale neodpovedá",
            cause: "Kamera je pripojená USB-C káblom, ale neodpovedá na ovládanie. Väčšinou sa ešte zapína.",
            step: NOT_ANSWERING_STEP,
            problem: "kamera je zapojená, ale neodpovedá: ešte sa zapína, alebo ju treba vypnúť a zapnúť",
        },
        ControlStatus::RestOff => Info {
            badge: "⚠ Kamera nemá povolené riadenie",
            title: "Kamera nemá povolené riadenie",
            cause: "Kamera je pripojená a odpovedá, ale nemá povolené riadenie na diaľku.",
            step: PERMISSION_STEP,
            problem: "kamera nemá povolené riadenie, zapína sa raz cez notebook pripojený USB-C káblom",
        },
    })
}

/// [`info_for`] for a whole camera view: a refused relay port (shading#39) names the stopped relay
/// instead of an offline device.
pub fn info_of(cam: &CameraView) -> Option<Info> {
    if cam.control == ControlStatus::RelayUnreachable && cam.relay_refused {
        return Some(no_relay(cam.transport));
    }
    let relay_off = cam
        .state
        .as_ref()
        .is_some_and(|s| !s.online && s.offline_reason == Some(OfflineReason::RelayOff));
    if relay_off {
        return Some(ORANGE_RELAY_OFF);
    }
    let on_bluetooth = cam.transport == Transport::SbcRelay
        && cam
            .state
            .as_ref()
            .and_then(|s| s.bluetooth.as_ref())
            .is_some_and(|b| b.transport == RelayTransport::Ble);
    if on_bluetooth
        && matches!(
            cam.control,
            ControlStatus::NoCameraLink | ControlStatus::CameraOffline
        )
    {
        return Some(ORANGE_NO_BLUETOOTH);
    }
    info_for(cam.control, cam.transport)
}

/// shading#54: the Orange's relay is switched off in dcontroller (its `offlineReason` is
/// `relay-off`; the control status stays `camera-offline`, shading#39). Only an Orange is
/// switchable: a cambox relay never reports it.
pub const ORANGE_RELAY_OFF: Info = Info {
    badge: "⚠ Relay na Orange je vypnutý",
    title: "Relay na Orange je vypnutý",
    cause: "Relay na Orange (malý počítač na kamere) je vypnutý v dcontrolleri: kameru nečíta ani neovláda.",
    step: "Zapni ho v dcontrolleri (mapa, tento Orange). Ak nevieš ako, povedz technikovi.",
    problem: "relay na Orange (program na ovládanie kamery) je vypnutý v dcontrolleri",
};

/// The texts for a device that answers while its relay does not run.
fn no_relay(transport: Transport) -> Info {
    if transport == Transport::SbcRelay {
        ORANGE_NO_RELAY
    } else {
        CAMBOX_NO_RELAY
    }
}

/// [`info_for`] for a cambox camera (the default transport).
pub fn info(status: ControlStatus) -> Option<Info> {
    info_for(status, Transport::CamboxRelay)
}

/// The popup's cause line with the relay's version filled in (`?` when unknown).
pub fn cause_text(info: &Info, relay_version: Option<&str>) -> String {
    info.cause
        .replace("{version}", relay_version.unwrap_or("?"))
}

/// Why `cam` cannot be controlled, as the status says it (shading#155): empty for a camera that can
/// be controlled, else the one sentence of [`info_of`], so the Map and the panel never disagree.
pub fn problems_of(cam: &CameraView) -> Vec<String> {
    let version = cam.state.as_ref().map_or("?", |s| s.version.as_str());
    info_of(cam)
        .map(|i| i.problem.replace("{version}", version))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controllable_camera_has_no_warning() {
        assert_eq!(info(ControlStatus::Ok), None);
    }

    #[test]
    fn every_other_status_has_a_badge_title_and_step() {
        for s in ALL_NOT_OK {
            let i = info(s).unwrap();
            assert!(i.badge.starts_with('⚠'), "{s:?}");
            assert!(!i.title.is_empty() && !i.step.is_empty());
        }
        // owner 27.11.2026 (shading#14): the rare permission case is told the owner's way.
        assert!(info(ControlStatus::CameraNotAnswering)
            .unwrap()
            .step
            .contains("notebook pripojený USB-C káblom do kamery"));
    }

    /// shading#14, owner 27.11.2026: the device at the camera is named (cambox / Orange), and
    /// no text says "Web media manager" (nobody understands it).
    #[test]
    fn the_warning_names_the_cambox_or_the_orange_never_web_media_manager() {
        let orange = |s| info_for(s, Transport::SbcRelay).unwrap();
        let cambox = |s| info_for(s, Transport::CamboxRelay).unwrap();
        assert_eq!(
            orange(ControlStatus::RelayUnreachable).badge,
            "⚠ Orange nie je online"
        );
        assert_eq!(
            orange(ControlStatus::NoCameraLink).badge,
            "⚠ Orange nemá USB-C do kamery"
        );
        assert_eq!(
            orange(ControlStatus::CameraOffline).badge,
            "⚠ Orange nemá USB-C do kamery"
        );
        assert_eq!(
            cambox(ControlStatus::RelayUnreachable).badge,
            "⚠ Cambox nie je online"
        );
        // shading#39: a running device whose relay is stopped is not called offline.
        assert_eq!(
            no_relay(Transport::CamboxRelay).badge,
            "⚠ V camboxe nebeží relay"
        );
        assert_eq!(
            no_relay(Transport::SbcRelay).badge,
            "⚠ Na Orange nebeží relay"
        );
        assert_eq!(
            cambox(ControlStatus::NoCameraLink).badge,
            "⚠ Kamera nie je pripojená do camboxu"
        );
        assert_eq!(
            cambox(ControlStatus::CameraOffline).badge,
            "⚠ Kamera nie je pripojená do camboxu"
        );
        assert!(cambox(ControlStatus::RestOff)
            .step
            .contains("notebook pripojený USB-C káblom do kamery"));
        for t in [
            Transport::SbcRelay,
            Transport::CamboxRelay,
            Transport::EthernetRest,
        ] {
            let every = ALL_NOT_OK.map(|s| info_for(s, t).unwrap());
            for i in every
                .into_iter()
                .chain([no_relay(t), ORANGE_NO_BLUETOOTH, ORANGE_RELAY_OFF])
            {
                for text in [i.badge, i.title, i.cause, i.step, i.problem] {
                    assert!(!text.contains("Web media manager"), "{t:?}: {text}");
                }
            }
        }
    }

    /// shading#39: the badge and the popup pick their text through `info_of`.
    #[test]
    fn a_refused_relay_port_changes_the_text_only_of_an_unreachable_camera() {
        let view = |control: &str, refused: bool| -> CameraView {
            serde_json::from_value(serde_json::json!({
                "id": "cam4", "label": "Cam 4", "transport": "sbc-relay", "hasPreview": false,
                "reachable": false, "grabFps": null, "fpsSync": "unknown", "state": null,
                "control": control, "relayRefused": refused,
            }))
            .unwrap()
        };
        let badge = |control, refused| info_of(&view(control, refused)).map(|i| i.badge);
        assert_eq!(
            badge("relay-unreachable", true),
            Some("⚠ Na Orange nebeží relay")
        );
        assert_eq!(
            badge("relay-unreachable", false),
            Some("⚠ Orange nie je online")
        );
        assert_eq!(badge("ok", true), None);
    }

    /// shading#45: an Orange on Bluetooth without its camera names the radio, never a USB-C cable.
    #[test]
    fn an_orange_on_bluetooth_without_its_camera_names_bluetooth_45() {
        let view = |transport: &str, bt: &str, control: &str| -> CameraView {
            serde_json::from_value(serde_json::json!({
                "id": "cam3", "label": "Cam 3", "transport": transport, "hasPreview": false,
                "reachable": true, "grabFps": null, "fpsSync": "unknown", "control": control,
                "state": {
                    "online": false, "camera": null, "params": {}, "caps": null,
                    "fpsSupported": false, "version": "0.2.24",
                    "bluetooth": {"transport": bt, "supported": true}
                }
            }))
            .unwrap()
        };
        let badge = |t, bt, c| info_of(&view(t, bt, c)).map(|i| i.badge);
        assert_eq!(
            badge("sbc-relay", "ble", "no-camera-link"),
            Some("⚠ Orange nemá Bluetooth spojenie s kamerou")
        );
        assert_eq!(
            badge("sbc-relay", "ble", "camera-offline"),
            Some("⚠ Orange nemá Bluetooth spojenie s kamerou")
        );
        assert_eq!(
            badge("sbc-relay", "rest", "no-camera-link"),
            Some("⚠ Orange nemá USB-C do kamery")
        );
        assert_eq!(
            badge("sbc-relay", "ble", "camera-not-answering"),
            Some("⚠ Kamera neodpovedá")
        );
        assert_eq!(badge("sbc-relay", "ble", "ok"), None);
    }

    #[test]
    fn a_relay_switched_off_names_it_on_a_camera_offline_status_54() {
        // shading#54: the service keeps `camera-offline` (no new ControlStatus, shading#39); the
        // relay's own `offlineReason: relay-off` picks the text, on USB-C and on Bluetooth.
        let view = |bt: &str, reason: &str| -> CameraView {
            serde_json::from_value(serde_json::json!({
                "id": "cam3", "label": "Cam 3", "transport": "sbc-relay", "hasPreview": false,
                "reachable": true, "grabFps": null, "fpsSync": "unknown", "control": "camera-offline",
                "state": {
                    "online": false, "camera": null, "params": {}, "caps": null,
                    "fpsSupported": false, "version": "0.2.28", "offlineReason": reason,
                    "bluetooth": {"transport": bt, "supported": true}
                }
            }))
            .unwrap()
        };
        for bt in ["rest", "ble"] {
            assert_eq!(
                info_of(&view(bt, "relay-off")).map(|i| i.badge),
                Some("⚠ Relay na Orange je vypnutý"),
                "{bt}"
            );
        }
        assert_eq!(
            info_of(&view("rest", "no-camera-link")).map(|i| i.badge),
            Some("⚠ Orange nemá USB-C do kamery"),
            "any other reason keeps its text"
        );
    }

    #[test]
    fn the_old_relay_cause_names_its_version() {
        let i = info(ControlStatus::RelayTooOld).unwrap();
        assert!(cause_text(&i, Some("0.1.2")).contains("verziu 0.1.2"));
        assert!(cause_text(&i, None).contains("verziu ?"));
    }
}
