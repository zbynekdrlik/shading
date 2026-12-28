//! The Blackmagic SDI Camera Control Protocol packet codec (shading#45), pure.
//!
//! Over Bluetooth LE the camera speaks exactly this protocol: the relay writes these packets to
//! the "Outgoing Camera Control" characteristic and the camera notifies the same packets on the
//! "Incoming Camera Control" characteristic (Blackmagic "Blackmagic Camera Control" developer
//! manual, sections "Blackmagic SDI Camera Control Protocol" v1.6.2 and "Blackmagic Bluetooth
//! Camera Control"). Nothing here does IO.
//!
//! Packet = header `[destination, command length, command id, reserved]` + command data, padded
//! with zero bytes to a 32-bit boundary (the padding is NOT in the length). Command 0 ("change
//! configuration") data = `[category, parameter, data type, operation]` + the values.

use std::fmt;

/// The Blackmagic Camera Service (Bluetooth LE).
pub const BLE_SERVICE_UUID: &str = "291d567a-6d75-11e6-8b77-86f30ca893d3";
/// Outgoing Camera Control (encrypted, write): the relay's packets to the camera.
pub const BLE_OUTGOING_CONTROL_UUID: &str = "5dd3465f-1aee-4299-8493-d2eca2f8e1bb";
/// Incoming Camera Control (encrypted, notify): the camera's packets, the read-back.
pub const BLE_INCOMING_CONTROL_UUID: &str = "b864e140-76a0-416a-bf30-5876504537d9";
/// Camera Status (encrypted, notify + write): the 8-bit status flags.
pub const BLE_CAMERA_STATUS_UUID: &str = "7fe8691d-95dc-4fc5-8abd-ca74339b51b9";
/// Device Name (write): the name the camera shows in its Bluetooth Setup Menu (max 32 chars).
pub const BLE_DEVICE_NAME_UUID: &str = "ffac0c52-c9fb-41a0-b063-cc76282eb89c";
/// Device Information Service, Camera Model characteristic (read).
pub const BLE_CAMERA_MODEL_UUID: &str = "00002a24-0000-1000-8000-00805f9b34fb";
/// The longest device name the camera takes.
pub const BLE_DEVICE_NAME_MAX: usize = 32;

/// Destination 255 = every device (the camera on the other end of a BLE link is the only one).
pub const BROADCAST: u8 = 255;
/// Command id 0 = change configuration, the only command this relay sends or reads.
pub const CMD_CHANGE_CONFIG: u8 = 0;
/// The protocol's largest packet, header included.
pub const MAX_PACKET_LEN: usize = 64;

/// Camera Status flags (8-bit), from the manual's Bluetooth section.
pub mod status {
    pub const POWER_ON: u8 = 0x01;
    pub const CONNECTED: u8 = 0x02;
    pub const PAIRED: u8 = 0x04;
    pub const VERSIONS_VERIFIED: u8 = 0x08;
    pub const INITIAL_PAYLOAD_RECEIVED: u8 = 0x10;
    pub const CAMERA_READY: u8 = 0x20;
}

/// A parameter = (category, parameter) of command 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Param {
    pub category: u8,
    pub parameter: u8,
}

impl Param {
    pub const fn new(category: u8, parameter: u8) -> Self {
        Param {
            category,
            parameter,
        }
    }
}

impl fmt::Display for Param {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.category, self.parameter)
    }
}

