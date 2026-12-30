//! The skin helper (shading#85), pure: what a reading means and what the button does, in Slovak for
//! somebody who is not a colourist; where the reading sits on the drawn scope; the way back.

use bkshading_proto::skin::{
    FaceBox, SkinColor, SkinProposal, SkinReading, SkinReport, SkinStatus, WhiteBalance,
    SKIN_LINE_HUE,
};
use bkshading_proto::wire::CameraView;

use super::refusal::reason_text;
use super::steppers::tint_text;

pub const OPEN_TEXT: &str = "Pleť";
pub const OPEN_TITLE: &str = "Farba pleti: odmerať tvár a navrhnúť úpravu";
pub const SUGGEST_TEXT: &str = "Navrhni farby";
pub const APPLY_TEXT: &str = "Použiť";
/// Before the first press, and after a suggestion was used (shading#152).
pub const READY: (&str, &str) = (
    "Návrh urobím, keď si ho vypýtaš.",
    "„Navrhni farby“ odmeria tvár raz a povie, čo zmeniť. Návrh sa potom sám nemení.",
);
pub const UNDO_TEXT: &str = "Vrátiť späť";
pub const REFERENCE_TEXT: &str = "Uložiť ako vzor";
pub const REFERENCE_TITLE: &str =
    "Pleť tejto kamery bude vzor, návrhy na všetkých kamerách ju budú dorovnávať";
pub const REFERENCE_CLEAR_TEXT: &str = "Zrušiť vzor";
pub const NO_ANSWER: &str = "Služba neodpovedá, skúšam znova.";
pub const NOT_SAVED: &str = "Vzor sa nepodarilo uložiť, skús znova.";

/// How often an open helper asks. The service measures about once a second.
pub const ASK_MS: u64 = 1_000;

/// How long a write or a question may take (the service gives a relay 10 s).
pub const TIMEOUT_MS: u64 = 12_000;

/// Darker or brighter skin than this gets the advice about the exposure.
const BRIGHTNESS: (f64, f64) = (0.25, 0.85);
/// A cast is called slight below the first and strong from the second.
const STRENGTH: (f64, f64) = (0.06, 0.12);
/// The saturation at the rim of the drawn scope.
const RIM: f64 = 0.45;

/// Where the skin went from the target, by the direction between them on the vectorscope.
fn cast(skin: &SkinColor, target: &SkinColor) -> &'static str {
    let ((cb, cr), (tb, tr)) = (skin.cb_cr(), target.cb_cr());
    match SkinColor::from_cb_cr(cb - tb, cr - tr).hue {
        h if (80.0..110.0).contains(&h) => "do červena",
        h if (110.0..145.0).contains(&h) => "do oranžova",
        h if (145.0..205.0).contains(&h) => "do žlta",
        h if (205.0..270.0).contains(&h) => "do zelena",
        h if h >= 270.0 || h < 10.0 => "bledá, do modra",
        _ => "do ružova",
    }
}

/// `trochu do žlta`, `do žlta`, `výrazne do žlta`.
fn cast_text(skin: &SkinColor, target: &SkinColor) -> String {
    let word = cast(skin, target);
    match skin.distance(target) {
        d if d < STRENGTH.0 => format!("trochu {word}"),
        d if d < STRENGTH.1 => word.to_string(),
        _ => format!("výrazne {word}"),
    }
}

/// What is wrong, one line.
pub fn headline(report: &SkinReport) -> String {
    let off = || match (&report.reading, &report.target) {
        (Some(r), Some(t)) => format!("Pleť je {}.", cast_text(&r.color, t)),
        _ => "Farba pleti nesedí.".to_string(),
    };
    match report.status {
        SkinStatus::Proposal | SkinStatus::NoWhiteBalance | SkinStatus::AtLimit => off(),
        SkinStatus::Good if report.reference.is_some() => "Farba pleti je v poriadku.".into(),
        // Without a reference a person's own colour and a slightly wrong kelvin look the same.
        SkinStatus::Good => "Pleť je v bežnom rozsahu.".into(),
        SkinStatus::Measuring => "Meriam pleť…".into(),
        SkinStatus::NoPicture => "Kamera teraz nedáva obraz.".into(),
        SkinStatus::NoFace => "V obraze nevidím tvár.".into(),
        SkinStatus::FaceTooSmall => "Tvár je v obraze príliš malá.".into(),
        SkinStatus::TooDark => "Tvár je príliš tmavá.".into(),
        SkinStatus::Overexposed => "Tvár je presvetlená.".into(),
        SkinStatus::ColouredLight => "Na tvár svieti farebné svetlo.".into(),
        SkinStatus::Failed => "Meranie nefunguje.".into(),
        SkinStatus::Unknown => "Panel je starší ako služba.".into(),
    }
}

