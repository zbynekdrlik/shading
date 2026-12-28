//! shading#136: the words of Companion's variable `scena`, each with its kind, in one list.

use bkshading_proto::scene::{Scene, SceneKind, VenueView, LONGEST_WORD, SCENES};
use serde_json::json;

#[test]
fn every_word_is_in_the_list_once_and_has_its_kind() {
    for (word, kind) in SCENES {
        assert_eq!(SCENES.iter().filter(|s| s.0 == *word).count(), 1, "{word}");
        assert_eq!(Scene::of(word).kind, *kind, "{word}");
    }
    for (word, kind) in [
        ("chvaly", SceneKind::Singing),
        ("kazen", SceneKind::Speech),
        ("modlitba", SceneKind::Speech),
        ("trailer", SceneKind::Film),
        ("zbierka", SceneKind::Collection),
        ("kosik", SceneKind::Collection),
        ("5min", SceneKind::Pause),
        ("default", SceneKind::Other),
    ] {
        assert_eq!(Scene::of(word).kind, kind, "{word}");
    }
}

#[test]
fn an_unknown_word_is_kept_and_is_other() {
    let scene = Scene::of(" krst\n");
    assert_eq!(
        (scene.word.as_str(), scene.kind),
        ("krst", SceneKind::Other)
    );
    // Empty = no scene was pressed yet.
    assert_eq!(Scene::of("\n").word, "");
    // Something that is no word at all, a page for example, does not fill the record.
    let long = Scene::of(&"č".repeat(5_000)).word;
    assert_eq!(long.chars().count(), LONGEST_WORD);
}

#[test]
fn on_the_wire_it_is_the_word_and_its_kind_and_a_newer_kind_is_other() {
    let view = VenueView {
        scene: Some(Scene::of("kazen")),
        live: Some(true),
        lights: None,
    };
    let wire = json!({ "scene": { "word": "kazen", "kind": "speech" }, "live": true });
    assert_eq!(serde_json::to_value(&view).unwrap(), wire);
    let newer = json!({ "scene": { "word": "krst", "kind": "baptism" }, "live": null });
    let read: VenueView = serde_json::from_value(newer).unwrap();
    assert_eq!(read.scene.unwrap().kind, SceneKind::Other);
    assert_eq!(read.live, None);
}
