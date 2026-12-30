//! shading#69: the preset rules (pure). A preset is a whole scene; a recall writes each target
//! camera its OWN stored values, keeps the iris of a camera in PGM unless the operator confirmed
//! it, and names every camera it left out.

use std::collections::BTreeMap;

use bkshading_proto::preset::*;
use bkshading_proto::wire::{
    CameraCaps, CameraView, ControlStatus, FpsSync, RelayState, SetRequest, ShadingParams, Tally,
    Transport,
};

fn view(id: &str, av: f64, iso: i64, tally: Option<Tally>, online: bool) -> CameraView {
    CameraView {
        id: id.into(),
        label: id.into(),
        transport: Transport::CamboxRelay,
        has_preview: false,
        preview_live: false,
        reachable: true,
        relay_refused: false,
        grab_fps: None,
        grab_fps_desync: false,
        fps_sync: FpsSync::Unknown,
        fps_align_settable: false,
        state: Some(RelayState {
            online,
            camera: Some("Pocket 4K".into()),
            params: ShadingParams {
                aperture_av: Some(av),
                iso: Some(iso),
                kelvin: Some(5600),
                tint: Some(3),
                shutter: Some(100),
                ..ShadingParams::default()
            },
            caps: Some(CameraCaps {
                iso_choices: vec![100, 200, 400, 800],
                fnumber_choices: vec![2.8, 4.0, 5.6, 8.0],
                shutter_choices: vec![50, 100],
                fps_choices: vec![],
                fps_min: 5,
                fps_max: 60,
                kelvin_min: 2500,
                kelvin_max: 10000,
            }),
            fps_supported: true,
            capture_fps: None,
            version: "0.2.37".into(),
            not_applied: vec![],
            offline_reason: None,
            not_applied_reason: Default::default(),
            outside_changes: vec![],
            bluetooth: None,
            lut: None,
            color: None,
            recording: None,
        }),
        registration: None,
        address: None,
        tally,
        control: if online {
            ControlStatus::Ok
        } else {
            ControlStatus::CameraOffline
        },
        expected_shutter: None,
        shutter_mismatch: false,
        expected_display_lut: Default::default(),
        lut_mismatch: false,
        record: None,
    }
}

/// AV of an f-number.
fn av(f: f64) -> f64 {
    2.0 * f.log2()
}

fn scene() -> Preset {
    let views = [
        view("cam1", av(4.0), 400, None, true),
        view("cam2", av(8.0), 800, None, true),
    ];
    let (cameras, missing) = capture(&views);
    assert!(missing.is_empty());
    Preset {
        name: "Kázeň".into(),
        saved_at_ms: 1,
        cameras,
    }
}

#[test]
fn a_save_captures_every_online_cameras_own_values_and_names_the_rest() {
    let views = [
        view("cam1", av(4.0), 400, None, true),
        view("cam2", av(8.0), 800, None, true),
        view("cam3", av(5.6), 200, None, false),
    ];
    let (cameras, missing) = capture(&views);
    assert_eq!(missing, vec!["cam3".to_string()]);
    assert_eq!(cameras["cam1"].f_number, Some(4.0));
    assert_eq!(cameras["cam1"].iso, Some(400));
    assert_eq!(cameras["cam2"].f_number, Some(8.0));
    assert_eq!(cameras["cam2"].iso, Some(800));
    assert_eq!(cameras["cam2"].kelvin, Some(5600));
    assert_eq!(cameras["cam2"].tint, Some(3));
    assert_eq!(cameras["cam2"].shutter, Some(100));
}

#[test]
fn names_are_trimmed_and_bounded() {
    assert_eq!(clean_name("  Kázeň  ").unwrap(), "Kázeň");
    assert_eq!(clean_name("   "), Err(PresetRefusal::InvalidName));
    assert_eq!(clean_name("a\nb"), Err(PresetRefusal::InvalidName));
    assert!(clean_name(&"ž".repeat(MAX_NAME_CHARS)).is_ok());
    assert_eq!(
        clean_name(&"ž".repeat(MAX_NAME_CHARS + 1)),
        Err(PresetRefusal::InvalidName)
    );
}

