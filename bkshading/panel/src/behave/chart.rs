//! Matching the cameras with the colour chart (shading#86), pure: what to do next, in Slovak for
//! somebody who has never held one; how alike two cameras are, in words; the questions.

use bkshading_proto::chart::{ChartAdvice, ChartError, ChartReport, ChartRole, ChartStatus};
use bkshading_proto::grade::GradeRefusal;

use super::grade::change_lines;

pub const OPEN_TEXT: &str = "Zladiť…";
pub const OPEN_TITLE: &str = "Zladiť kamery medzi sebou pomocou tabuľky farieb";
pub const TITLE: &str = "Zladenie kamier";
pub const READ_TEXT: &str = "Odmerať";
pub const APPLY_TEXT: &str = "Použiť";
pub const UNDO_TEXT: &str = "Vrátiť späť";
pub const REFERENCE_TEXT: &str = "Použiť ako vzor";
pub const FORGET_TEXT: &str = "Zrušiť zladenie";
pub const FORGET_TITLE: &str =
    "Automatika zabudne, čo táto kamera potrebuje navyše. Kameru nemení.";
pub const FORGET_REFERENCE_TEXT: &str = "Zrušiť vzor";
pub const FORGET_REFERENCE_TITLE: &str = "Zabudne vzor aj zladenie všetkých kamier. Kamery nemení.";
pub const CLEAR_TEXT: &str = "Zmazať body";
pub const POINT_TEXT: &str = "Ťukni do obrazu na stred štyroch rohových políčok tabuľky.";
pub const PICTURE_ALT: &str = "Obraz kamery z posledného merania";
pub const PATCHES_NOTE: &str = "V každom políčku: vľavo táto kamera, vpravo vzor.";
pub const PATCHES_OWN: &str = "Farby tabuľky, ako ich vidí táto kamera.";
pub const PATCHES_SAMPLE: &str = "Takto vyzerá tabuľka farieb.";

/// How often the open sheet asks.
pub const ASK_MS: u64 = 1_000;

/// Where to hold it. The same for every camera: another light would be measured as another camera.
const HOLD: &str = "Drž tabuľku tam, kde stojí rečník, celú v obraze a čelom ku kamere.";

/// Whether four corners would help: then the panel lets a person tap them.
pub fn pointing(status: ChartStatus) -> bool {
    use ChartStatus as S;
    matches!(status, S::NotFound | S::NotAChart | S::Several)
}

/// Whether the last "apply" of a match came after the last reading.
fn just_applied(r: &ChartReport) -> bool {
    let read = r.taken_ms.unwrap_or(u64::MAX);
    r.matched.as_ref().is_some_and(|m| m.saved_ms >= read)
}

/// Whether the reading on the screen is the stored reference.
fn is_stored(r: &ChartReport) -> bool {
    r.role == ChartRole::Reference
        && r.taken_ms.is_some()
        && r.reference.as_ref().map(|x| x.taken_ms) == r.taken_ms
}

/// Up to here two pictures are called alike.
const ALIKE: f64 = 3.0;

/// How alike the picture is to the reference's.
pub fn likeness(e: &ChartError) -> &'static str {
    match e.mean {
        m if m <= 1.5 => "takmer rovnaké",
        m if m <= ALIKE => "veľmi podobné",
        m if m <= 6.0 => "trochu iné",
        _ => "zreteľne iné",
    }
}

