//! The automatic grader (shading#90), pure: what it does and why it waits, in Slovak for somebody
//! who does not grade; the changes as sentences; the words of a refused press.

use bkshading_proto::grade::{
    GradeAdvice, GradeBadge, GradeChange, GradeEvent, GradeLogLine, GradeMode, GradeRefusal,
    GradeReport, GradeStatus, ReassessState, RideState, FILM_WARM, LIVE, NATURAL,
};

use super::steppers::tint_text;

pub const MODES: [(GradeMode, &str, &str); 3] = [
    (GradeMode::Off, "off", "Vypnuté"),
    (GradeMode::Propose, "propose", "Návrh"),
    (GradeMode::Auto, "auto", "Automaticky"),
];
pub const MODE_LABEL: &str = "Automatické farby";
/// The exposure ride (shading#130).
pub const RIDE_TEXT: &str = "Jas tváre";
pub const RIDE_TITLE: &str =
    "Plynulo dolaďuje jas, keď človek prejde zo svetla do tieňa, aj počas \
                              vysielania. Farby pritom nemení.";
pub const SUGGEST_TEXT: &str = "Navrhni farby";
pub const APPLY_TEXT: &str = "Použiť";
pub const UNDO_TEXT: &str = "Vrátiť späť";
pub const STOP_TEXT: &str = "Zastaviť a vrátiť vzhľad";
pub const CONFIRM_TEXT: &str = "Áno, zapísať";
pub const CANCEL_TEXT: &str = "Nie";
pub const SAVE_TEXT: &str = "Uložiť vzhľad";
pub const SAVE_TITLE: &str = "Uloží, ako teraz vyzerá obraz tejto kamery, pod zadaným názvom";
pub const DELETE_TEXT: &str = "Zmazať vzhľad";
pub const DELETE_TITLE: &str = "Zmaže vlastný vzhľad; táto kamera prejde na Filmový teplý";
pub const NAME_HINT: &str = "Názov nového vzhľadu";
pub const EMPTY_LOG: &str = "Zatiaľ nič nezmenil.";

pub const REASSESS_TEXT: &str = "Prehodnotiť farby";
pub const REASSESS_TITLE: &str =
    "Odmeria všetky kamery na automatike a po malých krokoch ich zladí. \
                                  Trvá to najviac minútu, potom farby znova zamkne.";
pub const REASSESS_UNDO_TEXT: &str = "Vrátiť farby späť";

/// The switch for the same by itself after a change of scene (shading#136).
pub const SCENE_LOOK_TEXT: &str = "Po zmene scény raz doladiť farby";
pub const SCENE_LOOK_HINT: &str =
    "Keď sa počas vysielania začnú chvály alebo začne niekto hovoriť, automatika počká na \
                                   tvár v bielom svetle, najviac minútu dolaďuje farby a znova \
                                   ich zamkne. Tlačidlo Vrátiť farby späť to vráti.";

/// Beside the button: where the new look at the colours is, or how the last one ended.
pub fn reassess_text(state: ReassessState) -> &'static str {
    use ReassessState as S;
    match state {
        S::Idle => "Farby sú počas vysielania zamknuté.",
        S::Measuring => "Meriam všetky kamery…",
        S::Moving => "Dolaďujem farby po malých krokoch…",
        S::Done => "Farby sú zladené a znova zamknuté.",
        S::Timeout => "Minúta uplynula, farby sú znova zamknuté.",
        S::ColouredLight => "Na tvár svieti farebné svetlo, farby ďalej nemením.",
        S::NoFace => "Nevidím dobre žiadnu tvár, nič som nezmenil.",
        S::Undone => "Farby sú vrátené späť.",
        S::NotUndone => "Niektorá kamera zmenu neprijala, skús to znova.",
        S::Unknown => "Panel je starší ako služba, obnov stránku.",
    }
}

/// Why a press on them did nothing.
pub fn reassess_refusal(why: GradeRefusal) -> &'static str {
    match why {
        GradeRefusal::NothingToDo => "Teraz nie je čo zmeniť ani vrátiť.",
        GradeRefusal::NotWritten => reassess_text(ReassessState::NotUndone),
        other => refusal_text(other),
    }
}

/// How often the cards ask which cameras are graded.
pub const BADGES_MS: u64 = 2_000;

/// A look's name on the screen; the built-in ones have Slovak names.
pub fn look_text(name: &str) -> String {
    match name {
        NATURAL => "Prirodzený".into(),
        FILM_WARM => "Filmový teplý".into(),
        LIVE => "Živý prenos".into(),
        own => own.into(),
    }
}

