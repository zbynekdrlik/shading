//! Recording on the cameras' cards (shading#87), pure: what a card and the strip under the top bar
//! say, in Slovak, and the two presses of a stop.
//!
//! Three things never look alike: a camera that records (red text and a dot), one that should and
//! does not (a filled block with ⚠), and one nobody can speak for ("Nevieme").

use bkshading_proto::bluetooth::RelayTransport;
use bkshading_proto::record::{
    Card, RecordAlarm, RecordOutcome, RecordPress, RecordRefusal, RecordResult, RecordView,
    RecordingState,
};
use bkshading_proto::wire::CameraView;

pub const START_ALL: &str = "● Nahrávať všetky";
pub const STOP_ALL: &str = "■ Zastaviť všetky";
pub const START: &str = "● Nahrávať";
pub const STOP: &str = "■ Zastaviť";
/// On a camera that should record and does not.
pub const AGAIN: &str = "● Znova";
pub const LET_BE: &str = "Zrušiť";
pub const STARTING: &str = "Zapínam…";
pub const STOPPING: &str = "Zastavujem…";
pub const SURE_ALL: &str = "Naozaj zastaviť?";
pub const SURE: &str = "Naozaj?";

/// How long the first press of a stop waits for the second.
pub const ARMED_MS: f64 = 5000.0;
/// A second press sooner than this is the same tap twice.
pub const DOUBLE_TAP_MS: f64 = 600.0;
/// How long the outcome of a press stays under the summary.
pub const RESULT_MS: u64 = 20_000;
/// The page's patience with the service: a camera's turn after another press, and its own.
pub const PRESS_TIMEOUT_MS: u64 = 45_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopPress {
    /// Ask again.
    Arm,
    Ignore,
    Go,
}

/// A press of a stop button at `now`, `armed` at the time of the first one.
pub fn stop_press(armed: Option<f64>, now: f64) -> StopPress {
    match armed.map(|at| now - at) {
        Some(age) if (0.0..DOUBLE_TAP_MS).contains(&age) => StopPress::Ignore,
        Some(age) if (0.0..ARMED_MS).contains(&age) => StopPress::Go,
        _ => StopPress::Arm,
    }
}

/// How a card's line looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Recording,
    Alarm,
    /// It records, and its card is nearly full.
    Low,
    Quiet,
}

impl Tone {
    pub fn word(self) -> &'static str {
        match self {
            Tone::Recording => "recording",
            Tone::Alarm => "alarm",
            Tone::Low => "low",
            Tone::Quiet => "quiet",
        }
    }
}

/// What the page knows beside the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub connected: bool,
    pub service_off: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub tone: Tone,
    pub what: String,
    pub more: String,
    /// The button it offers; `None` over Bluetooth.
    pub offers: Option<RecordPress>,
    /// A camera that should record and does not: it offers another try, and its stop lets it be.
    pub retry: bool,
    /// The press under way.
    pub working: Option<RecordPress>,
}

/// `1:02:03`.
pub fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("{h}:{m:02}:{s:02}")
}

