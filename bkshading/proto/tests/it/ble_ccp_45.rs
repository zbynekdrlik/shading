//! shading#45: the Blackmagic Camera Control Protocol codec (BLE) and the BLE state/write mapping.
//! Byte vectors are the "Example Protocol Packets" of Blackmagic's "Blackmagic Camera Control"
//! developer manual (SDI Camera Control Protocol 1.6.2); the UUIDs are its Bluetooth section.

use bkshading_proto::ble_read::*;
use bkshading_proto::ccp::*;
use bkshading_proto::read::ShutterMeasure;
use bkshading_proto::wire::SetRequest;

fn cmd(dest: u8, cat: u8, par: u8, op: Operation, value: Value) -> Command {
    Command {
        destination: dest,
        param: Param::new(cat, par),
        operation: op,
        value,
    }
}

#[test]
fn uuids_are_the_manuals_45() {
    // Verbatim from the manual, lower-cased (BlueZ reports lower case).
    assert_eq!(
        BLE_SERVICE_UUID,
        "291D567A-6D75-11E6-8B77-86F30CA893D3".to_lowercase()
    );
    assert_eq!(
        BLE_OUTGOING_CONTROL_UUID,
        "5DD3465F-1AEE-4299-8493-D2ECA2F8E1BB".to_lowercase()
    );
    assert_eq!(
        BLE_INCOMING_CONTROL_UUID,
        "B864E140-76A0-416A-BF30-5876504537D9".to_lowercase()
    );
    assert_eq!(
        BLE_CAMERA_STATUS_UUID,
        "7FE8691D-95DC-4FC5-8ABD-CA74339B51B9".to_lowercase()
    );
    assert_eq!(
        BLE_DEVICE_NAME_UUID,
        "FFAC0C52-C9FB-41A0-B063-CC76282EB89C".to_lowercase()
    );
    // 0x2A24 Camera Model in the Bluetooth base UUID.
    assert_eq!(
        BLE_CAMERA_MODEL_UUID,
        "00002a24-0000-1000-8000-00805f9b34fb"
    );
}

/// (description, command, the manual's bytes).
fn manual_examples() -> Vec<(&'static str, Command, Vec<u8>)> {
    vec![
        (
            "trigger instantaneous auto focus on camera 4",
            cmd(4, 0, 1, Operation::Assign, Value::void()),
            vec![4, 4, 0, 0, 0, 1, 0, 0],
        ),
        (
            "turn on OIS on all cameras",
            cmd(255, 0, 6, Operation::Assign, Value::Bool(vec![true])),
            vec![255, 5, 0, 0, 0, 6, 0, 0, 1, 0, 0, 0],
        ),
        (
            "set exposure to 10 ms on camera 4",
            cmd(4, 1, 5, Operation::Assign, Value::I32(vec![10_000])),
            vec![4, 8, 0, 0, 1, 5, 3, 0, 0x10, 0x27, 0x00, 0x00],
        ),
        (
            "add 15% to zebra level",
            cmd(4, 4, 2, Operation::Offset, Value::Fixed16(vec![0.15])),
            vec![4, 6, 0, 0, 4, 2, 128, 1, 0x33, 0x01, 0, 0],
        ),
        (
            "select 1080p 23.98 mode on all cameras",
            cmd(
                255,
                1,
                0,
                Operation::Assign,
                Value::I8(vec![24, 1, 3, 0, 0]),
            ),
            vec![255, 9, 0, 0, 1, 0, 1, 0, 24, 1, 3, 0, 0, 0, 0, 0],
        ),
        (
            "subtract 0.3 from gamma adjust for green & blue",
            cmd(
                4,
                8,
                1,
                Operation::Offset,
                Value::Fixed16(vec![0.0, 0.0, -0.3, -0.3]),
            ),
            vec![
                4, 12, 0, 0, 8, 1, 128, 1, 0, 0, 0, 0, 0x9a, 0xfd, 0x9a, 0xfd,
            ],
        ),
    ]
}

#[test]
fn encodes_the_manuals_example_packets_45() {
    for (what, c, bytes) in manual_examples() {
        assert_eq!(c.encode().unwrap(), bytes, "{what}");
    }
}

