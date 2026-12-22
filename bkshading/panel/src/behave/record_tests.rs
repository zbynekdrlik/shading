use super::*;
use crate::behave::steppers::tests::cam as online;
use bkshading_proto::record::RecordWord;

const PAGE: Page = Page {
    connected: true,
    service_off: false,
};

fn card(seconds: i64) -> Option<Card> {
    Some(Card {
        remaining_seconds: Some(seconds),
        ..Card::default()
    })
}

/// `cam<n>` that says `state`, with what the service knows.
fn cam(n: u32, state: Option<RecordWord>, card: Option<Card>, record: RecordView) -> CameraView {
    let mut c = online();
    (c.id, c.label) = (format!("cam{n}"), format!("CAM{n}"));
    c.record = Some(record);
    c.state.as_mut().unwrap().recording = state.map(|state| RecordingState {
        state,
        no_card: card.is_none(),
        card,
    });
    c
}

fn wanted(alarm: Option<RecordAlarm>) -> RecordView {
    RecordView {
        wanted: true,
        expected: true,
        alarm,
        ..RecordView::default()
    }
}

fn running(seconds: u64) -> RecordView {
    RecordView {
        elapsed_seconds: Some(seconds),
        ..wanted(None)
    }
}

fn idle(n: u32) -> CameraView {
    cam(n, Some(RecordWord::Idle), card(7560), RecordView::default())
}

fn on(n: u32) -> CameraView {
    cam(n, Some(RecordWord::Recording), card(7560), running(3723))
}

#[test]
fn a_stop_needs_a_second_press_that_is_no_double_tap() {
    assert_eq!(stop_press(None, 1000.0), StopPress::Arm);
    assert_eq!(stop_press(Some(1000.0), 1200.0), StopPress::Ignore);
    assert_eq!(stop_press(Some(1000.0), 1600.0), StopPress::Go);
    assert_eq!(stop_press(Some(1000.0), 5999.0), StopPress::Go);
    assert_eq!(stop_press(Some(1000.0), 6000.0), StopPress::Arm);
}

#[test]
fn a_recording_camera_shows_its_time_and_what_is_left() {
    let l = line(&on(1), PAGE);
    assert_eq!(l.tone, Tone::Recording);
    assert_eq!(l.what, "NAHRÁVA 1:02:03");
    assert_eq!(l.more, "Na karte ešte 2 h 6 min");
    assert_eq!((l.offers, l.retry), (Some(RecordPress::Stop), false));
    let mut c = on(1);
    c.record.as_mut().unwrap().at_least = true;
    assert_eq!(line(&c, PAGE).what, "NAHRÁVA 1:02:03+");
}

#[test]
fn a_low_card_is_seen_while_it_records() {
    let rec = RecordView {
        alarm: Some(RecordAlarm::CardLow),
        ..running(60)
    };
    let l = line(
        &cam(1, Some(RecordWord::Recording), card(779), rec.clone()),
        PAGE,
    );
    assert_eq!(
        (l.tone, l.more.as_str()),
        (Tone::Low, "⚠ Na karte už len 12 min")
    );
    assert_eq!(l.what, "NAHRÁVA 0:01:00");
}

#[test]
fn an_idle_camera_says_what_its_card_takes() {
    let more = |c| line(&c, PAGE).more;
    assert_eq!(more(idle(1)), "Na karte je miesto na 2 h 6 min");
    let none = RecordView::default;
    assert_eq!(
        more(cam(1, Some(RecordWord::Idle), None, none())),
        "Bez karty"
    );
    let full = cam(1, Some(RecordWord::Idle), card(0), none());
    assert_eq!(more(full), "Karta je plná");
    let unknown = cam(1, Some(RecordWord::Idle), Some(Card::default()), none());
    assert_eq!(more(unknown), "Miesto na karte nevieme");
    assert_eq!(line(&idle(1), PAGE).offers, Some(RecordPress::Start));
}

