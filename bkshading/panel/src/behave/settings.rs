//! The settings sheet (shading#98), pure: which shutters it offers and every Slovak text. The value
//! is the venue's and lives in the service; the panel only asks for a change.

use bkshading_proto::settings::{VenueSettings, MALFORMED};

/// The usual shutters, as denominators.
const USUAL: [i64; 4] = [50, 60, 100, 120];

/// What the setting does.
pub const SHUTTER_HINT: &str = "Kamera s inou uzávierkou svieti na karte načerveno.";

/// The buttons in their order, `None` = do not check. A value in force that is not a usual one gets
/// its own button, so the sheet never shows a venue without one pressed.
pub fn choices(now: Option<i64>) -> Vec<Option<i64>> {
    let mut values = USUAL.to_vec();
    if let Some(v) = now.filter(|v| !USUAL.contains(v)) {
        values.push(v);
        values.sort_unstable();
    }
    values.into_iter().map(Some).chain([None]).collect()
}

/// A button's text.
pub fn label(choice: Option<i64>) -> String {
    choice.map_or_else(|| "Nestrážiť".to_string(), |v| format!("1/{v}"))
}

/// The line under the buttons after a save.
pub fn saved_note(choice: Option<i64>) -> String {
    match choice {
        Some(v) => format!("Uložené: kamery majú mať uzávierku 1/{v}."),
        None => "Uložené: uzávierka sa nestráži.".to_string(),
    }
}

/// Why nothing was changed: the service's word, `None` = no answer.
pub fn refusal_text(word: Option<&str>) -> &'static str {
    match word {
        Some("write") => "Neuložené: služba nevie zapísať súbor. Platí pôvodná hodnota.",
        Some(MALFORMED | "too-large") => {
            "Neuložené: služba túto hodnotu neprijala. Platí pôvodná hodnota."
        }
        Some(_) => "Neuložené: služba zmenu odmietla. Platí pôvodná hodnota.",
        None => "Služba neodpovedala, skús to znova.",
    }
}

/// The line about the cameras the choice does not reach; `names` = their labels.
pub fn own_cameras_line(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| {
        format!(
            "Neplatí pre kamery s vlastnou uzávierkou: {}.",
            names.join(", ")
        )
    })
}

/// What the answer to a press or a read means: the settings now, or the refusal's word (`None` =
/// not an answer of this service).
pub fn read_answer(text: &str) -> Result<VenueSettings, Option<String>> {
    serde_json::from_str::<VenueSettings>(text).map_err(|_| {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .and_then(|v| v.get("error")?.as_str().map(str::to_string))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_outside_the_usual_ones_gets_its_own_button_in_order() {
        let labels = |now| choices(now).into_iter().map(label).collect::<Vec<_>>();
        let usual = ["1/50", "1/60", "1/100", "1/120", "Nestrážiť"];
        assert_eq!(labels(Some(60)), usual);
        assert_eq!(labels(None), usual);
        assert_eq!(
            labels(Some(96)),
            ["1/50", "1/60", "1/96", "1/100", "1/120", "Nestrážiť"]
        );
    }

    #[test]
    fn the_notes_say_what_holds_now() {
        assert_eq!(
            saved_note(Some(60)),
            "Uložené: kamery majú mať uzávierku 1/60."
        );
        assert_eq!(saved_note(None), "Uložené: uzávierka sa nestráži.");
        for word in ["write", MALFORMED, "too-large", "later"] {
            assert!(refusal_text(Some(word)).contains("Platí pôvodná hodnota"));
        }
        // Without an answer nobody knows whether it was stored.
        assert!(!refusal_text(None).contains("Platí"));
        assert_eq!(own_cameras_line(&[]), None);
        assert_eq!(
            own_cameras_line(&["CAM6".into(), "CAM7".into()]).unwrap(),
            "Neplatí pre kamery s vlastnou uzávierkou: CAM6, CAM7."
        );
    }

    #[test]
    fn an_answer_is_the_settings_or_the_refusal() {
        let taken = r#"{"expectedShutter":60,"source":"panel","ownCameras":[],"caller":"x","previous":100}"#;
        assert_eq!(read_answer(taken).unwrap().expected_shutter, Some(60));
        assert_eq!(
            read_answer(r#"{"error":"write"}"#),
            Err(Some("write".into()))
        );
        assert_eq!(read_answer("<html>"), Err(None));
    }
}