#[test]
fn decodes_the_manuals_combined_76_byte_group_45() {
    // "all operations combined": the six packets concatenated, each padded to 32 bits = 76 bytes.
    let examples = manual_examples();
    let group: Vec<u8> = examples.iter().flat_map(|(_, _, b)| b.clone()).collect();
    assert_eq!(group.len(), 76);
    let decoded: Vec<Command> = decode_all(&group).into_iter().map(|r| r.unwrap()).collect();
    assert_eq!(decoded.len(), 6);
    for ((what, c, _), d) in examples.iter().zip(&decoded) {
        assert_eq!(d.destination, c.destination, "{what}");
        assert_eq!(d.param, c.param, "{what}");
        assert_eq!(d.operation, c.operation, "{what}");
        assert_eq!(d.value.data_type(), c.value.data_type(), "{what}");
    }
    // fixed16 decodes to the representable value, not the original decimal.
    assert_eq!(decoded[3].value, Value::Fixed16(vec![307.0 / 2048.0]));
    assert_eq!(
        decoded[5].value,
        Value::Fixed16(vec![0.0, 0.0, -614.0 / 2048.0, -614.0 / 2048.0])
    );
}

#[test]
fn fixed_5_11_values_45() {
    assert_eq!(to_fixed16(1.0), 2048);
    assert_eq!(to_fixed16(-1.0), -2048);
    assert_eq!(to_fixed16(0.15), 0x0133);
    assert_eq!(to_fixed16(-0.3) as u16, 0xfd9a);
    assert_eq!(to_fixed16(0.5), 1024);
    // The range ends: -16.0 .. 15 + 2047/2048, clamped beyond.
    assert_eq!(to_fixed16(-16.0), i16::MIN);
    assert_eq!(to_fixed16(15.0 + 2047.0 / 2048.0), i16::MAX);
    assert_eq!(to_fixed16(100.0), i16::MAX);
    assert_eq!(to_fixed16(-100.0), i16::MIN);
    assert_eq!(to_fixed16(f64::NAN), 0);
    assert_eq!(from_fixed16(i16::MAX), 15.0 + 2047.0 / 2048.0);
    assert_eq!(from_fixed16(i16::MIN), -16.0);
    // f/4 = AV 4.0 exactly; f/2.8 = AV 2*log2(2.8) ~ 2.971 within one LSB.
    assert_eq!(from_fixed16(to_fixed16(4.0)), 4.0);
    let av = 2.0 * 2.8f64.log2();
    assert!((from_fixed16(to_fixed16(av)) - av).abs() <= 0.5 / 2048.0);
}

#[test]
fn every_value_type_round_trips_45() {
    let values = vec![
        Value::void(),
        Value::Bool(vec![true, false]),
        Value::I8(vec![-128, 0, 127]),
        Value::I16(vec![5600, -10]),
        Value::I32(vec![1_000_000, -5]),
        Value::I64(vec![i64::MAX, i64::MIN]),
        Value::Str("Pocket 6K".to_string()),
        Value::Fixed16(vec![1.5, -0.25, 0.0]),
        Value::Raw {
            data_type: 200,
            bytes: vec![1, 2, 3],
        },
    ];
    for v in values {
        for op in [Operation::Assign, Operation::Offset] {
            let c = cmd(255, 1, 14, op, v.clone());
            let bytes = c.encode().unwrap();
            assert_eq!(bytes.len() % 4, 0, "padded to 32 bits: {v:?}");
            assert_eq!(
                bytes[1] as usize,
                4 + bytes_of(&v),
                "length excludes padding"
            );
            let back = decode_all(&bytes);
            assert_eq!(back, vec![Ok(c)], "{v:?}");
        }
    }
}

fn bytes_of(v: &Value) -> usize {
    match v {
        Value::Bool(x) => x.len(),
        Value::I8(x) => x.len(),
        Value::I16(x) => 2 * x.len(),
        Value::I32(x) => 4 * x.len(),
        Value::I64(x) => 8 * x.len(),
        Value::Str(s) => s.len(),
        Value::Fixed16(x) => 2 * x.len(),
        Value::Raw { bytes, .. } => bytes.len(),
    }
}