#[test]
fn a_camera_that_should_record_and_does_not_is_an_alarm() {
    let at = |a| {
        line(
            &cam(1, Some(RecordWord::Idle), card(9), wanted(Some(a))),
            PAGE,
        )
    };
    for (alarm, more) in [
        (RecordAlarm::NotRecording, "Mala by nahrávať"),
        (RecordAlarm::NoCard, "Bez karty"),
        (RecordAlarm::CardFull, "Karta je plná"),
    ] {
        let l = at(alarm);
        assert_eq!((l.tone, l.what.as_str()), (Tone::Alarm, "⚠ NENAHRÁVA"));
        assert_eq!(l.more, more);
        assert!(l.retry && l.offers == Some(RecordPress::Stop));
    }
    let l = line(&cam(1, None, None, wanted(Some(RecordAlarm::Silent))), PAGE);
    assert_eq!((l.tone, l.what.as_str()), (Tone::Alarm, "⚠ NEVIEME"));
}

#[test]
fn a_camera_that_says_nothing_never_looks_idle_or_recording() {
    let silent = cam(1, None, None, RecordView::default());
    let l = line(&silent, PAGE);
    assert_eq!(l.what, "Nevieme, či nahráva");
    assert_eq!(l.tone, Tone::Quiet);
    let mut gone = silent.clone();
    (gone.reachable, gone.state) = (false, None);
    assert_eq!(line(&gone, PAGE).more, "Kamera neodpovedá");
    // Also when the page itself lost the service: its last word may be long untrue.
    let lost = Page {
        connected: false,
        ..PAGE
    };
    let l = line(&on(1), lost);
    assert_eq!(
        (l.tone, l.what.as_str()),
        (Tone::Quiet, "Nevieme, či nahráva")
    );
    assert!(summary(&[on(1)], &[], lost).text.starts_with("Nevieme"));
    let off = Page {
        service_off: true,
        ..PAGE
    };
    assert_eq!(line(&on(1), off).what, "Nevieme, či nahráva");
}

#[test]
fn a_bluetooth_camera_offers_nothing() {
    let mut c = cam(1, None, None, RecordView::default());
    c.state.as_mut().unwrap().bluetooth = Some(bkshading_proto::bluetooth::RelayBluetooth {
        transport: RelayTransport::Ble,
        ..Default::default()
    });
    let l = line(&c, PAGE);
    assert_eq!(
        (l.what.as_str(), l.offers),
        ("Nahrávanie cez Bluetooth nie je", None)
    );
    assert_eq!(summary(&[c, on(2)], &[], PAGE).text, "Nahráva 1 z 1");
}

#[test]
fn a_press_under_way_is_said() {
    let mut c = idle(1);
    c.record.as_mut().unwrap().working = Some(RecordPress::Start);
    let l = line(&c, PAGE);
    assert_eq!(l.what, "Zapínam nahrávanie…");
    assert_eq!(l.offers, Some(RecordPress::Stop));
    let mut c = on(1);
    c.record.as_mut().unwrap().working = Some(RecordPress::Stop);
    let l = line(&c, PAGE);
    assert_eq!(l.offers, Some(RecordPress::Stop), "no start in its place");
    assert_eq!(l.working, Some(RecordPress::Stop));
}

#[test]
fn the_summary_counts_and_names_the_others() {
    let text = |cams: &[CameraView]| summary(cams, &["cam9".into()], PAGE).text;
    assert_eq!(text(&[idle(1), idle(2)]), "Nenahráva žiadna kamera");
    assert_eq!(
        text(&[on(1), on(2), idle(9)]),
        "Nahráva 2 z 2",
        "cam9 is hidden"
    );
    assert_eq!(
        text(&[on(1), on(9)]),
        "Nahráva 2 z 2",
        "a hidden one records"
    );
    let silent = |n| cam(n, None, None, RecordView::default());
    assert_eq!(
        text(&[on(1), idle(2), silent(3)]),
        "Nahráva 1 z 3 · nenahráva: CAM2 · nevieme, či nahráva: CAM3"
    );
    assert_eq!(
        text(&[idle(2), silent(3)]),
        "Nenahráva: CAM2 · nevieme, či nahráva: CAM3"
    );
    assert_eq!(text(&[silent(3)]), "Nevieme, či nahráva: CAM3");
}