/// The card's button: its word, a class for its colour, and the tooltip.
pub fn badge_text(badge: Option<&GradeBadge>) -> (&'static str, &'static str, String) {
    let Some(b) = badge.filter(|b| b.mode != GradeMode::Off) else {
        return (
            super::skin::OPEN_TEXT,
            "",
            super::skin::OPEN_TITLE.to_string(),
        );
    };
    let title = format!("{MODE_LABEL}: {}", headline(b.mode, b.status));
    let word = if b.mode == GradeMode::Auto {
        "Auto"
    } else {
        "Návrh"
    };
    (word, "runs", title)
}

/// What it does now, one line.
pub fn headline(mode: GradeMode, status: GradeStatus) -> &'static str {
    use GradeStatus as S;
    match status {
        S::Off => "Vypnuté.",
        S::InLook => "Obraz sedí so vzhľadom.",
        S::Correcting => "Dolaďujem obraz…",
        S::Ready => "Návrh urobím, keď si ho vypýtaš.",
        S::Proposal => "Mám návrh.",
        S::AtLimit => "Ďalej už farby nemením.",
        S::NotHelping => "Úpravy nepomáhajú, prestal som.",
        S::Locked => "Farby sú zamknuté.",
        S::Measuring => "Meriam obraz…",
        S::Changing => "Čakám: zmenilo sa svetlo alebo človek.",
        S::NoPicture => "Čakám: kamera nedáva obraz.",
        S::NoFace => "Čakám: v obraze nevidím tvár.",
        S::FaceTooSmall => "Čakám: tvár je príliš malá.",
        S::TooDark => "Čakám: tvár je príliš tmavá.",
        S::Overexposed => "Čakám: tvár je presvetlená.",
        S::ColouredLight => "Čakám: na tvár svieti farebné svetlo.",
        S::CameraOffline => "Čakám: kamera neodpovedá.",
        S::NoWhiteBalance => "Čakám: kamera nehlási Kelvin a tint.",
        S::WriteFailed if mode == GradeMode::Auto => "Kamera zmenu neprijala, o minútu to skúsim.",
        S::WriteFailed => "Kamera zmenu neprijala.",
        S::ServiceOff => "Stojím: shading je vypnutý.",
        S::NoLook => "Zvolený vzhľad už neexistuje.",
        S::Failed => "Meranie nefunguje.",
        S::Unknown => "Panel je starší ako služba.",
    }
}

/// Why, and what happens next.
pub fn explanation(report: &GradeReport) -> String {
    use GradeStatus as S;
    let auto = report.mode == GradeMode::Auto;
    match report.status {
        S::Off => String::new(),
        S::InLook if auto => {
            "Strážim ho ďalej. Keď sa svetlo zmení, doladím ho, ale nie počas vysielania.".into()
        }
        S::InLook => "Netreba nič meniť.".into(),
        S::Correcting => "Idem po malých krokoch.".into(),
        S::Ready => format!("„{SUGGEST_TEXT}“ odmeria tvár raz. Návrh sa potom sám nemení."),
        S::Proposal => format!("„{APPLY_TEXT}“ zapíše do kamery:"),
        S::AtLimit => "Svetlo je priďaleko od vzhľadu. Skontroluj svetlo na tvári.".into(),
        S::NotHelping => "Kamera reaguje inak, než čakám. Skúsim to znova, keď sa zmení svetlo \
                          alebo človek."
            .into(),
        S::Locked => "Počas vysielania, ani keď je kamera v programe či náhľade, ich nemením. Potom ich doladím.".into(),
        S::Measuring => "Potrvá to pár sekúnd.".into(),
        S::Changing => "Počkám, kým sa obraz ustáli, aby som nemenil farby tam a späť.".into(),
        S::NoPicture => "Bez obrazu sa nedá merať. Nič nemením.".into(),
        S::NoFace => {
            "Farby ladím podľa pleti. Kým nevidím tvár, držím len rovnakú bielu ako ostatné kamery."
                .into()
        }
        S::FaceTooSmall => "Pri bližšom zábere budem pokračovať. Zatiaľ nič nemením.".into(),
        S::TooDark => "Farba sa nedá odmerať. Zatiaľ nič nemením.".into(),
        S::Overexposed => "Farba sa nedá odmerať. Zatiaľ nič nemením.".into(),
        S::ColouredLight => "Kým je svetlo farebné, farby nechám tak.".into(),
        S::CameraOffline => "Keď sa kamera ohlási, pokračujem.".into(),
        S::NoWhiteBalance => "Bez nich neviem, z čoho vychádzam. Nič nemením.".into(),
        S::WriteFailed => "Skontroluj spojenie s kamerou.".into(),
        S::ServiceOff => "Po zapnutí pokračujem.".into(),
        S::NoLook => "Vyber iný vzhľad.".into(),
        S::Failed => "Ostatné ovládanie funguje. Daj vedieť technikovi.".into(),
        S::Unknown => "Obnov stránku.".into(),
    }
}

