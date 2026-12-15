//! The Orange's Bluetooth controls on the wire (shading#45, owner ROZHODNUTÉ 14.12.2026): the
//! operator switches a handheld relay between USB and Bluetooth and pairs the camera from the
//! panel by typing the PIN the camera shows. No terminal ritual.
//!
//! Everything here is ADDITIVE: [`RelayState::bluetooth`](crate::wire::RelayState::bluetooth) is
//! `#[serde(default)]`, every enum has a `#[serde(other)] Unknown`, so an older or newer peer never
//! breaks a parse. The Slovak texts live only in the panel; the wire carries the enums.

use serde::{Deserialize, Serialize};

/// How long a web pairing waits for the PIN the camera shows (and for the camera before it), in
/// seconds. The relay's wait and the panel's countdown both read it.
pub const PIN_TIMEOUT_S: u64 = 120;

/// The longest custom camera name (characters) the panel may give a Bluetooth camera.
pub const NAME_MAX_CHARS: usize = 32;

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
    /// The operator's own name for the camera at [`address`](Self::address) (since 0.2.25; the
    /// camera's Bluetooth name cannot be changed on the camera).
    #[serde(default)]
    pub custom_name: Option<String>,
    /// The name the camera at [`address`](Self::address) advertises, when BlueZ knows it (0.2.25).
    #[serde(default)]
    pub advertised_name: Option<String>,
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
    /// The operator canceled it (`POST /api/ble/cancel`, since 0.2.25). With `paired` the bond is
    /// stored but the relay did not switch to the camera (canceled while the code was checked).
    Canceled,
    /// Paired, but relay.env could not be written: the relay did not switch to the camera
    /// (since 0.2.25).
    NotSwitched,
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
    /// After a stored bond, switch the relay to Bluetooth with this camera (relay.env, then a
    /// restart), in the same read-write window as the pairing (since 0.2.25).
    #[serde(default)]
    pub connect: bool,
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

/// `PUT /api/ble/name` (since 0.2.25): the operator's own name for the camera at `address`; an
/// empty name removes it (the advertised name shows again).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleNameRequest {
    pub address: String,
    pub name: String,
}

/// A Blackmagic camera seen in a Bluetooth scan. Every field after `name` arrived in 0.2.25
/// (`POST /api/ble/scan`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleCamera {
    pub address: String,
    /// The name the camera advertises (empty when it has none).
    pub name: String,
    /// The signal strength (dBm) heard during the scan; `None` for a connected camera (it stops
    /// advertising).
    #[serde(default)]
    pub rssi: Option<i16>,
    /// This Orange holds a bond with it (no PIN needed to connect).
    #[serde(default)]
    pub paired: bool,
    /// BlueZ holds a link to it now.
    #[serde(default)]
    pub connected: bool,
    /// The relay runs Bluetooth to this camera now.
    #[serde(default)]
    pub in_use: bool,
    /// The operator's own name for it.
    #[serde(default)]
    pub custom_name: Option<String>,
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
    /// A custom name that is too long or has control characters (since 0.2.25).
    BadName,
    /// The camera names could not be written (since 0.2.25).
    NamesNotWritten,
    /// The Bluetooth scan failed (the relay log has the detail; since 0.2.25).
    ScanFailed,
    /// The relay is switched off (shading#54): no Bluetooth action talks to the camera.
    RelayOff,
    /// The shading service is switched off (shading#54): nothing is forwarded to a relay.
    ServiceOff,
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

/// The custom name the operator typed, cleaned: trimmed, inner whitespace runs kept as typed.
/// `Some("")` = remove the name; `None` = refused (longer than [`NAME_MAX_CHARS`] or a control
/// character). Pure.
pub fn clean_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    (name.chars().count() <= NAME_MAX_CHARS && !name.chars().any(char::is_control))
        .then(|| name.to_string())
}

/// The name a camera is shown by: the operator's own, else the advertised one, else its address.
/// Pure.
pub fn display_name<'a>(
    custom: Option<&'a str>,
    advertised: Option<&'a str>,
    address: &'a str,
) -> &'a str {
    [custom, advertised]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|n| !n.is_empty())
        .unwrap_or(address)
}
