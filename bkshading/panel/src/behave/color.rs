//! The colour wheels (shading#83), pure: where a wheel's red/green/blue balance sits and what a
//! drag writes, the sliders' spans, the typed numbers, the step back after a reset, the paced
//! sender of a drag, and every Slovak text.
//!
//! A wheel writes only the balance: moving its point keeps the average of red, green and blue, so
//! the brightness stays with the luma slider under it. The spans are narrower than the camera's
//! ranges, so a hand's drag is fine enough; a value beyond a span shows at the rim.

use bkshading_proto::color::{
    ColorResource, ColorSet, ColorState, Contrast, ContrastSet, RawCodecRefusal, Wheel, WheelKind,
    WheelSet, COLOR_KEY, CONTRAST_RANGE, HUE_RANGE, NEUTRAL_CONTRAST, NEUTRAL_HUE,
    NEUTRAL_SATURATION, SATURATION_RANGE,
};
use bkshading_proto::wire::{CameraView, NotAppliedReason, Tally};

use super::refusal::reason_text;

pub const OPEN_TEXT: &str = "Farby";
pub const OPEN_TITLE: &str = "Farebné kolesá kamery";
pub const LUMA_TITLE: &str = "Jas";
pub const RESET_TITLE: &str = "Vynulovať";
pub const RESET_WHEEL_TITLE: &str = "Vynulovať celé koliesko";
pub const RESET_LUMA_TITLE: &str = "Vynulovať jas";
pub const RESET_ALL_TEXT: &str = "Vynulovať farby";
pub const RESET_ALL_TITLE: &str = "Vynuluje všetky farby kamery. Biely bod a tint ostanú.";
pub const GIVE_TEXT: &str = "Dať tieto farby aj na:";
pub const GIVE_TITLE: &str = "Prenesie iba farby. Biely bod, clona, ISO a uzávierka ostanú.";
pub const GIVE_BACK_TITLE: &str = "Vráti kamere jej farby spred prenosu";

/// The button that gives the colours to camera `cam`; one on air is named so.
pub fn give_button(cam: &CameraView) -> String {
    if in_program(cam) {
        format!("{} (v PGM)", cam.label)
    } else {
        cam.label.clone()
    }
}

/// What the line says after the colours went to the camera called `label`.
pub fn given_text(label: &str, back: bool, failure: Option<&str>) -> String {
    match failure {
        Some(why) => format!("{label}: {why}"),
        None if back => format!("{label} má späť svoje farby"),
        None => format!("Farby má aj {label}"),
    }
}

pub const UNDO_TEXT: &str = "Vrátiť";
pub const UNDO_TITLE: &str = "Vráti farby spred vynulovania";

/// A drag writes at most once in this many ms.
pub const SEND_MS: f64 = 100.0;

/// How long the written values stay shown at most while the camera has not reported them.
pub const HOLD_MS: f64 = 4_000.0;

/// How long a failed write stays named.
pub const FAILURE_MS: f64 = 8_000.0;

/// A colour write without an answer after this long counts as failed (the service gives a relay
/// 10 s).
pub const SEND_TIMEOUT_MS: u64 = 12_000;

/// The wheel's name, as on an ATEM camera control.
pub fn wheel_name(kind: WheelKind) -> &'static str {
    match kind {
        WheelKind::Lift => "Lift",
        WheelKind::Gamma => "Gamma",
        WheelKind::Gain => "Gain",
        WheelKind::Offset => "Offset",
    }
}

/// What the wheel moves in the picture (its tooltip).
pub fn wheel_title(kind: WheelKind) -> &'static str {
    match kind {
        WheelKind::Lift => "Lift: tiene",
        WheelKind::Gamma => "Gamma: stredné tóny",
        WheelKind::Gain => "Gain: svetlá",
        WheelKind::Offset => "Offset: celý obraz",
    }
}

/// How far the point goes when the hand goes one wheel radius, in radii: a wheel is turned like a
/// trackball, relative and at half the pace.
const PACE: f64 = 0.5;

