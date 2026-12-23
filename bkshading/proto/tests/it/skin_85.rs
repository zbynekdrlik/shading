//! shading#85: the skin helper's wire shape as `docs/CONTRACT.md` writes it, and its colour maths.

use bkshading_proto::grade::GradeReport;
use bkshading_proto::skin::{
    cb_cr_of, hue_past, FaceBox, FaceSource, SkinColor, SkinProposal, SkinReading, SkinReference,
    SkinReport, SkinStatus, WhiteBalance,
};
use serde_json::json;

#[test]
fn the_report_has_the_contract_s_shape_and_leaves_out_what_it_does_not_know() {
    let color = SkinColor {
        hue: 140.5,
        saturation: 0.25,
    };
    let report = SkinReport {
        status: SkinStatus::Proposal,
        reading: Some(SkinReading {
            color,
            brightness: 0.5,
        }),
        target: Some(color),
        proposal: Some(SkinProposal {
            from: WhiteBalance {
                kelvin: 5600,
                tint: 0,
            },
            to: WhiteBalance {
                kelvin: 4700,
                tint: 6,
            },
        }),
        reference: Some(SkinReference {
            camera: "cam1".into(),
            color,
            saved_at_ms: 7,
        }),
        faces: Some(FaceSource::Autofocus),
        face: Some(FaceBox {
            x: 0.25,
            y: 0.5,
            width: 0.125,
            height: 0.25,
        }),
    };
    let wire = json!({
        "status": "proposal",
        "reading": {"hue": 140.5, "saturation": 0.25, "brightness": 0.5},
        "target": {"hue": 140.5, "saturation": 0.25},
        "proposal": {"from": {"kelvin": 5600, "tint": 0}, "to": {"kelvin": 4700, "tint": 6}},
        "reference": {"camera": "cam1", "hue": 140.5, "saturation": 0.25, "savedAtMs": 7},
        "faces": "autofocus",
        "face": {"x": 0.25, "y": 0.5, "width": 0.125, "height": 0.25},
    });
    assert_eq!(serde_json::to_value(&report).unwrap(), wire);
    assert_eq!(serde_json::from_value::<SkinReport>(wire).unwrap(), report);
    assert_eq!(
        serde_json::to_value(SkinReport::only(SkinStatus::NoFace)).unwrap(),
        json!({"status": "no-face"})
    );
}

#[test]
fn a_newer_service_s_status_does_not_break_an_older_panel() {
    let report: SkinReport = serde_json::from_value(json!({"status": "too-many-faces"})).unwrap();
    assert_eq!(report, SkinReport::only(SkinStatus::Unknown));
}

#[test]
fn the_primary_colours_lie_where_the_vectorscope_has_them() {
    let hue = |rgb| {
        let (cb, cr) = cb_cr_of(rgb).unwrap();
        SkinColor::from_cb_cr(cb, cr).hue.round()
    };
    assert_eq!(hue([1.0, 0.0, 0.0]), 103.0);
    assert_eq!(hue([1.0, 1.0, 0.0]), 175.0);
    assert_eq!(hue([0.0, 0.0, 1.0]), 355.0);
    assert_eq!(cb_cr_of([0.0; 3]), None);
}

#[test]
fn a_colour_survives_the_way_to_rgb_and_the_exposure_does_not_change_it() {
    let skin = SkinColor {
        hue: 123.0,
        saturation: 0.2,
    };
    for light in [0.1, 0.7] {
        let (cb, cr) = cb_cr_of(skin.rgb().map(|v| v * light)).unwrap();
        assert!(SkinColor::from_cb_cr(cb, cr).distance(&skin) < 1e-9);
    }
}

#[test]
fn the_angle_between_hues_goes_the_short_way_round() {
    assert_eq!(hue_past(10.0, 350.0), 20.0);
    assert_eq!(hue_past(350.0, 10.0), -20.0);
}

#[test]
fn the_grader_s_report_names_who_found_the_face_too() {
    let wire = |faces: &str| {
        json!({"mode": "auto", "look": "natural", "strength": 100, "status": "in-look",
               "onAir": null, "corrector": null, "faces": faces,
               "face": {"x": 0.0, "y": 0.5, "width": 0.25, "height": 0.5}, "log": []})
    };
    let read = |v| serde_json::from_value::<GradeReport>(v).unwrap();
    let report = read(wire("own"));
    assert_eq!(report.faces, Some(FaceSource::Own));
    assert_eq!(serde_json::to_value(&report).unwrap(), wire("own"));
    assert_eq!(read(wire("a-new-one")).faces, Some(FaceSource::Unknown));
}