/// `2 h 6 min`, rounded down: never more than there is.
pub fn left(seconds: i64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn says(cam: &CameraView) -> Option<&RecordingState> {
    cam.state.as_ref().and_then(|s| s.recording.as_ref())
}

fn on_bluetooth(cam: &CameraView) -> bool {
    let ble = cam.state.as_ref().and_then(|s| s.bluetooth.as_ref());
    ble.is_some_and(|b| b.transport == RelayTransport::Ble)
}

fn time_left(card: Option<&Card>) -> Option<String> {
    card.and_then(|c| c.remaining_seconds).map(left)
}

/// The card's line of an idle camera.
fn idle_card(r: &RecordingState) -> String {
    match &r.card {
        _ if r.no_card => "Bez karty".into(),
        Some(c) if c.is_full() => "Karta je plná".into(),
        card => match time_left(card.as_ref()) {
            Some(t) => format!("Na karte je miesto na {t}"),
            None => "Miesto na karte nevieme".into(),
        },
    }
}

/// The recording line of a card.
pub fn line(cam: &CameraView, page: Page) -> Line {
    let rec = cam.record.clone().unwrap_or_default();
    let quiet = |what: &str, more: &str| Line {
        tone: Tone::Quiet,
        what: what.into(),
        more: more.into(),
        offers: Some(match rec.wanted {
            true => RecordPress::Stop,
            false => RecordPress::Start,
        }),
        retry: false,
        working: None,
    };
    const UNKNOWN: &str = "Nevieme, či nahráva";
    if !page.connected {
        // What came last may be long untrue.
        return quiet(UNKNOWN, "Bez spojenia so službou");
    }
    if page.service_off {
        return quiet(UNKNOWN, "Shading je vypnutý");
    }
    if on_bluetooth(cam) && !rec.wanted {
        return Line {
            offers: None,
            ..quiet("Nahrávanie cez Bluetooth nie je", "")
        };
    }
    let known = says(cam);
    let mut line = match known {
        Some(r) if r.is_recording() => recording(r, &rec),
        _ if rec.alarm.is_some() => alarm(rec.alarm),
        Some(r) => quiet("Nenahráva", &idle_card(r)),
        None if !super::block::is_online(cam) => quiet(UNKNOWN, "Kamera neodpovedá"),
        None => quiet(UNKNOWN, "Kamera to nehlási"),
    };
    if let Some(press) = rec.working {
        line.what = match press {
            RecordPress::Start => "Zapínam nahrávanie…".into(),
            RecordPress::Stop => "Zastavujem nahrávanie…".into(),
        };
        line.tone = Tone::Quiet;
        line.working = Some(press);
        // A start can be taken back (the stop waits its turn in the service). A stop shows no start
        // in its place: the next tap of a hurried finger would hit it.
        line.offers = Some(RecordPress::Stop);
    }
    line
}

fn recording(r: &RecordingState, rec: &RecordView) -> Line {
    let time = rec.elapsed_seconds.map(clock).unwrap_or_default();
    // It ran already when the service saw it first.
    let more_than = if rec.at_least { "+" } else { "" };
    let card = r.card.as_ref();
    let low = rec.alarm == Some(RecordAlarm::CardLow);
    let more = match (time_left(card), low) {
        (Some(t), false) => format!("Na karte ešte {t}"),
        (Some(t), true) => format!("⚠ Na karte už len {t}"),
        (None, true) => "⚠ Karta je plná".into(),
        (None, false) => "Miesto na karte nevieme".into(),
    };
    Line {
        tone: if low { Tone::Low } else { Tone::Recording },
        what: format!("NAHRÁVA {time}{more_than}").trim_end().into(),
        more,
        offers: Some(RecordPress::Stop),
        retry: false,
        working: None,
    }
}

fn alarm(alarm: Option<RecordAlarm>) -> Line {
    let (what, more) = match alarm {
        Some(RecordAlarm::NoCard) => ("⚠ NENAHRÁVA", "Bez karty"),
        Some(RecordAlarm::CardFull) => ("⚠ NENAHRÁVA", "Karta je plná"),
        Some(RecordAlarm::Silent) => ("⚠ NEVIEME", "Kamera nehlási, či nahráva"),
        _ => ("⚠ NENAHRÁVA", "Mala by nahrávať"),
    };
    Line {
        tone: Tone::Alarm,
        what: what.into(),
        more: more.into(),
        offers: Some(RecordPress::Stop),
        retry: alarm != Some(RecordAlarm::Silent),
        working: None,
    }
}

/// The strip's first line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
    pub alarm: bool,
}

