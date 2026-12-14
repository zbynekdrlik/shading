//! The Orange's Bluetooth controls on the wire (shading#45, owner ROZHODNUTÉ 14.12.2026): the
//! operator switches a handheld relay between USB and Bluetooth and pairs the camera from the
//! panel by typing the PIN the camera shows. No terminal ritual.
//!
//! Everything here is ADDITIVE: [`RelayState::bluetooth`](crate::wire::RelayState::bluetooth) is
//! `#[serde(default)]`, every enum has a `#[serde(other)] Unknown`, so an older or newer peer never
//! breaks a parse. The Slovak texts live only in the panel; the wire carries the enums.

use serde::{Deserialize, Serialize};

/// How the relay reaches its camera right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RelayTransport {
    /// The Blackmagic REST API over the camera's USB-C (the default).
    #[default]
    Rest,
    /// Bluetooth LE (the gimbal handheld: the gimbal holds the camera's USB-C).
    Ble,
    /// A transport this reader does not know (a newer relay).
    #[serde(other)]
    Unknown,
}

impl RelayTransport {
    /// The `BKSHADING_TRANSPORT` value (`rest` / `ble`).
    pub fn env_word(self) -> &'static str {
        match self {
            RelayTransport::Rest => "rest",
            RelayTransport::Ble => "ble",
            RelayTransport::Unknown => "unknown",
        }
    }
}

/// The relay's Bluetooth controls, reported in every `RelayState` of a relay since 0.2.24.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayBluetooth {
    /// The transport the relay runs now (a switch restarts the relay into the other one).
    pub transport: RelayTransport,
    /// The camera's Bluetooth address the relay is set up for (`AA:BB:CC:DD:EE:FF`), if any.
    #[serde(default)]
    pub address: Option<String>,
    /// Whether this relay binary can talk Bluetooth at all (built with the `ble` feature, Linux).
    #[serde(default)]
    pub supported: bool,
    /// The pairing in progress, or the last one's result; `None` before the first.
    #[serde(default)]
    pub pairing: Option<BlePairing>,
}

/// One web pairing's progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlePairing {
    pub phase: PairingPhase,
    /// The camera being paired.
    pub address: String,
    /// Why it failed (only with [`PairingPhase::Failed`], and with a paired camera whose root
    /// could not be made read-only again).
    #[serde(default)]
    pub error: Option<PairingError>,
    /// How long ago the phase began, by the relay's monotonic clock (ms).
    #[serde(default)]
    pub age_ms: u64,
}

impl BlePairing {
    /// Whether the pairing still runs (a new one is refused meanwhile).
    pub fn running(&self) -> bool {
        matches!(
            self.phase,
            PairingPhase::Starting | PairingPhase::WaitingForPin | PairingPhase::Checking
        )
    }
}

/// Where a web pairing is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PairingPhase {
    /// Root made writable, the old bond removed, looking for the camera and asking it to pair.
    Starting,
    /// The camera shows its 6-digit PIN; the relay waits for it from the panel.
    WaitingForPin,
    /// The PIN went to BlueZ; the pairing finishes and the bond is checked on disk.
    Checking,
    /// Paired, trusted and the bond is on disk (it survives a power-off).
    Paired,
    /// It did not work; see [`BlePairing::error`].
    Failed,
    /// A phase this reader does not know (a newer relay).
    #[serde(other)]
    Unknown,
}

/// Why a web pairing failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PairingError {
    /// No Bluetooth on the box (no adapter, or bluetoothd not running).
    NoBluetooth,
    /// The camera was not seen (Bluetooth off on the camera, or too far: ~30 cm).
    CameraNotFound,
    /// Nobody typed the PIN in time.
    PinTimeout,
    /// The camera refused: a wrong PIN, or its Bluetooth menu closed.
    Rejected,
    /// The box's root could not be made writable, so the bond could not be stored.
    RootNotWritable,
    /// The root stayed writable after the pairing (the relay could not make it read-only again).
    RootLeftRw,
    /// Paired, but the long term key is not on disk: it would be lost at the next power-off.
    BondNotStored,
    /// Anything else (the relay log has the detail).
    #[serde(other)]
    Other,
}

/// `POST /api/ble/pair`: pair the camera at `address`, or the one the relay is set up for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlePairRequest {
    #[serde(default)]
    pub address: Option<String>,
}

/// `POST /api/ble/pin`: the 6 digits the camera shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlePinRequest {
    pub pin: String,
}

/// `PUT /api/transport`: switch the relay to `transport` (it restarts into it). For Bluetooth
/// without an address the relay scans for Blackmagic cameras and takes the one it finds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportRequest {
    pub transport: RelayTransport,
    #[serde(default)]
    pub ble_address: Option<String>,
}

/// A Blackmagic camera seen in a Bluetooth scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleCamera {
    pub address: String,
    pub name: String,
}

/// The answer to each of the three actions. `ok: false` comes with a [`BleRefusal`]; a scan that
/// found no camera or several is a 200 with `ok: false` and the list (a normal step of the flow,
/// the panel offers the choice).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleActionAnswer {
    pub ok: bool,
    #[serde(default)]
    pub refusal: Option<BleRefusal>,
    /// The cameras a scan found (with [`BleRefusal::SeveralCameras`]).
    #[serde(default)]
    pub cameras: Vec<BleCamera>,
    /// The relay exits to restart into the new transport (systemd brings it back in ~5 s).
    #[serde(default)]
    pub restarting: bool,
}

impl BleActionAnswer {
    pub fn ok() -> Self {
        BleActionAnswer {
            ok: true,
            ..Default::default()
        }
    }

    pub fn refused(refusal: BleRefusal) -> Self {
        BleActionAnswer {
            ok: false,
            refusal: Some(refusal),
            ..Default::default()
        }
    }
}

/// Why an action was not done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BleRefusal {
    /// A pairing or a switch is already in progress.
    Busy,
    /// No camera address: none given and the relay is not set up for one.
    NoAddress,
    /// Not an `AA:BB:CC:DD:EE:FF` address.
    BadAddress,
    /// Not 6 digits.
    BadPin,
    /// A PIN arrived while no pairing waits for one.
    NotWaitingForPin,
    /// The scan found no Blackmagic camera.
    NoCameraFound,
    /// The scan found several: choose one (`cameras`).
    SeveralCameras,
    /// This relay has no Bluetooth (built without it, or no adapter / bluetoothd).
    NotSupported,
    /// The root could not be made writable for the change.
    RootNotWritable,
    /// The change was written but the root stayed writable.
    RootLeftRw,
    /// The service: this block's camera is not on an Orange (`sbc-relay`); Bluetooth is the
    /// gimbal handheld's exception only.
    NotHandheld,
    /// The service could not reach the block's relay.
    RelayUnreachable,
    /// Anything else (the relay / service log has the detail).
    #[serde(other)]
    Other,
}

/// Whether `raw` is a Bluetooth address `AA:BB:CC:DD:EE:FF` (hex, either case). Pure.
pub fn ble_address_ok(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The camera's PIN from what was typed: digits only after dropping spaces, exactly six. Pure.
pub fn parse_pin(raw: &str) -> Option<u32> {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}
