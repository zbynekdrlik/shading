use super::*;
use bkshading_proto::color::SHOWN_EPS;
use serde_json::json;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn state() -> ColorState {
    let wheel = |k: WheelKind| Some(Wheel::all(k.neutral()));
    ColorState {
        lift: wheel(WheelKind::Lift),
        gamma: wheel(WheelKind::Gamma),
        gain: wheel(WheelKind::Gain),
        offset: wheel(WheelKind::Offset),
        contrast: Some(NEUTRAL_CONTRAST),
        hue: Some(0.0),
        saturation: Some(1.0),
        luma_mix: Some(1.0),
        active: Some(true),
    }
}

fn wheel_after(start: Wheel, set: WheelSet) -> Wheel {
    Wheel {
        red: set.red.unwrap(),
        green: set.green.unwrap(),
        blue: set.blue.unwrap(),
        ..start
    }
}

#[test]
fn a_neutral_wheel_sits_in_the_middle_whatever_its_level() {
    for kind in WheelKind::ALL {
        for v in [0.0, 0.7, kind.neutral()] {
            assert_eq!(point_place(kind, &Wheel::all(v)), (50.0, 50.0));
        }
    }
}

#[test]
fn a_drag_up_adds_red_and_keeps_the_average() {
    let set = drag(WheelKind::Lift, &Wheel::all(0.0), 0.0, -0.5);
    assert_eq!(set.luma, None, "the brightness belongs to the slider");
    let w = wheel_after(Wheel::all(0.0), set);
    // Half a radius of the hand is a quarter of the wheel, and that is a fine change.
    assert!(close(w.red, 0.025), "{w:?}");
    assert!((w.green + 0.0125).abs() < 0.001 && close(w.green, w.blue));
    // Green is lower left, blue lower right.
    let left = drag(WheelKind::Gain, &Wheel::all(1.0), -0.5, 0.3);
    assert!(left.green > left.red && left.green > left.blue, "{left:?}");
    let right = drag(WheelKind::Gain, &Wheel::all(1.0), 0.5, 0.3);
    assert!(right.blue > right.red && right.blue > right.green);
}

#[test]
fn the_point_goes_half_as_far_as_the_hand_and_stops_at_the_rim() {
    let start = Wheel::all(1.0);
    let w = wheel_after(start, drag(WheelKind::Gain, &start, 0.3, -0.4));
    let (left, top) = point_place(WheelKind::Gain, &w);
    assert!(
        (left - 57.5).abs() < 0.3 && (top - 40.0).abs() < 0.3,
        "{left} {top}"
    );
    // A second drag goes on from there.
    let w = wheel_after(w, drag(WheelKind::Gain, &w, -0.3, 0.4));
    let (left, top) = point_place(WheelKind::Gain, &w);
    assert!((left - 50.0).abs() < 0.1 && (top - 50.0).abs() < 0.1);
    let far = wheel_after(start, drag(WheelKind::Gain, &start, 5.0, 0.0));
    let (left, _) = point_place(WheelKind::Gain, &far);
    assert!((left - 100.0).abs() < 0.3);
}

/// The owner, 23.12.2026: a gentle move made an extreme change. On cam5 0.07 of gamma is 6 % of the
/// picture's brightness, and an approved look lives below 0.05.
#[test]
fn a_small_move_of_the_hand_is_a_small_change() {
    for kind in WheelKind::ALL {
        let start = Wheel::all(kind.neutral());
        let w = wheel_after(start, drag(kind, &start, 0.0, -0.1));
        let moved = w.red - start.red;
        assert!(moved > 0.0 && moved <= 0.011, "{kind:?} {moved}");
        let (lo, hi) = luma_span(kind);
        assert!(hi - lo <= 1.0, "{kind:?}");
    }
}

#[test]
fn a_value_beyond_the_rim_is_not_pulled_in_by_a_touch() {
    let start = Wheel {
        red: 0.6,
        green: -0.3,
        blue: -0.3,
        luma: 0.0,
    };
    let w = wheel_after(start, drag(WheelKind::Lift, &start, 0.01, 0.0));
    assert!((w.red - 0.6).abs() < 0.002, "{w:?}");
    let back = wheel_after(start, drag(WheelKind::Lift, &start, 0.0, 1.0));
    assert!(back.red < 0.56 && back.red > 0.5, "{back:?}");
}

