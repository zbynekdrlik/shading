//! The camera's colour corrector (shading#83): lift, gamma, gain, offset, contrast, hue,
//! saturation and the luma mix, `colorCorrection/*` of the REST API.
//!
//! Pure: the wire types ([`ColorState`] in `RelayState.color`, [`ColorSet`] in
//! `SetRequest.color`), the ranges, which PUTs a set needs, whether a read-back took it, and which
//! Blackmagic RAW codec the camera offers for its current format. The camera stores the values with
//! any codec but applies them only while it is set to a `BRaw:*` codec (live cam5, 22.12.2026).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::rest::{Format, Resolution, SupportedFormats};
use crate::wire::RelayState;

/// The `notApplied` / preset key of the whole corrector.
pub const COLOR_KEY: &str = "color";

/// A read-back this close to the written value is the same value (the camera keeps fixed-point
/// numbers).
pub const READ_BACK_EPS: f64 = 0.005;

/// What a panel shows is the written value only this close to it: the camera's own steps are 1/2048,
/// and a press of the panel moves a value by less than [`READ_BACK_EPS`].
pub const SHOWN_EPS: f64 = 0.0006;

/// One wheel of the corrector.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Wheel {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub luma: f64,
}

impl Wheel {
    /// Every part at `v`.
    pub const fn all(v: f64) -> Self {
        Wheel {
            red: v,
            green: v,
            blue: v,
            luma: v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Contrast {
    pub adjust: f64,
    pub pivot: f64,
}

/// Which wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WheelKind {
    Lift,
    Gamma,
    Gain,
    Offset,
}

impl WheelKind {
    pub const ALL: [WheelKind; 4] = [
        WheelKind::Lift,
        WheelKind::Gamma,
        WheelKind::Gain,
        WheelKind::Offset,
    ];

    /// The wire key.
    pub fn key(self) -> &'static str {
        match self {
            WheelKind::Lift => "lift",
            WheelKind::Gamma => "gamma",
            WheelKind::Gain => "gain",
            WheelKind::Offset => "offset",
        }
    }

    /// The value that changes nothing.
    pub fn neutral(self) -> f64 {
        match self {
            WheelKind::Gain => 1.0,
            _ => 0.0,
        }
    }

    /// What the camera accepts (its `ColorCorrectionControl.yaml`).
    pub fn range(self) -> (f64, f64) {
        match self {
            WheelKind::Lift => (-2.0, 2.0),
            WheelKind::Gamma => (-4.0, 4.0),
            WheelKind::Gain => (0.0, 16.0),
            WheelKind::Offset => (-8.0, 8.0),
        }
    }
}

pub const CONTRAST_RANGE: (f64, f64) = (0.0, 2.0);
pub const PIVOT_RANGE: (f64, f64) = (0.0, 1.0);
pub const HUE_RANGE: (f64, f64) = (-1.0, 1.0);
pub const SATURATION_RANGE: (f64, f64) = (0.0, 2.0);
pub const LUMA_MIX_RANGE: (f64, f64) = (0.0, 1.0);

pub const NEUTRAL_CONTRAST: Contrast = Contrast {
    adjust: 1.0,
    pivot: 0.5,
};
pub const NEUTRAL_HUE: f64 = 0.0;
pub const NEUTRAL_SATURATION: f64 = 1.0;
pub const NEUTRAL_LUMA_MIX: f64 = 1.0;

/// One REST resource of the corrector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColorResource {
    Lift,
    Gamma,
    Gain,
    Offset,
    Contrast,
    /// Hue and saturation.
    Color,
    LumaContribution,
}

impl ColorResource {
    pub const ALL: [ColorResource; 7] = [
        ColorResource::Lift,
        ColorResource::Gamma,
        ColorResource::Gain,
        ColorResource::Offset,
        ColorResource::Contrast,
        ColorResource::Color,
        ColorResource::LumaContribution,
    ];