/// The balance at the wheel's rim. Small: an approved look lives below 0.02, and 0.07 of gamma is
/// already 6 % of the picture's brightness (cam5, shading#90). More goes in as a number.
pub fn balance_span(kind: WheelKind) -> f64 {
    match kind {
        WheelKind::Lift | WheelKind::Offset => 0.1,
        WheelKind::Gamma | WheelKind::Gain => 0.2,
    }
}

/// The luma slider's ends.
pub fn luma_span(kind: WheelKind) -> (f64, f64) {
    match kind {
        WheelKind::Lift | WheelKind::Offset => (-0.2, 0.2),
        WheelKind::Gamma => (-0.5, 0.5),
        WheelKind::Gain => (0.5, 1.5),
    }
}

/// Red at the top, green lower left, blue lower right: 120° apart (y up).
const DIRECTIONS: [(f64, f64); 3] = [
    (0.0, 1.0),
    (-0.866_025_403_784_438_6, -0.5),
    (0.866_025_403_784_438_6, -0.5),
];

/// Three decimals: finer than a hand moves a point, inside the read-back tolerance, a short body.
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Where the balance of `w` sits, in the wheel's own units (y up, not limited to the rim).
pub fn balance(w: &Wheel) -> (f64, f64) {
    let mean = (w.red + w.green + w.blue) / 3.0;
    let parts = [w.red - mean, w.green - mean, w.blue - mean];
    let sum = |axis: fn(&(f64, f64)) -> f64| {
        parts
            .iter()
            .zip(&DIRECTIONS)
            .map(|(p, d)| p * axis(d))
            .sum::<f64>()
            * 2.0
            / 3.0
    };
    (sum(|d| d.0), sum(|d| d.1))
}

/// `(x, y)` pulled back to the rim when it lies outside.
fn within(x: f64, y: f64, rim: f64) -> (f64, f64) {
    let len = x.hypot(y);
    if len <= rim {
        (x, y)
    } else {
        (x * rim / len, y * rim / len)
    }
}

/// The point's place on the drawn wheel: `(left %, top %)`.
pub fn point_place(kind: WheelKind, w: &Wheel) -> (f64, f64) {
    let rim = balance_span(kind);
    let (x, y) = balance(w);
    let (x, y) = within(x, y, rim);
    (50.0 + 50.0 * x / rim, 50.0 - 50.0 * y / rim)
}

/// The write for a hand that went `(dx, dy)` wheel radii (screen axes, y down) from `start`: the new
/// red, green and blue with their average kept, inside the camera's range. A balance beyond the rim
/// goes on from where it is and only never further out.
pub fn drag(kind: WheelKind, start: &Wheel, dx: f64, dy: f64) -> WheelSet {
    let rim = balance_span(kind);
    let (x0, y0) = balance(start);
    let step = PACE * rim;
    let (x, y) = within(x0 + dx * step, y0 - dy * step, rim.max(x0.hypot(y0)));
    let mean = (start.red + start.green + start.blue) / 3.0;
    let (lo, hi) = kind.range();
    let part = |(ux, uy): (f64, f64)| Some(round3((mean + x * ux + y * uy).clamp(lo, hi)));
    WheelSet {
        red: part(DIRECTIONS[0]),
        green: part(DIRECTIONS[1]),
        blue: part(DIRECTIONS[2]),
        luma: None,
    }
}

/// One arrow key's move, in wheel radii (screen axes); `None` for another key.
pub fn key_move(key: &str) -> Option<(f64, f64)> {
    const STEP: f64 = 0.02;
    match key {
        "ArrowLeft" => Some((-STEP, 0.0)),
        "ArrowRight" => Some((STEP, 0.0)),
        "ArrowUp" => Some((0.0, -STEP)),
        "ArrowDown" => Some((0.0, STEP)),
        _ => None,
    }
}

/// The write that puts wheel `kind` back to neutral.
pub fn wheel_reset(kind: WheelKind) -> ColorSet {
    ColorSet::of_wheel(kind, Wheel::all(kind.neutral()).into())
}

/// The write that puts the whole corrector back to neutral.
pub fn reset_all() -> ColorSet {
    ColorSet {
        reset: true,
        ..ColorSet::default()
    }
}

pub fn luma_set(kind: WheelKind, luma: f64) -> ColorSet {
    ColorSet::of_wheel(
        kind,
        WheelSet {
            luma: Some(round3(luma)),
            ..WheelSet::default()
        },
    )
}

