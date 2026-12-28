//! The lines that say the scene of the event, whether it is live, and the stage lights (shading#136), pure.

use bkshading_proto::scene::{VenueView, ZoneLight};

pub const VENUE_TITLE: &str =
    "Scéna a vysielanie, ako ich hlási Companion. Farby sa podľa scény zatiaľ nemenia.";

/// The scene's word on the screen; one nobody named here is shown as it is.
fn scene_text(word: &str) -> &str {
    match word {
        "" => "zatiaľ žiadna",
        "5min" => "5 minút do začiatku",
        "1min" => "minúta do začiatku",
        "uvitanie" => "uvítanie",
        "chvaly" => "chvály",
        "kosik" => "košík",
        "kazen" => "kázeň",
        "party" => "párty",
        "host" => "hosť",
        "default" => "základná",
        "tyzden" => "týždeň",
        other => other,
    }
}

/// `Scéna: kázeň · vysiela sa`; empty at a venue whose scene is not asked for.
pub fn venue_line(venue: Option<&VenueView>) -> String {
    let Some(venue) = venue else {
        return String::new();
    };
    let Some(scene) = &venue.scene else {
        // Then `live` is an old answer, or none.
        return "Scéna: neznáma, Companion neodpovedá".into();
    };
    let scene = scene_text(&scene.word);
    let live = match venue.live {
        Some(true) => " · vysiela sa",
        Some(false) => " · nevysiela sa",
        None => "",
    };
    format!("Scéna: {scene}{live}")
}

pub const LIGHTS_TITLE: &str =
    "Svetlá na pódiu, ako ich posiela ovládanie svetiel. Farby kamier sa podľa nich nemenia.";

/// A light of fewer kelvin is a warm white.
const WARM_KELVIN: u32 = 4_000;

/// The colour in words, as "pozadie" takes them; `None` = no colour at all.
pub fn colour_name(rgb: [f64; 3]) -> Option<&'static str> {
    let [r, g, b] = rgb;
    let most = r.max(g).max(b);
    if most <= 0.0 {
        return None;
    }
    let range = most - r.min(g).min(b);
    let saturation = range / most;
    if saturation < 0.15 {
        return Some("biele");
    }
    // The colour circle in degrees: red 0, green 120, blue 240.
    let hue = if most == r {
        60.0 * (g - b) / range
    } else if most == g {
        60.0 * (b - r) / range + 120.0
    } else {
        60.0 * (r - g) / range + 240.0
    };
    let hue = hue.rem_euclid(360.0);
    let name = match hue {
        15.0..65.0 if saturation < 0.55 => "teplé biele",
        _ if saturation < 0.3 => "biele",
        15.0..45.0 => "oranžové",
        45.0..70.0 => "žlté",
        70.0..160.0 => "zelené",
        160.0..200.0 => "tyrkysové",
        200.0..255.0 => "modré",
        255.0..295.0 => "fialové",
        295.0..345.0 => "ružové",
        // A pale red.
        _ if saturation < 0.6 => "ružové",
        _ => "červené",
    };
    Some(name)
}

/// The colour of a lit zone; `None` = nobody knows it.
fn colour_of(zone: &ZoneLight) -> Option<&'static str> {
    match (zone.colour, zone.kelvin) {
        (Some(rgb), _) => colour_name(rgb),
        (None, Some(kelvin)) if kelvin < WARM_KELVIN => Some("teplé biele"),
        (None, Some(_)) => Some("biele"),
        (None, None) => None,
    }
}

/// `pastor 70 %, bliká`; `dark` = the word for one whose light is off.
fn person(name: &str, dark: &str, zone: &ZoneLight) -> String {
    let percent = (zone.strength * 100.0).round();
    match (zone.is_lit(), zone.flashing) {
        (true, false) => format!("{name} {percent} %"),
        (true, true) => format!("{name} {percent} %, bliká"),
        // Short flashes have a dark mean.
        (false, true) => format!("{name} bliká"),
        (false, false) => format!("{name} {dark}"),
    }
}