    /// `GET` / `PUT` under [`crate::rest::API_PREFIX`].
    pub fn path(self) -> &'static str {
        match self {
            ColorResource::Lift => "/colorCorrection/lift",
            ColorResource::Gamma => "/colorCorrection/gamma",
            ColorResource::Gain => "/colorCorrection/gain",
            ColorResource::Offset => "/colorCorrection/offset",
            ColorResource::Contrast => "/colorCorrection/contrast",
            ColorResource::Color => "/colorCorrection/color",
            ColorResource::LumaContribution => "/colorCorrection/lumaContribution",
        }
    }
}

/// The corrector as the camera reports it. A `None` part was not read (or the firmware does not
/// serve it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorState {
    pub lift: Option<Wheel>,
    pub gamma: Option<Wheel>,
    pub gain: Option<Wheel>,
    pub offset: Option<Wheel>,
    pub contrast: Option<Contrast>,
    pub hue: Option<f64>,
    pub saturation: Option<f64>,
    pub luma_mix: Option<f64>,
    /// Whether the corrector acts on the picture: `true` = the codec is Blackmagic RAW, `false` =
    /// another codec (the camera stores the values and ignores them), `None` = the codec was not
    /// read.
    pub active: Option<bool>,
}

impl ColorState {
    pub fn wheel(&self, kind: WheelKind) -> Option<Wheel> {
        match kind {
            WheelKind::Lift => self.lift,
            WheelKind::Gamma => self.gamma,
            WheelKind::Gain => self.gain,
            WheelKind::Offset => self.offset,
        }
    }

    pub fn wheel_mut(&mut self, kind: WheelKind) -> &mut Option<Wheel> {
        match kind {
            WheelKind::Lift => &mut self.lift,
            WheelKind::Gamma => &mut self.gamma,
            WheelKind::Gain => &mut self.gain,
            WheelKind::Offset => &mut self.offset,
        }
    }

    /// No part was read: there is no corrector to show.
    pub fn is_empty(&self) -> bool {
        ColorState {
            active: None,
            ..*self
        } == ColorState::default()
    }

    /// Takes one resource's `GET` answer. `false` = the body lacks a number it should have; the
    /// state is then unchanged.
    pub fn absorb(&mut self, resource: ColorResource, body: &Value) -> bool {
        let num = |key: &str| body.get(key).and_then(Value::as_f64);
        let wheel = || {
            Some(Wheel {
                red: num("red")?,
                green: num("green")?,
                blue: num("blue")?,
                luma: num("luma")?,
            })
        };
        let took = match resource {
            ColorResource::Lift => wheel().map(|w| self.lift = Some(w)),
            ColorResource::Gamma => wheel().map(|w| self.gamma = Some(w)),
            ColorResource::Gain => wheel().map(|w| self.gain = Some(w)),
            ColorResource::Offset => wheel().map(|w| self.offset = Some(w)),
            ColorResource::Contrast => num("adjust")
                .zip(num("pivot"))
                .map(|(adjust, pivot)| self.contrast = Some(Contrast { adjust, pivot })),
            ColorResource::Color => num("hue").zip(num("saturation")).map(|(h, s)| {
                self.hue = Some(h);
                self.saturation = Some(s);
            }),
            ColorResource::LumaContribution => {
                num("lumaContribution").map(|v| self.luma_mix = Some(v))
            }
        };
        took.is_some()
    }

    /// The state with `set` applied on top (what the panel shows while the camera has not answered
    /// yet). A part the camera does not report stays absent.
    pub fn with(&self, set: &ColorSet) -> ColorState {
        let mut out = *self;
        let set = set.resolved();
        for kind in WheelKind::ALL {
            if let (Some(w), Some(s)) = (out.wheel_mut(kind).as_mut(), set.wheel(kind)) {
                w.red = s.red.unwrap_or(w.red);
                w.green = s.green.unwrap_or(w.green);
                w.blue = s.blue.unwrap_or(w.blue);
                w.luma = s.luma.unwrap_or(w.luma);
            }
        }
        if let (Some(c), Some(s)) = (out.contrast.as_mut(), set.contrast) {
            c.adjust = s.adjust.unwrap_or(c.adjust);
            c.pivot = s.pivot.unwrap_or(c.pivot);
        }
        let over = |have: &mut Option<f64>, new: Option<f64>| {
            if have.is_some() && new.is_some() {
                *have = new;
            }
        };
        over(&mut out.hue, set.hue);
        over(&mut out.saturation, set.saturation);
        over(&mut out.luma_mix, set.luma_mix);
        out
    }
}