/// The parameters shading reads or writes (group.id of the protocol table).
pub mod params {
    use super::Param;
    /// 0.0 Focus, fixed16 0.0 = near .. 1.0 = far. Read only here (issue 1238).
    pub const FOCUS: Param = Param::new(0, 0);
    /// 0.2 Aperture (f-stop), fixed16 Aperture Value, f-number = sqrt(2^AV).
    pub const APERTURE_FSTOP: Param = Param::new(0, 2);
    /// 0.3 Aperture (normalised), fixed16 0.0 .. 1.0.
    pub const APERTURE_NORMALISED: Param = Param::new(0, 3);
    /// 0.4 Aperture (ordinal), int16: steps through the lens's aperture values, 0 .. n.
    pub const APERTURE_ORDINAL: Param = Param::new(0, 4);
    /// 0.7 Absolute zoom (mm), int16.
    pub const ZOOM_MM: Param = Param::new(0, 7);
    /// 1.2 Manual white balance, int16 `[kelvin 2500..10000, tint -50..50]`.
    pub const WHITE_BALANCE: Param = Param::new(1, 2);
    /// 1.3 Set auto white balance, void.
    pub const AUTO_WB: Param = Param::new(1, 3);
    /// 1.9 Recording format, int16 `[file fps, sensor fps, width, height, flags]`.
    pub const RECORDING_FORMAT: Param = Param::new(1, 9);
    /// 1.11 Shutter angle, int32 degrees x100.
    pub const SHUTTER_ANGLE: Param = Param::new(1, 11);
    /// 1.12 Shutter speed, int32 denominator (50 = 1/50 s).
    pub const SHUTTER_SPEED: Param = Param::new(1, 12);
    /// 1.13 Gain, int8 dB.
    pub const GAIN_DB: Param = Param::new(1, 13);
    /// 1.14 ISO, int32.
    pub const ISO: Param = Param::new(1, 14);
    /// 1.15 Display LUT, int8 `[selected 0 none / 1 custom / 2 film to video / 3 film to
    /// extended video, enabled 0/1]` (shading#47). Read only.
    pub const DISPLAY_LUT: Param = Param::new(1, 15);
    /// 1.16 ND filter stop, fixed16 `[stop 0.0..15.0, display mode]`.
    pub const ND_FILTER: Param = Param::new(1, 16);
    /// 8.0 Lift, 8.1 Gamma, 8.2 Gain, 8.3 Offset (shading#83): fixed16 `[red, green, blue, luma]`.
    pub const COLOR_LIFT: Param = Param::new(COLOR_GROUP, 0);
    pub const COLOR_GAMMA: Param = Param::new(COLOR_GROUP, 1);
    pub const COLOR_GAIN: Param = Param::new(COLOR_GROUP, 2);
    pub const COLOR_OFFSET: Param = Param::new(COLOR_GROUP, 3);
    /// 8.4 Contrast, fixed16 `[pivot, adjust]`: the pivot is the first one.
    pub const COLOR_CONTRAST: Param = Param::new(COLOR_GROUP, 4);
    /// 8.5 Luma mix, fixed16.
    pub const COLOR_LUMA_MIX: Param = Param::new(COLOR_GROUP, 5);
    /// 8.6 Colour adjust, fixed16 `[hue, saturation]`.
    pub const COLOR_ADJUST: Param = Param::new(COLOR_GROUP, 6);
    /// 10.0 Codec, int8 `[basic codec, variant]`, basic codec 0 CinemaDNG / 1 DNxHD / 2 ProRes /
    /// 3 Blackmagic RAW. Read only.
    pub const CODEC: Param = Param::new(10, 0);
    /// The group of the colour corrector.
    pub const COLOR_GROUP: u8 = 8;
}

/// Recording format (1.9) flag bits.
pub mod format_flags {
    pub const FILE_M_RATE: i16 = 1 << 0;
    pub const SENSOR_M_RATE: i16 = 1 << 1;
    pub const SENSOR_OFF_SPEED: i16 = 1 << 2;
}

/// The operation of a command 0 packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// 0: the values are assigned (clamped by the camera).
    Assign,
    /// 1: the values are signed offsets added to the current values.
    Offset,
    /// 2: the camera REPORTING its current value. Reserved in the PDF, but a Pocket 4K sends its
    /// whole state this way on subscribe (live, shading#45 comment 7700327131: shutter
    /// `01 0c 03 02 64 00 00 00`).
    Report,
    /// Anything else (reserved / device specific), kept so a packet still decodes.
    Other(u8),
}

impl Operation {
    pub fn byte(self) -> u8 {
        match self {
            Operation::Assign => 0,
            Operation::Offset => 1,
            Operation::Report => 2,
            Operation::Other(b) => b,
        }
    }
    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => Operation::Assign,
            1 => Operation::Offset,
            2 => Operation::Report,
            b => Operation::Other(b),
        }
    }
}

/// The data of a command 0 packet, by data type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Type 0 void/boolean: an empty list (void) or bytes (0 = false).
    Bool(Vec<bool>),
    /// Type 1 signed byte.
    I8(Vec<i8>),
    /// Type 2 signed 16 bit.
    I16(Vec<i16>),
    /// Type 3 signed 32 bit.
    I32(Vec<i32>),
    /// Type 4 signed 64 bit.
    I64(Vec<i64>),
    /// Type 5 UTF-8 string, no terminator.
    Str(String),
    /// Type 128 signed 5.11 fixed point, held as the real values.
    Fixed16(Vec<f64>),
    /// A data type this codec does not know (6..127 reserved, 129..255 device specific).
    Raw { data_type: u8, bytes: Vec<u8> },
}

