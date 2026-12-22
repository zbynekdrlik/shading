//! shading#86: the chart's words on the wire (docs/CONTRACT.md) and what an older reader does with
//! a word it does not know.

use bkshading_proto::chart::{ChartAdvice, ChartRead, ChartReport, ChartRole, ChartStatus};
use bkshading_proto::grade::GradeEvent;
use serde_json::{from_value, json, to_value};

#[test]
fn the_words_are_the_contracts() {
    assert_eq!(to_value(ChartStatus::NotAChart).unwrap(), "not-a-chart");
    assert_eq!(to_value(ChartStatus::UnevenLight).unwrap(), "uneven-light");
    assert_eq!(to_value(ChartRole::First).unwrap(), "first");
    assert_eq!(to_value(ChartAdvice::MoreLight).unwrap(), "more-light");
    assert_eq!(to_value(GradeEvent::Matched).unwrap(), "matched");
    assert_eq!(to_value(ChartRead::default()).unwrap(), json!({}));
}

#[test]
fn a_report_has_camel_case_keys_and_leaves_out_what_there_is_not() {
    let wire = json!({
        "status": "changed", "role": "other", "taken": 0, "needed": 5, "takenMs": 7,
        "reference": { "camera": "cam1", "takenMs": 3 }, "referenceMoved": false,
        "limited": false, "fits": false, "keeps": false,
        "match": { "reference": "cam1", "savedMs": 9, "expected": { "mean": 1.0, "worst": 2.0 } },
        "undo": true, "automatic": false, "onAir": null, "corrector": true
    });
    let report: ChartReport = from_value(wire.clone()).unwrap();
    assert_eq!(report.matched.as_ref().unwrap().saved_ms, 9);
    assert_eq!(to_value(report).unwrap(), wire);
}

#[test]
fn a_newer_services_words_do_not_break_an_older_panel() {
    let report: ChartReport = from_value(json!({
        "status": "dreaming", "role": "boss", "advice": "dance", "new": 1
    }))
    .unwrap();
    assert_eq!(report.status, ChartStatus::Unknown);
    assert_eq!(report.role, ChartRole::Unknown);
    assert_eq!(report.advice, Some(ChartAdvice::Unknown));
}
