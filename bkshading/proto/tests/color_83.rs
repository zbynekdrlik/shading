//! The colour corrector's pure rules (shading#83): what a write sends, the camera's ranges, the
//! read-back check, the Blackmagic RAW choice and the presets' colour.

use bkshading_proto::color::{
    is_raw, raw_codec_for, ColorRefused, ColorResource, ColorSet, ColorState, Contrast,
    ContrastSet, RawCodecAnswer, RawCodecRefusal, Wheel, WheelKind, WheelSet,
};
use bkshading_proto::preset::{
    merge_results, not_applied_of, recall_request, values_from_state, KeySkip, PresetValues,
    RecallAnswer, RecallOutcome, RecallResult, SkippedKey,
};
use bkshading_proto::rest::{Format, SupportedFormats};
use bkshading_proto::wire::{summarize_set_request, RelayState, SetRequest};
use serde_json::json;

fn set(v: serde_json::Value) -> ColorSet {
    serde_json::from_value(v).expect("a colour set")
}

fn neutral_state() -> ColorState {
    ColorState {
        lift: Some(Wheel::all(0.0)),
        gamma: Some(Wheel::all(0.0)),
        gain: Some(Wheel::all(1.0)),
        offset: Some(Wheel::all(0.0)),
        contrast: Some(Contrast {
            adjust: 1.0,
            pivot: 0.5,
        }),
        hue: Some(0.0),
        saturation: Some(1.0),
        luma_mix: Some(1.0),
        active: Some(true),
    }
}

#[test]
fn a_write_sends_one_put_per_touched_resource_with_only_the_given_fields() {
    let w = set(json!({"lift": {"red": 0.15}, "saturation": 0.5, "contrast": {"adjust": 1.8}}))
        .plan()
        .unwrap();
    let got: Vec<_> = w
        .iter()
        .map(|w| (w.resource.path(), w.body.clone(), w.optional))
        .collect();
    assert_eq!(
        got,
        [
            ("/colorCorrection/lift", json!({"red": 0.15}), false),
            ("/colorCorrection/contrast", json!({"adjust": 1.8}), false),
            ("/colorCorrection/color", json!({"saturation": 0.5}), false),
        ]
    );
}

#[test]
fn reset_writes_every_neutral_value_and_a_given_value_wins_over_it() {
    let w = set(json!({"reset": true, "gain": {"luma": 2.0}}))
        .plan()
        .unwrap();
    assert_eq!(w.len(), ColorResource::ALL.len());
    let body = |r| w.iter().find(|w| w.resource == r).unwrap().clone();
    assert_eq!(
        body(ColorResource::Lift).body,
        json!({"red": 0.0, "green": 0.0, "blue": 0.0, "luma": 0.0})
    );
    assert_eq!(
        body(ColorResource::Gain).body,
        json!({"red": 1.0, "green": 1.0, "blue": 1.0, "luma": 2.0})
    );
    assert!(!body(ColorResource::Gain).optional);
    assert!(body(ColorResource::Lift).optional);
    assert_eq!(
        body(ColorResource::Contrast).body,
        json!({"adjust": 1.0, "pivot": 0.5})
    );
    assert_eq!(
        body(ColorResource::Color).body,
        json!({"hue": 0.0, "saturation": 1.0})
    );
    assert_eq!(
        body(ColorResource::LumaContribution).body,
        json!({"lumaContribution": 1.0})
    );
}

#[test]
fn a_value_outside_the_cameras_range_refuses_the_whole_write() {
    for bad in [
        json!({"lift": {"red": 2.01}}),
        json!({"gamma": {"green": -4.01}}),
        json!({"gain": {"blue": -0.01}}),
        json!({"gain": {"luma": 16.1}}),
        json!({"offset": {"luma": 8.1}}),
        json!({"contrast": {"adjust": 2.1}}),
        json!({"contrast": {"pivot": 1.1}}),
        json!({"hue": -1.1}),
        json!({"saturation": 2.1}),
        json!({"lumaMix": 1.1}),
        json!({"lift": {"red": 0.1}, "saturation": 9.0}),
        json!({"reset": true, "hue": 5.0}),
    ] {
        assert!(
            matches!(
                set(bad.clone()).plan(),
                Err(ColorRefused::OutOfRange { .. })
            ),
            "{bad}"
        );
    }
    let ends = json!({"lift": {"red": -2.0, "luma": 2.0}, "gain": {"red": 0.0, "blue": 16.0},
        "hue": 1.0, "saturation": 0.0, "lumaMix": 0.0});
    assert!(set(ends).plan().is_ok());
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let s = ColorSet {
            saturation: Some(bad),
            ..ColorSet::default()
        };
        assert!(s.plan().is_err(), "{bad}");
    }
}