/// Whether the exposure ride is on: a press switches it off, else on. After a hand on the wheel it is
/// off until then.
pub fn ride_runs(report: &GradeReport) -> bool {
    report.ride.is_some_and(|r| r != RideState::Stopped)
}

/// What the exposure ride does; empty while it is off.
pub fn ride_text(report: &GradeReport) -> &'static str {
    use RideState as R;
    match report.ride {
        None => "",
        Some(R::Steady) => "Jas tváre sedí, strážim ho.",
        Some(R::Moving) => "Jas tváre práve dolaďujem.",
        Some(R::Holding) if report.corrector == Some(false) => {
            "Jas tváre nemením, kamera nenahráva Blackmagic RAW."
        }
        Some(R::Holding) => "Jas tváre držím, čakám na tvár.",
        Some(R::Stopped) => {
            "Jas niekto nastavil ručne, preto ho nemením. Tlačidlo „Jas tváre“ ho znova zapne."
        }
        Some(R::IsoUp) => "Tvár je tmavá a jas už viac nezdvihnem: pridaj ISO alebo otvor clonu.",
        Some(R::IsoDown) => "Tvár je svetlá a jas už viac neznížim: uber ISO alebo privri clonu.",
        Some(R::Unknown) => "Panel je starší ako služba, obnov stránku.",
    }
}

/// What only a person at the camera can do; else, that the wheels do nothing with this codec.
pub fn note(report: &GradeReport) -> &'static str {
    match (report.advice, report.corrector) {
        (Some(GradeAdvice::MoreLight), _) => {
            "Tvár je tmavá: otvor clonu (menšie číslo f) alebo pridaj ISO, to nemením."
        }
        (Some(GradeAdvice::LessLight), _) => {
            "Tvár je svetlá: privri clonu (väčšie číslo f) alebo uber ISO, to nemením."
        }
        (Some(GradeAdvice::Clipped), _) => {
            "Časť obrazu je prepálená: privri clonu (väčšie číslo f) alebo uber ISO."
        }
        (_, Some(false)) => {
            "Kamera nenahráva Blackmagic RAW: ladím len Kelvin a tint, zvyšok vzhľadu nie."
        }
        _ => "",
    }
}

fn number(v: f64) -> String {
    let text = format!("{v:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    // A value that rounds to nothing keeps no minus.
    if text == "-0" { "0" } else { text }.replace('.', ",")
}

/// The thing a change belongs to, and its own words; `None` = part of the look's tinting, which is
/// named as a whole.
fn change_text(c: &GradeChange) -> (&'static str, Option<String>) {
    let plain = |name: &str| Some(format!("{name} {} → {}", number(c.from), number(c.to)));
    match c.key.as_str() {
        "kelvin" => ("Farba pleti", plain("Kelvin")),
        "tint" => {
            let (from, to) = (tint_text(c.from as i64), tint_text(c.to as i64));
            ("Farba pleti", Some(format!("tint {from} → {to}")))
        }
        "gamma.luma" => ("Jas tváre", plain("stredné tóny")),
        "lift.luma" => ("Čierna", plain("tiene")),
        "saturation" => ("Vzhľad", plain("sýtosť")),
        "contrast.adjust" => ("Vzhľad", plain("kontrast")),
        _ => ("Vzhľad", None),
    }
}

/// The changes as lines, each with what it is for: `Farba pleti: Kelvin 4500 → 4800, tint 0 → +2`.
pub fn change_lines(changes: &[GradeChange]) -> Vec<String> {
    let mut lines: Vec<(&str, Vec<String>)> = Vec::new();
    for c in changes {
        let (what, text) = change_text(c);
        let text = text.unwrap_or_else(|| "jemné zafarbenie tieňov a svetiel".into());
        match lines.iter_mut().find(|l| l.0 == what) {
            Some(l) if l.1.contains(&text) => {}
            Some(l) => l.1.push(text),
            None => lines.push((what, vec![text])),
        }
    }
    lines
        .into_iter()
        .map(|(what, parts)| format!("{what}: {}", parts.join(", ")))
        .collect()
}

/// A line of the log after its time.
pub fn log_text(line: &GradeLogLine) -> String {
    let changes = change_lines(&line.changes).join("; ");
    let what = match line.event {
        GradeEvent::Step => changes,
        GradeEvent::Applied => format!("Použitý návrh. {changes}"),
        GradeEvent::Undone => format!("Vrátené späť. {changes}"),
        GradeEvent::Matched => format!("Zladené podľa tabuľky farieb. {changes}"),
        GradeEvent::Restored => format!("Vrátený vzhľad. {changes}"),
        GradeEvent::Hand if line.changes.is_empty() => "Niekto zmenil kameru ručne.".into(),
        GradeEvent::Hand => format!("Niekto zmenil kameru ručne, meriam znova. {changes}"),
        GradeEvent::Set => "Zmenené nastavenie automatiky.".into(),
        GradeEvent::Failed => format!("Kamera neprijala: {changes}"),
        GradeEvent::Unknown => "Neznáma udalosť, obnov stránku.".into(),
    };
    // A write in program is worth seeing at a glance.
    match line.on_air {
        _ if line.changes.is_empty() || line.event == GradeEvent::Hand => what,
        Some(false) => what,
        Some(true) => format!("{what} (v programe)"),
        None => format!("{what} (možno v programe)"),
    }
}

/// The question before a write to a camera that is, or may be, in program; `None` = no such
/// refusal.
pub fn question(why: GradeRefusal) -> Option<&'static str> {
    match why {
        GradeRefusal::OnAir => Some("Kamera je v programe, zmenu uvidia všetci. Zapísať?"),
        GradeRefusal::MaybeOnAir => Some("Neviem, či je kamera v programe. Zapísať?"),
        _ => None,
    }
}

