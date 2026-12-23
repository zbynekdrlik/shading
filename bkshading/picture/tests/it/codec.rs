use bkshading_picture::codec::{string, units};
use bkshading_picture::message::Codec;

#[test]
fn units_are_found_behind_both_start_codes() {
    let stream = [
        0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3, 4,
    ];
    let found: Vec<_> = units(&stream).collect();
    assert_eq!(found, [&[0x67, 1][..], &[0x68, 2], &[0x65, 3, 4]]);
    assert_eq!(units(&[1, 2, 3]).count(), 0);
    assert_eq!(units(&[]).count(), 0);
}

#[test]
fn h264_is_named_by_its_profile_and_level() {
    let high = [
        0, 0, 0, 1, 9, 0xf0, 0, 0, 0, 1, 0x67, 0x64, 0x00, 0x32, 0xac,
    ];
    assert_eq!(string(Codec::H264, &high).as_deref(), Some("avc1.640032"));
    let baseline = [0, 0, 1, 0x27, 0x42, 0xc0, 0x29, 0x8d];
    assert_eq!(
        string(Codec::H264, &baseline).as_deref(),
        Some("avc1.42c029")
    );
    // a picture without its parameter sets
    assert_eq!(string(Codec::H264, &[0, 0, 1, 0x65, 1, 2, 3, 4]), None);
    assert_eq!(string(Codec::H264, &[0, 0, 1, 0x67, 0x64]), None);
}

/// The strings of a Main stream of level 5 and of a 4:4:4 one of the range extensions.
#[test]
fn hevc_is_named_by_its_profile_tier_and_constraints() {
    // the head, the set's first byte, then profile_tier_level with its escapes
    let main = [
        0, 0, 0, 1, 0x42, 1, 1, 0x01, 0x60, 0, 0, 3, 0, 0xb0, 0, 0, 3, 0, 0, 3, 0, 150, 0xa0,
    ];
    assert_eq!(
        string(Codec::H265, &main).as_deref(),
        Some("hev1.1.6.L150.B0")
    );
    let extended = [
        0, 0, 1, 0x42, 1, 1, 0x24, 0x08, 0, 0, 3, 0, 0x9e, 0x08, 0, 0, 3, 0, 0, 153, 0xa0,
    ];
    assert_eq!(
        string(Codec::H265, &extended).as_deref(),
        Some("hev1.4.10.H153.9E.8")
    );
    assert_eq!(string(Codec::H265, &main[..12]), None);
}

/// A 3 behind an escape is the stream's own.
#[test]
fn only_the_escape_is_taken_out() {
    let set = [
        0, 0, 1, 0x42, 1, 1, 0x01, 0, 0, 3, 3, 0, 0xb0, 0, 0, 3, 0, 0, 3, 0, 150, 0xa0,
    ];
    // compatibility 00 00 03 00, reversed
    assert_eq!(
        string(Codec::H265, &set).as_deref(),
        Some("hev1.1.C00000.L150.B0")
    );
}