#[test]
fn the_summary_puts_every_alarm_first_hidden_cameras_too() {
    let no_card = cam(
        2,
        Some(RecordWord::Idle),
        None,
        wanted(Some(RecordAlarm::NoCard)),
    );
    let silent = cam(3, None, None, wanted(Some(RecordAlarm::Silent)));
    let low = RecordView {
        alarm: Some(RecordAlarm::CardLow),
        ..running(60)
    };
    let low = cam(4, Some(RecordWord::Recording), card(600), low);
    let s = summary(&[on(1), no_card, silent, low], &["cam2".into()], PAGE);
    assert!(s.alarm);
    assert_eq!(
        s.text,
        "⚠ NENAHRÁVA: CAM2 (bez karty) · NEVIEME, ČI NAHRÁVA: CAM3 · KONČÍ KARTA: CAM4 (10 min) \
         · Nahráva 2 z 4"
    );
}

#[test]
fn a_camera_that_should_record_and_is_silent_is_named_before_its_alarm() {
    let text = |cams: &[CameraView]| summary(cams, &["cam2".into()], PAGE).text;
    let lost = |n| cam(n, None, None, wanted(None));
    assert_eq!(text(&[lost(1)]), "Nevieme, či nahráva: CAM1");
    assert_eq!(
        text(&[on(1), lost(2)]),
        "Nahráva 1 z 2 · nevieme, či nahráva: CAM2",
        "a hidden one too"
    );
    let by_hand = RecordView {
        expected: true,
        ..RecordView::default()
    };
    assert_eq!(
        text(&[idle(1), cam(2, None, None, by_hand)]),
        "Nenahráva: CAM1 · nevieme, či nahráva: CAM2",
        "a hidden one that was started by hand"
    );
    let mut begins = idle(3);
    begins.record = Some(RecordView {
        working: Some(RecordPress::Start),
        ..wanted(None)
    });
    assert_eq!(text(&[begins]), "Zapína sa: CAM3");
}

#[test]
fn a_press_tells_only_what_did_not_work() {
    let done = |id: &str| RecordOutcome {
        id: id.into(),
        ok: true,
        refusal: None,
        camera_status: None,
    };
    let text = |press, cams| {
        let r = RecordResult::of(press, cams);
        told(Some(&r), press, None, |id| id.to_uppercase()).map(|t| t.text)
    };
    assert_eq!(text(RecordPress::Start, vec![done("cam1")]), None);
    let mut no = RecordOutcome::refused("cam2", RecordRefusal::CameraRefused);
    no.camera_status = Some(400);
    let gone = RecordOutcome::refused("cam3", RecordRefusal::RelayUnreachable);
    let hidden = RecordOutcome::refused("cam4", RecordRefusal::Hidden);
    assert_eq!(
        text(
            RecordPress::Start,
            vec![done("cam1"), no, gone, hidden.clone()]
        )
        .unwrap(),
        "Nezapnuté: CAM2 kamera to odmietla (chyba 400), CAM3 neodpovedá"
    );
    assert_eq!(
        text(RecordPress::Start, vec![done("cam1"), hidden]).unwrap(),
        "Vynechané: CAM4 je skrytá"
    );
    let none = told(None, RecordPress::Stop, None, |id| id.into());
    assert!(none.unwrap().text.starts_with("Služba neodpovedala"));
}

#[test]
fn what_came_of_a_press_stands_until_a_press_on_the_same_camera() {
    let gone = RecordOutcome::refused("cam1", RecordRefusal::RelayUnreachable);
    let r = RecordResult::of(RecordPress::Stop, vec![gone]);
    let t = told(Some(&r), RecordPress::Stop, None, |id| id.into()).unwrap();
    assert!(!t.is_old_with(Some("cam2")));
    assert!(t.is_old_with(Some("cam1")) && t.is_old_with(None));
}

#[test]
fn time_is_rounded_down() {
    assert_eq!(
        (left(899), left(59), left(3600)),
        ("14 min".into(), "0 min".into(), "1 h 0 min".into())
    );
    assert_eq!(clock(59), "0:00:59");
}