/// What is the case, one line. `reference` = the reference camera's name.
pub fn headline(r: &ChartReport, reference: &str) -> String {
    use ChartStatus as S;
    match r.status {
        S::Idle if r.role == ChartRole::Reference => "Táto kamera je vzor.".into(),
        S::Idle if r.role == ChartRole::Other => format!("Zladím ju podľa {reference}."),
        S::Idle => "Ukáž kamere tabuľku farieb.".into(),
        S::Reading if r.taken == 0 => "Čakám na čistý obraz…".into(),
        S::Reading => format!("Meriam… {} z {}", r.taken, r.needed),
        S::Read if r.role == ChartRole::Other => match &r.error {
            _ if r.reference_moved => format!("{reference} má teraz iné nastavenie."),
            Some(e) if e.mean <= ALIKE => format!("Farby sú {} ako na {reference}.", likeness(e)),
            Some(e) => format!("Farby sú {} než na {reference}.", likeness(e)),
            None => "Tabuľku som odmeral.".into(),
        },
        S::Read if is_stored(r) => "Hotovo, táto kamera je vzor.".into(),
        S::Read if r.proposal.is_empty() => "Šedé políčka sú naozaj šedé.".into(),
        S::Read => "Šedé políčka nie sú celkom šedé.".into(),
        S::Changed if just_applied(r) => "Zapísané.".into(),
        S::Changed => "Kamera má iné nastavenie než pri meraní.".into(),
        S::NoPicture => "Kamera nedáva obraz.".into(),
        S::NotFound => "Tabuľku v obraze nevidím.".into(),
        S::NotAChart => "Na tomto mieste tabuľka nie je.".into(),
        S::Several => "Vidím viac tabuliek naraz.".into(),
        S::TooSmall => "Tabuľka je príliš malá.".into(),
        S::Tilted => "Tabuľka je natočená.".into(),
        S::Overexposed => "Tabuľka je presvetlená.".into(),
        S::TooDark => "Tabuľka je príliš tmavá.".into(),
        S::UnevenLight => "Svetlo na tabuľke nie je rovnaké.".into(),
        S::Covered => "Niečo zakrýva políčka.".into(),
        S::Moving => "Tabuľka sa hýbe.".into(),
        S::Unknown => "Panel je starší ako služba.".into(),
    }
}

/// What to do next.
pub fn next_step(r: &ChartReport, reference: &str) -> String {
    use ChartStatus as S;
    match r.status {
        S::Idle if r.role == ChartRole::Reference => {
            "Na ďalšej kamere otvor SYS a „Zladiť…“. Vzor meraj znova, keď sa zmení svetlo alebo jeho \
             nastavenie."
                .into()
        }
        S::Idle if r.role == ChartRole::Other => {
            format!("{HOLD} Na tom istom mieste ako pri {reference}. Potom stlač „{READ_TEXT}“.")
        }
        S::Idle => {
            format!("Začni kamerou, ktorej farby sa ti páčia. {HOLD} Potom stlač „{READ_TEXT}“.")
        }
        S::Reading => "Drž tabuľku pokojne, potrvá to pár sekúnd.".into(),
        S::Read if r.role == ChartRole::Other && r.reference_moved => format!(
            "Najprv odmeraj {reference} znova a zvoľ ju za vzor. Ak na nej bežia automatické \
             farby, vypni ich."
        ),
        S::Read if r.role == ChartRole::Other => other_step(r, reference),
        S::Read if is_stored(r) => {
            "Teraz na ďalšej kamere otvor SYS a „Zladiť…“. Tabuľku drž na tom istom mieste.".into()
        }
        S::Read if r.proposal.is_empty() => {
            format!("Stlač „{REFERENCE_TEXT}“ a ostatné kamery sa zladia podľa tejto.")
        }
        S::Read => format!(
            "„{APPLY_TEXT}“ vyrovná bielu, potom odmeraj znova. Ak sa ti farby páčia, ako sú, \
             stlač „{REFERENCE_TEXT}“."
        ),
        S::Changed if just_applied(r) => {
            format!("Nechaj tabuľku na mieste a stlač „{READ_TEXT}“: uvidíš, či farby sedia.")
        }
        S::Changed => format!("Nechaj tabuľku na mieste a stlač „{READ_TEXT}“."),
        S::NoPicture => format!("Skontroluj náhľad kamery a stlač „{READ_TEXT}“ znova."),
        S::NotFound | S::NotAChart => format!(
            "{POINT_TEXT} Alebo podrž tabuľku bližšie, čelom ku kamere, a stlač „{READ_TEXT}“."
        ),
        S::Several => format!(
            "{POINT_TEXT} Alebo vypni obrazovku, ktorá tabuľku ukazuje, a stlač „{READ_TEXT}“."
        ),
        S::TooSmall => format!("Priblíž zoom alebo podrž tabuľku bližšie a stlač „{READ_TEXT}“."),
        S::Tilted => format!("Natoč ju čelom ku kamere a stlač „{READ_TEXT}“."),
        S::Overexposed => {
            format!("Privri clonu (väčšie číslo f) alebo uber ISO a stlač „{READ_TEXT}“.")
        }
        S::TooDark => {
            format!("Otvor clonu (menšie číslo f) alebo pridaj ISO a stlač „{READ_TEXT}“.")
        }
        S::UnevenLight => format!(
            "Jedna strana je svetlejšia. Posuň tabuľku, aby na ňu nepadal tieň, a stlač \
             „{READ_TEXT}“."
        ),
        S::Covered => {
            format!(
                "Drž ju za okraj, prsty ani odlesk nesmú byť na políčkach. Potom „{READ_TEXT}“."
            )
        }
        S::Moving => format!("Podrž ju pokojne a stlač „{READ_TEXT}“ znova."),
        S::Unknown => "Obnov stránku.".into(),
    }
}