/// A write of one wheel: only the present parts are sent, the others keep their value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WheelSet {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub red: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub green: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blue: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub luma: Option<f64>,
}

impl From<Wheel> for WheelSet {
    fn from(w: Wheel) -> Self {
        WheelSet {
            red: Some(w.red),
            green: Some(w.green),
            blue: Some(w.blue),
            luma: Some(w.luma),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContrastSet {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adjust: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pivot: Option<f64>,
}

impl From<Contrast> for ContrastSet {
    fn from(c: Contrast) -> Self {
        ContrastSet {
            adjust: Some(c.adjust),
            pivot: Some(c.pivot),
        }
    }
}

/// A write of the corrector (`SetRequest.color`, and what a preset stores): every part optional.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorSet {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lift: Option<WheelSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gamma: Option<WheelSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<WheelSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<WheelSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<ContrastSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hue: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub luma_mix: Option<f64>,
    /// Write the neutral value of every part not given here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
}

/// A colour write refused before anything reached the camera.
#[derive(Debug, Clone, PartialEq)]
pub enum ColorRefused {
    /// `what` is not a number inside the camera's range.
    OutOfRange {
        what: String,
        value: f64,
        range: (f64, f64),
    },
    /// This transport or camera has no corrector shading can write.
    NoCorrector,
}

impl fmt::Display for ColorRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ColorRefused::OutOfRange { what, value, range } => write!(
                f,
                "color {what} {value} is outside the camera's range {}..{}: nothing written",
                range.0, range.1
            ),
            ColorRefused::NoCorrector => {
                write!(f, "this camera has no colour corrector shading can write")
            }
        }
    }
}

impl std::error::Error for ColorRefused {}

/// One `PUT` of a colour write.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorWrite {
    pub resource: ColorResource,
    pub body: Value,
    /// Only a `reset` asks for it: a camera that does not serve this resource has nothing to reset.
    pub optional: bool,
}

fn put(map: &mut Map<String, Value>, key: &str, v: Option<f64>) {
    if let Some(v) = v {
        map.insert(key.into(), json!(v));
    }
}

/// `later` over `earlier`, part by part.
fn over<T: Copy>(later: Option<T>, earlier: Option<T>) -> Option<T> {
    later.or(earlier)
}

fn wheel_over(later: Option<WheelSet>, earlier: Option<WheelSet>) -> Option<WheelSet> {
    match (later, earlier) {
        (Some(l), Some(e)) => Some(WheelSet {
            red: over(l.red, e.red),
            green: over(l.green, e.green),
            blue: over(l.blue, e.blue),
            luma: over(l.luma, e.luma),
        }),
        (l, e) => l.or(e),
    }
}

impl ColorSet {
    /// Every part at its neutral value.
    pub fn neutral() -> Self {
        let wheel = |k: WheelKind| Some(WheelSet::from(Wheel::all(k.neutral())));
        ColorSet {
            lift: wheel(WheelKind::Lift),
            gamma: wheel(WheelKind::Gamma),
            gain: wheel(WheelKind::Gain),
            offset: wheel(WheelKind::Offset),
            contrast: Some(NEUTRAL_CONTRAST.into()),
            hue: Some(NEUTRAL_HUE),
            saturation: Some(NEUTRAL_SATURATION),
            luma_mix: Some(NEUTRAL_LUMA_MIX),
            reset: false,
        }
    }