impl Value {
    /// The void value (a trigger such as auto white balance).
    pub fn void() -> Self {
        Value::Bool(Vec::new())
    }

    pub fn data_type(&self) -> u8 {
        match self {
            Value::Bool(_) => 0,
            Value::I8(_) => 1,
            Value::I16(_) => 2,
            Value::I32(_) => 3,
            Value::I64(_) => 4,
            Value::Str(_) => 5,
            Value::Fixed16(_) => 128,
            Value::Raw { data_type, .. } => *data_type,
        }
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Value::Bool(v) => out.extend(v.iter().map(|&b| u8::from(b))),
            Value::I8(v) => out.extend(v.iter().map(|&x| x as u8)),
            Value::I16(v) => v.iter().for_each(|x| out.extend(x.to_le_bytes())),
            Value::I32(v) => v.iter().for_each(|x| out.extend(x.to_le_bytes())),
            Value::I64(v) => v.iter().for_each(|x| out.extend(x.to_le_bytes())),
            Value::Str(s) => out.extend(s.as_bytes()),
            Value::Fixed16(v) => v
                .iter()
                .for_each(|&x| out.extend(to_fixed16(x).to_le_bytes())),
            Value::Raw { bytes, .. } => out.extend(bytes),
        }
    }

    fn decode(data_type: u8, bytes: &[u8]) -> Result<Value, DecodeError> {
        fn exact<const N: usize>(bytes: &[u8], data_type: u8) -> Result<(), DecodeError> {
            if bytes.len().is_multiple_of(N) {
                Ok(())
            } else {
                Err(DecodeError::DataLength {
                    data_type,
                    len: bytes.len(),
                })
            }
        }
        Ok(match data_type {
            0 => Value::Bool(bytes.iter().map(|&b| b != 0).collect()),
            1 => Value::I8(bytes.iter().map(|&b| b as i8).collect()),
            2 => {
                exact::<2>(bytes, data_type)?;
                Value::I16(
                    (0..bytes.len() / 2)
                        .map(|i| i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
                        .collect(),
                )
            }
            3 => {
                exact::<4>(bytes, data_type)?;
                Value::I32(
                    (0..bytes.len() / 4)
                        .map(|i| {
                            let b = &bytes[4 * i..4 * i + 4];
                            i32::from_le_bytes([b[0], b[1], b[2], b[3]])
                        })
                        .collect(),
                )
            }
            4 => {
                exact::<8>(bytes, data_type)?;
                Value::I64(
                    (0..bytes.len() / 8)
                        .map(|i| {
                            let mut a = [0u8; 8];
                            a.copy_from_slice(&bytes[8 * i..8 * i + 8]);
                            i64::from_le_bytes(a)
                        })
                        .collect(),
                )
            }
            5 => Value::Str(String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::NotUtf8)?),
            128 => {
                exact::<2>(bytes, data_type)?;
                Value::Fixed16(
                    (0..bytes.len() / 2)
                        .map(|i| from_fixed16(i16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])))
                        .collect(),
                )
            }
            _ => Value::Raw {
                data_type,
                bytes: bytes.to_vec(),
            },
        })
    }
}

/// A real value as signed 5.11 fixed point: `round(x * 2^11)`, clamped to the representable
/// range -16.0 .. 15.9995 (a non-finite value is 0).
pub fn to_fixed16(x: f64) -> i16 {
    if !x.is_finite() {
        return 0;
    }
    (x * 2048.0).round().clamp(i16::MIN as f64, i16::MAX as f64) as i16
}

/// Signed 5.11 fixed point as its real value: `raw / 2^11`.
pub fn from_fixed16(raw: i16) -> f64 {
    raw as f64 / 2048.0
}

/// One command 0 ("change configuration") message.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub destination: u8,
    pub param: Param,
    pub operation: Operation,
    pub value: Value,
}

impl Command {
    /// An assignment broadcast to the camera.
    pub fn assign(param: Param, value: Value) -> Self {
        Command {
            destination: BROADCAST,
            param,
            operation: Operation::Assign,
            value,
        }
    }

    /// An offset broadcast to the camera (added to the current value, clamped by the camera).
    pub fn offset(param: Param, value: Value) -> Self {
        Command {
            destination: BROADCAST,
            param,
            operation: Operation::Offset,
            value,
        }
    }