#[test]
fn a_save_of_an_existing_name_replaces_it_in_place() {
    let list = PresetList::default();
    let one: BTreeMap<_, _> = [("cam1".to_string(), scene().cameras["cam1"].clone())].into();
    let (list, over) = apply_save(&list, "A", one.clone(), 1).unwrap();
    assert!(!over);
    let (list, _) = apply_save(&list, "B", one.clone(), 2).unwrap();
    let (list, over) = apply_save(&list, " A ", scene().cameras, 3).unwrap();
    assert!(over);
    let names: Vec<_> = list.presets.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["A", "B"]);
    assert_eq!(list.presets[0].saved_at_ms, 3);
    assert_eq!(list.presets[0].cameras.len(), 2);
}

#[test]
fn a_save_with_no_values_or_past_the_cap_is_refused() {
    let list = PresetList::default();
    assert_eq!(
        apply_save(&list, "A", BTreeMap::new(), 1),
        Err(PresetRefusal::NoValues)
    );
    let mut full = PresetList::default();
    for i in 0..MAX_PRESETS {
        full = apply_save(&full, &format!("p{i}"), scene().cameras, 1)
            .unwrap()
            .0;
    }
    assert_eq!(
        apply_save(&full, "one more", scene().cameras, 1),
        Err(PresetRefusal::Full)
    );
    // Overwriting at the cap still works.
    assert!(apply_save(&full, "p0", scene().cameras, 2).is_ok());
}

#[test]
fn delete_removes_only_the_named_preset() {
    let (list, _) = apply_save(&PresetList::default(), "A", scene().cameras, 1).unwrap();
    let (list, _) = apply_save(&list, "B", scene().cameras, 1).unwrap();
    let left = apply_delete(&list, "A").unwrap();
    assert_eq!(left.presets.len(), 1);
    assert_eq!(left.presets[0].name, "B");
    assert_eq!(apply_delete(&left, "A"), Err(PresetRefusal::NotFound));
}

#[test]
fn a_recall_onto_all_gives_each_camera_its_own_values() {
    let views = [
        view("cam1", av(5.6), 200, None, true),
        view("cam2", av(5.6), 200, None, true),
    ];
    let plan = plan_recall(
        &scene(),
        &views,
        &RecallRequest {
            all: true,
            ..Default::default()
        },
        TallyKnowledge::Known,
    )
    .unwrap();
    assert_eq!(plan.len(), 2);
    let cam1 = plan[0].write.as_ref().unwrap();
    let cam2 = plan[1].write.as_ref().unwrap();
    // grid [2.8, 4.0, 5.6, 8.0]: f/4.0 = index 1, f/8.0 = index 3.
    assert_eq!(cam1.aperture_norm, Some(1.0 / 3.0));
    assert_eq!(cam1.iso, Some(400));
    assert_eq!(cam2.aperture_norm, Some(1.0));
    assert_eq!(cam2.iso, Some(800));
    assert_eq!(cam2.shutter, Some(100));
    assert_eq!(cam2.kelvin, Some(5600));
    assert_eq!(cam2.tint, Some(3));
    assert_eq!(cam2.aperture_step, None);
    assert_eq!(cam2.auto_wb, None);
}

#[test]
fn a_recall_onto_one_camera_writes_only_that_one() {
    let views = [
        view("cam1", av(5.6), 200, None, true),
        view("cam2", av(5.6), 200, None, true),
    ];
    let plan = plan_recall(
        &scene(),
        &views,
        &RecallRequest {
            cameras: vec!["cam2".into(), "cam2".into()],
            ..Default::default()
        },
        TallyKnowledge::Known,
    )
    .unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].id, "cam2");
    assert_eq!(plan[0].write.as_ref().unwrap().iso, Some(800));
}

