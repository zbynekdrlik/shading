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
    use bkshading_proto::scene::{Scene, SCENES};

    use super::*;

    fn line(word: &str, live: Option<bool>) -> String {
        let scene = Some(Scene::of(word));
        venue_line(Some(&VenueView { scene, live }))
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
        };
        let unknown = "Scéna: neznáma, Companion neodpovedá";
        assert_eq!(venue_line(Some(&silent)), unknown);
    }

    #[test]
    fn every_known_scene_has_its_own_line() {
        let lines: std::collections::BTreeSet<_> = SCENES.iter().map(|s| line(s.0, None)).collect();
        assert_eq!(lines.len(), SCENES.len());
    }
}
