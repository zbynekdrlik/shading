//! Pure assembly of live shading state from the camera's Bluetooth LE notifications, and pure
//! planning of the BLE writes for a [`SetRequest`] (shading#45). No IO: the relay's BLE session
//! feeds every notified packet into a [`BleModel`] and executes the plan, so every transform is
//! unit-tested without a camera or an adapter.
//!
//! The camera pushes a parameter whenever it changes (and its current values after the link is
//! set up), so the model is "the last value the camera reported per parameter" — the BLE
//! counterpart of the REST relay's read cycle.

use std::collections::BTreeMap;

use crate::ccp::{
    params, recording_format_fps100, recording_format_sensor_fps100, Command, Operation, Param,
    Value,
};
use crate::mapping::*;
use crate::read::{FpsNotSettable, ShutterMeasure};
use crate::wire::{CameraCaps, SetRequest, ShadingParams};

/// The last value the camera reported for each parameter, with the order it arrived in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BleModel {
    values: BTreeMap<Param, (u64, Value)>,
    seq: u64,
}

impl BleModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one packet the camera notified. Only an ASSIGNMENT is a reported value; an offset
    /// (or a device-specific operation) says nothing about the current value and is ignored.
    /// Returns whether the model changed.
    pub fn apply(&mut self, cmd: &Command) -> bool {
        // A value: an assign or the camera's report (op 2, its state dump). An offset is not one.
        if !matches!(cmd.operation, Operation::Assign | Operation::Report) {
            return false;
        }
        self.seq += 1;
        let changed = self
            .values
            .get(&cmd.param)
            .is_none_or(|(_, v)| *v != cmd.value);
        self.values.insert(cmd.param, (self.seq, cmd.value.clone()));
        changed
    }

    /// Forgets every value (the link dropped: nothing reported before it is current).
    pub fn clear(&mut self) {
        self.values.clear();
    }

    /// The sequence number of the last value applied (each value's own is [`BleModel::arrived`]):
    /// a value with `arrived(p) > seq_then` was reported after `seq_then` was read.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, p: Param) -> Option<&Value> {
        self.values.get(&p).map(|(_, v)| v)
    }

    /// When `p` last arrived (a counter, larger = later), `None` if never.
    pub fn arrived(&self, p: Param) -> Option<u64> {
        self.values.get(&p).map(|(s, _)| *s)
    }

    /// The first element of a fixed16 parameter.
    pub fn fixed(&self, p: Param) -> Option<f64> {
        match self.get(p)? {
            Value::Fixed16(v) => v.first().copied().filter(|x| x.is_finite()),
            _ => None,
        }
    }

    /// The first `N` elements of a fixed16 parameter, `None` when it has fewer.
    pub fn fixeds<const N: usize>(&self, p: Param) -> Option<[f64; N]> {
        match self.get(p)? {
            Value::Fixed16(v) => v.first_chunk::<N>().copied(),
            _ => None,
        }
    }

    /// The `i`-th element of an integer parameter, whatever its width.
    pub fn int_at(&self, p: Param, i: usize) -> Option<i64> {
        match self.get(p)? {
            Value::I8(v) => v.get(i).map(|&x| x as i64),
            Value::I16(v) => v.get(i).map(|&x| x as i64),
            Value::I32(v) => v.get(i).map(|&x| x as i64),
            Value::I64(v) => v.get(i).copied(),
            _ => None,
        }
    }

    pub fn int(&self, p: Param) -> Option<i64> {
        self.int_at(p, 0)
    }

    fn int16s(&self, p: Param) -> Option<&[i16]> {
        match self.get(p)? {
            Value::I16(v) => Some(v),
            _ => None,
        }
    }

    /// The f-number the camera reports (`f = sqrt(2^AV)`), `None` when unknown or not positive.
    pub fn fnumber(&self) -> Option<f64> {
        self.fixed(params::APERTURE_FSTOP)
            .map(|av| 2f64.powf(av / 2.0))
            .filter(|f| *f > 0.0 && f.is_finite())
    }

    /// The project frame rate x100 (1.9 recording format).
    pub fn fps100(&self) -> Option<i64> {
        self.int16s(params::RECORDING_FORMAT)
            .and_then(recording_format_fps100)
    }

    /// The ND filter in stops (1.16), when the camera has one. Not on the wire (yet): the relay
    /// logs it.
    pub fn nd_stop(&self) -> Option<f64> {
        self.fixed(params::ND_FILTER)
    }

    /// How the camera reports its shutter: the measure it reported LAST (a camera set to angles
    /// reports 1.11, one set to speeds 1.12; a body may report both).
    pub fn shutter_measure(&self) -> ShutterMeasure {
        match (
            self.arrived(params::SHUTTER_SPEED),
            self.arrived(params::SHUTTER_ANGLE),
        ) {
            (None, Some(_)) => ShutterMeasure::Angle,
            (Some(s), Some(a)) if a > s => ShutterMeasure::Angle,
            _ => ShutterMeasure::Speed,
        }
    }
}

