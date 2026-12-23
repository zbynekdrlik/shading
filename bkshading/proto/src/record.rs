//! Recording on the cameras' own cards (shading#87): what a camera says about it and its card, what
//! the service adds (what was asked for, the running time, the alarm), and the calls that start
//! and stop it. Pure: the relay reads and writes the camera, the service keeps what was asked for.
//!
//! The rule behind all of it: a camera that says nothing about recording is `None`, never "idle"
//! and never "recording".

use serde::{Deserialize, Serialize};

use crate::rest::{MediaSlot, WorkingSet};
use crate::wire::RelayState;

/// Less than this left on the card of a recording camera is an alarm.
pub const LOW_CARD_SECONDS: i64 = 15 * 60;

/// The relay's routes, and the service's with the same tail.
pub const START_URL: &str = "/api/record/start";
pub const STOP_URL: &str = "/api/record/stop";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordWord {
    Recording,
    Idle,
}

/// The card the camera writes to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Card {
    pub name: Option<String>,
    /// With the camera's current codec.
    pub remaining_seconds: Option<i64>,
    pub remaining_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
}

impl Card {
    fn of(slot: &MediaSlot) -> Self {
        let text = |t: &Option<String>| t.clone().filter(|t| !t.trim().is_empty());
        let size = |v: Option<i64>| v.filter(|v| *v >= 0);
        Card {
            name: text(&slot.volume).or_else(|| text(&slot.device_name)),
            remaining_seconds: size(slot.remaining_record_time),
            remaining_bytes: size(slot.remaining_space),
            total_bytes: size(slot.total_space),
        }
    }

    pub fn is_full(&self) -> bool {
        self.remaining_seconds == Some(0) || self.remaining_bytes == Some(0)
    }

    pub fn is_low(&self) -> bool {
        self.is_full() || self.remaining_seconds.is_some_and(|s| s < LOW_CARD_SECONDS)
    }
}

/// `RelayState.recording`: what the camera said at the last read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingState {
    pub state: RecordWord,
    /// `None` with `no_card` false = the camera does not say what card it has.
    #[serde(default)]
    pub card: Option<Card>,
    /// The camera listed its slots and all of them are empty.
    #[serde(default)]
    pub no_card: bool,
}

impl RecordingState {
    pub fn is_recording(&self) -> bool {
        self.state == RecordWord::Recording
    }
}

/// What `media/workingset` says about the cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cards {
    /// No slot list in the answer.
    Unknown,
    NoCard,
    /// The card the camera writes to (the active one, else the first), and whether every card in the
    /// camera is full.
    In {
        card: Card,
        all_full: bool,
    },
}