#[test]
fn a_drag_never_leaves_the_cameras_range() {
    for kind in WheelKind::ALL {
        let (lo, hi) = kind.range();
        for v in [lo, hi, kind.neutral()] {
            for (dx, dy) in [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)] {
                let set = ColorSet::of_wheel(kind, drag(kind, &Wheel::all(v), dx, dy));
                assert!(set.validate().is_ok(), "{kind:?} {v} {dx} {dy}: {set:?}");
            }
        }
        let (lo, hi) = luma_span(kind);
        assert!(luma_set(kind, lo).validate().is_ok() && luma_set(kind, hi).validate().is_ok());
        assert!(lo <= kind.neutral() && kind.neutral() <= hi);
    }
    for k in Knob::ALL {
        let (lo, hi) = k.range();
        assert!(k.set(lo).validate().is_ok() && k.set(hi).validate().is_ok());
        assert_eq!(k.value(&state()), Some(k.neutral()));
    }
}

#[test]
fn arrows_move_a_wheel_and_other_keys_do_not() {
    assert_eq!(key_move("ArrowUp"), Some((0.0, -0.02)));
    assert_eq!(key_move("Tab"), None);
}

#[test]
fn numbers_read_in_slovak() {
    // Always the three decimals that are written, so the text does not jump during a drag.
    for (v, text) in [
        (0.005, "0,005"),
        (-0.008, "-0,008"),
        (-0.125, "-0,125"),
        (0.25, "0,250"),
        (1.0, "1,000"),
        // As the camera reads 0.15 back.
        (0.14990234375, "0,150"),
        (-0.0001, "0,000"),
    ] {
        assert_eq!(number(v), text);
    }
    assert_eq!(
        balance_text(&Wheel::all(1.0)),
        "R 1,000 · G 1,000 · B 1,000"
    );
    assert_eq!(percent(5.0, (0.0, 4.0)), 100.0);
    assert_eq!(percent(1.0, (0.0, 4.0)), 25.0);
}

fn lift(red: f64) -> ColorSet {
    serde_json::from_value(json!({"lift": {"red": red}})).unwrap()
}

#[test]
fn a_drag_sends_at_most_ten_a_second_and_always_the_last_value() {
    let mut s = Sender::default();
    let mut sent = Vec::new();
    // 1 s of moves every 5 ms, each answered 20 ms after it started.
    let mut answer_at = None;
    for ms in 0..1300 {
        let now = f64::from(ms);
        if ms < 1000 && ms % 5 == 0 {
            s.push(&lift(now), now);
        }
        if answer_at == Some(ms) {
            s.answered(Sent::Ok, now);
        }
        if let Some(set) = s.next(now) {
            sent.push((ms, set));
            answer_at = Some(ms + 20);
        }
    }
    assert!((10..=11).contains(&sent.len()), "{}", sent.len());
    assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 100));
    assert_eq!(sent.last().unwrap().1, lift(995.0));
}

#[test]
fn one_write_is_in_flight_and_the_newest_of_each_part_goes_next() {
    let mut s = Sender::default();
    s.push(&lift(0.1), 0.0);
    assert_eq!(s.next(0.0), Some(lift(0.1)));
    s.push(&lift(0.2), 10.0);
    s.push(&Knob::Hue.set(0.3), 20.0);
    s.push(&lift(0.4), 30.0);
    assert_eq!(s.wait(500.0), None, "the answer comes first");
    assert_eq!(s.next(500.0), None);
    s.answered(Sent::Ok, 600.0);
    assert_eq!(s.next(600.0), Some(lift(0.4).then(&Knob::Hue.set(0.3))));
    s.answered(Sent::Ok, 610.0);
    assert_eq!(s.wait(610.0), None);
    s.push(&lift(0.5), 620.0);
    assert_eq!(s.wait(620.0), Some(80.0));
    assert_eq!(s.next(620.0), None);
    assert_eq!(s.wait(-50_000.0), Some(SEND_MS), "a clock set back");
    assert_eq!(s.next(700.0), Some(lift(0.5)));
}