/// The aperture slider grid over BLE: the default range widened to every f-number seen on this
/// link (`seen` = (smallest, largest) or `None`), the REST relay's sticky widening. BLE gives no
/// lens description, so these are the slider's positions, never the lens's own steps.
pub fn ble_fnumber_grid(seen: Option<(f64, f64)>) -> Vec<f64> {
    widened_fnumber_grid(seen)
}

/// The wire state from the model (shading#45). The same fields the REST relay fills:
/// - `apertureAv` = 0.2 (the protocol's Aperture Value IS the wire's AV, `2*log2(f)`); the slider
///   position is the nearest `grid` choice;
/// - `iso` = 1.14, `kelvin`/`tint` = 1.2, `fps100`/`sensorFps100` = 1.9;
/// - shutter = 1.12 (1/N), or 1.11 converted at the project fps when the camera reports angles;
/// - `focusNorm` = 0.0 (read only);
/// - `irisRangePos` stays `None` here: the meaning of 0.3's ends on a live lens is not verified
///   yet, and a wrong end would disable a panel button. The relay's BLE session sets 0 / 1 on an
///   end it LEARNED from a step that did not move the iris (shading#45 line e).
///
/// Caps: BLE lists no choices, so ISO is the standard Pocket list, the shutter list follows the
/// fps, Kelvin the fallback range, and NO frame rates (an `fps` write is refused, see
/// [`plan_ble_writes`]).
pub fn ble_params_and_caps(model: &BleModel, grid: &[f64]) -> (ShadingParams, CameraCaps) {
    let project = model.fps100();
    let fps100 = project.unwrap_or(DEFAULT_FPS100);
    let f = model.fnumber();
    let shutter = match model.shutter_measure() {
        ShutterMeasure::Speed => model.int(params::SHUTTER_SPEED).filter(|v| *v > 0),
        ShutterMeasure::Angle => model
            .int(params::SHUTTER_ANGLE)
            .filter(|v| *v > 0)
            .map(|a| convert_angle_or_denom(a, fps100)),
    };
    let params = ShadingParams {
        aperture_av: model.fixed(params::APERTURE_FSTOP),
        aperture_norm: f.and_then(|f| nearest_choice_norm(f, grid)),
        iso: model.int(params::ISO).filter(|v| *v > 0),
        kelvin: model.int_at(params::WHITE_BALANCE, 0).filter(|v| *v > 0),
        tint: model.int_at(params::WHITE_BALANCE, 1),
        shutter,
        fps100: project,
        sensor_fps100: model
            .int16s(params::RECORDING_FORMAT)
            .and_then(recording_format_sensor_fps100),
        focus_distance: None,
        focus_norm: model.fixed(params::FOCUS),
        iris_range_pos: None,
        focal_mm: model.int(params::ZOOM_MM).filter(|v| *v > 0),
    };
    let caps = CameraCaps {
        iso_choices: POCKET_ISO_CHOICES.to_vec(),
        fnumber_choices: grid.to_vec(),
        shutter_choices: shutter_choices_for_fps(fps100),
        fps_choices: Vec::new(),
        fps_min: FPS_MIN_FALLBACK,
        fps_max: FPS_MAX_FALLBACK,
        kelvin_min: KELVIN_MIN_FALLBACK,
        kelvin_max: KELVIN_MAX_FALLBACK,
    };
    (params, caps)
}