/// What one press of a wheel's minus or plus moves: red, green and blue, then the luma. Lift and
/// offset act on the whole picture, a finer step is as visible there (shading#147).
pub fn wheel_steps(kind: WheelKind) -> (f64, f64) {
    match kind {
        WheelKind::Lift | WheelKind::Offset => (0.002, 0.005),
        WheelKind::Gamma | WheelKind::Gain => (0.005, 0.01),
    }
}

/// What one press moves the contrast, the saturation and the hue.
pub const KNOB_STEP: f64 = 0.01;

/// The value one press up (`dir` 1) or down (-1) from `from`; `None` = it stands at the end.
pub fn stepped(from: f64, dir: f64, step: f64, (lo, hi): (f64, f64)) -> Option<f64> {
    let to = round3((from + dir * step).clamp(lo, hi));
    (to != from).then_some(to)
}

/// The sliders under the wheels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    Contrast,
    Saturation,
    Hue,
}

impl Knob {
    pub const ALL: [Knob; 3] = [Knob::Contrast, Knob::Saturation, Knob::Hue];

    pub fn role(self) -> &'static str {
        match self {
            Knob::Contrast => "color-contrast",
            Knob::Saturation => "color-saturation",
            Knob::Hue => "color-hue",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Knob::Contrast => "Kontrast",
            Knob::Saturation => "Sýtosť",
            Knob::Hue => "Odtieň",
        }
    }

    pub fn range(self) -> (f64, f64) {
        match self {
            Knob::Contrast => CONTRAST_RANGE,
            Knob::Saturation => SATURATION_RANGE,
            Knob::Hue => HUE_RANGE,
        }
    }

    pub fn neutral(self) -> f64 {
        match self {
            Knob::Contrast => NEUTRAL_CONTRAST.adjust,
            Knob::Saturation => NEUTRAL_SATURATION,
            Knob::Hue => NEUTRAL_HUE,
        }
    }

    pub fn value(self, c: &ColorState) -> Option<f64> {
        match self {
            Knob::Contrast => c.contrast.map(|Contrast { adjust, .. }| adjust),
            Knob::Saturation => c.saturation,
            Knob::Hue => c.hue,
        }
    }

    /// The write that puts it back to neutral; for the contrast with its pivot, which the panel
    /// does not show.
    pub fn reset(self) -> ColorSet {
        match self {
            Knob::Contrast => ColorSet {
                contrast: Some(NEUTRAL_CONTRAST.into()),
                ..ColorSet::default()
            },
            _ => self.set(self.neutral()),
        }
    }

    pub fn set(self, v: f64) -> ColorSet {
        let v = Some(round3(v));
        let mut out = ColorSet::default();
        match self {
            Knob::Contrast => {
                out.contrast = Some(ContrastSet {
                    adjust: v,
                    pivot: None,
                })
            }
            Knob::Saturation => out.saturation = v,
            Knob::Hue => out.hue = v,
        }
        out
    }
}

/// A slider's place in percent.
pub fn percent(v: f64, (lo, hi): (f64, f64)) -> f64 {
    ((v - lo) / (hi - lo) * 100.0).clamp(0.0, 100.0)
}

/// A value as the panel shows it: always the three decimals that are written (a fine look lives in
/// the third one, and the text keeps its length during a drag), a Slovak comma, never `-0,000`.
pub fn number(v: f64) -> String {
    let v = round3(v) + 0.0;
    format!("{v:.3}").replace('.', ",")
}

/// The wheel's red, green and blue for its `aria-valuetext`.
pub fn balance_text(w: &Wheel) -> String {
    format!(
        "R {} · G {} · B {}",
        number(w.red),
        number(w.green),
        number(w.blue)
    )
}

/// One colour of a wheel, as a typed field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Red,
    Green,
    Blue,
}

impl Part {
    pub const ALL: [Part; 3] = [Part::Red, Part::Green, Part::Blue];