#[test]
fn a_failed_write_still_lets_the_last_value_go() {
    let mut s = Sender::default();
    s.push(&lift(0.1), 0.0);
    s.next(0.0);
    s.push(&lift(0.2), 10.0);
    s.answered(Sent::Failed(None), 50.0);
    assert_eq!(s.failure(60.0), None, "a newer value is on its way");
    assert_eq!(s.next(100.0), Some(lift(0.2)));
    s.answered(Sent::Failed(Some(NotAppliedReason::CameraOffline)), 150.0);
    assert_eq!(
        s.failure(160.0),
        Some("Kamera je offline, nič sa nezapísalo")
    );
    assert_eq!(s.shown(&state(), 160.0), state(), "back to the camera's");
    s.push(&lift(0.3), 200.0);
    assert_eq!(s.failure(200.0), None);
}

#[test]
fn a_failed_part_that_nothing_replaces_is_named_and_shown_as_the_cameras() {
    let mut s = Sender::default();
    s.push(&lift(0.2), 0.0);
    s.next(0.0);
    s.push(&Knob::Hue.set(0.5), 10.0);
    s.answered(Sent::Failed(None), 50.0);
    assert!(s.failure(60.0).is_some(), "the lift was never written");
    let shown = s.shown(&state(), 60.0);
    assert_eq!((red(shown), shown.hue), (0.0, Some(0.5)));
    assert_eq!(s.next(100.0), Some(Knob::Hue.set(0.5)));
    s.answered(Sent::Ok, 120.0);
    s.push(&Knob::Hue.set(0.6), 130.0);
    assert!(s.failure(130.0).is_some(), "the hue drag goes on");
    let mut again = s.clone();
    again.push(&lift(0.3), 140.0);
    assert_eq!(again.failure(140.0), None);
    assert_eq!(s.failure(50.0 + FAILURE_MS), None);
}

fn red(c: ColorState) -> f64 {
    c.lift.unwrap().red
}

fn with_lift(v: f64) -> ColorState {
    state().with(&lift(v))
}

#[test]
fn the_written_value_stays_until_the_camera_reports_it() {
    let mut s = Sender::default();
    s.push(&lift(0.2), 0.0);
    assert_eq!(red(s.shown(&state(), 0.0)), 0.2);
    s.next(0.0);
    s.answered(Sent::Ok, 100.0);
    s.reported(&state(), false);
    assert_eq!(red(s.shown(&state(), 200.0)), 0.2, "an older push");
    assert_eq!(red(s.shown(&state(), 4200.0)), 0.0, "the hold ran out");
    // After it, a new write does not bring the old value of another part back.
    s.push(&Knob::Hue.set(0.5), 5000.0);
    let shown = s.shown(&state(), 5000.0);
    assert_eq!((red(shown), shown.hue), (0.0, Some(0.5)));
}

#[test]
fn a_change_from_elsewhere_shows_once_the_camera_took_the_write() {
    let mut s = Sender::default();
    s.push(&lift(0.2), 0.0);
    s.next(0.0);
    s.reported(&with_lift(0.2), false);
    s.answered(Sent::Ok, 50.0);
    // The operator goes on with another control; the camera reports the lift.
    s.push(&Knob::Hue.set(0.5), 60.0);
    s.reported(&with_lift(0.2), false);
    assert_eq!(red(s.shown(&with_lift(0.4), 70.0)), 0.4, "another device");
    assert_eq!(s.shown(&with_lift(0.4), 70.0).hue, Some(0.5));
}

#[test]
fn a_reset_is_held_until_every_part_is_back() {
    let mut s = Sender::default();
    s.push(&reset_all(), 0.0);
    s.next(0.0);
    s.answered(Sent::Ok, 10.0);
    s.reported(&with_lift(0.3), false);
    assert_eq!(red(s.shown(&with_lift(0.3), 20.0)), 0.0);
    s.reported(&state(), false);
    assert_eq!(red(s.shown(&with_lift(0.3), 30.0)), 0.3);
}