    /// Everything `state` reports, as a write (what a preset stores). `None` when nothing was read.
    pub fn of_state(state: &ColorState) -> Option<Self> {
        if state.is_empty() {
            return None;
        }
        Some(ColorSet {
            lift: state.lift.map(Into::into),
            gamma: state.gamma.map(Into::into),
            gain: state.gain.map(Into::into),
            offset: state.offset.map(Into::into),
            contrast: state.contrast.map(Into::into),
            hue: state.hue,
            saturation: state.saturation,
            luma_mix: state.luma_mix,
            reset: false,
        })
    }

    pub fn of_wheel(kind: WheelKind, w: WheelSet) -> Self {
        let mut out = ColorSet::default();
        *out.wheel_mut(kind) = Some(w);
        out
    }

    pub fn wheel(&self, kind: WheelKind) -> Option<WheelSet> {
        match kind {
            WheelKind::Lift => self.lift,
            WheelKind::Gamma => self.gamma,
            WheelKind::Gain => self.gain,
            WheelKind::Offset => self.offset,
        }
    }

    pub fn wheel_mut(&mut self, kind: WheelKind) -> &mut Option<WheelSet> {
        match kind {
            WheelKind::Lift => &mut self.lift,
            WheelKind::Gamma => &mut self.gamma,
            WheelKind::Gain => &mut self.gain,
            WheelKind::Offset => &mut self.offset,
        }
    }

    /// `later` written after `self`, as one write: the later value of each part wins, and a later
    /// `reset` drops everything before it.
    pub fn then(&self, later: &ColorSet) -> ColorSet {
        if later.reset {
            return *later;
        }
        let mut out = *self;
        for kind in WheelKind::ALL {
            *out.wheel_mut(kind) = wheel_over(later.wheel(kind), self.wheel(kind));
        }
        out.contrast = match (later.contrast, self.contrast) {
            (Some(l), Some(e)) => Some(ContrastSet {
                adjust: over(l.adjust, e.adjust),
                pivot: over(l.pivot, e.pivot),
            }),
            (l, e) => l.or(e),
        };
        out.hue = over(later.hue, self.hue);
        out.saturation = over(later.saturation, self.saturation);
        out.luma_mix = over(later.luma_mix, self.luma_mix);
        out
    }

    /// The write with `reset` spelled out as neutral values under the given ones.
    pub fn resolved(&self) -> ColorSet {
        if !self.reset {
            return *self;
        }
        ColorSet::neutral().then(&ColorSet {
            reset: false,
            ..*self
        })
    }

    /// Whether every given value is a number the camera accepts.
    pub fn validate(&self) -> Result<(), ColorRefused> {
        let check = |what: String, value: Option<f64>, range: (f64, f64)| match value {
            // Written so that NaN fails.
            Some(v) if !(v >= range.0 && v <= range.1) => Err(ColorRefused::OutOfRange {
                what,
                value: v,
                range,
            }),
            _ => Ok(()),
        };
        for kind in WheelKind::ALL {
            let Some(w) = self.wheel(kind) else { continue };
            for (part, v) in [
                ("red", w.red),
                ("green", w.green),
                ("blue", w.blue),
                ("luma", w.luma),
            ] {
                check(format!("{}.{part}", kind.key()), v, kind.range())?;
            }
        }
        if let Some(c) = self.contrast {
            check("contrast.adjust".into(), c.adjust, CONTRAST_RANGE)?;
            check("contrast.pivot".into(), c.pivot, PIVOT_RANGE)?;
        }
        check("hue".into(), self.hue, HUE_RANGE)?;
        check("saturation".into(), self.saturation, SATURATION_RANGE)?;
        check("lumaMix".into(), self.luma_mix, LUMA_MIX_RANGE)
    }

