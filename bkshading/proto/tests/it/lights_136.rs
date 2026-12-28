//! shading#136: what BlinderKitten's read-only interface says about the stage lights, as far as we keep
//! it, and what is a clear change of it. An answer of another shape is not known, never an error.

use bkshading_proto::scene::{Lights, VenueView, ZoneLight};
use serde_json::{json, Value};

/// An answer whose only zone is a pastor's with `zone` in it.
fn pastor(zone: Value) -> Option<ZoneLight> {
    let mut whole = json!({ "live": true, "strength_avg": 0.7, "flashing": false });
    for (key, value) in zone.as_object().unwrap() {
        whole[key] = value.clone();
    }
    Lights::of(&json!({ "live": true, "zones": { "pastor": whole } })).pastor
}

fn light(strength: f64, colour: Option<[f64; 3]>, kelvin: Option<u32>) -> Lights {
    let pastor = Some(ZoneLight {
        strength,
        colour,
        kelvin,
        flashing: false,
    });
    Lights {
        pastor,
        ..Lights::default()
    }
}

#[test]
fn the_zones_are_kept_small_and_rounded() {
    let answer = include_str!("../../../service/tests/fixtures/lights.json");
    let lights = Lights::of(&serde_json::from_str(answer).unwrap());
    let wire = json!({
        "pastor": { "strength": 0.7, "kelvin": 5290 },
        "worship": { "strength": 0.0, "kelvin": 5290 },
        "backgroundBars": { "strength": 1.0, "colour": [0.0, 0.16, 1.0], "flashing": true },
    });
    assert_eq!(serde_json::to_value(&lights).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Lights>(wire).unwrap(), lights);
    let zone = json!({ "live": true, "strength_avg": 0.5 });
    let zones = json!({ "backlight": zone, "background_pars": zone, "beams": zone });
    let rest = Lights::of(&json!({ "live": true, "zones": zones }));
    assert!(rest.backlight.is_some() && rest.background_pars.is_some() && rest.beams.is_some());
}

#[test]
fn what_is_missing_null_or_of_another_shape_is_not_known() {
    let zone = json!({ "live": true, "strength_avg": 0.5 });
    for answer in [
        Value::Null,
        json!([]),
        json!("live"),
        json!({ "live": true }),
        json!({ "live": true, "zones": null }),
        json!({ "live": true, "zones": [zone] }),
        json!({ "live": true, "zones": { "pastor": 1, "dance_floor": zone } }),
        json!({ "live": false, "zones": { "pastor": { "live": false, "strength_avg": null } } }),
    ] {
        let lights = Lights::of(&answer);
        assert!(!lights.known(), "{answer}");
        assert_eq!(serde_json::to_value(&lights).unwrap(), json!({}));
    }
    for part in [
        json!({ "live": false }),
        json!({ "live": null }),
        json!({ "strength_avg": null }),
        json!({ "strength_avg": "0.7" }),
        // 0 to 255 would be another interface.
        json!({ "strength_avg": 178 }),
        json!({ "strength_avg": -1 }),
    ] {
        assert_eq!(pastor(part.clone()), None, "{part}");
    }
    for part in [
        json!({ "colour": [1.0, 0.0], "kelvin": "5000", "flashing": null }),
        json!({ "colour": [1.0, 0.0, 0.0, 0.0], "kelvin": -5 }),
        json!({ "colour": [255, 0, 0], "kelvin": 1e300 }),
        json!({ "colour": [1.0, null, 0.0], "kelvin": 0 }),
        json!({ "colour": "red", "kelvin": null }),
    ] {
        let zone = pastor(part.clone()).unwrap();
        let rest = (zone.strength, zone.colour, zone.kelvin, zone.flashing);
        assert_eq!(rest, (0.7, None, None, false), "{part}");
    }
}

/// The interface says `live: false` for all as soon as one zone gets nothing, also when that is the haze.
#[test]
fn one_zone_without_a_signal_does_not_hide_the_others() {
    let good = json!({ "live": true, "strength_avg": 0.5 });
    let zones = json!({ "pastor": good, "haze": { "live": false } });
    let lights = Lights::of(&json!({ "live": false, "zones": zones }));
    assert_eq!(lights.pastor.unwrap().strength, 0.5);
}

/// A flashing light is asked for in its dark moment too, and has no colour then.
#[test]
fn a_colour_that_is_missing_for_a_moment_is_no_other_colour() {
    let red = light(0.5, Some([1.0, 0.0, 0.0]), None);
    let dark_now = light(0.5, None, None);
    assert!(!red.differs(&dark_now));
    assert!(dark_now.differs(&red), "now it is known");
}

#[test]
fn a_clear_change_is_one_of_strength_or_of_a_lit_colour() {
    let (red, blue) = (Some([1.0, 0.0, 0.0]), Some([0.0, 0.16, 1.0]));
    let same = [
        (light(0.60, red, None), light(0.69, red, None)),
        (light(0.0, None, None), light(0.04, None, None)),
        (light(0.5, None, Some(5000)), light(0.5, None, Some(5200))),
        (
            light(0.5, red, None),
            light(0.5, Some([1.0, 0.1, 0.05]), None),
        ),
        // Nobody sees the colour of a light that is off.
        (light(0.0, red, None), light(0.0, blue, None)),
        (Lights::default(), Lights::default()),
    ];
    for (a, b) in same {
        assert!(!a.differs(&b) && !b.differs(&a), "{a:?} {b:?}");
    }
    let other = [
        // 0.7 - 0.6 is a little under 0.1 for a computer.
        (light(0.60, red, None), light(0.70, red, None)),
        (light(0.04, None, None), light(0.05, None, None)),
        (light(0.5, red, None), light(0.5, blue, None)),
        (light(0.5, red, None), light(0.5, None, Some(5000))),
        (light(0.5, None, Some(3000)), light(0.5, None, Some(5000))),
        (light(0.0, None, None), Lights::default()),
    ];
    for (a, b) in other {
        assert!(a.differs(&b) && b.differs(&a), "{a:?} {b:?}");
    }
}

#[test]
fn in_the_venue_they_are_absent_where_nobody_asks() {
    let mut view = VenueView {
        scene: None,
        live: None,
        lights: None,
    };
    let older = json!({ "scene": null, "live": null });
    assert_eq!(serde_json::to_value(&view).unwrap(), older);
    assert_eq!(serde_json::from_value::<VenueView>(older).unwrap(), view);
    view.lights = Some(Lights::default());
    assert_eq!(serde_json::to_value(&view).unwrap()["lights"], json!({}));
}