#[test]
fn malformed_packets_are_errors_not_panics_45() {
    assert_eq!(
        decode_all(&[255, 9, 0, 0, 1, 0]),
        vec![Err(DecodeError::Truncated { need: 13, have: 6 })]
    );
    assert_eq!(
        decode_all(&[255, 2, 0, 0, 1, 0, 0, 0]),
        vec![Err(DecodeError::ShortCommand(2))]
    );
    // An int16 with an odd byte count.
    assert_eq!(
        decode_all(&[255, 5, 0, 0, 1, 14, 2, 0, 1, 0, 0, 0]),
        vec![Err(DecodeError::DataLength {
            data_type: 2,
            len: 1
        })]
    );
    assert_eq!(decode_all(&[1, 2]), vec![Err(DecodeError::ShortHeader(2))]);
    // Trailing zero padding is not a packet; a command other than 0 is skipped by its length.
    assert!(decode_all(&[0, 0]).is_empty());
    let mut other = vec![255, 4, 7, 0, 9, 9, 9, 9];
    other.extend(
        Command::assign(params::ISO, Value::I32(vec![800]))
            .encode()
            .unwrap(),
    );
    let d = decode_all(&other);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].as_ref().unwrap().value, Value::I32(vec![800]));
    // Too long for the protocol's 60 data bytes.
    assert_eq!(
        Command::assign(params::ISO, Value::I32(vec![0; 15])).encode(),
        Err(EncodeError::TooLong(64))
    );
}

#[test]
fn recording_format_rates_45() {
    assert_eq!(recording_format_fps100(&[24, 0, 1920, 1080, 1]), Some(2398));
    assert_eq!(recording_format_fps100(&[60, 0, 3840, 2160, 0]), Some(6000));
    assert_eq!(recording_format_fps100(&[30, 0, 0, 0, 1]), Some(2997));
    assert_eq!(recording_format_fps100(&[0, 0, 0, 0, 0]), None);
    assert_eq!(recording_format_fps100(&[]), None);
    assert_eq!(recording_format_sensor_fps100(&[25, 50, 0, 0, 0]), None);
    assert_eq!(
        recording_format_sensor_fps100(&[25, 50, 0, 0, 4]),
        Some(5000)
    );
    assert_eq!(
        recording_format_sensor_fps100(&[24, 60, 0, 0, 4 | 2]),
        Some(5994)
    );
}

#[test]
fn device_name_is_cut_to_32_bytes_on_a_char_boundary_45() {
    assert_eq!(device_name_bytes("shading cam4"), b"shading cam4".to_vec());
    let long = "č".repeat(20); // 40 bytes
    let cut = device_name_bytes(&long);
    assert_eq!(cut.len(), 32);
    assert!(String::from_utf8(cut).is_ok());
}

fn assign(p: Param, v: Value) -> Command {
    Command::assign(p, v)
}

fn sample_model() -> BleModel {
    let mut m = BleModel::new();
    m.apply(&assign(params::APERTURE_FSTOP, Value::Fixed16(vec![4.0]))); // f/4
    m.apply(&assign(params::ISO, Value::I32(vec![1250])));
    m.apply(&assign(params::WHITE_BALANCE, Value::I16(vec![5600, 3])));
    m.apply(&assign(params::SHUTTER_SPEED, Value::I32(vec![100])));
    m.apply(&assign(
        params::RECORDING_FORMAT,
        Value::I16(vec![24, 0, 3840, 2160, 1]),
    ));
    m.apply(&assign(params::FOCUS, Value::Fixed16(vec![0.5])));
    m.apply(&assign(params::ND_FILTER, Value::Fixed16(vec![2.0, 0.0])));
    m
}