#[test]
fn a_camera_in_pgm_keeps_its_iris_unless_confirmed() {
    let views = [
        view("cam1", av(5.6), 200, Some(Tally::Pgm), true),
        view("cam2", av(5.6), 200, Some(Tally::Pvw), true),
    ];
    let all = RecallRequest {
        all: true,
        ..Default::default()
    };
    let plan = plan_recall(&scene(), &views, &all, TallyKnowledge::Known).unwrap();
    let pgm = &plan[0];
    let w = pgm.write.as_ref().unwrap();
    assert_eq!(w.aperture_norm, None, "PGM iris must not move");
    assert_eq!(w.iso, Some(400), "the other values still go");
    assert_eq!(
        pgm.skipped,
        vec![SkippedKey {
            key: "aperture".into(),
            reason: KeySkip::Pgm
        }]
    );
    // PVW is not live: its iris moves.
    assert_eq!(plan[1].write.as_ref().unwrap().aperture_norm, Some(1.0));

    let confirmed = RecallRequest {
        cameras: vec!["cam1".into()],
        confirm_pgm: vec!["cam1".into()],
        ..Default::default()
    };
    let plan = plan_recall(&scene(), &views, &confirmed, TallyKnowledge::Known).unwrap();
    assert_eq!(
        plan[0].write.as_ref().unwrap().aperture_norm,
        Some(1.0 / 3.0)
    );
    assert!(plan[0].skipped.is_empty());
}

#[test]
fn absent_offline_and_unknown_cameras_are_skipped_and_named() {
    let views = [
        view("cam1", av(5.6), 200, None, false),
        view("cam3", av(5.6), 200, None, true),
    ];
    let req = RecallRequest {
        cameras: vec!["cam1".into(), "cam3".into(), "cam9".into()],
        ..Default::default()
    };
    let plan = plan_recall(&scene(), &views, &req, TallyKnowledge::Known).unwrap();
    assert_eq!(plan[0].write, Err(RecallSkip::Offline));
    assert_eq!(plan[1].write, Err(RecallSkip::NotInPreset));
    assert_eq!(plan[2].write, Err(RecallSkip::UnknownCamera));
}

#[test]
fn a_pgm_camera_with_only_an_iris_stored_has_nothing_to_write() {
    let preset = Preset {
        name: "x".into(),
        saved_at_ms: 0,
        cameras: [(
            "cam1".to_string(),
            PresetValues {
                f_number: Some(4.0),
                ..Default::default()
            },
        )]
        .into(),
    };
    let views = [view("cam1", av(5.6), 200, Some(Tally::Pgm), true)];
    let plan = plan_recall(
        &preset,
        &views,
        &RecallRequest {
            all: true,
            ..Default::default()
        },
        TallyKnowledge::Known,
    )
    .unwrap();
    assert_eq!(plan[0].write, Err(RecallSkip::NothingToWrite));
    assert_eq!(plan[0].skipped[0].reason, KeySkip::Pgm);
}

#[test]
fn an_off_grid_fnumber_maps_onto_the_nearest_listed_stop_at_the_recall() {
    let values = PresetValues {
        f_number: Some(4.4),
        ..Default::default()
    };
    let caps = view("cam1", 0.0, 0, None, true)
        .state
        .unwrap()
        .caps
        .unwrap();
    let (req, skipped, _) = recall_request(&values, Some(&caps), false, None, false);
    // 4.4 is nearer 4.0 than 5.6 in stops.
    assert_eq!(req.aperture_norm, Some(1.0 / 3.0));
    assert!(skipped.is_empty());
    let (req, skipped, _) = recall_request(&values, None, false, None, false);
    assert_eq!(req, SetRequest::default());
    assert_eq!(skipped[0].reason, KeySkip::NoGrid);
}

#[test]
fn an_empty_recall_is_refused() {
    assert_eq!(
        plan_recall(
            &scene(),
            &[],
            &RecallRequest::default(),
            TallyKnowledge::Off
        )
        .unwrap_err(),
        PresetRefusal::NoTargets
    );
}