fn other_step(r: &ChartReport, reference: &str) -> String {
    let after = r.expected.as_ref().map(likeness).unwrap_or_default();
    match (r.proposal.is_empty(), r.fits, r.keeps) {
        (false, ..) => {
            format!("„{APPLY_TEXT}“ upraví túto kameru, farby potom majú byť {after}. Zapíše:")
        }
        (true, true, false) => "Hotovo, netreba nič meniť. Pokračuj ďalšou kamerou.".into(),
        (true, true, true) => {
            format!("Netreba nič meniť. „{APPLY_TEXT}“ si zapamätá, že kamera sedí s {reference}.")
        }
        _ => {
            "Bližšie sa farbami nedostanem. Skontroluj, či majú kamery rovnaké svetlo a LUT.".into()
        }
    }
}

/// The changes a press of "apply" writes, as lines.
pub fn proposal_lines(r: &ChartReport) -> Vec<String> {
    let lines = change_lines(&r.proposal);
    // The grader's words speak of a face, there is none here.
    let word = |l: String| {
        l.replacen("Farba pleti:", "Biela:", 1)
            .replacen("Jas tváre:", "Jas:", 1)
            .replacen("Vzhľad:", "Farby:", 1)
    };
    lines.into_iter().map(word).collect()
}

/// What else a person should know; the most important thing only.
pub fn note(r: &ChartReport) -> String {
    let read = r.status == ChartStatus::Read;
    if r.automatic {
        return "Bežia tu automatické farby a menia kameru aj počas merania. Najprv ich vypni v \
                okne „Pleť“."
            .into();
    }
    match r.advice {
        Some(ChartAdvice::MoreLight) if read => {
            return "Je tmavšia než vzor: otvor clonu (menšie číslo f) a odmeraj znova, clonu \
                    nemením."
                .into()
        }
        Some(ChartAdvice::LessLight) if read => {
            return "Je svetlejšia než vzor: privri clonu (väčšie číslo f) a odmeraj znova, clonu \
                    nemením."
                .into()
        }
        _ => {}
    }
    if read && r.limited {
        "Rozdiel je priveľký, vyrovnám len časť. Skontroluj, či majú kamery rovnaké svetlo a LUT."
            .into()
    } else if read && !r.ignored.is_empty() {
        "Zakryté alebo presvetlené políčka som vynechal.".into()
    } else if r.corrector == Some(false) && r.role == ChartRole::Other {
        "Kamera nenahráva Blackmagic RAW: zladím len Kelvin a tint.".into()
    } else {
        String::new()
    }
}

/// The line under it: whose the reference is and when, and since when this camera is matched.
pub fn state_text(r: &ChartReport, reference: &str, taken: &str, matched: Option<&str>) -> String {
    if r.reference.is_none() {
        return "Vzor zatiaľ nie je.".into();
    }
    let own = match (r.role, matched) {
        (ChartRole::Reference, _) => String::new(),
        (_, Some(when)) => format!(" Táto kamera je zladená {when}."),
        (_, None) => " Táto kamera zladená nie je.".into(),
    };
    format!("Vzor: {reference}, {taken}.{own}")
}

/// The question before another camera becomes the reference; `None` = nothing gets lost.
pub fn reference_question(r: &ChartReport, reference: &str) -> Option<String> {
    (r.role == ChartRole::Other).then(|| {
        format!("Vzor je {reference}. Po zmene treba ostatné kamery zladiť znova. Zmeniť?")
    })
}

/// The question before the match is forgotten; `None` = only this camera's own.
pub fn forget_question(r: &ChartReport) -> Option<String> {
    (r.role == ChartRole::Reference)
        .then(|| "Zrušiť vzor? Všetky kamery potom treba zladiť znova.".into())
}

/// What confirms the question about `press`.
pub fn yes_text(press: &str) -> &'static str {
    match press {
        "reference" => "Áno, zmeniť",
        "forget" => "Áno, zrušiť",
        _ => super::grade::CONFIRM_TEXT,
    }
}

