//! The preset dialog (shading#69), pure: the camera selection the operator toggles on the cards,
//! the recall's targets, and every Slovak text (the save note, the refusals, one line per camera of
//! a recall). The service decides the recall (`bkshading_proto::preset::plan_recall`); the panel
//! only names the targets and says what came back.

use bkshading_proto::color::COLOR_KEY;
use bkshading_proto::preset::{
    KeySkip, Preset, PresetRefusal, RecallOutcome, RecallRequest, RecallResult, RecallSkip,
    SaveAnswer,
};
use bkshading_proto::wire::NotAppliedReason;

use super::refusal::reason_text;

/// The card's selection toggle title.
pub const SELECT_TITLE: &str = "Vybrať kameru pre preset";

/// The selection after a tap on `id`'s toggle: added at its place in `order` (the page's block
/// order), or removed.
pub fn toggle(selected: &[String], id: &str, order: &[String]) -> Vec<String> {
    if selected.iter().any(|s| s == id) {
        return selected.iter().filter(|s| *s != id).cloned().collect();
    }
    order
        .iter()
        .filter(|o| *o == id || selected.contains(o))
        .cloned()
        .collect()
}

/// Where a recall goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Every camera of the venue.
    All,
    /// The cameras selected on the cards.
    Selected(Vec<String>),
    /// One camera.
    One(String),
}

/// The recall request for `target`: each camera its own values, or the colours of `look_from`.
pub fn request(target: &Target, look_from: Option<String>) -> RecallRequest {
    let whole = match target {
        Target::All => RecallRequest {
            all: true,
            ..RecallRequest::default()
        },
        Target::Selected(ids) => RecallRequest {
            cameras: ids.clone(),
            ..RecallRequest::default()
        },
        Target::One(id) => RecallRequest {
            cameras: vec![id.clone()],
            ..RecallRequest::default()
        },
    };
    RecallRequest { look_from, ..whole }
}

/// The choice's first line: the preset as it was saved.
pub const LOOK_OWN: &str = "Každej jej vlastné hodnoty";

/// Whether the preset holds a look of camera `id`, not only neutral wheels.
fn has_look(p: &Preset, id: &str) -> bool {
    let color = p.cameras.get(id).and_then(|v| v.color);
    color.is_some_and(|c| c.is_look())
}

/// The cameras whose colours the preset can give to others.
pub fn look_sources(p: &Preset) -> Vec<String> {
    p.cameras
        .keys()
        .filter(|id| has_look(p, id))
        .cloned()
        .collect()
}

/// The choice's line for the look of the camera called `label`.
pub fn look_option(label: &str) -> String {
    format!("Iba farby z {label}")
}

/// The confirm button's request: camera `id`'s iris alone (the recall it confirms already wrote
/// its other values), confirmed although it is in PGM or the tally is not known.
pub fn confirm_request(id: &str) -> RecallRequest {
    RecallRequest {
        cameras: vec![id.to_string()],
        confirm_pgm: vec![id.to_string()],
        only_aperture: true,
        ..RecallRequest::default()
    }
}

/// The "onto the selected" button's text.
pub fn selected_button(n: usize) -> String {
    format!("Na vybrané ({n})")
}

/// The Slovak name of a value a preset holds (the panel rows' names, lower case in a sentence).
pub fn key_label(key: &str) -> &'static str {
    match key {
        "aperture" | "apertureNorm" | "apertureStep" => "clona",
        "iso" => "ISO",
        "shutter" => "uzávierka",
        "kelvin" => "biely bod",
        "tint" => "tint",
        COLOR_KEY => "farby",
        _ => "hodnota",
    }
}

/// The text of a refusal word the service answered (`{"error": ...}`), or of a save/recall that
/// never got an answer (`None`).
pub fn refusal_text(word: Option<&str>) -> &'static str {
    match word.and_then(PresetRefusal::from_text) {
        Some(PresetRefusal::InvalidName) => "Zadaj názov presetu (najviac 40 znakov).",
        Some(PresetRefusal::NotFound) => "Tento preset už neexistuje (zmazal ho iný panel).",
        Some(PresetRefusal::Full) => "Presetov je už 50: najprv jeden zmaž.",
        Some(PresetRefusal::NoValues) => "Žiadna kamera teraz nehlási hodnoty: nie je čo uložiť.",
        Some(PresetRefusal::NoTargets) => "Nie je vybraná žiadna kamera.",
        Some(PresetRefusal::NoLook) => "Preset nemá uložené farby tejto kamery.",
        Some(PresetRefusal::Malformed) => {
            "Server žiadosť neprijal (iná verzia panelu?), obnov stránku."
        }
        None if word == Some("write") => "Preset sa nepodarilo zapísať na server.",
        None => "Server neodpovedal, skús znova.",
    }
}