#[test]
fn only_this_writes_not_applied_keys_count() {
    let w = SetRequest {
        iso: Some(400),
        aperture_norm: Some(0.5),
        ..Default::default()
    };
    let na = vec![
        "kelvin".to_string(),
        "iso".to_string(),
        "apertureNorm".to_string(),
        "iso".to_string(),
    ];
    assert_eq!(not_applied_of(&w, &na), ["iso", "apertureNorm"]);
    let ok = RecallResult::written("cam1", vec![], vec![], None);
    assert_eq!(ok.outcome, RecallOutcome::Applied);
    let part = RecallResult::written("cam1", vec![], vec!["iso".into()], None);
    assert_eq!(part.outcome, RecallOutcome::Partial);
}

#[test]
fn the_wire_shapes_are_camel_case_and_refusals_round_trip() {
    let json = serde_json::to_value(scene()).unwrap();
    assert_eq!(json["cameras"]["cam1"]["fNumber"], 4.0);
    assert!(json["savedAtMs"].is_number());
    let r: RecallRequest =
        serde_json::from_str(r#"{"cameras":["cam1"],"confirmPgm":["cam1"]}"#).unwrap();
    assert_eq!(r.confirm_pgm, ["cam1"]);
    let res = RecallResult::skipped(
        "cam1",
        RecallSkip::NotInPreset,
        vec![SkippedKey {
            key: "aperture".into(),
            reason: KeySkip::Pgm,
        }],
    );
    let v = serde_json::to_value(&res).unwrap();
    assert_eq!(v["skip"], "not-in-preset");
    assert_eq!(v["skipped"][0]["reason"], "pgm");
    assert!(res.awaits_pgm_confirm());
    for r in [
        PresetRefusal::InvalidName,
        PresetRefusal::NotFound,
        PresetRefusal::Full,
        PresetRefusal::NoValues,
        PresetRefusal::NoTargets,
        PresetRefusal::Malformed,
    ] {
        assert_eq!(PresetRefusal::from_text(r.text()), Some(r));
    }
}

#[test]
fn av_round_trips_to_the_fnumber() {
    assert_eq!(av_to_fnumber(av(5.6)), Some(5.6));
    assert_eq!(av_to_fnumber(f64::NAN), None);
}

#[test]
fn an_unknown_tally_holds_every_iris_until_confirmed() {
    // A configured tally that is failing: no camera carries `pgm`, but the one on air cannot be
    // told, so no iris moves without the operator's confirmation.
    let views = [
        view("cam1", av(5.6), 200, None, true),
        view("cam2", av(5.6), 200, None, true),
    ];
    let all = RecallRequest {
        all: true,
        confirm_pgm: vec!["cam2".into()],
        ..Default::default()
    };
    let plan = plan_recall(&scene(), &views, &all, TallyKnowledge::Unknown).unwrap();
    assert_eq!(plan[0].write.as_ref().unwrap().aperture_norm, None);
    assert_eq!(plan[0].skipped[0].reason, KeySkip::TallyUnknown);
    assert_eq!(plan[0].write.as_ref().unwrap().iso, Some(400));
    assert_eq!(
        plan[1].write.as_ref().unwrap().aperture_norm,
        Some(1.0),
        "confirmed"
    );
    // No tally configured: nothing to hold.
    let plan = plan_recall(&scene(), &views, &all, TallyKnowledge::Off).unwrap();
    assert_eq!(
        plan[0].write.as_ref().unwrap().aperture_norm,
        Some(1.0 / 3.0)
    );
    let r = RecallResult::written("cam1", plan[0].skipped.clone(), vec![], None);
    assert!(r.awaits_pgm_confirm() == !plan[0].skipped.is_empty());
}

#[test]
fn the_confirm_writes_only_the_iris_and_merges_into_the_answer() {
    let views = [view("cam1", av(5.6), 200, Some(Tally::Pgm), true)];
    let confirm = RecallRequest {
        cameras: vec!["cam1".into()],
        confirm_pgm: vec!["cam1".into()],
        only_aperture: true,
        ..Default::default()
    };
    let plan = plan_recall(&scene(), &views, &confirm, TallyKnowledge::Known).unwrap();
    let w = plan[0].write.as_ref().unwrap();
    assert_eq!(w.aperture_norm, Some(1.0 / 3.0));
    assert_eq!(
        (w.iso, w.shutter, w.kelvin, w.tint),
        (None, None, None, None)
    );

    let first = RecallAnswer {
        preset: "A".into(),
        results: vec![
            RecallResult::written(
                "cam1",
                vec![SkippedKey {
                    key: "aperture".into(),
                    reason: KeySkip::Pgm,
                }],
                vec!["iso".into()],
                None,
            ),
            RecallResult::written("cam2", vec![], vec![], None),
        ],
    };
    let confirmed = RecallAnswer {
        preset: "A".into(),
        results: vec![RecallResult::written("cam1", vec![], vec![], None)],
    };
    let merged = merge_results(&first, &confirmed);
    assert_eq!(merged.results.len(), 2, "cam2's line stays");
    assert_eq!(
        merged.results[0].outcome,
        RecallOutcome::Partial,
        "the ISO was still not taken"
    );
    assert_eq!(merged.results[0].not_applied, ["iso"]);
    assert!(merged.results[0].skipped.is_empty());
    let clean = RecallAnswer {
        preset: "A".into(),
        results: vec![RecallResult::written("cam1", vec![], vec![], None)],
    };
    assert_eq!(
        merge_results(&clean, &confirmed).results[0].outcome,
        RecallOutcome::Applied
    );
}

#[test]
fn an_aperture_landing_on_another_stop_is_partial_with_both_values() {
    let caps = view("cam1", 0.0, 0, None, true)
        .state
        .unwrap()
        .caps
        .unwrap();
    let values = PresetValues {
        f_number: Some(4.4),
        ..Default::default()
    };
    let (_, _, rounded) = recall_request(&values, Some(&caps), false, None, false);
    assert_eq!(
        rounded,
        Some(ApertureRounded {
            stored: 4.4,
            written: 4.0
        })
    );
    let exact = PresetValues {
        f_number: Some(4.02),
        ..Default::default()
    };
    assert_eq!(
        recall_request(&exact, Some(&caps), false, None, false).2,
        None
    );
    let r = RecallResult::written("cam1", vec![], vec![], rounded);
    assert_eq!(r.outcome, RecallOutcome::Partial);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["apertureRounded"]["stored"], 4.4);
}