    pub fn key(self) -> &'static str {
        match self {
            Part::Red => "red",
            Part::Green => "green",
            Part::Blue => "blue",
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            Part::Red => "R",
            Part::Green => "G",
            Part::Blue => "B",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Part::Red => "červená",
            Part::Green => "zelená",
            Part::Blue => "modrá",
        }
    }

    pub fn value(self, w: &Wheel) -> f64 {
        match self {
            Part::Red => w.red,
            Part::Green => w.green,
            Part::Blue => w.blue,
        }
    }

    pub fn set(self, kind: WheelKind, v: f64) -> ColorSet {
        let mut w = WheelSet::default();
        let part = match self {
            Part::Red => &mut w.red,
            Part::Green => &mut w.green,
            Part::Blue => &mut w.blue,
        };
        *part = Some(round3(v));
        ColorSet::of_wheel(kind, w)
    }
}

/// The number somebody typed: a comma or a dot, a minus (also the typographic one a phone's
/// keyboard may put). `None` when it is no plain number or lies outside `range`.
pub fn typed_number(text: &str, (lo, hi): (f64, f64)) -> Option<f64> {
    let text = text.trim().replace(',', ".").replace(['−', '–'], "-");
    let digits = text.strip_prefix(['-', '+']).unwrap_or(&text);
    // `parse` would also take `1e3`, `inf` and `NaN`.
    if !digits.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let v: f64 = text.parse().ok()?;
    (lo..=hi).contains(&v).then_some(v)
}

/// What a field says when it did not take the typed text.
pub fn range_text((lo, hi): (f64, f64)) -> String {
    format!("Zadaj číslo od {lo} do {hi}")
}

/// The keyboard a phone shows for a field. An iPhone's number pad has no minus, so a value that
/// can be negative gets the full keyboard.
pub fn keyboard((lo, _): (f64, f64)) -> &'static str {
    if lo < 0.0 {
        "text"
    } else {
        "decimal"
    }
}

/// How long a field that was left names its range.
pub const RANGE_MS: f64 = 5_000.0;

/// A number field while somebody is in it. The camera's new values do not reach its text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    pub text: String,
    /// Something was typed: only then leaving the field writes.
    pub touched: bool,
}

/// What leaving a field, or Enter in it, does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry {
    Nothing,
    Write(f64),
    Refused,
}

impl Draft {
    pub fn entry(&self, range: (f64, f64)) -> Entry {
        if !self.touched {
            return Entry::Nothing;
        }
        typed_number(&self.text, range).map_or(Entry::Refused, Entry::Write)
    }
}

/// The colours from before "Vynulovať farby", for one step back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Undo {
    pub look: ColorSet,
    /// Already put back; offered again only when that write failed.
    pub pressed: bool,
}

impl Undo {
    /// After a reset of `shown`. A second reset in a row keeps the look from before the first one;
    /// neutral colours are nothing to go back to.
    pub fn after_reset(earlier: Option<Undo>, shown: &ColorState) -> Option<Undo> {
        let look = match earlier {
            Some(u) => Some(u.look),
            None => ColorSet::of_state(shown).filter(|_| {
                let neutral = ColorSet::neutral();
                !ColorResource::ALL
                    .iter()
                    .all(|r| neutral.shown_by(*r, shown))
            }),
        };
        look.map(|look| Undo {
            look,
            pressed: false,
        })
    }

    /// Whether `shown` still holds only neutral values and those of the look (a reset may land in
    /// part). Anything else was set elsewhere meanwhile, and a step back would destroy it.
    pub fn stands(&self, shown: &ColorState) -> bool {
        let neutral = ColorSet::neutral();
        ColorResource::ALL
            .iter()
            .all(|r| neutral.shown_by(*r, shown) || self.look.shown_by(*r, shown))
    }

    /// Whether the step back did not reach the camera, so it is offered again. `failed` alone may
    /// still be about a write before it: while the look is shown, it is there or on its way.
    pub fn missed(&self, shown: &ColorState, failed: bool) -> bool {
        self.pressed
            && failed
            && !ColorResource::ALL
                .iter()
                .all(|r| self.look.shown_by(*r, shown))
    }
}

/// What the line above the wheels says about the codec, and whether it offers the switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecNotice {
    /// The corrector acts.
    None,
    NotRaw,
    Unknown,
    /// The camera does not report its colours now.
    Offline,
}