/// Why a press did nothing.
pub fn refusal_text(why: GradeRefusal) -> &'static str {
    use GradeRefusal as R;
    match why {
        R::UnknownCamera => "Túto kameru služba nepozná.",
        R::UnknownLook => "Tento vzhľad už neexistuje.",
        R::NoPreview => "Kamera nemá náhľad, nedá sa merať.",
        R::OnAir => "Kamera je v programe.",
        R::MaybeOnAir => "Neviem, či je kamera v programe.",
        R::NothingToDo => "Už nie je čo zapísať, kamera sa medzitým zmenila.",
        R::NotWritten => "Kamera zmenu neprijala.",
        R::NoReading => "Vzhľad sa ukladá podľa pleti: zaber tvár a počkaj pár sekúnd.",
        R::ColouredLight => "Na tvár svieti farebné svetlo, taký vzhľad neuložím.",
        R::NoValues => "Kamera nehlási Kelvin a tint.",
        R::InvalidName => "Tento názov nejde použiť, zvoľ iný.",
        R::Full => "Vzhľadov je priveľa, najprv niektorý zmaž.",
        R::InUse => "Vzhľad používa iná kamera.",
        R::Write => "Služba nevie zapísať na disk. Daj vedieť technikovi.",
        R::Malformed | R::Unknown => "Panel a služba si nerozumejú, obnov stránku.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(key: &str, from: f64, to: f64) -> GradeChange {
        GradeChange {
            key: key.into(),
            from,
            to,
        }
    }

    fn report(mode: GradeMode, status: GradeStatus) -> GradeReport {
        serde_json::from_value(serde_json::json!({
            "mode": mode, "look": FILM_WARM, "strength": 100, "status": status, "onAir": false,
            "log": []
        }))
        .unwrap()
    }

    const ALL: [GradeStatus; 21] = {
        use GradeStatus as S;
        [
            S::InLook,
            S::Correcting,
            S::Locked,
            S::Proposal,
            S::AtLimit,
            S::NotHelping,
            S::Measuring,
            S::Changing,
            S::NoPicture,
            S::NoFace,
            S::FaceTooSmall,
            S::TooDark,
            S::Overexposed,
            S::ColouredLight,
            S::CameraOffline,
            S::NoWhiteBalance,
            S::WriteFailed,
            S::ServiceOff,
            S::NoLook,
            S::Failed,
            S::Unknown,
        ]
    };

    #[test]
    fn every_state_says_what_it_does_and_why() {
        for (i, s) in ALL.iter().enumerate() {
            let line = headline(GradeMode::Auto, *s);
            assert!(!line.is_empty() && !explanation(&report(GradeMode::Auto, *s)).is_empty());
            let same = |o: &&GradeStatus| headline(GradeMode::Auto, **o) == line;
            assert_eq!(ALL.iter().filter(same).count(), 1, "{i}: {line}");
        }
    }

    #[test]
    fn the_changes_are_grouped_by_what_they_are_for() {
        let lines = change_lines(&[
            change("kelvin", 4500.0, 4800.0),
            change("tint", 0.0, 2.0),
            change("gamma.luma", -0.0001, 0.035),
            change("saturation", 1.0, 1.1),
            change("gamma.red", 0.0, 0.008),
            change("gain.blue", 1.0, 0.996),
        ]);
        assert_eq!(
            lines,
            [
                "Farba pleti: Kelvin 4500 → 4800, tint 0 → +2",
                "Jas tváre: stredné tóny 0 → 0,035",
                "Vzhľad: sýtosť 1 → 1,1, jemné zafarbenie tieňov a svetiel",
            ]
        );
        assert!(change_lines(&[]).is_empty());
    }

    #[test]
    fn the_log_says_which_steps_went_out_in_program() {
        let line = |event, on_air, changes| GradeLogLine {
            at_ms: 0,
            event,
            on_air,
            changes,
        };
        let step = vec![change("kelvin", 4500.0, 4550.0)];
        assert_eq!(
            log_text(&line(GradeEvent::Step, Some(true), step.clone())),
            "Farba pleti: Kelvin 4500 → 4550 (v programe)"
        );
        assert_eq!(
            log_text(&line(GradeEvent::Failed, Some(false), step.clone())),
            "Kamera neprijala: Farba pleti: Kelvin 4500 → 4550"
        );
        assert_eq!(
            log_text(&line(GradeEvent::Step, None, step)),
            "Farba pleti: Kelvin 4500 → 4550 (možno v programe)"
        );
        assert_eq!(
            log_text(&line(
                GradeEvent::Hand,
                None,
                vec![change("kelvin", 4700.0, 6000.0)]
            )),
            "Niekto zmenil kameru ručne, meriam znova. Farba pleti: Kelvin 4700 → 6000"
        );
    }

    #[test]
    fn the_card_shows_the_mode() {
        let badge = |mode, status| badge_text(Some(&GradeBadge { mode, status })).0;
        assert_eq!(badge_text(None).0, "Pleť");
        assert_eq!(badge(GradeMode::Off, GradeStatus::Off), "Pleť");
        assert_eq!(badge(GradeMode::Propose, GradeStatus::Proposal), "Návrh");
        assert_eq!(badge(GradeMode::Auto, GradeStatus::NoFace), "Auto");
    }

    #[test]
    fn the_ride_says_what_it_does_and_after_a_hand_a_press_starts_it() {
        let mut r = report(GradeMode::Auto, GradeStatus::Locked);
        assert_eq!((ride_runs(&r), ride_text(&r)), (false, ""));
        r.ride = Some(RideState::IsoUp);
        assert!(ride_runs(&r) && ride_text(&r).contains("pridaj ISO"));
        r.ride = Some(RideState::Holding);
        assert!(ride_text(&r).contains("čakám na tvár"));
        r.corrector = Some(false);
        assert!(ride_text(&r).contains("Blackmagic RAW"));
        r.ride = Some(RideState::Stopped);
        assert!(!ride_runs(&r) && ride_text(&r).contains("ručne"));
    }

    #[test]
    fn the_exposure_comes_before_the_codec_note() {
        let mut r = report(GradeMode::Auto, GradeStatus::InLook);
        assert_eq!(note(&r), "");
        r.corrector = Some(false);
        assert!(note(&r).contains("Blackmagic RAW"));
        r.advice = Some(GradeAdvice::MoreLight);
        assert!(note(&r).contains("otvor clonu (menšie číslo f)"));
    }

    #[test]
    fn only_a_camera_in_program_is_asked_about() {
        assert!(question(GradeRefusal::OnAir).is_some());
        assert!(question(GradeRefusal::MaybeOnAir).is_some());
        assert_eq!(question(GradeRefusal::NothingToDo), None);
        assert_eq!(look_text("Večer"), "Večer");
    }

    #[test]
    fn every_state_of_a_new_look_at_the_colours_has_its_own_line() {
        use ReassessState as S;
        let all = [
            S::Idle,
            S::Measuring,
            S::Moving,
            S::Done,
            S::Timeout,
            S::ColouredLight,
            S::NoFace,
            S::Undone,
            S::NotUndone,
            S::Unknown,
        ];
        let lines: std::collections::BTreeSet<_> = all.map(reassess_text).into_iter().collect();
        assert_eq!(lines.len(), all.len());
        assert!(reassess_refusal(GradeRefusal::NothingToDo).contains("vrátiť"));
        assert!(reassess_refusal(GradeRefusal::NotWritten).contains("znova"));
    }
}
