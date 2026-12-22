//! shading#90: the grader's words on the wire (docs/CONTRACT.md) and what an older reader does
//! with a word it does not know.

use bkshading_proto::grade::{
    GradeAdvice, GradeEvent, GradeMode, GradePut, GradeRefusal, GradeReport, GradeStatus,
};
use bkshading_proto::skin::SkinStatus;
use serde_json::{from_value, json, to_value};

#[test]
fn the_words_are_the_contracts() {
    assert_eq!(to_value(GradeMode::Propose).unwrap(), "propose");
    assert_eq!(to_value(GradeStatus::InLook).unwrap(), "in-look");
    assert_eq!(to_value(GradeStatus::NotHelping).unwrap(), "not-helping");
    assert_eq!(to_value(GradeAdvice::MoreLight).unwrap(), "more-light");
    assert_eq!(to_value(GradeEvent::Restored).unwrap(), "restored");
    assert_eq!(to_value(GradeRefusal::MaybeOnAir).unwrap(), "maybe-on-air");
    let put: GradePut = from_value(json!({ "strength": 40 })).unwrap();
    assert_eq!(
        (put.mode, put.strength, put.resume),
        (None, Some(40), false)
    );
    assert_eq!(to_value(put).unwrap(), json!({ "strength": 40 }));
}

#[test]
fn a_newer_services_words_do_not_break_an_older_panel() {
    let report: GradeReport = from_value(json!({
        "mode": "auto", "look": "film-warm", "strength": 100, "status": "dreaming",
        "onAir": true, "advice": "dance", "log": [{ "atMs": 5, "event": "sang" }]
    }))
    .unwrap();
    assert_eq!(report.status, GradeStatus::Unknown);
    assert_eq!(report.advice, Some(GradeAdvice::Unknown));
    assert_eq!(report.log[0].event, GradeEvent::Unknown);
    assert_eq!(report.corrector, None);
}

#[test]
fn a_reason_not_to_read_the_skin_is_the_graders_reason_too() {
    for why in [
        SkinStatus::NoPicture,
        SkinStatus::NoFace,
        SkinStatus::FaceTooSmall,
        SkinStatus::TooDark,
        SkinStatus::Overexposed,
        SkinStatus::ColouredLight,
        SkinStatus::NoWhiteBalance,
        SkinStatus::Measuring,
        SkinStatus::Failed,
    ] {
        assert_eq!(
            to_value(GradeStatus::from(why)).unwrap(),
            to_value(why).unwrap()
        );
    }
}