pub fn codec_notice(color: Option<&ColorState>) -> CodecNotice {
    match color.map(|c| c.active) {
        None => CodecNotice::Offline,
        Some(Some(true)) => CodecNotice::None,
        Some(Some(false)) => CodecNotice::NotRaw,
        Some(None) => CodecNotice::Unknown,
    }
}

impl CodecNotice {
    pub fn text(self) -> &'static str {
        match self {
            CodecNotice::None => "",
            CodecNotice::NotRaw => "Farby sa v obraze prejavia iba s kodekom Blackmagic RAW.",
            CodecNotice::Unknown => {
                "Kodek kamery sa nepodarilo prečítať: farby sa prejavia iba s Blackmagic RAW."
            }
            CodecNotice::Offline => "Kamera teraz farby nehlási.",
        }
    }
}

pub const SWITCH_TEXT: &str = "Prepnúť na Blackmagic RAW";
pub const SWITCH_CONFIRM: &str =
    "Obraz kamery na chvíľu preblikne a nahrávať sa bude v Blackmagic RAW. Prepnúť?";
pub const SWITCH_YES: &str = "Áno, prepnúť";
pub const SWITCH_NO: &str = "Zrušiť";
pub const SWITCH_RUNS: &str = "Prepínam…";
pub const SWITCH_IN_PGM: &str = "Kamera je v PGM: kodek sa teraz neprepína.";

pub fn in_program(cam: &CameraView) -> bool {
    cam.tally == Some(Tally::Pgm)
}

/// Why the codec was not switched; `None` = no answer came.
pub fn switch_refusal(refusal: Option<RawCodecRefusal>) -> &'static str {
    use RawCodecRefusal as R;
    match refusal {
        Some(R::Recording) => "Kamera nahráva: kodek sa počas nahrávania neprepína.",
        Some(R::RecordingUnknown) => "Kamera nepovedala, či nahráva, preto sa kodek neprepol.",
        Some(R::InProgram) => SWITCH_IN_PGM,
        Some(R::TallyUnknown) => {
            "Tally nefunguje, nevie sa, či je kamera v PGM, preto sa kodek neprepol."
        }
        Some(R::NoRawCodec) => "Kamera pri tomto rozlíšení a snímkovaní Blackmagic RAW neponúka.",
        Some(R::CameraRefused) => "Kamera prepnutie kodeku odmietla.",
        Some(R::CameraKeptCodec) => "Kamera ostala na pôvodnom kodeku.",
        Some(R::CameraNotAnswering) => "Kamera neodpovedá.",
        Some(R::CameraOffline) => "Kamera je offline, nič sa nezmenilo.",
        Some(R::NotSupported) => "Relé tejto kamery prepnutie kodeku nevie.",
        Some(R::RelayUnreachable) => "Relé kamery je nedostupné.",
        Some(R::RelayOff) => "Relé kamery je vypnuté (v dcontrolleri).",
        Some(R::ServiceOff) => "Shading je vypnutý (v dcontrolleri).",
        Some(R::Unknown) | None => "Kodek sa nepodarilo prepnúť, skús znova.",
    }
}

/// The camera's own report that it did not take the last colour write.
pub fn not_taken(cam: &CameraView) -> Option<&'static str> {
    let state = cam.state.as_ref()?;
    state
        .not_applied
        .iter()
        .any(|k| k == COLOR_KEY)
        .then(|| reason_text(state.not_applied_reason.get(COLOR_KEY).copied()))
}

/// How a colour write ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Ok,
    /// Refused, with the reason when the answer names one, or never answered.
    Failed(Option<NotAppliedReason>),
}

/// The paced writes of one camera's colours: at most one in flight, at most one start per
/// [`SEND_MS`], what is waiting merged so the latest value of each part wins, and the last value
/// always sent. Lives in the store, so closing the wheels never drops it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sender {
    waiting: Option<ColorSet>,
    in_flight: Option<ColorSet>,
    started: Option<f64>,
    /// What was written and the camera has not reported yet: shown instead of its values.
    held: Option<ColorSet>,
    hold_until: f64,
    /// The camera said while the write was in flight that it did not take it.
    refused: bool,
    failed: Option<Failure>,
}