/// What the picture will do: `chladnejší a ružovší`.
fn effect(p: &SkinProposal) -> String {
    let kelvin = match p.to.kelvin - p.from.kelvin {
        0 => None,
        d if d < 0 => Some("chladnejší (menej žltý)"),
        _ => Some("teplejší (menej modrý)"),
    };
    let tint = match p.to.tint - p.from.tint {
        0 => None,
        d if d < 0 => Some("menej ružový"),
        _ => Some("menej zelený"),
    };
    [kelvin, tint]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" a ")
}

/// `Kelvin 5600 → 4700, tint 0 → +6`, only what changes.
pub fn change_text(p: &SkinProposal) -> String {
    let mut parts = Vec::new();
    if p.from.kelvin != p.to.kelvin {
        parts.push(format!("Kelvin {} → {}", p.from.kelvin, p.to.kelvin));
    }
    if p.from.tint != p.to.tint {
        let (from, to) = (tint_text(p.from.tint), tint_text(p.to.tint));
        parts.push(format!("tint {from} → {to}"));
    }
    parts.join(", ")
}

/// What to do about it, or what the button does.
pub fn advice(report: &SkinReport) -> String {
    match report.status {
        SkinStatus::Proposal => report.proposal.map_or_else(String::new, |p| {
            format!(
                "„{APPLY_TEXT}“ nastaví na kamere {}. Celý obraz bude {}.",
                change_text(&p),
                effect(&p)
            )
        }),
        SkinStatus::Good if report.reference.is_some() => "Sedí so vzorom.".into(),
        SkinStatus::Good => format!(
            "Či nie je celý obraz príliš teplý alebo studený, bez vzoru nespoznám. Keď sa ti pleť páči, daj „{REFERENCE_TEXT}“ a ostatné kamery dorovnáš na ňu."
        ),
        SkinStatus::Measuring => "Potrvá to pár sekúnd.".into(),
        SkinStatus::NoPicture => "Bez obrazu sa nedá merať.".into(),
        SkinStatus::NoFace => "Zaber človeka spredu, tvárou ku kamere.".into(),
        SkinStatus::FaceTooSmall => "Priblíž záber na človeka.".into(),
        SkinStatus::TooDark => "Farba sa nedá odmerať. Otvor clonu alebo pridaj ISO.".into(),
        SkinStatus::Overexposed => "Farba sa nedá odmerať. Pricloň alebo uber ISO.".into(),
        SkinStatus::ColouredLight => {
            "Farbu pleti teraz nejde posúdiť. Počkaj, kým bude na tvári biele svetlo.".into()
        }
        SkinStatus::NoWhiteBalance => {
            "Kamera teraz nehlási Kelvin a tint, preto neviem navrhnúť úpravu.".into()
        }
        SkinStatus::AtLimit => {
            "Kelvin a tint sú na konci rozsahu kamery, ďalej sa tým smerom nedá.".into()
        }
        SkinStatus::Failed => "Ostatné ovládanie funguje. Daj vedieť technikovi.".into(),
        SkinStatus::Unknown => "Obnov stránku.".into(),
    }
}

/// Whether this answers a press of [`SUGGEST_TEXT`]: from then on the text stands still. Anything else
/// is why there is no answer yet.
pub fn is_answer(status: SkinStatus) -> bool {
    use SkinStatus as S;
    matches!(
        status,
        S::Proposal | S::Good | S::NoWhiteBalance | S::AtLimit | S::Failed | S::Unknown
    )
}

