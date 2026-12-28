//! The line that says the scene of the event and whether it is live (shading#136), pure.

use bkshading_proto::scene::VenueView;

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
        assert_eq!(colour_name([0.0; 3]), None, "ultraviolet alone");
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
        assert_eq!(lit(lights), line);
        // Dark ones have no colour, two others have both.
        lights.background_pars = zone(0.04, Some([1.0, 0.0, 0.0]));
        assert_eq!(lit(lights), line);
        lights.background_pars = zone(0.3, Some([1.0, 0.0, 0.0]));
        assert!(lit(lights).ends_with(" · pozadie modré a červené"));
        lights.background_bars = zone(0.0, blue);
        lights.background_pars = None;
        lights.worship = None;
        lights.pastor = zone(0.02, None);
        assert_eq!(lit(lights), "Svetlá: pastor zhasnutý · pozadie zhasnuté");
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