/// Why a press did nothing.
pub fn refusal_text(why: GradeRefusal) -> &'static str {
    match why {
        GradeRefusal::NothingToDo => "Kamera sa medzitým zmenila, odmeraj znova.",
        GradeRefusal::NotWritten => "Kamera neodpovedá alebo zmenu neprijala.",
        why => super::grade::refusal_text(why),
    }
}

/// The chart's edge around the middles of its corner patches (in the report's order), in percent.
pub fn outline(c: &[[f64; 2]; 4]) -> [[f64; 2]; 4] {
    // Half a patch and a bit of the frame, of the 5 and 3 steps between the middles.
    let (out_x, out_y) = (0.65 / 5.0, 0.65 / 3.0);
    // The neighbour along the row and the one along the column.
    [(0, 1, 3), (1, 0, 2), (2, 3, 1), (3, 2, 0)].map(|(at, row, column)| {
        std::array::from_fn(|i| {
            let out = out_x * (c[at][i] - c[row][i]) + out_y * (c[at][i] - c[column][i]);
            (c[at][i] + out) * 100.0
        })
    })
}

/// A patch's colour for the page.
pub fn css(rgb: &[f64; 3]) -> String {
    let [r, g, b] = rgb.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("rgb({r} {g} {b})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkshading_proto::chart::{ChartMatch, ChartReference};
    use bkshading_proto::grade::GradeChange;

    const ALL: [ChartStatus; 16] = {
        use ChartStatus as S;
        [
            S::Idle,
            S::Reading,
            S::Read,
            S::Changed,
            S::NoPicture,
            S::NotFound,
            S::NotAChart,
            S::Several,
            S::TooSmall,
            S::Tilted,
            S::Overexposed,
            S::TooDark,
            S::UnevenLight,
            S::Covered,
            S::Moving,
            S::Unknown,
        ]
    };

    fn error(mean: f64) -> ChartError {
        ChartError { mean, worst: 9.0 }
    }

    fn other(status: ChartStatus) -> ChartReport {
        ChartReport {
            status,
            role: ChartRole::Other,
            reference: Some(ChartReference {
                camera: "cam1".into(),
                taken_ms: 5,
            }),
            taken_ms: Some(10),
            ..ChartReport::default()
        }
    }

    fn change(key: &str) -> GradeChange {
        GradeChange {
            key: key.into(),
            from: 4500.0,
            to: 4800.0,
        }
    }

    #[test]
    fn every_state_says_what_to_do_next() {
        for role in [ChartRole::First, ChartRole::Reference, ChartRole::Other] {
            let said: Vec<String> = ALL
                .iter()
                .map(|s| {
                    let r = ChartReport { role, ..other(*s) };
                    assert!(!next_step(&r, "Cam 1").is_empty(), "{s:?}");
                    headline(&r, "Cam 1")
                })
                .collect();
            for (i, line) in said.iter().enumerate() {
                assert!(!line.is_empty() && !said[..i].contains(line), "{line}");
            }
        }
    }

    #[test]
    fn a_problem_ends_in_measuring_again_and_corners_help_only_when_nothing_was_found() {
        use ChartStatus as S;
        for s in [
            S::NoPicture,
            S::NotFound,
            S::Several,
            S::TooSmall,
            S::Tilted,
            S::Overexposed,
            S::TooDark,
            S::UnevenLight,
            S::Covered,
            S::Moving,
        ] {
            assert!(next_step(&other(s), "Cam 1").contains("„Odmerať“"), "{s:?}");
        }
        let points: Vec<_> = ALL.into_iter().filter(|s| pointing(*s)).collect();
        assert_eq!(points, [S::NotFound, S::NotAChart, S::Several]);
        assert!(next_step(&other(S::Several), "").contains("štyroch"));
    }

    #[test]
    fn the_other_camera_goes_from_a_proposal_to_done() {
        let mut r = other(ChartStatus::Read);
        r.error = Some(error(7.0));
        r.expected = Some(error(1.2));
        r.proposal = vec![change("kelvin"), change("gamma.luma"), change("gain.red")];
        assert_eq!(headline(&r, "Cam 1"), "Farby sú zreteľne iné než na Cam 1.");
        assert!(next_step(&r, "Cam 1").contains("takmer rovnaké"));
        let lines = proposal_lines(&r).join("\n");
        assert!(lines.contains("Biela: Kelvin 4500 → 4800"), "{lines}");
        assert!(!lines.contains("tvár") && !lines.contains("pleti") && !lines.contains("Vzhľad"));
        // Written: the reading is older than the match.
        r.status = ChartStatus::Changed;
        assert_eq!(
            headline(&r, "Cam 1"),
            "Kamera má iné nastavenie než pri meraní."
        );
        r.matched = Some(ChartMatch {
            reference: "cam1".into(),
            saved_ms: 11,
            expected: error(1.2),
        });
        assert_eq!(headline(&r, "Cam 1"), "Zapísané.");
        // Read again.
        r.status = ChartStatus::Read;
        r.proposal.clear();
        r.fits = true;
        r.error = Some(error(1.0));
        assert_eq!(
            headline(&r, "Cam 1"),
            "Farby sú takmer rovnaké ako na Cam 1."
        );
        assert!(next_step(&r, "Cam 1").starts_with("Hotovo"));
        // The stored match says something else, or there is none: it can be renewed.
        r.keeps = true;
        assert!(next_step(&r, "Cam 1").contains("zapamätá"));
        (r.fits, r.keeps) = (false, false);
        assert!(next_step(&r, "Cam 1").contains("LUT"));
        r.reference_moved = true;
        assert!(next_step(&r, "Cam 1").contains("odmeraj Cam 1 znova"));
    }

    #[test]
    fn the_first_camera_becomes_the_reference() {
        let mut r = ChartReport {
            status: ChartStatus::Read,
            taken_ms: Some(10),
            proposal: vec![change("kelvin")],
            ..ChartReport::default()
        };
        assert!(next_step(&r, "").contains("vyrovná bielu"));
        assert_eq!(reference_question(&r, ""), None);
        assert_eq!(state_text(&r, "", "", None), "Vzor zatiaľ nie je.");
        r.proposal.clear();
        assert!(next_step(&r, "").contains("„Použiť ako vzor“"));
        r.role = ChartRole::Reference;
        r.reference = Some(ChartReference {
            camera: "cam1".into(),
            taken_ms: 10,
        });
        assert!(next_step(&r, "Cam 1").contains("na ďalšej kamere"));
        assert_eq!(reference_question(&r, "Cam 1"), None);
        assert!(forget_question(&r).unwrap().contains("Všetky kamery"));
        assert_eq!(yes_text("forget"), "Áno, zrušiť");
        assert_eq!(
            state_text(&r, "Cam 1", "29.12. 18:30", None),
            "Vzor: Cam 1, 29.12. 18:30."
        );
        let r = other(ChartStatus::Read);
        assert!(reference_question(&r, "Cam 1").unwrap().contains("znova"));
        assert_eq!(forget_question(&r), None);
        assert!(state_text(&r, "Cam 1", "x", None).contains("zladená nie je"));
        assert!(state_text(&r, "Cam 1", "x", Some("y")).ends_with("je zladená y."));
    }

    #[test]
    fn the_note_names_what_only_a_person_can_do() {
        let mut r = other(ChartStatus::Read);
        assert_eq!(note(&r), "");
        r.corrector = Some(false);
        assert!(note(&r).contains("RAW"));
        r.ignored = vec![18];
        assert!(note(&r).contains("vynechal"));
        r.limited = true;
        assert!(note(&r).contains("priveľký"));
        r.advice = Some(ChartAdvice::MoreLight);
        assert!(note(&r).contains("menšie číslo f"));
        r.advice = Some(ChartAdvice::LessLight);
        assert!(note(&r).contains("väčšie číslo f"));
        r.automatic = true;
        assert!(note(&r).contains("Pleť"));
    }

    #[test]
    fn the_outline_goes_around_the_chart() {
        let at = outline(&[[0.2, 0.2], [0.7, 0.2], [0.7, 0.5], [0.2, 0.5]]);
        let round = at.map(|p| p.map(|v| (v * 10.0).round() / 10.0));
        assert_eq!(
            round,
            [[13.5, 13.5], [76.5, 13.5], [76.5, 56.5], [13.5, 56.5]]
        );
    }

    #[test]
    fn colours_and_words() {
        assert_eq!(css(&[0.0, 0.5, 1.2]), "rgb(0 128 255)");
        let words: Vec<_> = [1.0, 2.0, 5.0, 9.0].map(|m| likeness(&error(m))).into();
        assert_eq!(
            words,
            [
                "takmer rovnaké",
                "veľmi podobné",
                "trochu iné",
                "zreteľne iné"
            ]
        );
        assert!(refusal_text(GradeRefusal::NothingToDo).contains("odmeraj znova"));
        assert!(refusal_text(GradeRefusal::NoPreview).contains("náhľad"));
    }
}