pub fn cards(set: &WorkingSet) -> Cards {
    if set.workingset.is_empty() {
        return Cards::Unknown;
    }
    // An empty slot is `null` on the Pocket 4K; the 6K fills it with zeros (cam3, 23.12.2026).
    let has_card = |s: &&MediaSlot| s.total_space != Some(0);
    let slots: Vec<&MediaSlot> = set.workingset.iter().flatten().filter(has_card).collect();
    let active = slots.iter().find(|s| s.active_disk == Some(true));
    match active.or(slots.first()) {
        None => Cards::NoCard,
        Some(slot) => Cards::In {
            card: Card::of(slot),
            all_full: slots.iter().all(|s| Card::of(s).is_full()),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordPress {
    Start,
    Stop,
}

impl RecordPress {
    /// What the camera must say afterwards.
    pub fn wants(self) -> RecordWord {
        match self {
            RecordPress::Start => RecordWord::Recording,
            RecordPress::Stop => RecordWord::Idle,
        }
    }

    pub fn url(self) -> &'static str {
        match self {
            RecordPress::Start => START_URL,
            RecordPress::Stop => STOP_URL,
        }
    }
}

/// Why a camera was not started or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordRefusal {
    NoCard,
    /// Every card in the camera is full.
    CardFull,
    /// The relay only: it records already.
    AlreadyRecording,
    /// The relay only: it does not record.
    NotRecording,
    /// The camera answered with an error (`cameraStatus`).
    CameraRefused,
    /// The camera took the command and did not follow it.
    CameraDidNotFollow,
    CameraNotAnswering,
    CameraOffline,
    /// The camera's firmware does not say whether it records.
    NotSupported,
    /// A Bluetooth camera: recording is not driven over Bluetooth.
    Bluetooth,
    /// The camera is still busy with the last press or with a change of its format.
    Busy,
    RelayUnreachable,
    /// The relay is older than 0.2.48.
    RelayTooOld,
    RelayOff,
    ServiceOff,
    /// The camera is hidden on the panel, and "all" leaves it out.
    Hidden,
    UnknownCamera,
    /// A word this reader does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// The relay's answer, always with status 200.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordAnswer {
    /// Read back from the camera: it does what was asked.
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<RecordRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_status: Option<u16>,
    /// The state after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Box<RelayState>>,
}

impl RecordAnswer {
    pub fn done() -> Self {
        RecordAnswer {
            ok: true,
            ..RecordAnswer::default()
        }
    }

    pub fn refused(why: RecordRefusal) -> Self {
        RecordAnswer {
            refusal: Some(why),
            ..RecordAnswer::default()
        }
    }
}

/// The body of the service's `POST /api/record/start` and `/stop`. An unknown key is refused: a
/// misspelt `cameras` must not mean "all".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RecordAsk {
    /// `None` = every camera.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cameras: Option<Vec<String>>,
    /// The second press. A stop without it is refused.
    pub confirm: bool,
}

/// Why the service sent nothing at all (`{"error": word}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordError {
    /// A stop needs `confirm: true`.
    Confirm,
    Malformed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordOutcome {
    pub id: String,
    /// The camera records (start) or does not record (stop) now, also when it did so before.
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<RecordRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_status: Option<u16>,
}

impl RecordOutcome {
    pub fn refused(id: &str, why: RecordRefusal) -> Self {
        RecordOutcome {
            id: id.into(),
            ok: false,
            refusal: Some(why),
            camera_status: None,
        }
    }

    /// Left out of "all" on purpose: no failure.
    pub fn left_out(&self) -> bool {
        matches!(
            self.refusal,
            Some(RecordRefusal::Hidden | RecordRefusal::Bluetooth)
        )
    }
}

/// The service's answer to a press.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordResult {
    pub press: RecordPress,
    /// Start: at least one camera records and none failed. Stop: none failed.
    pub ok: bool,
    pub cameras: Vec<RecordOutcome>,
}

impl RecordResult {
    pub fn of(press: RecordPress, cameras: Vec<RecordOutcome>) -> Self {
        let none_failed = cameras.iter().all(|c| c.ok || c.left_out());
        let any = press == RecordPress::Stop || cameras.iter().any(|c| c.ok);
        RecordResult {
            press,
            ok: none_failed && any,
            cameras,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordAlarm {
    /// It was asked to record and says it does not.
    NotRecording,
    /// The same, and it has no card.
    NoCard,
    /// The same, and its card is full.
    CardFull,
    /// It should record, or did, and nothing says whether it still does.
    Silent,
    /// It records and less than [`LOW_CARD_SECONDS`] are left.
    CardLow,
    #[serde(other)]
    Unknown,
}

/// `CameraView.record`: what the service knows beside the camera's own word.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordView {
    /// The last press asked this camera to record.
    pub wanted: bool,
    /// It should record, or did when it was last heard.
    pub expected: bool,
    /// The press under way.
    pub working: Option<RecordPress>,
    /// How long it has been recording.
    pub elapsed_seconds: Option<u64>,
    /// It recorded already when the service saw it first, so it may be longer.
    pub at_least: bool,
    pub alarm: Option<RecordAlarm>,
}