#[test]
fn the_model_becomes_the_wire_state_45() {
    let m = sample_model();
    let grid = ble_fnumber_grid(None);
    let (p, caps) = ble_params_and_caps(&m, &grid);
    assert_eq!(p.aperture_av, Some(4.0));
    assert_eq!(m.fnumber(), Some(4.0));
    let idx4 = grid.iter().position(|f| (*f - 4.0).abs() < 1e-9).unwrap();
    assert_eq!(p.aperture_norm, Some(idx4 as f64 / (grid.len() - 1) as f64));
    assert_eq!(p.iso, Some(1250));
    assert_eq!(p.kelvin, Some(5600));
    assert_eq!(p.tint, Some(3));
    assert_eq!(p.shutter, Some(100));
    assert_eq!(p.fps100, Some(2398));
    assert_eq!(p.sensor_fps100, None);
    assert_eq!(p.focus_norm, Some(0.5));
    assert_eq!(p.iris_range_pos, None);
    assert_eq!(m.nd_stop(), Some(2.0));
    assert!(caps.fps_choices.is_empty(), "BLE lists no frame rates");
    assert_eq!(caps.fnumber_choices, grid);
    assert!(ble_fps_supported(&m));
    assert!(!ble_fps_supported(&BleModel::new()));
}

#[test]
fn an_empty_model_reports_nothing_never_zero_45() {
    let (p, _) = ble_params_and_caps(&BleModel::new(), &ble_fnumber_grid(None));
    assert_eq!(p, Default::default());
}

#[test]
fn shutter_follows_the_measure_the_camera_reported_last_45() {
    let mut m = sample_model(); // speed 100, 23.98
    m.apply(&assign(params::SHUTTER_ANGLE, Value::I32(vec![18000])));
    assert_eq!(m.shutter_measure(), ShutterMeasure::Angle);
    let (p, _) = ble_params_and_caps(&m, &ble_fnumber_grid(None));
    // 180 deg at 23.98 = 1/48.
    assert_eq!(p.shutter, Some(48));
    m.apply(&assign(params::SHUTTER_SPEED, Value::I32(vec![50])));
    assert_eq!(m.shutter_measure(), ShutterMeasure::Speed);
    let (p, _) = ble_params_and_caps(&m, &ble_fnumber_grid(None));
    assert_eq!(p.shutter, Some(50));
}

#[test]
fn offsets_are_not_values_and_apply_reports_change_45() {
    let mut m = BleModel::new();
    assert!(m.apply(&assign(params::ISO, Value::I32(vec![800]))));
    assert!(!m.apply(&assign(params::ISO, Value::I32(vec![800]))));
    assert!(!m.apply(&Command::offset(params::ISO, Value::I32(vec![100]))));
    assert_eq!(m.int(params::ISO), Some(800));
    m.clear();
    assert!(m.is_empty());
}

#[test]
fn the_grid_widens_to_every_stop_seen_45() {
    let g = ble_fnumber_grid(Some((1.8, 32.0)));
    assert_eq!(g.first(), Some(&1.8));
    assert_eq!(g.last(), Some(&32.0));
    let d = ble_fnumber_grid(None);
    assert_eq!(d.first(), Some(&2.8));
    assert_eq!(d.last(), Some(&22.0));
}

fn basis() -> BleWriteBasis {
    BleWriteBasis::from_model(&sample_model(), &ble_fnumber_grid(None))
}

#[test]
fn plans_every_shading_write_as_its_packet_45() {
    let req = SetRequest {
        iso: Some(800),
        shutter: Some(50),
        kelvin: Some(4300),
        auto_wb: Some(true),
        aperture_step: Some(-3),
        ..Default::default()
    };
    let plan = plan_ble_writes(&req, &basis()).unwrap();
    assert_eq!(
        plan,
        vec![
            BleWrite::ApertureStep(-1),
            BleWrite::Iso(800),
            BleWrite::ShutterSpeed(50),
            BleWrite::WhiteBalance {
                kelvin: 4300,
                tint: Some(3)
            },
            BleWrite::AutoWhiteBalance,
        ]
    );
    let bytes: Vec<Vec<u8>> = plan.iter().map(|w| w.command().encode().unwrap()).collect();
    assert_eq!(bytes[0], vec![255, 6, 0, 0, 0, 4, 2, 1, 0xff, 0xff, 0, 0]);
    assert_eq!(bytes[1], vec![255, 8, 0, 0, 1, 14, 3, 0, 0x20, 0x03, 0, 0]);
    assert_eq!(bytes[2], vec![255, 8, 0, 0, 1, 12, 3, 0, 50, 0, 0, 0]);
    assert_eq!(bytes[3], vec![255, 8, 0, 0, 1, 2, 2, 0, 0xcc, 0x10, 3, 0]);
    assert_eq!(bytes[4], vec![255, 4, 0, 0, 1, 3, 0, 0]);
}