#[test]
fn a_write_the_camera_did_not_take_goes_back_after_its_answer() {
    let mut s = Sender::default();
    s.push(&lift(0.2), 0.0);
    s.next(0.0);
    s.reported(&state(), true);
    assert_eq!(red(s.shown(&state(), 10.0)), 0.2, "of the write before");
    s.answered(Sent::Ok, 20.0);
    assert_eq!(red(s.shown(&state(), 20.0)), 0.0);
    // The retry is taken; its answer comes before the state that says so.
    s.push(&lift(0.2), 30.0);
    s.next(120.0);
    s.answered(Sent::Ok, 130.0);
    s.reported(&state(), false);
    assert_eq!(red(s.shown(&state(), 130.0)), 0.2);
}

#[test]
fn the_notice_names_the_codec_only_when_it_matters() {
    let with = |active| ColorState { active, ..state() };
    assert_eq!(codec_notice(Some(&with(Some(true)))), CodecNotice::None);
    assert_eq!(codec_notice(Some(&with(Some(false)))), CodecNotice::NotRaw);
    assert_eq!(codec_notice(Some(&with(None))), CodecNotice::Unknown);
    assert_eq!(codec_notice(None), CodecNotice::Offline);
}

#[test]
fn every_refusal_of_the_switch_has_its_own_text() {
    use RawCodecRefusal as R;
    let all = [
        R::Recording,
        R::RecordingUnknown,
        R::InProgram,
        R::TallyUnknown,
        R::NoRawCodec,
        R::CameraRefused,
        R::CameraKeptCodec,
        R::CameraNotAnswering,
        R::CameraOffline,
        R::NotSupported,
        R::RelayUnreachable,
        R::RelayOff,
        R::ServiceOff,
        R::Unknown,
    ];
    let texts: std::collections::BTreeSet<_> =
        all.iter().map(|r| switch_refusal(Some(*r))).collect();
    assert_eq!(texts.len(), all.len());
    assert_eq!(switch_refusal(None), switch_refusal(Some(R::Unknown)));
}

#[test]
fn a_reset_writes_the_neutral_values() {
    assert_eq!(
        serde_json::to_value(wheel_reset(WheelKind::Gain)).unwrap(),
        json!({"gain": {"red": 1.0, "green": 1.0, "blue": 1.0, "luma": 1.0}})
    );
    assert_eq!(
        serde_json::to_value(reset_all()).unwrap(),
        json!({"reset": true})
    );
}

#[test]
fn a_typed_number_takes_a_comma_a_dot_and_a_minus() {
    let range = (-2.0, 2.0);
    for (text, v) in [
        ("0,25", 0.25),
        ("0.25", 0.25),
        (" -1,5 ", -1.5),
        ("−1,5", -1.5),
        (",5", 0.5),
        ("+1", 1.0),
        ("-2", -2.0),
        ("2", 2.0),
    ] {
        assert_eq!(typed_number(text, range), Some(v), "{text}");
    }
    for text in [
        "", "-", ",", "2,01", "-2.01", "1,2,3", "1e0", "inf", "NaN", "--1", "0-1", "1 0", "abc",
    ] {
        assert_eq!(typed_number(text, range), None, "{text}");
    }
    assert_eq!(range_text(range), "Zadaj číslo od -2 do 2");
    assert_eq!(
        range_text(WheelKind::Gain.range()),
        "Zadaj číslo od 0 do 16"
    );
}

#[test]
fn the_keyboard_of_a_field_that_can_be_negative_has_a_minus() {
    assert_eq!(keyboard(WheelKind::Lift.range()), "text");
    assert_eq!(keyboard(Knob::Hue.range()), "text");
    assert_eq!(keyboard(WheelKind::Gain.range()), "decimal");
}

#[test]
fn only_a_typed_text_is_an_entry() {
    let draft = |text: &str, touched| Draft {
        text: text.into(),
        touched,
    };
    let range = (-2.0, 2.0);
    // The shown text is rounded: leaving an untouched field must not write it.
    assert_eq!(draft("0,25", false).entry(range), Entry::Nothing);
    assert_eq!(draft("0,25", true).entry(range), Entry::Write(0.25));
    assert_eq!(draft("9", true).entry(range), Entry::Refused);
}