#[test]
fn a_read_back_that_differs_is_not_taken() {
    let s = set(json!({"lift": {"red": 0.15}, "hue": 0.25}));
    let mut st = neutral_state();
    assert!(!s.taken(ColorResource::Lift, &st));
    assert!(s.taken(ColorResource::Gain, &st), "not part of the write");
    // The camera keeps fixed-point numbers.
    assert!(st.absorb(
        ColorResource::Lift,
        &json!({"red": 0.14990234375, "green": 0, "blue": 0, "luma": 0})
    ));
    assert!(s.taken(ColorResource::Lift, &st));
    assert!(s.shown_by(ColorResource::Lift, &st));
    assert!(
        !s.shown_by(ColorResource::Color, &st),
        "the hue is still the old one"
    );
    assert!(st.absorb(
        ColorResource::Color,
        &json!({"hue": 0.25, "saturation": 1.0})
    ));
    assert!(s.shown_by(ColorResource::Color, &st));
    // A part the camera does not report cannot be waited for, and is not a write it took.
    st.hue = None;
    st.saturation = None;
    assert!(s.shown_by(ColorResource::Color, &st));
    assert!(!s.taken(ColorResource::Color, &st));
}

#[test]
fn an_answer_without_its_numbers_changes_nothing() {
    let mut st = neutral_state();
    assert!(!st.absorb(ColorResource::Lift, &json!({"red": 1.0})));
    assert!(!st.absorb(ColorResource::LumaContribution, &json!({})));
    assert_eq!(st, neutral_state());
    assert!(ColorState::default().is_empty());
    assert!(ColorState {
        active: Some(true),
        ..ColorState::default()
    }
    .is_empty());
}

#[test]
fn writes_merge_with_the_latest_value_of_each_part() {
    let a = set(json!({"lift": {"red": 0.1, "luma": 0.2}, "hue": 0.1}));
    let b = set(json!({"lift": {"red": 0.3}, "saturation": 0.5}));
    assert_eq!(
        a.then(&b),
        set(json!({"lift": {"red": 0.3, "luma": 0.2}, "hue": 0.1, "saturation": 0.5}))
    );
    let reset = set(json!({"reset": true}));
    assert_eq!(a.then(&reset), reset, "a reset drops what came before it");
    let after = reset.then(&b);
    assert!(after.reset);
    assert_eq!(after.lift.unwrap().red, Some(0.3));
}

#[test]
fn a_pending_write_shows_over_the_reported_state() {
    let st = neutral_state();
    let shown = st.with(&set(json!({"gain": {"blue": 3.0}})));
    assert_eq!(shown.gain.unwrap().blue, 3.0);
    assert_eq!(shown.gain.unwrap().red, 1.0);
    let mut moved = shown;
    moved.hue = Some(0.5);
    assert_eq!(moved.with(&set(json!({"reset": true}))), neutral_state());
    let no_hue = ColorState { hue: None, ..st };
    assert_eq!(no_hue.with(&set(json!({"hue": 0.5}))).hue, None);
}

#[test]
fn every_wheel_has_its_key_neutral_and_range() {
    for k in WheelKind::ALL {
        let (lo, hi) = k.range();
        assert!(lo <= k.neutral() && k.neutral() <= hi);
        let s = ColorSet::of_wheel(
            k,
            WheelSet {
                luma: Some(hi),
                ..WheelSet::default()
            },
        );
        assert_eq!(
            serde_json::to_value(s).unwrap(),
            json!({k.key(): {"luma": hi}})
        );
    }
}

fn formats() -> SupportedFormats {
    serde_json::from_value(json!({"supportedFormats": [
        {"codecs": ["ProRes:HQ", "BRaw:3_1", "BRaw:12_1", "BRaw:Q0", "BRaw:Q5"],
         "frameRates": ["25", "50", "59.94", "60"],
         "recordResolution": {"width": 4096, "height": 2160},
         "sensorResolution": {"width": 4096, "height": 2160}},
        {"codecs": ["ProRes:HQ", "BRaw:8_1", "BRaw:Q5"],
         "frameRates": ["25", "60", "120"],
         "recordResolution": {"width": 1920, "height": 1080},
         "sensorResolution": {"width": 2880, "height": 1512}},
        {"codecs": ["ProRes:HQ"],
         "frameRates": ["60"],
         "recordResolution": {"width": 3840, "height": 2160}}
    ]}))
    .unwrap()
}

fn format(rate: &str, w: i64, h: i64) -> Format {
    serde_json::from_value(json!({"codec": "ProRes:Proxy", "frameRate": rate,
        "recordResolution": {"width": w, "height": h}}))
    .unwrap()
}

#[test]
fn the_raw_codec_is_one_listed_for_the_current_format() {
    let f = formats();
    assert_eq!(
        raw_codec_for(&format("60", 4096, 2160), &f).as_deref(),
        Some("BRaw:12_1")
    );
    assert_eq!(
        raw_codec_for(&format("60", 1920, 1080), &f).as_deref(),
        Some("BRaw:8_1")
    );
    assert_eq!(raw_codec_for(&format("60", 3840, 2160), &f), None);
    assert_eq!(raw_codec_for(&format("120", 4096, 2160), &f), None);
    let mut other_area = format("60", 1920, 1080);
    other_area.sensor_resolution =
        serde_json::from_value(json!({"width": 1, "height": 1})).unwrap();
    assert_eq!(raw_codec_for(&other_area, &f), None);
    assert_eq!(raw_codec_for(&Format::default(), &f), None);
    assert!(is_raw("BRaw:Q0") && !is_raw("ProRes:HQ") && !is_raw("BR"));
}