/// The note after a save: what was stored, and which cameras were left out (not reporting).
pub fn save_note(answer: &SaveAnswer) -> String {
    let n = answer.saved.cameras.len();
    let verb = if answer.overwritten {
        "Prepísaný"
    } else {
        "Uložený"
    };
    let mut text = format!(
        "{verb} preset „{}“: {}",
        answer.saved.name,
        cameras_count(n)
    );
    if !answer.missing.is_empty() {
        text.push_str(&format!(
            " · bez {} (nehlási hodnoty)",
            answer.missing.join(", ")
        ));
    }
    text
}

/// "1 kamera", "3 kamery", "5 kamier".
pub fn cameras_count(n: usize) -> String {
    match n {
        1 => "1 kamera".to_string(),
        2..=4 => format!("{n} kamery"),
        _ => format!("{n} kamier"),
    }
}

/// A preset's second line in the list: its cameras, and which of them have colours in it.
pub fn preset_cameras(p: &Preset) -> String {
    let line = |id: &String| {
        let look = if has_look(p, id) {
            "s farbami"
        } else {
            "bez farieb"
        };
        format!("{id} {look}")
    };
    p.cameras.keys().map(line).collect::<Vec<_>>().join(", ")
}

/// One camera's line of a recall, `label` = the camera's name on its card.
pub fn result_line(r: &RecallResult, label: &str) -> String {
    let left_out = |s: &[bkshading_proto::preset::SkippedKey]| {
        s.iter()
            .map(|k| match k.reason {
                KeySkip::Pgm => format!("{} — kamera je v PGM", key_label(&k.key)),
                KeySkip::TallyUnknown => format!(
                    "{} — tally nefunguje, nevie sa, či je kamera v PGM",
                    key_label(&k.key)
                ),
                KeySkip::NoGrid => format!("{} — kamera nehlási clony", key_label(&k.key)),
                KeySkip::NoCorrector => {
                    format!("{} — kamera ich teraz nehlási", key_label(&k.key))
                }
                KeySkip::Unknown => key_label(&k.key).to_string(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    match r.outcome {
        RecallOutcome::Applied => format!("{label}: nastavené"),
        RecallOutcome::Partial => {
            let mut parts = Vec::new();
            if !r.skipped.is_empty() {
                parts.push(format!("okrem: {}", left_out(&r.skipped)));
            }
            if let Some(a) = r.aperture_rounded {
                parts.push(format!(
                    "clona f/{:.1} namiesto uloženej f/{:.1} (kamera inú neponúka)",
                    a.written, a.stored
                ));
            }
            if !r.not_applied.is_empty() {
                let keys: Vec<&str> = r.not_applied.iter().map(|k| key_label(k)).collect();
                parts.push(format!("kamera neprijala: {}", keys.join(", ")));
            }
            if let Some(reason) = r.reason.as_deref() {
                // A confirmed iris that did not go (merge_results).
                let reason = NotAppliedReason::from_wire(reason);
                let reason = (reason != NotAppliedReason::Unknown).then_some(reason);
                parts.push(format!("clona sa nezapísala: {}", reason_text(reason)));
            }
            format!("{label}: nastavené {}", parts.join(" · "))
        }
        RecallOutcome::Skipped => {
            let why = match r.skip {
                Some(RecallSkip::NotInPreset) => {
                    "preset ju neobsahuje (pri uložení nehlásila hodnoty)".to_string()
                }
                Some(RecallSkip::Offline) => "kamera nie je pripojená".to_string(),
                Some(RecallSkip::UnknownCamera) => "kamera nie je v zozname".to_string(),
                Some(RecallSkip::NothingToWrite) => {
                    format!("nič na zmenu ({})", left_out(&r.skipped))
                }
                Some(RecallSkip::Unknown) | None => "nič sa nezapísalo".to_string(),
            };
            format!("{label}: vynechaná — {why}")
        }
        RecallOutcome::Failed => {
            let reason = r
                .reason
                .as_deref()
                .map(NotAppliedReason::from_wire)
                .filter(|w| *w != NotAppliedReason::Unknown);
            format!("{label}: nepodarilo sa — {}", reason_text(reason))
        }
        RecallOutcome::Unknown => format!("{label}: neznámy výsledok"),
    }
}

/// The confirm button of a camera whose iris was held back: in PGM, or the tally not known.
pub fn confirm_pgm_button(r: &RecallResult, label: &str) -> String {
    let tally_unknown = r.skipped.iter().any(|s| s.reason == KeySkip::TallyUnknown);
    if tally_unknown {
        format!("Zmeniť clonu aj na {label} (tally nefunguje)")
    } else {
        format!("Zmeniť clonu aj na {label} (je v PGM)")
    }
}

/// The recall's one-line summary for the header note.
pub fn recall_summary(preset: &str, results: &[RecallResult]) -> String {
    let count = |o: RecallOutcome| results.iter().filter(|r| r.outcome == o).count();
    let mut text = format!(
        "Preset „{preset}“: nastavené {}",
        count(RecallOutcome::Applied)
    );
    let partial = count(RecallOutcome::Partial);
    if partial > 0 {
        text.push_str(&format!(", čiastočne {partial}"));
    }
    let skipped = count(RecallOutcome::Skipped);
    if skipped > 0 {
        text.push_str(&format!(", vynechané {skipped}"));
    }
    let failed = count(RecallOutcome::Failed);
    if failed > 0 {
        text.push_str(&format!(", zlyhalo {failed}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::preset::{PresetValues, SkippedKey};

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn toggling_keeps_the_block_order() {
        let order = ids(&["cam6", "cam1", "cam4"]);
        let s = toggle(&[], "cam4", &order);
        let s = toggle(&s, "cam6", &order);
        assert_eq!(s, ids(&["cam6", "cam4"]));
        assert_eq!(toggle(&s, "cam6", &order), ids(&["cam4"]));
    }

    #[test]
    fn the_targets_become_the_request() {
        let r = request(&Target::Selected(ids(&["cam1", "cam4"])), None);
        assert_eq!((r.all, r.cameras), (false, ids(&["cam1", "cam4"])));
        let r = request(&Target::All, None);
        assert!(r.all && r.cameras.is_empty() && !r.only_aperture);
        let r = request(&Target::One("cam6".into()), Some("cam7".into()));
        assert_eq!(r.cameras, ids(&["cam6"]));
        assert!(r.confirm_pgm.is_empty());
        assert_eq!(r.look_from.as_deref(), Some("cam7"));
        let c = confirm_request("cam6");
        assert_eq!((c.cameras, c.confirm_pgm), (ids(&["cam6"]), ids(&["cam6"])));
        assert!(c.only_aperture && !c.all);
        assert_eq!(selected_button(2), "Na vybrané (2)");
    }

    #[test]
    fn every_result_has_a_slovak_line() {
        let pgm = vec![SkippedKey {
            key: "aperture".into(),
            reason: KeySkip::Pgm,
        }];
        assert_eq!(
            result_line(&RecallResult::written("cam1", vec![], vec![], None), "CAM1"),
            "CAM1: nastavené"
        );
        let line = result_line(
            &RecallResult::written("cam1", pgm.clone(), vec![], None),
            "CAM1",
        );
        assert_eq!(line, "CAM1: nastavené okrem: clona — kamera je v PGM");
        let line = result_line(
            &RecallResult::written(
                "cam1",
                vec![],
                vec!["iso".into(), "apertureNorm".into()],
                None,
            ),
            "CAM1",
        );
        assert_eq!(line, "CAM1: nastavené kamera neprijala: ISO, clona");
        assert_eq!(
            result_line(
                &RecallResult::skipped("cam3", RecallSkip::Offline, vec![]),
                "CAM3"
            ),
            "CAM3: vynechaná — kamera nie je pripojená"
        );
        assert!(result_line(
            &RecallResult::skipped("cam3", RecallSkip::NotInPreset, vec![]),
            "CAM3"
        )
        .contains("preset ju neobsahuje"));
        assert!(result_line(
            &RecallResult::skipped("cam3", RecallSkip::NothingToWrite, pgm),
            "CAM3"
        )
        .contains("clona — kamera je v PGM"));
        assert_eq!(
            result_line(
                &RecallResult::failed("cam2", vec![], "relay-unreachable".into()),
                "CAM2"
            ),
            "CAM2: nepodarilo sa — Relé kamery je nedostupné"
        );
        let no_color = SkippedKey {
            key: "color".into(),
            reason: KeySkip::NoCorrector,
        };
        assert_eq!(
            result_line(
                &RecallResult::written("cam1", vec![no_color], vec!["color".into()], None),
                "CAM1"
            ),
            "CAM1: nastavené okrem: farby — kamera ich teraz nehlási · kamera neprijala: farby"
        );
        let held = |reason| {
            RecallResult::written(
                "cam1",
                vec![SkippedKey {
                    key: "aperture".into(),
                    reason,
                }],
                vec![],
                None,
            )
        };
        assert_eq!(
            confirm_pgm_button(&held(KeySkip::Pgm), "CAM1"),
            "Zmeniť clonu aj na CAM1 (je v PGM)"
        );
        assert_eq!(
            confirm_pgm_button(&held(KeySkip::TallyUnknown), "CAM1"),
            "Zmeniť clonu aj na CAM1 (tally nefunguje)"
        );
        assert!(result_line(&held(KeySkip::TallyUnknown), "CAM1").contains("tally nefunguje"));
        let rounded = RecallResult::written(
            "cam1",
            vec![],
            vec![],
            Some(bkshading_proto::preset::ApertureRounded {
                stored: 3.3,
                written: 3.2,
            }),
        );
        assert_eq!(
            result_line(&rounded, "CAM1"),
            "CAM1: nastavené clona f/3.2 namiesto uloženej f/3.3 (kamera inú neponúka)"
        );
        let unknown: RecallResult =
            serde_json::from_str(r#"{"id":"cam1","outcome":"later"}"#).unwrap();
        assert_eq!(result_line(&unknown, "CAM1"), "CAM1: neznámy výsledok");
        let mut gone = held(KeySkip::Pgm);
        gone.reason = Some("camera-offline".into());
        assert_eq!(
            result_line(&gone, "CAM1"),
            "CAM1: nastavené okrem: clona — kamera je v PGM · clona sa nezapísala: Kamera je offline, nič sa nezapísalo"
        );
    }

    #[test]
    fn the_save_note_names_the_left_out_cameras() {
        let answer = SaveAnswer {
            saved: Preset {
                name: "Kázeň".into(),
                saved_at_ms: 0,
                cameras: [("cam1".to_string(), PresetValues::default())].into(),
            },
            overwritten: false,
            missing: ids(&["cam4"]),
        };
        assert_eq!(
            save_note(&answer),
            "Uložený preset „Kázeň“: 1 kamera · bez cam4 (nehlási hodnoty)"
        );
        assert_eq!(cameras_count(3), "3 kamery");
        assert_eq!(cameras_count(7), "7 kamier");
    }

    #[test]
    fn refusals_and_the_summary_read_in_slovak() {
        assert!(refusal_text(Some("full")).contains("50"));
        assert!(refusal_text(Some("write")).contains("zapísať"));
        assert!(refusal_text(None).contains("neodpovedal"));
        let r = [
            RecallResult::written("cam1", vec![], vec![], None),
            RecallResult::skipped("cam2", RecallSkip::Offline, vec![]),
        ];
        assert_eq!(
            recall_summary("A", &r),
            "Preset „A“: nastavené 1, vynechané 1"
        );
    }

    #[test]
    fn a_preset_says_which_camera_has_colours() {
        use bkshading_proto::color::ColorSet;
        let with = |color| PresetValues {
            iso: Some(400),
            color,
            ..PresetValues::default()
        };
        let fine = ColorSet {
            saturation: Some(1.002),
            ..ColorSet::neutral()
        };
        let p = Preset {
            name: "ai farby".into(),
            saved_at_ms: 0,
            cameras: [
                ("cam1".to_string(), with(None)),
                ("cam6".to_string(), with(Some(ColorSet::neutral()))),
                ("cam7".to_string(), with(Some(fine))),
            ]
            .into(),
        };
        assert_eq!(
            preset_cameras(&p),
            "cam1 bez farieb, cam6 bez farieb, cam7 s farbami"
        );
        assert_eq!(look_sources(&p), ids(&["cam7"]));
        assert_eq!(look_option("Cam 7"), "Iba farby z Cam 7");
    }

    #[test]
    fn no_text_names_the_web_media_manager() {
        for w in [
            "invalid-name",
            "not-found",
            "full",
            "no-values",
            "no-targets",
            "no-look",
            "write",
        ] {
            assert!(!refusal_text(Some(w)).contains("Web media"));
        }
    }
}