#[test]
fn a_typed_part_writes_only_itself_over_the_whole_camera_range() {
    assert_eq!(
        serde_json::to_value(Part::Green.set(WheelKind::Offset, -7.5)).unwrap(),
        json!({"offset": {"green": -7.5}})
    );
    for kind in WheelKind::ALL {
        let (lo, hi) = kind.range();
        for part in Part::ALL {
            assert!(part.set(kind, lo).validate().is_ok() && part.set(kind, hi).validate().is_ok());
            assert_eq!(part.value(&Wheel::all(0.3)), 0.3);
        }
        assert!(luma_set(kind, lo).validate().is_ok() && luma_set(kind, hi).validate().is_ok());
    }
}

#[test]
fn a_knob_resets_only_itself() {
    let json = |k: Knob| serde_json::to_value(k.reset()).unwrap();
    assert_eq!(
        json(Knob::Contrast),
        json!({"contrast": {"adjust": 1.0, "pivot": 0.5}})
    );
    assert_eq!(json(Knob::Saturation), json!({"saturation": 1.0}));
    assert_eq!(json(Knob::Hue), json!({"hue": 0.0}));
}

#[test]
fn the_step_back_keeps_the_look_from_before_the_first_reset() {
    let look = with_lift(0.4).with(&Knob::Contrast.set(1.5));
    let undo = Undo::after_reset(None, &look).unwrap();
    assert_eq!(state().with(&undo.look), look);
    assert_eq!(Undo::after_reset(Some(undo), &state()), Some(undo));
    let pressed = Undo {
        pressed: true,
        ..undo
    };
    assert_eq!(Undo::after_reset(Some(pressed), &look), Some(undo));
    assert_eq!(Undo::after_reset(None, &state()), None, "nothing to undo");
}

#[test]
fn the_step_back_ends_when_somebody_else_sets_a_colour() {
    let look = with_lift(0.4).with(&Knob::Hue.set(0.5));
    let undo = Undo::after_reset(None, &look).unwrap();
    assert!(undo.stands(&state()));
    assert!(undo.stands(&look), "the reset has not landed");
    assert!(undo.stands(&with_lift(0.4)), "it landed in part");
    assert!(!undo.stands(&with_lift(0.1)));
}

#[test]
fn the_step_back_is_offered_again_only_when_it_did_not_get_through() {
    let look = with_lift(0.4);
    let undo = Undo::after_reset(None, &look).unwrap();
    let pressed = Undo {
        pressed: true,
        ..undo
    };
    assert!(pressed.missed(&state(), true));
    assert!(
        !pressed.missed(&look, true),
        "the refusal of an older write"
    );
    assert!(!pressed.missed(&state(), false), "still under way");
    assert!(!undo.missed(&state(), true));
}

#[test]
fn a_fine_step_stays_shown_while_the_camera_still_reports_the_old_value() {
    let old = with_lift(0.010);
    let mut s = Sender::default();
    s.push(&Part::Red.set(WheelKind::Lift, 0.012), 0.0);
    assert!(s.next(0.0).is_some());
    s.answered(Sent::Ok, 50.0);
    s.reported(&old, false);
    assert_eq!(s.shown(&old, 60.0).lift.unwrap().red, 0.012);
    s.reported(&with_lift(0.0122), false);
    let later = with_lift(0.4);
    assert_eq!(s.shown(&later, 70.0), later, "the camera has it");
}

#[test]
fn a_press_is_one_small_step_and_quick_presses_add_up() {
    for kind in WheelKind::ALL {
        let (part, luma) = wheel_steps(kind);
        assert!(part > SHOWN_EPS && part <= 0.005 && luma > part);
    }
    let range = WheelKind::Lift.range();
    let mut v = 0.0;
    for _ in 0..7 {
        v = stepped(v, 1.0, 0.002, range).unwrap();
    }
    assert_eq!(v, 0.014);
    assert_eq!(stepped(0.0, -1.0, 0.002, range), Some(-0.002));
    assert_eq!(stepped(range.1, 1.0, 0.002, range), None);
    assert_eq!(stepped(range.0, -1.0, 0.002, range), None);
}

#[test]
fn the_line_after_a_transfer_names_the_camera_and_a_failure() {
    assert_eq!(given_text("Cam 6", false, None), "Farby má aj Cam 6");
    assert_eq!(given_text("Cam 6", true, None), "Cam 6 má späť svoje farby");
    assert_eq!(given_text("Cam 6", false, Some("x")), "Cam 6: x");
}
