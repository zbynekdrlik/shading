//! What a browser's decoder has to be told about a stream: WebCodecs asks for the codec as a string
//! with the profile and the level, which stand in the parameter sets of a key picture.

use crate::message::Codec;

/// The units of an Annex B stream, without their start codes.
pub fn units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_start_code(stream);
    std::iter::from_fn(move || {
        let from = rest?;
        let end = from.windows(3).position(|w| w == [0, 0, 1]);
        rest = end.map(|at| &from[at + 3..]);
        let mut unit = &from[..end.unwrap_or(from.len())];
        // a start code of four bytes begins with a zero, and a unit never ends with one
        while let [front @ .., 0] = unit {
            unit = front;
        }
        Some(unit)
    })
    .filter(|unit| !unit.is_empty())
}

fn after_start_code(stream: &[u8]) -> Option<&[u8]> {
    let at = stream.windows(3).position(|w| w == [0, 0, 1])?;
    Some(&stream[at + 3..])
}

/// The unit without the bytes that keep a start code from appearing inside it (0 0 3 becomes 0 0).
fn unescaped(unit: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &byte in unit {
        if byte == 3 && zeros >= 2 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// The codec string of a key picture (`avc1.640032`, `hev1.1.6.L150.B0`); `None` when it has no
/// parameter set.
pub fn string(codec: Codec, key_picture: &[u8]) -> Option<String> {
    match codec {
        // the three bytes after the unit's type: profile, constraints, level
        Codec::H264 => units(key_picture).find_map(|unit| match unit {
            [kind, profile, constraints, level, ..] if kind & 0x1f == 7 => {
                Some(format!("avc1.{profile:02x}{constraints:02x}{level:02x}"))
            }
            _ => None,
        }),
        Codec::H265 => units(key_picture)
            .filter(|unit| (unit[0] >> 1) & 0x3f == 33)
            .find_map(|unit| hevc(&unescaped(unit))),
    }
}

/// `profile_tier_level` begins behind the unit's head (2 bytes) and one byte of the set.
fn hevc(set: &[u8]) -> Option<String> {
    let set = set.get(3..15)?;
    let space = ["", "A", "B", "C"][usize::from(set[0] >> 6)];
    let tier = if set[0] & 0x20 == 0 { 'L' } else { 'H' };
    let profile = set[0] & 0x1f;
    let compatible = u32::from_be_bytes([set[1], set[2], set[3], set[4]]).reverse_bits();
    let level = set[11];
    let mut constraints = &set[5..11];
    while let [front @ .., 0] = constraints {
        constraints = front;
    }
    let mut out = format!("hev1.{space}{profile}.{compatible:X}.{tier}{level}");
    for byte in constraints {
        out.push_str(&format!(".{byte:X}"));
    }
    Some(out)
}