/// `pozadie modré a červené, bliká`, of all the zones behind the people; `None` = nothing to say, as one
/// that is not known may be lit.
fn background(zones: [&Option<ZoneLight>; 2]) -> Option<String> {
    let all_known = zones.iter().all(|z| z.is_some());
    let zones: Vec<&ZoneLight> = zones.into_iter().flatten().collect();
    let mut words: Vec<&str> = Vec::new();
    let lit = || zones.iter().filter(|z| z.is_lit());
    for word in lit().filter_map(|z| colour_of(z)) {
        if !words.contains(&word) {
            words.push(word);
        }
    }
    let words = words.join(" a ");
    let flashing = zones.iter().any(|z| z.flashing);
    match (words.is_empty(), flashing) {
        (false, true) => Some(format!("pozadie {words}, bliká")),
        (false, false) => Some(format!("pozadie {words}")),
        // In its dark moment it has no colour.
        (true, true) => Some("pozadie bliká".into()),
        (true, false) if lit().next().is_some() => Some("pozadie svieti".into()),
        (true, false) => all_known.then(|| "pozadie zhasnuté".into()),
    }
}

/// `Svetlá: pastor 70 % · chváliči zhasnutí · pozadie modré`; empty at a venue whose lights are not
/// asked for.
pub fn lights_line(venue: Option<&VenueView>) -> String {
    let Some(lights) = venue.and_then(|v| v.lights.as_ref()) else {
        return String::new();
    };
    if !lights.known() {
        return "Svetlá: neznáme, ovládanie svetiel neodpovedá".into();
    }
    let mut parts = Vec::new();
    if let Some(zone) = &lights.pastor {
        parts.push(person("pastor", "zhasnutý", zone));
    }
    if let Some(zone) = &lights.worship {
        parts.push(person("chváliči", "zhasnutí", zone));
    }
    parts.extend(background([
        &lights.background_bars,
        &lights.background_pars,
    ]));
    if parts.is_empty() {
        parts.push("neznáme".into());
    }
    format!("Svetlá: {}", parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use bkshading_proto::scene::{Lights, Scene, ZoneLight, SCENES};

    use super::*;

    fn line(word: &str, live: Option<bool>) -> String {
        let scene = Some(Scene::of(word));
        let lights = None;
        venue_line(Some(&VenueView {
            scene,
            live,
            lights,
        }))
    }

    #[test]
    fn it_says_the_scene_and_whether_it_is_live() {
        assert_eq!(venue_line(None), "");
        assert_eq!(line("kazen", Some(true)), "Scéna: kázeň · vysiela sa");
        assert_eq!(line("krst", Some(false)), "Scéna: krst · nevysiela sa");
        assert_eq!(line("", None), "Scéna: zatiaľ žiadna");
        let silent = VenueView {
            scene: None,
            live: Some(true),
            lights: None,
        };
        let unknown = "Scéna: neznáma, Companion neodpovedá";
        assert_eq!(venue_line(Some(&silent)), unknown);
    }

    #[test]
    fn every_known_scene_has_its_own_line() {
        let lines: std::collections::BTreeSet<_> = SCENES.iter().map(|s| line(s.0, None)).collect();
        assert_eq!(lines.len(), SCENES.len());
    }

    #[test]
    fn a_colour_has_its_name() {
        for (rgb, name) in [
            ([1.0, 1.0, 1.0], "biele"),
            ([0.9, 0.95, 1.0], "biele"),
            ([0.8, 0.9, 1.0], "biele"),
            ([1.0, 0.78, 0.55], "teplé biele"),
            ([1.0, 0.85, 0.6], "teplé biele"),
            ([1.0, 0.0, 0.0], "červené"),
            ([1.0, 0.1, 0.0], "červené"),
            ([1.0, 0.0, 0.1], "červené"),
            ([1.0, 0.5, 0.0], "oranžové"),
            ([1.0, 1.0, 0.0], "žlté"),
            ([0.0, 1.0, 0.0], "zelené"),
            ([0.4, 1.0, 0.2], "zelené"),
            ([0.0, 1.0, 1.0], "tyrkysové"),
            ([0.0, 0.16, 1.0], "modré"),
            ([0.0, 0.0, 1.0], "modré"),
            ([0.5, 0.0, 1.0], "fialové"),
            ([1.0, 0.0, 1.0], "ružové"),
            ([1.0, 0.0, 0.5], "ružové"),
            ([1.0, 0.5, 0.6], "ružové"),
            ([1.0, 0.6, 0.6], "ružové"),
        ] {
            assert_eq!(colour_name(rgb), Some(name), "{rgb:?}");
            // As strong as it is, it is the same colour.
            assert_eq!(colour_name(rgb.map(|c| c / 2.0)), Some(name), "{rgb:?}");
        }
        assert_eq!(colour_name([0.0; 3]), None, "no colour at all");
    }

    fn zone(strength: f64, colour: Option<[f64; 3]>) -> Option<ZoneLight> {
        Some(ZoneLight {
            strength,
            colour,
            kelvin: None,
            flashing: false,
        })
    }

    fn lit(lights: Lights) -> String {
        lights_line(Some(&VenueView {
            scene: None,
            live: None,
            lights: Some(lights),
        }))
    }

    #[test]
    fn it_says_the_lights_in_words() {
        let blue = Some([0.0, 0.16, 1.0]);
        let mut lights = Lights {
            pastor: zone(0.7, None),
            worship: zone(0.0, None),
            background_bars: zone(1.0, blue),
            background_pars: zone(0.5, blue),
            ..Lights::default()
        };
        let line = "Svetlá: pastor 70 % · chváliči zhasnutí · pozadie modré";
        assert_eq!(lit(lights.clone()), line);
        // Dark ones have no colour, two others have both.
        lights.background_pars = zone(0.04, Some([1.0, 0.0, 0.0]));
        assert_eq!(lit(lights.clone()), line);
        lights.background_pars = zone(0.3, Some([1.0, 0.0, 0.0]));
        assert!(lit(lights.clone()).ends_with(" · pozadie modré a červené"));
        lights.background_pars = zone(0.3, None);
        assert_eq!(lit(lights.clone()), line, "one colour is known");
        lights.background_bars = zone(0.0, blue);
        lights.background_pars = zone(0.0, None);
        lights.worship = None;
        lights.pastor = zone(0.02, None);
        let dark = "Svetlá: pastor zhasnutý · pozadie zhasnuté";
        assert_eq!(lit(lights.clone()), dark);
        // The other half may be lit.
        lights.background_bars = None;
        assert_eq!(lit(lights), "Svetlá: pastor zhasnutý");
    }

    #[test]
    fn white_light_is_named_by_its_kelvin_and_an_unknown_colour_only_shines() {
        let background = |kelvin| {
            let bars = zone(1.0, None).map(|z| ZoneLight { kelvin, ..z });
            lit(Lights {
                background_bars: bars,
                ..Lights::default()
            })
        };
        assert_eq!(background(Some(3200)), "Svetlá: pozadie teplé biele");
        assert_eq!(background(Some(5290)), "Svetlá: pozadie biele");
        assert_eq!(background(None), "Svetlá: pozadie svieti");
    }

    #[test]
    fn a_flashing_zone_says_so_also_when_it_is_dark_on_average() {
        let flashing = |zone: Option<ZoneLight>| {
            zone.map(|z| ZoneLight {
                flashing: true,
                ..z
            })
        };
        let lights = Lights {
            pastor: flashing(zone(0.01, None)),
            worship: flashing(zone(0.4, None)),
            background_bars: flashing(zone(0.6, Some([1.0, 0.0, 0.0]))),
            background_pars: zone(1.0, Some([1.0, 0.0, 0.0])),
            ..Lights::default()
        };
        let line = "Svetlá: pastor bliká · chváliči 40 %, bliká · pozadie červené, bliká";
        assert_eq!(lit(lights), line);
    }

    #[test]
    fn a_flashing_background_in_its_dark_moment_only_flashes() {
        let bars = zone(0.5, None).map(|z| ZoneLight {
            flashing: true,
            ..z
        });
        let lights = Lights {
            background_bars: bars,
            ..Lights::default()
        };
        assert_eq!(lit(lights), "Svetlá: pozadie bliká");
    }

    #[test]
    fn unknown_lights_are_said_only_where_they_are_asked_for() {
        assert_eq!(lights_line(None), "");
        let mut venue = VenueView {
            scene: None,
            live: None,
            lights: None,
        };
        assert_eq!(lights_line(Some(&venue)), "");
        venue.lights = Some(Lights::default());
        let unknown = "Svetlá: neznáme, ovládanie svetiel neodpovedá";
        assert_eq!(lights_line(Some(&venue)), unknown);
        // Only lights the line has no words for.
        venue.lights = Some(Lights {
            beams: zone(1.0, None),
            ..Lights::default()
        });
        assert_eq!(lights_line(Some(&venue)), "Svetlá: neznáme");
    }
}