/// A colour write that did not get through.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Failure {
    set: ColorSet,
    reason: Option<NotAppliedReason>,
    until: f64,
}

fn over(earlier: Option<ColorSet>, later: &ColorSet) -> ColorSet {
    earlier.map_or(*later, |e| e.then(later))
}

impl Sender {
    pub fn push(&mut self, set: &ColorSet, now: f64) {
        // A hold that ran out is over: its values must not come back with this write.
        let held = self.held.filter(|_| self.busy() || now < self.hold_until);
        self.held = Some(over(held, set));
        self.waiting = Some(over(self.waiting, set));
        self.hold_until = now + HOLD_MS;
        // Another control's drag must not wipe the message.
        self.failed = self.failed.filter(|f| {
            !ColorResource::ALL
                .iter()
                .any(|r| f.set.touches(*r) && set.touches(*r))
        });
    }

    fn busy(&self) -> bool {
        self.in_flight.is_some() || self.waiting.is_some()
    }

    /// The write to start now, if any.
    pub fn next(&mut self, now: f64) -> Option<ColorSet> {
        if self.wait(now)? > 0.0 {
            return None;
        }
        self.started = Some(now);
        self.refused = false;
        self.in_flight = self.waiting.take();
        self.in_flight
    }

    /// How long until the next write may start; `None` = nothing waits, or the answer of the one
    /// in flight comes first.
    pub fn wait(&self, now: f64) -> Option<f64> {
        if self.in_flight.is_some() || self.waiting.is_none() {
            return None;
        }
        let left = self.started.map_or(0.0, |t| t + SEND_MS - now);
        // A clock set back must not hold the last value for longer than one interval.
        Some(left.clamp(0.0, SEND_MS))
    }

    /// The write in flight ended. A failed one is reported unless the waiting write replaces all of
    /// it, and the camera's own values are shown again for it.
    pub fn answered(&mut self, sent: Sent, now: f64) {
        let Some(set) = self.in_flight.take() else {
            return;
        };
        match sent {
            Sent::Ok => {
                self.hold_until = now + HOLD_MS;
                if self.refused && self.waiting.is_none() {
                    self.held = None;
                }
            }
            Sent::Failed(reason) => {
                if self.waiting.is_some_and(|w| set.then(&w) == w) {
                    return;
                }
                self.failed = Some(Failure {
                    set,
                    reason,
                    until: now + FAILURE_MS,
                });
                let mut held = self.held.unwrap_or_default();
                for r in ColorResource::ALL {
                    if set.touches(r) {
                        held = held.without(r);
                    }
                }
                self.held = match self.waiting {
                    Some(w) => Some(held.then(&w)),
                    None => (!held.is_empty()).then_some(held),
                };
            }
        }
    }

    /// The camera reported `state` (`refused` = and that it did not take the last write). What it
    /// shows of the written values is its own from now on, so a later change from elsewhere is
    /// seen; a part still being written waits for its answer.
    pub fn reported(&mut self, state: &ColorState, refused: bool) {
        let Some(mut held) = self.held else { return };
        self.refused |= refused && self.in_flight.is_some();
        if refused && !self.busy() {
            self.held = None;
            return;
        }
        for r in ColorResource::ALL {
            let writing = [self.in_flight, self.waiting]
                .iter()
                .flatten()
                .any(|w| w.touches(r));
            if !writing && held.shown_by(r, state) {
                held = held.without(r);
            }
        }
        self.held = (!held.is_empty()).then_some(held);
    }

    /// The colours to show: the camera's, with what it has not reported yet of the written values
    /// on top, for at most [`HOLD_MS`] after the last write.
    pub fn shown(&self, reported: &ColorState, now: f64) -> ColorState {
        match &self.held {
            Some(held) if self.busy() || now < self.hold_until => reported.with(held),
            _ => *reported,
        }
    }

    /// Why a write failed, for [`FAILURE_MS`] or until the same control is written again.
    pub fn failure(&self, now: f64) -> Option<&'static str> {
        self.failed
            .filter(|f| now < f.until)
            .map(|f| reason_text(f.reason))
    }
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