#[test]
fn a_newer_services_words_still_parse() {
    let r: RecallResult = serde_json::from_str(
        r#"{"id":"cam1","outcome":"later","skip":"new-skip","skipped":[{"key":"aperture","reason":"new"}]}"#,
    )
    .unwrap();
    assert_eq!(r.outcome, RecallOutcome::Unknown);
    assert_eq!(r.skip, Some(RecallSkip::Unknown));
    assert_eq!(r.skipped[0].reason, KeySkip::Unknown);
}

#[test]
fn a_recall_names_at_most_the_target_cap() {
    let req = RecallRequest {
        cameras: (0..200).map(|i| format!("cam{i}")).collect(),
        ..Default::default()
    };
    assert_eq!(recall_targets(&[], &req).len(), MAX_RECALL_TARGETS);
}

#[test]
fn a_confirm_that_wrote_nothing_keeps_the_held_iris_and_says_why() {
    let held = vec![SkippedKey {
        key: "aperture".into(),
        reason: KeySkip::Pgm,
    }];
    let first = RecallAnswer {
        preset: "A".into(),
        results: vec![RecallResult::written("cam1", held.clone(), vec![], None)],
    };
    let gone = RecallAnswer {
        preset: "A".into(),
        results: vec![RecallResult::skipped("cam1", RecallSkip::Offline, vec![])],
    };
    let m = merge_results(&first, &gone);
    assert_eq!(
        m.results[0].outcome,
        RecallOutcome::Partial,
        "never 'nastavené'"
    );
    assert_eq!(m.results[0].skipped, held, "the iris is still held");
    assert_eq!(m.results[0].reason.as_deref(), Some("camera-offline"));
    let failed = RecallAnswer {
        preset: "A".into(),
        results: vec![RecallResult::failed(
            "cam1",
            vec![],
            "relay-unreachable".into(),
        )],
    };
    let m = merge_results(&first, &failed);
    assert_eq!(m.results[0].outcome, RecallOutcome::Partial);
    assert_eq!(m.results[0].reason.as_deref(), Some("relay-unreachable"));
}