#[test]
fn aperture_norm_assigns_the_grid_stops_av_45() {
    let b = basis();
    let req = SetRequest {
        aperture_norm: Some(0.0),
        ..Default::default()
    };
    let plan = plan_ble_writes(&req, &b).unwrap();
    assert_eq!(plan, vec![BleWrite::Aperture(2.8)]);
    let c = plan[0].command();
    assert_eq!(c.param, params::APERTURE_FSTOP);
    match c.value {
        Value::Fixed16(v) => assert!((v[0] - 2.0 * 2.8f64.log2()).abs() < 1e-12),
        other => panic!("{other:?}"),
    }
}

#[test]
fn shutter_is_written_as_an_angle_when_the_camera_reports_angles_45() {
    let mut m = sample_model();
    m.apply(&assign(params::SHUTTER_ANGLE, Value::I32(vec![18000])));
    let b = BleWriteBasis::from_model(&m, &ble_fnumber_grid(None));
    let plan = plan_ble_writes(
        &SetRequest {
            shutter: Some(48),
            ..Default::default()
        },
        &b,
    )
    .unwrap();
    // 1/48 at 23.98 fps = 179.8 deg.
    assert_eq!(plan, vec![BleWrite::ShutterAngle(17985)]);
}

#[test]
fn white_balance_repeats_the_side_not_requested_45() {
    let b = basis();
    let tint_only = plan_ble_writes(
        &SetRequest {
            tint: Some(-7),
            ..Default::default()
        },
        &b,
    )
    .unwrap();
    assert_eq!(
        tint_only,
        vec![BleWrite::WhiteBalance {
            kelvin: 5600,
            tint: Some(-7)
        }]
    );
    // No known white balance: a Kelvin goes alone, a tint cannot be written.
    let empty = BleWriteBasis::from_model(&BleModel::new(), &ble_fnumber_grid(None));
    let k = plan_ble_writes(
        &SetRequest {
            kelvin: Some(3200),
            ..Default::default()
        },
        &empty,
    )
    .unwrap();
    assert_eq!(
        k,
        vec![BleWrite::WhiteBalance {
            kelvin: 3200,
            tint: None
        }]
    );
    assert_eq!(
        k[0].command().encode().unwrap(),
        vec![255, 6, 0, 0, 1, 2, 2, 0, 0x80, 0x0c, 0, 0]
    );
    let t = plan_ble_writes(
        &SetRequest {
            tint: Some(5),
            ..Default::default()
        },
        &empty,
    )
    .unwrap();
    assert!(t.is_empty());
}

#[test]
fn any_fps_write_is_refused_whole_45() {
    let err = plan_ble_writes(
        &SetRequest {
            fps: Some(25),
            iso: Some(800),
            ..Default::default()
        },
        &basis(),
    )
    .unwrap_err();
    assert_eq!(err.fps, 25);
    assert!(err.choices.is_empty());
}

#[test]
fn a_zero_step_and_an_empty_request_plan_nothing_45() {
    let plan = plan_ble_writes(
        &SetRequest {
            aperture_step: Some(0),
            ..Default::default()
        },
        &basis(),
    )
    .unwrap();
    assert!(plan.is_empty());
}

#[test]
fn the_cameras_state_report_is_op_2_and_is_a_value_45() {
    // Live Pocket 4K (shading#45 comment 7700327131): the state dump on subscribe carries op 2,
    // e.g. shutter speed `01 0c 03 02 64 00 00 00` = 1/100.
    let packet = [255u8, 8, 0, 0, 0x01, 0x0c, 0x03, 0x02, 0x64, 0, 0, 0];
    let got: Vec<Command> = decode_all(&packet)
        .into_iter()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        got,
        vec![cmd(255, 1, 12, Operation::Report, Value::I32(vec![100]))]
    );
    assert_eq!(got[0].encode().unwrap(), packet.to_vec());
    let mut m = BleModel::new();
    assert!(m.apply(&got[0]));
    assert_eq!(m.int(params::SHUTTER_SPEED), Some(100));
    // An offset is not a value: it never lands in the model.
    assert!(!m.apply(&Command::offset(params::ISO, Value::I32(vec![100]))));
    assert_eq!(m.int(params::ISO), None);
}