    /// The packet bytes: header + command data + zero padding to a 32-bit boundary.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let mut data = vec![
            self.param.category,
            self.param.parameter,
            self.value.data_type(),
            self.operation.byte(),
        ];
        self.value.encode_into(&mut data);
        if data.len() > MAX_PACKET_LEN - 4 {
            return Err(EncodeError::TooLong(data.len()));
        }
        let mut out = vec![self.destination, data.len() as u8, CMD_CHANGE_CONFIG, 0];
        out.extend(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        Ok(out)
    }
}

/// A packet this codec cannot build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The command data is longer than the protocol's 60 bytes.
    TooLong(usize),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::TooLong(n) => write!(f, "camera control command data {n} bytes > 60"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// A packet this codec cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Fewer bytes than a header.
    ShortHeader(usize),
    /// The header's length runs past the buffer.
    Truncated { need: usize, have: usize },
    /// A command 0 shorter than its own 4-byte command header.
    ShortCommand(usize),
    /// The data is not a whole number of elements of its type.
    DataLength { data_type: u8, len: usize },
    /// A string value that is not UTF-8.
    NotUtf8,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::ShortHeader(n) => write!(f, "packet of {n} bytes has no header"),
            DecodeError::Truncated { need, have } => {
                write!(f, "packet needs {need} bytes, buffer has {have}")
            }
            DecodeError::ShortCommand(n) => write!(f, "command 0 with {n} data bytes"),
            DecodeError::DataLength { data_type, len } => {
                write!(
                    f,
                    "{len} data bytes are not whole elements of type {data_type}"
                )
            }
            DecodeError::NotUtf8 => write!(f, "string value is not UTF-8"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Every command 0 message of a buffer (one BLE notification may carry one packet or a group of
/// concatenated, each padded to 32 bits). Packets with another command id are skipped by their
/// length, as the protocol asks. A malformed packet ends the buffer with its error: the messages
/// before it are kept by the caller from the `Ok` items.
pub fn decode_all(buf: &[u8]) -> Vec<Result<Command, DecodeError>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < buf.len() {
        let rest = &buf[at..];
        if rest.len() < 4 {
            // Trailing zero padding of a group is not a packet.
            if rest.iter().any(|&b| b != 0) {
                out.push(Err(DecodeError::ShortHeader(rest.len())));
            }
            break;
        }
        let len = rest[1] as usize;
        let need = 4 + len;
        if rest.len() < need {
            out.push(Err(DecodeError::Truncated {
                need,
                have: rest.len(),
            }));
            break;
        }
        if rest[2] == CMD_CHANGE_CONFIG {
            out.push(decode_command(rest[0], &rest[4..need]));
        }
        at += need.div_ceil(4) * 4;
    }
    out
}

fn decode_command(destination: u8, data: &[u8]) -> Result<Command, DecodeError> {
    if data.len() < 4 {
        return Err(DecodeError::ShortCommand(data.len()));
    }
    Ok(Command {
        destination,
        param: Param::new(data[0], data[1]),
        operation: Operation::from_byte(data[3]),
        value: Value::decode(data[2], &data[4..])?,
    })
}

/// The frame rate x100 a recording format (1.9) names: the file rate, divided by 1.001 when the
/// file M-rate flag is set (24 + M-rate = 23.98 -> 2398, the REST relay's `fps100`). `None` for a
/// non-positive rate or a short array.
pub fn recording_format_fps100(format: &[i16]) -> Option<i64> {
    let rate = *format.first()? as i64;
    let flags = *format.get(4).unwrap_or(&0);
    if rate <= 0 {
        return None;
    }
    if flags & format_flags::FILE_M_RATE != 0 {
        Some((rate as f64 * 100_000.0 / 1001.0).round() as i64)
    } else {
        Some(rate * 100)
    }
}

/// The off-speed (sensor) frame rate x100 of a recording format, only when the sensor off-speed
/// flag is set (else the camera records at the file rate and there is no separate sensor rate).
pub fn recording_format_sensor_fps100(format: &[i16]) -> Option<i64> {
    let flags = *format.get(4)?;
    if flags & format_flags::SENSOR_OFF_SPEED == 0 {
        return None;
    }
    let rate = *format.get(1)? as i64;
    if rate <= 0 {
        return None;
    }
    if flags & format_flags::SENSOR_M_RATE != 0 {
        Some((rate as f64 * 100_000.0 / 1001.0).round() as i64)
    } else {
        Some(rate * 100)
    }
}

/// The device name written to the camera: at most [`BLE_DEVICE_NAME_MAX`] bytes, cut on a char
/// boundary.
pub fn device_name_bytes(name: &str) -> Vec<u8> {
    let mut end = name.len().min(BLE_DEVICE_NAME_MAX);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.as_bytes()[..end].to_vec()
}