#[test]
fn the_wire_is_additive() {
    // An older relay's state has no `color`; an older relay ignores the write's key.
    let old: RelayState = serde_json::from_value(json!({"online": true, "camera": "c",
        "params": {}, "caps": null, "fpsSupported": true, "version": "0.2.43"}))
    .unwrap();
    assert_eq!(old.color, None);
    assert_eq!(
        serde_json::to_value(SetRequest::default())
            .unwrap()
            .get("color"),
        None
    );
    let req = SetRequest {
        color: Some(Box::new(set(json!({"lift": {"red": 0.1}})))),
        ..SetRequest::default()
    };
    assert_eq!(
        serde_json::to_value(&req).unwrap()["color"],
        json!({"lift": {"red": 0.1}})
    );
    assert_eq!(summarize_set_request(&req), r#"color[lift={"red":0.1}]"#);
    let state = serde_json::to_value(neutral_state()).unwrap();
    assert_eq!(state["lumaMix"], 1.0);
    assert_eq!(state["active"], true);
    let answer: RawCodecAnswer =
        serde_json::from_value(json!({"ok": false, "refusal": "from-the-future"})).unwrap();
    assert_eq!(answer.refusal, Some(RawCodecRefusal::Unknown));
}

#[test]
fn a_preset_keeps_the_colour_and_an_old_one_leaves_it_alone() {
    let mut state = RelayState::offline("0");
    state.online = true;
    state.params.iso = Some(400);
    state.color = Some(ColorState {
        saturation: Some(0.4),
        ..neutral_state()
    });
    let v = values_from_state(&state).unwrap();
    assert_eq!(v.color.unwrap().saturation, Some(0.4));
    assert!(!v.color.unwrap().reset);

    let (req, skipped, _) = recall_request(&v, None, true, None, false);
    assert_eq!(req.color.as_deref(), v.color.as_ref());
    assert!(skipped.is_empty());
    // The colour does not move with the iris-only confirm.
    let (req, skipped, _) = recall_request(&v, None, true, None, true);
    assert_eq!((req.color, skipped.len()), (None, 0));
    // A camera without a corrector now: left out and named.
    let (req, skipped, _) = recall_request(&v, None, false, None, false);
    assert_eq!(req.color, None);
    assert_eq!(
        skipped,
        [SkippedKey {
            key: "color".into(),
            reason: KeySkip::NoCorrector
        }]
    );

    let old: PresetValues = serde_json::from_value(json!({"iso": 800})).unwrap();
    let (req, skipped, _) = recall_request(&old, None, true, None, false);
    assert_eq!((req.color, skipped.len()), (None, 0));
    assert_eq!(serde_json::to_value(&old).unwrap(), json!({"iso": 800}));

    let written = SetRequest {
        color: v.color.map(Box::new),
        ..SetRequest::default()
    };
    assert_eq!(not_applied_of(&written, &["color".into()]), ["color"]);
    assert!(not_applied_of(&SetRequest::default(), &["color".into()]).is_empty());
}

#[test]
fn confirming_the_iris_keeps_the_skipped_colour_on_the_line() {
    let skip = |key: &str, reason| SkippedKey {
        key: key.into(),
        reason,
    };
    let first = RecallAnswer {
        preset: "p".into(),
        results: vec![RecallResult::written(
            "cam1",
            vec![
                skip("aperture", KeySkip::Pgm),
                skip("color", KeySkip::NoCorrector),
            ],
            vec![],
            None,
        )],
    };
    let confirm = RecallAnswer {
        preset: "p".into(),
        results: vec![RecallResult::written("cam1", vec![], vec![], None)],
    };
    let merged = merge_results(&first, &confirm);
    assert_eq!(
        merged.results[0].skipped,
        [skip("color", KeySkip::NoCorrector)]
    );
    assert_eq!(merged.results[0].outcome, RecallOutcome::Partial);
}

#[test]
fn an_empty_write_is_empty() {
    assert!(ColorSet::default().is_empty());
    assert!(set(json!({"lift": {}})).is_empty());
    assert!(!set(json!({"reset": true})).is_empty());
    assert!(!ColorSet {
        contrast: Some(ContrastSet {
            pivot: Some(0.4),
            adjust: None
        }),
        ..ColorSet::default()
    }
    .is_empty());
}

#[test]
fn a_part_leaves_a_write_and_a_reset_is_spelled_out_first() {
    let s = set(json!({"reset": true, "hue": 0.25}));
    assert!(ColorResource::ALL.iter().all(|r| s.touches(*r)));
    let rest = s.without(ColorResource::Lift);
    assert!(!rest.touches(ColorResource::Lift) && !rest.reset);
    assert_eq!((rest.hue, rest.saturation), (Some(0.25), Some(1.0)));
    let none = ColorResource::ALL.iter().fold(s, |s, r| s.without(*r));
    assert!(none.is_empty());
}