#[test]
fn a_failed_line_offers_no_iris_only_confirm() {
    let held = vec![SkippedKey {
        key: "aperture".into(),
        reason: KeySkip::Pgm,
    }];
    assert!(
        !RecallResult::failed("cam1", held.clone(), "relay-unreachable".into())
            .awaits_pgm_confirm()
    );
    assert!(RecallResult::written("cam1", held, vec![], None).awaits_pgm_confirm());
}

#[test]
fn an_unknown_tally_holds_only_cameras_the_tally_can_name() {
    assert!(has_tally_number("cam7"));
    assert!(!has_tally_number("handheld-1"));
    assert!(!has_tally_number("cam"));
    let mut preset = scene();
    preset
        .cameras
        .insert("handheld-1".into(), preset.cameras["cam1"].clone());
    let views = [view("handheld-1", av(5.6), 200, None, true)];
    let req = RecallRequest {
        all: true,
        ..Default::default()
    };
    let plan = plan_recall(&preset, &views, &req, TallyKnowledge::Unknown).unwrap();
    assert_eq!(
        plan[0].write.as_ref().unwrap().aperture_norm,
        Some(1.0 / 3.0)
    );
}

#[test]
fn a_recall_gives_one_cameras_colours_to_the_others_and_nothing_else() {
    use bkshading_proto::color::{ColorSet, ColorState};
    let look = ColorSet {
        saturation: Some(1.1),
        ..ColorSet::neutral()
    };
    let part = |color| PresetValues {
        f_number: Some(4.0),
        iso: Some(400),
        kelvin: Some(5050),
        color,
        ..PresetValues::default()
    };
    let preset = Preset {
        name: "ai farby".into(),
        saved_at_ms: 1,
        cameras: [
            ("cam1".to_string(), part(None)),
            ("cam6".to_string(), part(Some(ColorSet::neutral()))),
            ("cam7".to_string(), part(Some(look))),
        ]
        .into(),
    };
    let mut cam6 = view("cam6", av(5.6), 200, Some(Tally::Pgm), true);
    cam6.state.as_mut().unwrap().color = Some(ColorState {
        saturation: Some(1.0),
        ..ColorState::default()
    });
    // It is not in the preset at all, and has no corrector.
    let cam2 = view("cam2", av(5.6), 200, None, true);
    let views = [cam6, cam2];
    let req = |from: &str| RecallRequest {
        all: true,
        look_from: Some(from.into()),
        ..RecallRequest::default()
    };
    let plan = plan_recall(&preset, &views, &req("cam7"), TallyKnowledge::Known).unwrap();
    let only_look = SetRequest {
        color: Some(Box::new(look)),
        ..SetRequest::default()
    };
    assert_eq!(plan[0].write, Ok(only_look));
    assert!(plan[0].skipped.is_empty(), "no iris is held back");
    assert_eq!(plan[1].write, Err(RecallSkip::NothingToWrite));
    assert_eq!(plan[1].skipped[0].reason, KeySkip::NoCorrector);
    for from in ["cam1", "cam9"] {
        let refused = plan_recall(&preset, &views, &req(from), TallyKnowledge::Known);
        assert_eq!(refused, Err(PresetRefusal::NoLook));
    }
    assert!(look.is_look() && !ColorSet::neutral().is_look() && !ColorSet::default().is_look());
}