/// Whether the camera has the suggested values. Not the answer to the write: a camera may accept one
/// and keep its old value, and then the press can be repeated.
pub fn is_used(report: Option<&SkinReport>, cam: Option<&CameraView>) -> bool {
    let to = report.and_then(|r| r.proposal).map(|p| p.to);
    let now = cam.and_then(|c| c.state.as_ref()).map(|s| &s.params);
    to.zip(now)
        .is_some_and(|(to, now)| now.kelvin == Some(to.kelvin) && now.tint == Some(to.tint))
}

/// The advice about the exposure; empty when it is fine. The helper itself never touches it.
pub fn brightness_text(reading: Option<&SkinReading>) -> &'static str {
    match reading.map(|r| r.brightness) {
        Some(b) if b < BRIGHTNESS.0 => "Tvár je tmavá: jas pridáš clonou alebo ISO.",
        Some(b) if b > BRIGHTNESS.1 => "Tvár je veľmi svetlá: jas uberieš clonou alebo ISO.",
        _ => "",
    }
}

/// What the skin is compared with. `label` is the reference camera's name, `when` its time.
pub fn reference_text(reference: Option<(&str, &str)>) -> String {
    match reference {
        Some((label, when)) => format!("Vzor: {label}, {when}"),
        None => "Bez vzoru: porovnávam s bežnou farbou pleti.".into(),
    }
}

/// `22.12. 14:05`.
pub fn day_text(day: u32, month: u32, hours: u32, minutes: u32) -> String {
    format!("{day}.{month}. {hours:02}:{minutes:02}")
}

/// What the button writes to `cam` now: the values on the screen, from what the camera has by then.
pub fn applicable(report: Option<&SkinReport>, cam: Option<&CameraView>) -> Option<SkinProposal> {
    let to = report?.proposal?.to;
    let now = &cam?.state.as_ref().filter(|s| s.online)?.params;
    let from = WhiteBalance {
        kelvin: now.kelvin?,
        tint: now.tint?,
    };
    (from != to).then_some(SkinProposal { from, to })
}

/// Where the way back leads, under the undo button's text: a press overwrites whatever the camera
/// has by then, so it is said before.
pub fn undo_text(back: Option<&WhiteBalance>) -> String {
    back.map_or_else(String::new, |b| {
        format!("{} K, tint {}", b.kelvin, tint_text(b.tint))
    })
}

/// The entry of `earlier` (the white balances before each applied proposal, the last one last)
/// the way back leads to: the last one the camera does not have now. An apply that changed nothing
/// leaves no step to press through.
pub fn way_back(earlier: &[WhiteBalance], cam: Option<&CameraView>) -> Option<usize> {
    let now = &cam?.state.as_ref().filter(|s| s.online)?.params;
    earlier
        .iter()
        .rposition(|b| (now.kelvin, now.tint) != (Some(b.kelvin), Some(b.tint)))
}

/// Whether the skin on the screen may become the reference: a steady one, not in a coloured light
/// (the service refuses that too).
pub fn can_be_reference(report: Option<&SkinReport>) -> bool {
    report.is_some_and(|r| r.reading.is_some() && r.status != SkinStatus::ColouredLight)
}

/// The camera's own report that it did not take the last white balance.
pub fn not_taken(cam: &CameraView) -> Option<&'static str> {
    let state = cam.state.as_ref()?;
    let key = state
        .not_applied
        .iter()
        .find(|k| ["kelvin", "tint"].contains(&k.as_str()))?;
    Some(reason_text(state.not_applied_reason.get(key).copied()))
}

/// The place of a colour on the scope: `(left %, top %)`, yellow left, red up, as on a
/// vectorscope.
pub fn place(color: &SkinColor) -> (f64, f64) {
    let part = (color.saturation / RIM).min(1.0) * 50.0;
    let (sin, cos) = color.hue.to_radians().sin_cos();
    (50.0 + part * cos, 50.0 - part * sin)
}

/// Where the square round the face lies over the picture, as CSS.
pub fn square_style(face: &FaceBox) -> String {
    let [x, y, width, height] = [face.x, face.y, face.width, face.height].map(|v| v * 100.0);
    format!("left: {x:.2}%; top: {y:.2}%; width: {width:.2}%; height: {height:.2}%")
}