/// The 1.15 Display LUT the camera reported, as a [`crate::lut::LutState`] (shading#47). `None`
/// until the camera reported it.
pub fn ble_lut(model: &BleModel) -> Option<crate::lut::LutState> {
    crate::lut::ble_lut_state(
        model.int_at(params::DISPLAY_LUT, 0),
        model.int_at(params::DISPLAY_LUT, 1),
    )
}

/// Whether the model holds a shading value (aperture, ISO, shutter or white balance), shading#45:
/// the camera sends its 9.x battery packets even on a link that brought no state dump, so a
/// non-empty model is not yet a camera the panel can show.
pub fn ble_has_shading_state(model: &BleModel) -> bool {
    [
        params::APERTURE_FSTOP,
        params::ISO,
        params::SHUTTER_SPEED,
        params::SHUTTER_ANGLE,
        params::WHITE_BALANCE,
    ]
    .iter()
    .any(|p| model.get(*p).is_some())
}

/// Whether the camera reports its project frame rate over BLE.
pub fn ble_fps_supported(model: &BleModel) -> bool {
    model.fps100().is_some()
}

/// What a BLE write is planned against, taken from the model at the write.
#[derive(Debug, Clone, PartialEq)]
pub struct BleWriteBasis {
    pub fnumber_choices: Vec<f64>,
    pub fps100: i64,
    pub shutter_measure: ShutterMeasure,
    /// The white balance the camera reports: 1.2 carries Kelvin AND tint, so a write of one
    /// repeats the other.
    pub kelvin: Option<i64>,
    pub tint: Option<i64>,
}

impl BleWriteBasis {
    pub fn from_model(model: &BleModel, grid: &[f64]) -> Self {
        BleWriteBasis {
            fnumber_choices: grid.to_vec(),
            fps100: model.fps100().unwrap_or(DEFAULT_FPS100),
            shutter_measure: model.shutter_measure(),
            kelvin: model.int_at(params::WHITE_BALANCE, 0).filter(|v| *v > 0),
            tint: model.int_at(params::WHITE_BALANCE, 1),
        }
    }
}

/// One BLE write; [`BleWrite::command`] is its packet.
#[derive(Debug, Clone, PartialEq)]
pub enum BleWrite {
    /// 0.2 assign the Aperture Value of an f-number (the camera snaps it to the lens's step).
    Aperture(f64),
    /// 0.4 OFFSET the aperture ordinal by +-1: ONE of the lens's own steps (`apertureStep`).
    ApertureStep(i16),
    /// 1.14 assign ISO.
    Iso(i32),
    /// 1.12 assign the shutter speed (1/N s).
    ShutterSpeed(i32),
    /// 1.11 assign the shutter angle (degrees x100).
    ShutterAngle(i32),
    /// 1.2 assign Kelvin, and tint when known (the packet's element count says how many).
    WhiteBalance { kelvin: i16, tint: Option<i16> },
    /// 1.3 trigger auto white balance (void).
    AutoWhiteBalance,
}

impl BleWrite {
    /// The parameter under which the camera REPORTS what this write changed (its state dump):
    /// the read-back looks for a report of exactly this parameter after the write.
    pub fn reported_as(&self) -> Param {
        match self {
            BleWrite::Aperture(_) | BleWrite::ApertureStep(_) => params::APERTURE_FSTOP,
            BleWrite::Iso(_) => params::ISO,
            BleWrite::ShutterSpeed(_) => params::SHUTTER_SPEED,
            BleWrite::ShutterAngle(_) => params::SHUTTER_ANGLE,
            BleWrite::WhiteBalance { .. } | BleWrite::AutoWhiteBalance => params::WHITE_BALANCE,
        }
    }

    /// The value the model takes for this write once it went out (shading#45): the camera does
    /// NOT echo the relay's own writes (live, comment 7701821769), so the written value stands as
    /// "written, unconfirmed" until the camera's next state dump. `None` where the result is not
    /// known before the camera says it: an aperture step (one step of the lens's own ladder) and
    /// auto white balance. An absolute aperture is taken as written; the camera snaps it to the
    /// lens's step and the dump shows where it landed.
    pub fn assumed(&self) -> Option<Command> {
        match self {
            BleWrite::ApertureStep(_) | BleWrite::AutoWhiteBalance => None,
            _ => Some(self.command()),
        }
    }

