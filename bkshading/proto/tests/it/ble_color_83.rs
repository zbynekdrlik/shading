//! shading#83: group 8 of the camera control protocol, as Blackmagic's "Blackmagic Camera Control"
//! manual has it (protocol table, page 102): numbers, order of the values, 5.11 fixed point.

use bkshading_proto::ble_color::{ble_color, plan_ble_color};
use bkshading_proto::ble_read::BleModel;
use bkshading_proto::ccp::{decode_all, params, Command, Operation, Param, Value};
use bkshading_proto::color::{ColorSet, ColorState, Contrast, ContrastSet, Wheel, WheelSet};

fn model(reports: impl IntoIterator<Item = (Param, Value)>) -> BleModel {
    let mut m = BleModel::new();
    for (param, value) in reports {
        m.apply(&Command {
            operation: Operation::Report,
            ..Command::assign(param, value)
        });
    }
    m
}

#[test]
fn the_wire_bytes_of_a_dump_and_of_a_write() {
    // 8.0 lift [red 0.5, green -0.5, blue 0.0, luma 1.0] and 8.4 contrast [pivot 0.5, adjust 1.0],
    // op 2, little endian, x 2048.
    let dump = [
        255, 12, 0, 0, 8, 0, 128, 2, 0x00, 0x04, 0x00, 0xFC, 0, 0, 0x00, 0x08, //
        255, 8, 0, 0, 8, 4, 128, 2, 0x00, 0x04, 0x00, 0x08,
    ];
    let mut m = BleModel::new();
    for c in decode_all(&dump) {
        m.apply(&c.unwrap());
    }
    let known = ble_color(&m).unwrap();
    let lift = Wheel {
        red: 0.5,
        green: -0.5,
        blue: 0.0,
        luma: 1.0,
    };
    let contrast = Contrast {
        adjust: 1.0,
        pivot: 0.5,
    };
    assert_eq!(
        known,
        ColorState {
            lift: Some(lift),
            contrast: Some(contrast),
            ..ColorState::default()
        }
    );
    let set = ColorSet {
        lift: Some(WheelSet {
            blue: Some(0.25),
            ..WheelSet::default()
        }),
        contrast: Some(ContrastSet {
            adjust: Some(2.0),
            pivot: None,
        }),
        ..ColorSet::default()
    };
    let bytes: Vec<u8> = plan_ble_color(&set, &known)
        .writes
        .iter()
        .flat_map(|c| c.encode().unwrap())
        .collect();
    assert_eq!(
        bytes,
        [
            255, 12, 0, 0, 8, 0, 128, 0, 0x00, 0x04, 0x00, 0xFC, 0x00, 0x02, 0x00, 0x08, //
            255, 8, 0, 0, 8, 4, 128, 0, 0x00, 0x04, 0x00, 0x10,
        ]
    );
}

#[test]
fn every_part_has_its_number_and_a_reset_writes_the_manuals_defaults() {
    let four = |v: f64| Value::Fixed16(vec![v; 4]);
    let known = ble_color(&model([
        (Param::new(8, 0), four(1.0)),
        (Param::new(8, 1), four(1.0)),
        (Param::new(8, 2), four(2.0)),
        (Param::new(8, 3), four(1.0)),
        (Param::new(8, 4), Value::Fixed16(vec![0.0, 0.0])),
        (Param::new(8, 5), Value::Fixed16(vec![0.0])),
        (Param::new(8, 6), Value::Fixed16(vec![1.0, 0.0])),
    ]))
    .unwrap();
    let reset = ColorSet {
        reset: true,
        ..ColorSet::default()
    };
    let plan = plan_ble_color(&reset, &known);
    let sent: Vec<_> = plan
        .writes
        .into_iter()
        .map(|c| (c.param, c.value))
        .collect();
    // 8.7, the camera's own reset, is not used.
    assert_eq!(
        sent,
        [
            (Param::new(8, 0), four(0.0)),
            (Param::new(8, 1), four(0.0)),
            (Param::new(8, 2), four(1.0)),
            (Param::new(8, 3), four(0.0)),
            (Param::new(8, 4), Value::Fixed16(vec![0.5, 1.0])),
            (Param::new(8, 6), Value::Fixed16(vec![0.0, 1.0])),
            (Param::new(8, 5), Value::Fixed16(vec![1.0])),
        ]
    );
    assert!(!plan.left_out);
}

#[test]
fn a_packet_that_is_not_the_manuals_is_no_corrector() {
    // Too short, another type, or only an offset: nothing to show and nothing to fill a write from.
    let mut m = model([
        (params::COLOR_LIFT, Value::Fixed16(vec![0.0; 3])),
        (params::COLOR_GAMMA, Value::I16(vec![0; 4])),
        (params::COLOR_ADJUST, Value::Fixed16(vec![0.0])),
        (params::CODEC, Value::I8(vec![3, 0])),
    ]);
    m.apply(&Command::offset(
        params::COLOR_GAIN,
        Value::Fixed16(vec![0.1; 4]),
    ));
    assert_eq!(ble_color(&m), None);
}

#[test]
fn the_codec_says_whether_the_colours_act() {
    for (codec, active) in [
        (Some(0), Some(false)),
        (Some(2), Some(false)),
        (Some(3), Some(true)),
        (Some(9), None),
        (None, None),
    ] {
        let mix = (params::COLOR_LUMA_MIX, Value::Fixed16(vec![1.0]));
        let codec = codec.map(|c| (params::CODEC, Value::I8(vec![c, 0])));
        let m = model([mix].into_iter().chain(codec));
        assert_eq!(ble_color(&m).unwrap().active, active);
    }
}

#[test]
fn the_largest_gain_is_the_largest_number_the_packet_holds() {
    let known = ColorState {
        gain: Some(Wheel::all(1.0)),
        ..ColorState::default()
    };
    let set = ColorSet {
        gain: Some(WheelSet {
            luma: Some(16.0),
            ..WheelSet::default()
        }),
        hue: Some(0.5),
        ..ColorSet::default()
    };
    let plan = plan_ble_color(&set, &known);
    let max = f64::from(i16::MAX) / 2048.0;
    assert_eq!(
        plan.writes,
        [Command::assign(
            params::COLOR_GAIN,
            Value::Fixed16(vec![1.0, 1.0, 1.0, max])
        )]
    );
    assert!(plan.left_out, "the hue it does not report");
}