#[test]
fn the_wb_write_is_the_packet_that_changed_wb_live_45() {
    // `ff 08 00 00 01 02 02 00 <kelvin LE i16> <tint LE i16>` changed WB on the Pocket 4K.
    let w = BleWrite::WhiteBalance {
        kelvin: 5000,
        tint: Some(-4),
    };
    let k = 5000i16.to_le_bytes();
    let t = (-4i16).to_le_bytes();
    assert_eq!(
        w.command().encode().unwrap(),
        vec![0xff, 0x08, 0, 0, 0x01, 0x02, 0x02, 0x00, k[0], k[1], t[0], t[1]]
    );
}

#[test]
fn each_write_is_reported_under_its_own_parameter_45() {
    assert_eq!(
        BleWrite::Aperture(4.0).reported_as(),
        params::APERTURE_FSTOP
    );
    assert_eq!(
        BleWrite::ApertureStep(1).reported_as(),
        params::APERTURE_FSTOP
    );
    assert_eq!(BleWrite::Iso(800).reported_as(), params::ISO);
    assert_eq!(
        BleWrite::ShutterSpeed(50).reported_as(),
        params::SHUTTER_SPEED
    );
    assert_eq!(
        BleWrite::ShutterAngle(18000).reported_as(),
        params::SHUTTER_ANGLE
    );
    assert_eq!(
        BleWrite::WhiteBalance {
            kelvin: 3200,
            tint: None
        }
        .reported_as(),
        params::WHITE_BALANCE
    );
    assert_eq!(
        BleWrite::AutoWhiteBalance.reported_as(),
        params::WHITE_BALANCE
    );
    let mut m = BleModel::new();
    let before = m.seq();
    m.apply(&Command::assign(params::ISO, Value::I32(vec![800])));
    assert!(m.arrived(params::ISO).unwrap() > before);
    assert_eq!(m.arrived(params::WHITE_BALANCE), None);
}

#[test]
fn a_written_value_stands_in_the_model_only_where_its_result_is_known_45() {
    // The camera does not echo the relay's own writes (shading#45 comment 7701821769).
    let iso = BleWrite::Iso(800);
    assert_eq!(iso.assumed(), Some(iso.command()));
    let wb = BleWrite::WhiteBalance {
        kelvin: 4700,
        tint: Some(3),
    };
    assert_eq!(
        wb.assumed(),
        Some(Command::assign(
            params::WHITE_BALANCE,
            Value::I16(vec![4700, 3])
        ))
    );
    assert_eq!(
        BleWrite::ShutterAngle(18000).assumed(),
        Some(BleWrite::ShutterAngle(18000).command())
    );
    assert_eq!(
        BleWrite::Aperture(5.6).assumed(),
        Some(BleWrite::Aperture(5.6).command())
    );
    // Unknown until the camera reports: one lens step, auto white balance.
    assert_eq!(BleWrite::ApertureStep(1).assumed(), None);
    assert_eq!(BleWrite::AutoWhiteBalance.assumed(), None);
    // Every assumed value is a value the model takes (an assign), never an offset.
    let mut m = BleModel::new();
    assert!(m.apply(&iso.assumed().unwrap()));
    assert_eq!(m.int(params::ISO), Some(800));
}

#[test]
fn only_a_shading_value_makes_a_camera_state_never_a_battery_packet_45() {
    let mut m = BleModel::new();
    assert!(!ble_has_shading_state(&m));
    let battery = Command {
        destination: 255,
        param: Param::new(9, 0),
        operation: Operation::Report,
        value: Value::I16(vec![7400, 80, 0]),
    };
    m.apply(&battery);
    assert!(!m.is_empty());
    assert!(!ble_has_shading_state(&m), "the 9.0 battery packet alone");
    for p in [
        params::APERTURE_FSTOP,
        params::ISO,
        params::SHUTTER_SPEED,
        params::SHUTTER_ANGLE,
        params::WHITE_BALANCE,
    ] {
        let mut m = m.clone();
        m.apply(&Command::assign(p, Value::I32(vec![1])));
        assert!(ble_has_shading_state(&m), "{p}");
    }
}