    /// The body of `resource`'s `PUT`: only the given fields; `None` when none is given.
    fn body(&self, resource: ColorResource) -> Option<Value> {
        let mut m = Map::new();
        let mut wheel = |w: Option<WheelSet>| {
            if let Some(w) = w {
                put(&mut m, "red", w.red);
                put(&mut m, "green", w.green);
                put(&mut m, "blue", w.blue);
                put(&mut m, "luma", w.luma);
            }
        };
        match resource {
            ColorResource::Lift => wheel(self.lift),
            ColorResource::Gamma => wheel(self.gamma),
            ColorResource::Gain => wheel(self.gain),
            ColorResource::Offset => wheel(self.offset),
            ColorResource::Contrast => {
                if let Some(c) = self.contrast {
                    put(&mut m, "adjust", c.adjust);
                    put(&mut m, "pivot", c.pivot);
                }
            }
            ColorResource::Color => {
                put(&mut m, "hue", self.hue);
                put(&mut m, "saturation", self.saturation);
            }
            ColorResource::LumaContribution => put(&mut m, "lumaContribution", self.luma_mix),
        }
        (!m.is_empty()).then_some(Value::Object(m))
    }

    /// The PUTs of this write, one per touched resource. Refused as a whole when any value is out
    /// of range.
    pub fn plan(&self) -> Result<Vec<ColorWrite>, ColorRefused> {
        self.validate()?;
        let all = self.resolved();
        Ok(ColorResource::ALL
            .into_iter()
            .filter_map(|resource| {
                Some(ColorWrite {
                    resource,
                    body: all.body(resource)?,
                    optional: self.body(resource).is_none(),
                })
            })
            .collect())
    }

    /// Nothing to write.
    pub fn is_empty(&self) -> bool {
        !self.reset
            && ColorResource::ALL
                .into_iter()
                .all(|r| self.body(r).is_none())
    }

    /// Whether `state` holds every value this write gives for `resource`.
    pub fn taken(&self, resource: ColorResource, state: &ColorState) -> bool {
        self.within(resource, state, READ_BACK_EPS)
    }

    fn within(&self, resource: ColorResource, state: &ColorState, eps: f64) -> bool {
        let want = self.resolved().body(resource);
        let have = ColorSet::of_state(state).and_then(|s| s.body(resource));
        let Some(Value::Object(want)) = want else {
            return true;
        };
        want.iter().all(|(k, v)| {
            let have = have.as_ref().and_then(|h| h.get(k)).and_then(Value::as_f64);
            match (v.as_f64(), have) {
                (Some(w), Some(h)) => (w - h).abs() <= eps,
                _ => false,
            }
        })
    }

    /// Whether `state` shows what this write gives for `resource` ([`SHOWN_EPS`]), or does not
    /// report it.
    pub fn shown_by(&self, resource: ColorResource, state: &ColorState) -> bool {
        let reported = ColorSet::of_state(state).is_some_and(|s| s.touches(resource));
        !reported || self.within(resource, state, SHOWN_EPS)
    }

    /// Whether this is a look: a part of it is not neutral.
    pub fn is_look(&self) -> bool {
        Self::neutral().then(self) != Self::neutral()
    }

    /// Whether this write gives a value of `resource`.
    pub fn touches(&self, resource: ColorResource) -> bool {
        self.reset || self.body(resource).is_some()
    }

    /// This write, a `reset` spelled out, with nothing for `resource`.
    pub fn without(&self, resource: ColorResource) -> ColorSet {
        let mut out = self.resolved();
        match resource {
            ColorResource::Lift => out.lift = None,
            ColorResource::Gamma => out.gamma = None,
            ColorResource::Gain => out.gain = None,
            ColorResource::Offset => out.offset = None,
            ColorResource::Contrast => out.contrast = None,
            ColorResource::Color => {
                out.hue = None;
                out.saturation = None;
            }
            ColorResource::LumaContribution => out.luma_mix = None,
        }
        out
    }