/// What all the cameras do, the hidden ones too when they record or should.
pub fn summary(cams: &[CameraView], hidden: &[String], page: Page) -> Summary {
    let plain = |text: String| Summary { text, alarm: false };
    if !page.connected {
        return plain("Nevieme, čo kamery nahrávajú: bez spojenia so službou".into());
    }
    if page.service_off {
        return plain("Nevieme, čo kamery nahrávajú: Shading je vypnutý".into());
    }
    let (mut recording, mut all) = (0, 0);
    let (mut idle, mut unknown, mut starting) = (vec![], vec![], vec![]);
    let (mut not, mut silent, mut low) = (vec![], vec![], vec![]);
    for cam in cams {
        let rec = cam.record.clone().unwrap_or_default();
        let known = says(cam);
        let on = known.is_some_and(RecordingState::is_recording);
        let name = cam.label.clone();
        if !on && rec.alarm.is_none() {
            let left_out = hidden.contains(&cam.id) || on_bluetooth(cam);
            if left_out && !rec.expected {
                continue;
            }
            // Also one that should record: before its alarm nobody knows more.
            match known {
                _ if rec.working == Some(RecordPress::Start) => starting.push(name.clone()),
                Some(_) => idle.push(name.clone()),
                None => unknown.push(name.clone()),
            }
        }
        all += 1;
        recording += usize::from(on);
        match rec.alarm {
            None => {}
            Some(RecordAlarm::Silent) => silent.push(name),
            Some(RecordAlarm::CardLow) => {
                let card = known.and_then(|r| r.card.as_ref());
                let t = time_left(card).unwrap_or_else(|| "plná karta".into());
                low.push(format!("{name} ({t})"));
            }
            Some(RecordAlarm::NoCard) => not.push(format!("{name} (bez karty)")),
            Some(RecordAlarm::CardFull) => not.push(format!("{name} (plná karta)")),
            Some(_) => not.push(name),
        }
    }
    let list = |head: &str, names: &[String]| {
        (!names.is_empty()).then(|| format!("{head}: {}", names.join(", ")))
    };
    let alarms: Vec<String> = [
        list("NENAHRÁVA", &not),
        list("NEVIEME, ČI NAHRÁVA", &silent),
        list("KONČÍ KARTA", &low),
    ]
    .into_iter()
    .flatten()
    .collect();
    let count = (recording > 0).then(|| format!("Nahráva {recording} z {all}"));
    if !alarms.is_empty() {
        let parts: Vec<String> = alarms.into_iter().chain(count).collect();
        return Summary {
            text: format!("⚠ {}", parts.join(" · ")),
            alarm: true,
        };
    }
    // "None records" is said only when every camera says so.
    if count.is_none() && unknown.is_empty() && starting.is_empty() {
        return plain("Nenahráva žiadna kamera".into());
    }
    let parts = [
        count,
        list("zapína sa", &starting),
        list("nenahráva", &idle),
        list("nevieme, či nahráva", &unknown),
    ];
    let text = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    plain(first.unwrap_or_default() + chars.as_str())
}

/// Why a camera was not started or stopped.
pub fn refusal_text(o: &RecordOutcome) -> String {
    use RecordRefusal as R;
    let text = match o.refusal {
        Some(R::NoCard) => "bez karty",
        Some(R::CardFull) => "karta je plná",
        Some(R::CameraRefused) => {
            return match o.camera_status {
                Some(s) => format!("kamera to odmietla (chyba {s})"),
                None => "kamera to odmietla".into(),
            }
        }
        Some(R::CameraDidNotFollow) => "kamera neposlúchla",
        Some(R::CameraNotAnswering | R::CameraOffline | R::RelayUnreachable) => "neodpovedá",
        Some(R::NotSupported) => "kamera nehlási, či nahráva",
        Some(R::Bluetooth) => "je cez Bluetooth",
        Some(R::Busy) => "ešte robí niečo iné, skús znova",
        Some(R::RelayTooOld | R::RelayOff) => "treba technika (relay)",
        Some(R::ServiceOff) => "Shading je vypnutý",
        Some(R::Hidden) => "je skrytá",
        _ => "nepodarilo sa",
    };
    text.into()
}

/// What came of a press, for the strip's second line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub text: String,
    /// The cameras it is about; empty = all of them.
    pub about: Vec<String>,
}

impl Told {
    /// Whether a new press on `camera` (`None` = all) makes it out of date.
    pub fn is_old_with(&self, camera: Option<&str>) -> bool {
        camera.is_none_or(|id| self.about.is_empty() || self.about.iter().any(|a| a == id))
    }
}

/// `None` = nothing to tell: every camera did it, and the cards say so.
pub fn told(
    r: Option<&RecordResult>,
    press: RecordPress,
    asked: Option<&str>,
    name: impl Fn(&str) -> String,
) -> Option<Told> {
    let Some(r) = r else {
        return Some(Told {
            text: "Služba neodpovedala. Pozri, čo hlásia kamery.".into(),
            about: asked.map(String::from).into_iter().collect(),
        });
    };
    let head = match press {
        RecordPress::Start => "Nezapnuté",
        RecordPress::Stop => "Nezastavené",
    };
    [(false, head), (true, "Vynechané")]
        .into_iter()
        .find_map(|(left_out, head)| {
            let some = r.cameras.iter().filter(|c| !c.ok);
            let some: Vec<_> = some.filter(|c| c.left_out() == left_out).collect();
            let lines = some
                .iter()
                .map(|c| format!("{} {}", name(&c.id), refusal_text(c)));
            let text = format!("{head}: {}", lines.collect::<Vec<_>>().join(", "));
            (!some.is_empty()).then(|| Told {
                text,
                about: some.iter().map(|c| c.id.clone()).collect(),
            })
        })
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