/// The skin line from the middle to the rim.
pub fn line_end() -> (f64, f64) {
    place(&SkinColor {
        hue: SKIN_LINE_HUE,
        saturation: RIM,
    })
}

/// A colour at a brightness as CSS.
pub fn css(color: &SkinColor, brightness: f64) -> String {
    let [r, g, b] = color
        .rgb()
        .map(|v| (v * brightness * 255.0).round().clamp(0.0, 255.0));
    format!("rgb({r}, {g}, {b})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(hue: f64, saturation: f64) -> SkinColor {
        SkinColor { hue, saturation }
    }

    fn report(status: SkinStatus) -> SkinReport {
        SkinReport::only(status)
    }

    fn proposal(from: (i64, i64), to: (i64, i64)) -> SkinProposal {
        let wb = |(kelvin, tint)| WhiteBalance { kelvin, tint };
        SkinProposal {
            from: wb(from),
            to: wb(to),
        }
    }

    #[test]
    fn the_cast_has_the_colour_the_eye_sees() {
        let fine = color(123.0, 0.2);
        // Pure red, green and blue mixed in, and what a warm or a cold light does.
        let mixed = |rgb: [f64; 3]| {
            let base = fine.rgb();
            let sum = [0, 1, 2].map(|i| base[i] + rgb[i]);
            let (cb, cr) = bkshading_proto::skin::cb_cr_of(sum).unwrap();
            cast(&SkinColor::from_cb_cr(cb, cr), &fine)
        };
        assert_eq!(mixed([0.2, 0.0, 0.0]), "do červena");
        assert_eq!(mixed([0.2, 0.2, 0.0]), "do žlta");
        assert_eq!(mixed([0.0, 0.2, 0.0]), "do zelena");
        assert_eq!(mixed([0.0, 0.0, 0.3]), "bledá, do modra");
        assert_eq!(mixed([0.2, 0.0, 0.2]), "do ružova");
        assert_eq!(cast(&color(123.0, 0.4), &fine), "do oranžova");
    }

    #[test]
    fn a_proposal_says_what_is_wrong_and_what_the_button_does() {
        let mut r = report(SkinStatus::Proposal);
        r.reading = Some(SkinReading {
            color: color(150.0, 0.25),
            brightness: 0.6,
        });
        r.target = Some(color(125.0, 0.2));
        r.proposal = Some(proposal((5600, 0), (4700, 6)));
        assert_eq!(headline(&r), "Pleť je do žlta.");
        assert_eq!(
            advice(&r),
            "„Použiť“ nastaví na kamere Kelvin 5600 → 4700, tint 0 → +6. Celý obraz bude \
             chladnejší (menej žltý) a menej zelený."
        );
        assert_eq!(
            change_text(&proposal((4500, 3), (4500, -2))),
            "tint +3 → -2"
        );
        r.reading = Some(SkinReading {
            color: color(125.0, 0.16),
            brightness: 0.6,
        });
        assert_eq!(headline(&r), "Pleť je trochu bledá, do modra.");
    }

    #[test]
    fn every_state_has_its_own_two_sentences() {
        use SkinStatus as S;
        let all = [
            S::NoPicture,
            S::NoFace,
            S::FaceTooSmall,
            S::TooDark,
            S::Overexposed,
            S::ColouredLight,
            S::Measuring,
            S::Good,
            S::NoWhiteBalance,
            S::AtLimit,
            S::Failed,
            S::Unknown,
        ];
        let texts: Vec<String> = all.iter().map(|s| advice(&report(*s))).collect();
        for (i, t) in texts.iter().enumerate() {
            assert!(!t.is_empty() && !headline(&report(all[i])).is_empty());
            assert_eq!(texts.iter().filter(|x| *x == t).count(), 1, "{t}");
        }
    }

    #[test]
    fn the_brightness_is_only_advice() {
        let at = |brightness| {
            brightness_text(Some(&SkinReading {
                color: color(123.0, 0.2),
                brightness,
            }))
        };
        assert!(at(0.2).contains("tmavá") && at(0.9).contains("svetlá"));
        assert_eq!((at(0.55), brightness_text(None)), ("", ""));
    }

    #[test]
    fn the_scope_puts_red_up_and_yellow_left() {
        let (x, y) = place(&color(103.0, 0.2));
        assert!(y < 35.0 && x < 50.0, "{x} {y}");
        let (x, y) = place(&color(175.0, 0.45));
        assert!(x < 1.0 && (y - 50.0).abs() < 5.0, "{x} {y}");
        assert_eq!(place(&color(0.0, 9.0)), (100.0, 50.0));
        assert_eq!(css(&color(0.0, 0.0), 0.5), "rgb(128, 128, 128)");
    }

    #[test]
    fn the_square_lies_over_the_face_in_percent_of_the_picture() {
        let face = FaceBox {
            x: 0.25,
            y: 1.0 / 3.0,
            width: 0.125,
            height: 0.5,
        };
        assert_eq!(
            square_style(&face),
            "left: 25.00%; top: 33.33%; width: 12.50%; height: 50.00%"
        );
    }

    fn camera(kelvin: i64, tint: i64) -> CameraView {
        serde_json::from_value(serde_json::json!({
            "id": "cam1", "label": "Cam 1", "transport": "cambox-relay", "hasPreview": true,
            "reachable": true, "grabFps": null, "fpsSync": "unknown", "control": "ok",
            "state": {
                "online": true, "camera": null, "params": {"kelvin": kelvin, "tint": tint},
                "caps": null, "fpsSupported": false, "version": "0.2.45"
            }
        }))
        .unwrap()
    }

    #[test]
    fn the_way_back_skips_what_the_camera_already_has() {
        let wb = |kelvin, tint| WhiteBalance { kelvin, tint };
        let earlier = [wb(5600, 0), wb(4700, 6)];
        let at = |k, t| way_back(&earlier, Some(&camera(k, t)));
        assert_eq!(at(4500, 9), Some(1));
        // The second apply was refused: the first step is the one to take back.
        assert_eq!(at(4700, 6), Some(0));
        assert_eq!(way_back(&[wb(5600, 0)], Some(&camera(5600, 0))), None);
        assert_eq!(way_back(&earlier, None), None);
    }

    #[test]
    fn a_proposal_can_be_used_also_after_somebody_turned_the_balance() {
        let mut r = report(SkinStatus::Proposal);
        r.proposal = Some(proposal((5600, 0), (4700, 6)));
        let at = |k, t| applicable(Some(&r), Some(&camera(k, t)));
        assert_eq!(at(5600, 0), r.proposal);
        assert_eq!(at(5000, 1), Some(proposal((5000, 1), (4700, 6))));
        assert_eq!(at(4700, 6), None, "it has them");
        let used = |k, t| is_used(Some(&r), Some(&camera(k, t)));
        assert!(used(4700, 6) && !used(4700, 0) && !used(5600, 0));
        assert!(!is_used(
            Some(&report(SkinStatus::Good)),
            Some(&camera(4700, 6))
        ));
        assert_eq!(applicable(Some(&r), None), None);
    }

    #[test]
    fn a_face_in_a_coloured_light_is_no_reference() {
        let mut r = report(SkinStatus::Good);
        assert!(!can_be_reference(Some(&r)) && !can_be_reference(None));
        r.reading = Some(SkinReading {
            color: color(123.0, 0.2),
            brightness: 0.6,
        });
        assert!(can_be_reference(Some(&r)));
        r.status = SkinStatus::ColouredLight;
        assert!(!can_be_reference(Some(&r)));
    }

    #[test]
    fn the_way_back_names_its_values() {
        let back = WhiteBalance {
            kelvin: 5600,
            tint: 4,
        };
        assert_eq!(undo_text(Some(&back)), "5600 K, tint +4");
        assert_eq!(undo_text(None), "");
        assert_eq!(day_text(3, 1, 9, 5), "3.1. 09:05");
        assert_eq!(
            reference_text(Some(("Cam 1", "3.1. 09:05"))),
            "Vzor: Cam 1, 3.1. 09:05"
        );
    }
}