    /// One log word per given value.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.reset {
            parts.push("reset".into());
        }
        for r in ColorResource::ALL {
            if let Some(body) = self.body(r) {
                let name = r.path().rsplit('/').next().unwrap_or_default();
                parts.push(format!("{name}={body}"));
            }
        }
        if parts.is_empty() {
            "(none)".into()
        } else {
            parts.join(" ")
        }
    }
}

/// Whether `codec` is Blackmagic RAW, the only codec family the corrector acts with.
pub fn is_raw(codec: &str) -> bool {
    codec
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("braw:"))
}

/// The codec the switch prefers: constant 12:1, the smallest Blackmagic RAW and the one measured on
/// cam5.
pub const PREFERRED_RAW: &str = "BRaw:12_1";

/// Bigger = a smaller recording. Constant bitrate (`BRaw:12_1`) before constant quality (`BRaw:Q5`),
/// whose size depends on the picture.
fn raw_rank(codec: &str) -> (u8, u32) {
    let tail = codec.get(5..).unwrap_or("");
    if let Some(n) = tail.strip_suffix("_1").and_then(|n| n.parse().ok()) {
        return (2, n);
    }
    match tail
        .strip_prefix(['Q', 'q'])
        .and_then(|n| n.parse::<u32>().ok())
    {
        Some(q) => (1, q),
        None => (0, 0),
    }
}

/// The Blackmagic RAW codec to switch to from `format`: one the camera lists for its current frame
/// rate, record resolution and sensor area. `None` when it lists none.
pub fn raw_codec_for(format: &Format, supported: &SupportedFormats) -> Option<String> {
    let rate = format.frame_rate.as_deref()?;
    let resolution = format.record_resolution?;
    let same_area = |listed: Option<Resolution>| match (listed, format.sensor_resolution) {
        (Some(l), Some(now)) => l == now,
        _ => true,
    };
    supported
        .supported_formats
        .iter()
        .filter(|f| {
            f.record_resolution == Some(resolution)
                && same_area(f.sensor_resolution)
                && f.frame_rates.iter().any(|r| r == rate)
        })
        .flat_map(|f| f.codecs.iter())
        .filter(|c| is_raw(c))
        .max_by_key(|c| (c.as_str() == PREFERRED_RAW, raw_rank(c)))
        .cloned()
}

/// Why the switch to Blackmagic RAW was not made. Wire: kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RawCodecRefusal {
    /// The camera is recording: the codec never changes then.
    Recording,
    /// The camera does not say whether it is recording, so the codec stays.
    RecordingUnknown,
    /// The camera is live in program (the service).
    InProgram,
    /// The tally is configured but not known now: whether the camera is live cannot be told (the
    /// service).
    TallyUnknown,
    /// The camera lists no Blackmagic RAW for its current resolution and frame rate.
    NoRawCodec,
    /// The camera answered the format write with an error, or gave no usable format.
    CameraRefused,
    /// The camera took the write but stayed on its codec.
    CameraKeptCodec,
    CameraNotAnswering,
    CameraOffline,
    /// The relay does not switch the codec over Bluetooth, or it is too old.
    NotSupported,
    /// The service cannot reach the relay.
    RelayUnreachable,
    RelayOff,
    ServiceOff,
    /// A reason this reader does not know (a newer relay). Never sent.
    #[serde(other)]
    Unknown,
}

/// The answer of the codec switch (`POST /api/color/raw-codec` on the relay,
/// `POST /api/cameras/<id>/raw-codec` on the service), always with status 200.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawCodecAnswer {
    /// The camera is on Blackmagic RAW now (also when it already was).
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<RawCodecRefusal>,
    /// The codec the camera is on, when it was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// The state read after the switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Box<RelayState>>,
}

impl RawCodecAnswer {
    pub fn refused(refusal: RawCodecRefusal) -> Self {
        RawCodecAnswer {
            ok: false,
            refusal: Some(refusal),
            codec: None,
            state: None,
        }
    }

    pub fn on(codec: String) -> Self {
        RawCodecAnswer {
            ok: true,
            refusal: None,
            codec: Some(codec),
            state: None,
        }
    }
}