    pub fn command(&self) -> Command {
        match *self {
            BleWrite::Aperture(f) => {
                Command::assign(params::APERTURE_FSTOP, Value::Fixed16(vec![2.0 * f.log2()]))
            }
            BleWrite::ApertureStep(dir) => {
                Command::offset(params::APERTURE_ORDINAL, Value::I16(vec![dir]))
            }
            BleWrite::Iso(v) => Command::assign(params::ISO, Value::I32(vec![v])),
            BleWrite::ShutterSpeed(v) => {
                Command::assign(params::SHUTTER_SPEED, Value::I32(vec![v]))
            }
            BleWrite::ShutterAngle(v) => {
                Command::assign(params::SHUTTER_ANGLE, Value::I32(vec![v]))
            }
            BleWrite::WhiteBalance { kelvin, tint } => {
                let mut v = vec![kelvin];
                v.extend(tint);
                Command::assign(params::WHITE_BALANCE, Value::I16(v))
            }
            BleWrite::AutoWhiteBalance => Command::assign(params::AUTO_WB, Value::void()),
        }
    }
}

fn to_i16(v: i64) -> i16 {
    v.clamp(i16::MIN as i64, i16::MAX as i64) as i16
}

fn to_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Plans the BLE writes for a [`SetRequest`], in order — pure; the relay executes them.
///
/// - `fps`: the camera lists no frame rates over BLE, so EVERY `fps` write is refused before
///   anything is planned ([`FpsNotSettable`] with no choices, the REST rule for an unlisted rate).
/// - `apertureNorm` picks a grid choice and assigns its Aperture Value (0.2).
/// - `apertureStep` offsets the aperture ordinal (0.4) by one in its sign's direction (0 = none).
/// - `shutter` is a speed (1.12), or an angle (1.11, converted at the project fps) when the camera
///   reports angles.
/// - `kelvin`/`tint` are ONE 1.2 packet `[kelvin, tint]`; the side not requested is the camera's
///   current value. A tint with no known Kelvin cannot be written (index 0 is Kelvin) and is left
///   out — the read-back then reports it not applied. A Kelvin with no known tint is sent alone.
/// - `autoWb: true` runs auto white balance, after any manual Kelvin/tint.
pub fn plan_ble_writes(
    req: &SetRequest,
    basis: &BleWriteBasis,
) -> Result<Vec<BleWrite>, FpsNotSettable> {
    if let Some(fps) = req.fps {
        return Err(FpsNotSettable {
            fps,
            choices: Vec::new(),
        });
    }
    let mut out = Vec::new();
    if let Some(norm) = req.aperture_norm {
        let idx = norm_to_choice_index(norm, basis.fnumber_choices.len() as i64);
        // Only a real f-number (no 0, negative or NaN choice is ever written as AV 0 = f/1.0).
        if let Some(&f) = basis
            .fnumber_choices
            .get(idx as usize)
            .filter(|f| fnumber_to_av(**f).is_some_and(f64::is_finite))
        {
            out.push(BleWrite::Aperture(f));
        }
    }
    if let Some(step) = req.aperture_step.filter(|s| *s != 0) {
        out.push(BleWrite::ApertureStep(step.signum() as i16));
    }
    if let Some(iso) = req.iso {
        out.push(BleWrite::Iso(to_i32(iso)));
    }
    if let Some(denom) = req.shutter {
        out.push(match basis.shutter_measure {
            ShutterMeasure::Speed => BleWrite::ShutterSpeed(to_i32(denom)),
            ShutterMeasure::Angle => {
                BleWrite::ShutterAngle(to_i32(shutter_denom_to_angle100(denom, basis.fps100)))
            }
        });
    }
    let kelvin = req.kelvin.or(basis.kelvin);
    if req.kelvin.is_some() || req.tint.is_some() {
        if let Some(k) = kelvin {
            out.push(BleWrite::WhiteBalance {
                kelvin: to_i16(k),
                tint: req.tint.or(basis.tint).map(to_i16),
            });
        }
    }
    if req.auto_wb == Some(true) {
        out.push(BleWrite::AutoWhiteBalance);
    }
    Ok(out)
}
