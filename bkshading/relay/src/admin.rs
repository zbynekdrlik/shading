//! The Orange's Bluetooth controls from the panel (shading#45, owner ROZHODNUTÉ 14.12.2026: "vo
//! webke zadáme heslo a bežíme"): pair the camera by the PIN typed on the web, and switch the relay
//! between USB (REST) and Bluetooth. Served at `POST /api/ble/pair`, `POST /api/ble/pin` and
//! `PUT /api/transport` (`http.rs`), reported as `RelayState.bluetooth`.
//!
//! Every decision is here and tested without a radio or root: [`BleRadio`] (the BlueZ pairing +
//! scan, real one in `transport/ble/bluez.rs`), [`rootfs::RootFs`] (the read-only root),
//! [`LinkPause`] (the relay's own Bluetooth link) and the restart hook are the seams.
//!
//! - A pairing runs on its own thread: the relay's link pauses, the root goes rw
//!   ([`rootfs::with_rw_root`]), the radio removes the old bond, pairs (the camera shows its PIN,
//!   [`PinGate::wait`] waits for it from the panel), trusts and checks the bond on disk; then the
//!   root goes back ro and the link resumes. One action at a time (`busy`).
//! - A transport switch writes `BKSHADING_TRANSPORT` (+ `BKSHADING_BLE_ADDRESS`) into relay.env
//!   in the same rw window, then the relay EXITS with code 75 after its answer is sent: the unit
//!   is `Restart=on-failure` and systemd re-reads `EnvironmentFile=` at every start, so the relay
//!   that comes back runs what the file says. A clean exit would not be restarted.

pub mod names;
mod pairjob;
pub mod rootfs;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::bluetooth::{
    ble_address_ok, clean_name, parse_pin, BleActionAnswer, BleCamera, BleNameRequest,
    BlePairRequest, BlePairing, BlePinRequest, BleRefusal, PairingError, PairingPhase,
    RelayBluetooth, RelayTransport, TransportRequest, PIN_TIMEOUT_S,
};

use pairjob::{ConnectAfter, PairJob};
use rootfs::{env_value, env_with_transport, with_rw_root, write_atomic, RootFs, WindowError};

/// The relay's env file (camera-box writes it; the unit loads it with `EnvironmentFile=-`).
pub const RELAY_ENV_FILE: &str = "/etc/bkshading/relay.env";
/// The exit code of a transport switch (EX_TEMPFAIL): non-zero, so `Restart=on-failure` restarts.
pub const RESTART_EXIT_CODE: i32 = 75;

/// Why a pairing failed, from the radio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairFailure {
    NoBluetooth(String),
    CameraNotFound(String),
    PinTimeout,
    Rejected(String),
    BondNotStored(String),
    /// The operator canceled the pairing.
    Canceled,
    Other(String),
}

impl PairFailure {
    fn wire(&self) -> PairingError {
        match self {
            PairFailure::NoBluetooth(_) => PairingError::NoBluetooth,
            PairFailure::CameraNotFound(_) => PairingError::CameraNotFound,
            PairFailure::PinTimeout => PairingError::PinTimeout,
            PairFailure::Rejected(_) => PairingError::Rejected,
            PairFailure::BondNotStored(_) => PairingError::BondNotStored,
            PairFailure::Canceled => PairingError::Canceled,
            PairFailure::Other(_) => PairingError::Other,
        }
    }
}

impl std::fmt::Display for PairFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairFailure::NoBluetooth(e) => write!(f, "no Bluetooth on the box: {e}"),
            PairFailure::CameraNotFound(e) => write!(f, "camera not found: {e}"),
            PairFailure::PinTimeout => f.write_str("no PIN typed in time"),
            PairFailure::Rejected(e) => write!(f, "the camera refused the pairing: {e}"),
            PairFailure::BondNotStored(e) => write!(f, "the bond is not on disk: {e}"),
            PairFailure::Canceled => f.write_str("canceled from the panel"),
            PairFailure::Other(e) => f.write_str(e),
        }
    }
}

/// The Bluetooth radio: BlueZ on the box, a fake in tests. Both calls block (the admin runs them
/// off the async runtime).
pub trait BleRadio: Send + Sync {
    /// Removes any old bond of `address`, finds the camera, pairs it (the camera shows its PIN:
    /// call [`PinGate::wait`] for it), trusts it and checks the long term key is on disk.
    fn pair(&self, address: &str, pin: Arc<PinGate>, timeout: Duration) -> Result<(), PairFailure>;
    /// The Blackmagic cameras in range after scanning `secs` seconds (`rssi`, `paired`,
    /// `connected` filled; `in_use` and `custom_name` are the admin's).
    fn scan(&self, secs: u64) -> Result<Vec<BleCamera>, String>;
    /// The name the camera at `address` advertises, if BlueZ knows the device (no scan).
    fn advertised_name(&self, _address: &str) -> Option<String> {
        None
    }
}

/// The relay's own Bluetooth link to the camera (BLE transport only): paused during a pairing,
/// so it neither holds nor retries the connection BlueZ is re-pairing.
pub trait LinkPause: Send + Sync {
    fn pause(&self);
    fn resume(&self);
}

/// Lets an action start only while the relay is on (shading#54, `RelayPower`): `run_if_on` runs
/// `f` (which sets `busy`) only on an on relay and never across an on/off change; `false` = off,
/// `f` not run. The change refuses while `busy` is set, so the action then runs outside the gate.
pub trait StartGate: Send + Sync {
    fn run_if_on(&self, f: &mut dyn FnMut()) -> bool;
}

/// The timing of the admin's waits.
#[derive(Debug, Clone, Copy)]
pub struct AdminTiming {
    /// How long a pairing waits for the PIN, and for the camera before it.
    pub pin_timeout: Duration,
    /// How long a transport switch scans for cameras.
    pub scan_secs: u64,
    /// The pause between attempts to make the root ro again.
    pub ro_retry: Duration,
}

impl Default for AdminTiming {
    fn default() -> Self {
        AdminTiming {
            pin_timeout: Duration::from_secs(PIN_TIMEOUT_S),
            scan_secs: 6,
            ro_retry: rootfs::ro_retry(),
        }
    }
}

struct PairingRec {
    gen: u64,
    phase: PairingPhase,
    address: String,
    error: Option<PairingError>,
    since: Instant,
}

#[derive(Default)]
struct Inner {
    busy: bool,
    gen: u64,
    pairing: Option<PairingRec>,
    pin: Option<u32>,
    /// The current PIN wait took its PIN (a later one is refused, shading#45); reset by the next
    /// wait.
    pin_taken: bool,
    /// The running pairing is canceled (`POST /api/ble/cancel`).
    cancel: bool,
}

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The camera-box appliance binary: present only on a cambox (the SBC provisioning refuses a box
/// that has it, by the same path).
pub const CAMBOX_MARKER: &str = "/usr/local/bin/camera-box";

/// Whether this relay serves the Bluetooth controls: only on a handheld, never on a cambox. A
/// cambox relay is reached from the whole rig LAN with no auth; its root and relay.env belong to
/// camera-box's provisioning, and its camera stays on USB (the owner's exception is the gimbal
/// handheld only).
pub fn admin_allowed(cambox_marker: &std::path::Path) -> bool {
    !cambox_marker.exists()
}

/// How BlueZ's `Device::pair` ended (the radio glue's input to [`pair_outcome`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairAttempt {
    /// It did not finish within the bound (seconds).
    TimedOut(u64),
    /// BlueZ refused, with its error text.
    Failed(String),
    Done,
}

/// What a pairing attempt means for the panel. `pin_withheld` = the agent answered the camera's
/// passkey request with "no PIN" (none typed in time): BlueZ then reports a plain failure, which
/// must read as a PIN timeout, never as the camera refusing the PIN.
pub fn pair_outcome(attempt: PairAttempt, pin_withheld: bool) -> Result<(), PairFailure> {
    match attempt {
        PairAttempt::Done => Ok(()),
        PairAttempt::TimedOut(s) => Err(PairFailure::Other(format!(
            "pairing did not finish in {s} s"
        ))),
        PairAttempt::Failed(_) if pin_withheld => Err(PairFailure::PinTimeout),
        PairAttempt::Failed(e) => Err(PairFailure::Rejected(format!(
            "{e} (wrong PIN, or the camera's Bluetooth menu closed)"
        ))),
    }
}

/// A device BlueZ lists after a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedDevice {
    pub address: String,
    pub name: String,
    /// It offers the Blackmagic Camera Service.
    pub camera_service: bool,
    /// Its signal strength; BlueZ reports one only for a device heard during the running
    /// discovery, so `None` = a cached device that may be off or far away.
    pub rssi: Option<i16>,
    /// BlueZ holds a link to it now (it keeps one after the relay exits): such a camera stops
    /// advertising, so it has no RSSI, yet it is right here.
    pub connected: bool,
    /// This box holds a bond with it.
    pub paired: bool,
}

/// The cameras a scan offers: Blackmagic cameras heard during this discovery (or connected now),
/// strongest first, connected ones before the rest. A cached device that was neither heard nor is
/// connected is left out (it would offer a false choice).
pub fn cameras_in_range(devices: Vec<ScannedDevice>) -> Vec<BleCamera> {
    let mut heard: Vec<ScannedDevice> = devices
        .into_iter()
        .filter(|d| d.camera_service && (d.rssi.is_some() || d.connected))
        .collect();
    heard.sort_by_key(|d| (std::cmp::Reverse(d.connected), std::cmp::Reverse(d.rssi)));
    heard
        .into_iter()
        .map(|d| BleCamera {
            address: d.address,
            name: d.name,
            rssi: d.rssi,
            paired: d.paired,
            connected: d.connected,
            ..Default::default()
        })
        .collect()
}

/// The scan's list as the panel shows it: `in_use` = the camera the relay runs Bluetooth to,
/// every camera's custom name, the camera in use first (the radio's order kept otherwise). Pure.
pub fn decorate_scan(
    found: Vec<BleCamera>,
    transport: RelayTransport,
    address: Option<&str>,
    names: &BTreeMap<String, String>,
) -> Vec<BleCamera> {
    let mut out: Vec<BleCamera> = found
        .into_iter()
        .map(|mut c| {
            let key = c.address.trim().to_ascii_uppercase();
            c.in_use = transport == RelayTransport::Ble && address == Some(key.as_str());
            c.custom_name = names.get(&key).cloned();
            c.address = key;
            c
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.in_use));
    out
}

/// Frees the relay's `busy` flag when an action ends, a panic included (the action then takes
/// actions again; `with_rw_root` already closed its window before the panic left it).
struct BusyGuard<'a> {
    shared: &'a Shared,
    what: &'static str,
    keep: bool,
}

impl<'a> BusyGuard<'a> {
    /// Call with `busy` already set (under the lock that checked it).
    fn new(shared: &'a Shared, what: &'static str) -> Self {
        Self {
            shared,
            what,
            keep: false,
        }
    }

    /// The relay stays busy (it exits for a restart a moment later).
    fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if std::thread::panicking() {
            tracing::error!(
                action = self.what,
                "a Bluetooth action panicked: the relay takes actions again"
            );
        }
        self.shared.lock().busy = false;
    }
}

/// Where a pairing gets the PIN the panel typed.
pub struct PinGate {
    shared: Arc<Shared>,
    gen: u64,
}

impl PinGate {
    /// The camera shows its PIN: the pairing goes to `waiting-for-pin` and this waits (at most
    /// `timeout`) for `POST /api/ble/pin`. `None` = no PIN in time.
    pub fn wait(&self, timeout: Duration) -> Option<u32> {
        let deadline = Instant::now() + timeout;
        // The phase and the PIN slot change under ONE lock: a PIN the panel sends right after it
        // reads `waiting-for-pin` is never cleared.
        let mut g = self.shared.lock();
        g.pin = None;
        g.pin_taken = false;
        if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.gen) {
            p.phase = PairingPhase::WaitingForPin;
            p.error = None;
            p.since = Instant::now();
        }
        tracing::info!("the camera shows its Bluetooth PIN: waiting for it from the panel");
        loop {
            if g.cancel {
                // The phase stays: the job ends it `failed/canceled`.
                tracing::info!("the pairing was canceled while waiting for the PIN");
                return None;
            }
            if let Some(pin) = g.pin.take() {
                g.pin_taken = true;
                if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.gen) {
                    p.phase = PairingPhase::Checking;
                    p.since = Instant::now();
                }
                tracing::info!("PIN received from the panel: pairing");
                return Some(pin);
            }
            let now = Instant::now();
            if now >= deadline {
                tracing::warn!(
                    timeout_s = timeout.as_secs(),
                    "no PIN from the panel in time"
                );
                // Off `waiting-for-pin` under the same lock: a PIN sent from now on is refused
                // (`not-waiting-for-pin`), never accepted and dropped while BlueZ gives up.
                if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.gen) {
                    p.phase = PairingPhase::Checking;
                    p.since = Instant::now();
                }
                return None;
            }
            g = self
                .shared
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

impl PinGate {
    /// Whether the operator canceled this pairing (the radio glue stops looking for the camera).
    pub fn canceled(&self) -> bool {
        let g = self.shared.lock();
        g.cancel && g.pairing.as_ref().is_some_and(|p| p.gen == self.gen)
    }
}

/// Exits the process after a short delay, so the HTTP answer is sent first (the transport switch).
pub fn exit_to_restart() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(700));
        tracing::warn!(
            code = RESTART_EXIT_CODE,
            "exiting to restart into the new transport (systemd Restart=on-failure re-reads relay.env)"
        );
        std::process::exit(RESTART_EXIT_CODE);
    });
}

/// The Bluetooth controls of one relay process.
pub struct BleAdmin {
    shared: Arc<Shared>,
    transport: RelayTransport,
    address: Option<String>,
    radio: Option<Arc<dyn BleRadio>>,
    root: Arc<dyn RootFs>,
    env_file: PathBuf,
    link: Mutex<Option<Arc<dyn LinkPause>>>,
    restart: Arc<dyn Fn() + Send + Sync>,
    timing: AdminTiming,
    names_file: PathBuf,
    names: Mutex<BTreeMap<String, String>>,
    /// The name the configured camera advertises (BlueZ's cache at start, then every scan).
    advertised: Mutex<Option<String>>,
    /// The relay's on/off (shading#54); unset = always on (a relay without a state store).
    start_gate: std::sync::OnceLock<Arc<dyn StartGate>>,
}

impl BleAdmin {
    /// `transport` + `address` = what this process runs; `radio` = `None` on a relay built
    /// without Bluetooth (every action then answers `not-supported`).
    pub fn new(
        transport: RelayTransport,
        address: Option<String>,
        radio: Option<Arc<dyn BleRadio>>,
        root: Arc<dyn RootFs>,
    ) -> Self {
        BleAdmin {
            shared: Arc::new(Shared::default()),
            transport,
            address: address.map(|a| a.trim().to_ascii_uppercase()),
            radio,
            root,
            env_file: PathBuf::from(RELAY_ENV_FILE),
            link: Mutex::new(None),
            restart: Arc::new(exit_to_restart),
            timing: AdminTiming::default(),
            names_file: PathBuf::from(names::NAMES_FILE),
            names: Mutex::new(names::load(std::path::Path::new(names::NAMES_FILE))),
            advertised: Mutex::new(None),
            start_gate: std::sync::OnceLock::new(),
        }
    }

    /// Makes every camera-touching action (pair, scan, transport switch) start only while the
    /// relay is on (shading#54). Set once; a second call is ignored.
    pub fn set_start_gate(&self, gate: Arc<dyn StartGate>) {
        let _ = self.start_gate.set(gate);
    }

    /// Reserves the relay for one action: sets `busy` and runs `init` under the lock, through the
    /// start gate. `Err` = the answer: 409 `relay-off` (off) or 409 `busy` (another action runs).
    fn reserve<R>(
        &self,
        what: &'static str,
        init: impl FnOnce(&mut Inner) -> R,
    ) -> Result<R, (u16, BleActionAnswer)> {
        let mut init = Some(init);
        let mut out: Option<Option<R>> = None;
        let mut take = || {
            let mut g = self.shared.lock();
            out = Some(if g.busy {
                None
            } else {
                g.busy = true;
                init.take().map(|f| f(&mut g))
            });
        };
        let on = match self.start_gate.get() {
            Some(gate) => gate.run_if_on(&mut take),
            None => {
                take();
                true
            }
        };
        if !on {
            return Err(refuse(409, BleRefusal::RelayOff, what));
        }
        match out.flatten() {
            Some(r) => Ok(r),
            None => Err(refuse(409, BleRefusal::Busy, what)),
        }
    }

    /// Reads the camera names from `path` instead of [`names::NAMES_FILE`] (tests).
    pub fn with_names_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.names_file = path.into();
        self.names = Mutex::new(names::load(&self.names_file));
        self
    }

    fn names(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.names.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Asks the radio for the name the configured camera advertises (blocking: call it off the
    /// async runtime, once at start).
    pub fn learn_advertised_name(&self) {
        let (Some(radio), Some(address)) = (self.radio.as_ref(), self.address.as_deref()) else {
            return;
        };
        let name = radio
            .advertised_name(address)
            .filter(|n| !n.trim().is_empty());
        tracing::info!(%address, name = ?name, "the configured camera's advertised name");
        *self.advertised.lock().unwrap_or_else(|p| p.into_inner()) = name;
    }

    pub fn with_env_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.env_file = path.into();
        self
    }

    pub fn with_restart(mut self, restart: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.restart = restart;
        self
    }

    pub fn with_timing(mut self, timing: AdminTiming) -> Self {
        self.timing = timing;
        self
    }

    /// The relay's own Bluetooth link (BLE transport), paused during a pairing.
    /// A pairing, a scan, a name write or a transport switch is running (shading#54: the relay's
    /// on/off waits for it).
    pub fn busy(&self) -> bool {
        self.shared.lock().busy
    }

    pub fn set_link(&self, link: Arc<dyn LinkPause>) {
        *self.link.lock().unwrap_or_else(|p| p.into_inner()) = Some(link);
    }

    fn link(&self) -> Option<Arc<dyn LinkPause>> {
        self.link.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// `RelayState.bluetooth`.
    pub fn view(&self) -> RelayBluetooth {
        let custom_name = self
            .address
            .as_ref()
            .and_then(|a| self.names().get(a).cloned());
        let advertised_name = self
            .advertised
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let g = self.shared.lock();
        RelayBluetooth {
            custom_name,
            advertised_name,
            transport: self.transport,
            address: self.address.clone(),
            supported: self.radio.is_some(),
            pairing: g.pairing.as_ref().map(|p| BlePairing {
                phase: p.phase,
                address: p.address.clone(),
                error: p.error,
                age_ms: p.since.elapsed().as_millis() as u64,
            }),
        }
    }

    /// `POST /api/ble/pair`: starts a pairing on its own thread and answers at once (202), or
    /// refuses. The progress is `RelayState.bluetooth.pairing`.
    pub fn start_pairing(&self, req: &BlePairRequest) -> (u16, BleActionAnswer) {
        let Some(radio) = self.radio.clone() else {
            return refuse(
                422,
                BleRefusal::NotSupported,
                "pair: relay built without Bluetooth",
            );
        };
        let address = match req
            .address
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .or(self.address.as_deref())
        {
            None => return refuse(409, BleRefusal::NoAddress, "pair: no camera address"),
            Some(a) if !ble_address_ok(a) => {
                return refuse(400, BleRefusal::BadAddress, "pair: bad address")
            }
            Some(a) => a.to_ascii_uppercase(),
        };
        let reserved = self.reserve("pair: relay off or another action runs", |g| {
            g.gen += 1;
            g.pin = None;
            g.pin_taken = false;
            g.cancel = false;
            g.pairing = Some(PairingRec {
                gen: g.gen,
                phase: PairingPhase::Starting,
                address: address.clone(),
                error: None,
                since: Instant::now(),
            });
            g.gen
        });
        let gen = match reserved {
            Ok(gen) => gen,
            Err(answer) => return answer,
        };
        tracing::info!(%address, connect = req.connect, "Bluetooth pairing from the panel: starting");
        let job = PairJob {
            connect: req.connect.then(|| ConnectAfter {
                env_file: self.env_file.clone(),
                restart: self.restart.clone(),
                running: (self.transport, self.address.clone()),
            }),
            shared: self.shared.clone(),
            gen,
            address,
            radio,
            root: self.root.clone(),
            link: if self.transport == RelayTransport::Ble {
                self.link()
            } else {
                None
            },
            timing: self.timing,
        };
        let spawned = std::thread::Builder::new()
            .name("ble-pair".into())
            .spawn(move || job.run());
        if let Err(e) = spawned {
            tracing::error!(error = %e, "cannot start the pairing thread");
            let mut g = self.shared.lock();
            g.busy = false;
            if let Some(p) = g.pairing.as_mut() {
                p.phase = PairingPhase::Failed;
                p.error = Some(PairingError::Other);
            }
            return refuse(500, BleRefusal::Other, "pair: no thread");
        }
        (202, BleActionAnswer::ok())
    }

    /// `POST /api/ble/pin`: hands the PIN to the pairing that waits for it.
    pub fn pin(&self, req: &BlePinRequest) -> (u16, BleActionAnswer) {
        let Some(pin) = parse_pin(&req.pin) else {
            return refuse(400, BleRefusal::BadPin, "pin: not 6 digits");
        };
        let mut g = self.shared.lock();
        let waiting = g
            .pairing
            .as_ref()
            .is_some_and(|p| p.phase == PairingPhase::WaitingForPin);
        // One PIN per wait (shading#45, live 16.12.2026: two posts 1.7 s apart for one code, the
        // second replaced the first and the camera refused): a PIN already queued for this wait
        // stays, a second one is refused, and so is one after the wait took its PIN.
        let why = if g.pin.is_some() {
            Some("pin: a PIN is already queued for this wait (the first one stays)")
        } else if g.pin_taken {
            Some("pin: this wait already took a PIN (the pairing checks it)")
        } else if !waiting || g.cancel {
            // A canceled pairing keeps `waiting-for-pin` until its job ends it: a PIN then is
            // refused, never accepted and dropped.
            Some("pin: no pairing waits for one")
        } else {
            None
        };
        if let Some(why) = why {
            drop(g);
            return refuse(409, BleRefusal::NotWaitingForPin, why);
        }
        g.pin = Some(pin);
        drop(g);
        self.shared.cv.notify_all();
        tracing::info!("PIN from the panel handed to the pairing");
        (202, BleActionAnswer::ok())
    }

    /// `POST /api/ble/cancel`: ends the running pairing (the PIN wait returns at once, the radio
    /// glue stops looking for the camera and cancels BlueZ's pairing), so its rw window closes
    /// now, not after the 120 s wait. During `checking` the code is already with the camera: a
    /// bond may still be stored, but the relay does not switch to it. Nothing running = a plain ok.
    pub fn cancel(&self) -> (u16, BleActionAnswer) {
        let mut g = self.shared.lock();
        let running = g.pairing.as_ref().is_some_and(|p| {
            matches!(
                p.phase,
                PairingPhase::Starting | PairingPhase::WaitingForPin | PairingPhase::Checking
            )
        });
        if running {
            g.cancel = true;
            drop(g);
            self.shared.cv.notify_all();
            tracing::info!("Bluetooth pairing canceled from the panel");
        } else {
            drop(g);
            tracing::info!("cancel from the panel: no pairing to cancel");
        }
        (200, BleActionAnswer::ok())
    }

    /// `POST /api/ble/scan`: the Blackmagic cameras in range (blocking, the scan's seconds: run
    /// it in `spawn_blocking`), the one the relay runs first, each with its custom name.
    pub fn scan(&self) -> (u16, BleActionAnswer) {
        let Some(radio) = self.radio.clone() else {
            return refuse(422, BleRefusal::NotSupported, "scan: no Bluetooth");
        };
        if let Err(answer) = self.reserve("scan: relay off or another action runs", |_| ()) {
            return answer;
        }
        let busy = BusyGuard::new(&self.shared, "scan");
        let started = Instant::now();
        let found = radio.scan(self.timing.scan_secs);
        drop(busy);
        let found = match found {
            Ok(f) => f,
            Err(e) => {
                tracing::error!(error = %e, "Bluetooth scan from the panel failed");
                return (500, BleActionAnswer::refused(BleRefusal::ScanFailed));
            }
        };
        if let Some(name) = self
            .address
            .as_deref()
            .and_then(|a| found.iter().find(|c| c.address.eq_ignore_ascii_case(a)))
            .map(|c| c.name.trim().to_string())
            .filter(|n| !n.is_empty())
        {
            *self.advertised.lock().unwrap_or_else(|p| p.into_inner()) = Some(name);
        }
        let cameras = decorate_scan(
            found,
            self.transport,
            self.address.as_deref(),
            &self.names(),
        );
        tracing::info!(
            ms = started.elapsed().as_millis() as u64,
            cameras = ?cameras.iter().map(|c| (&c.address, &c.name, c.rssi, c.paired, c.in_use)).collect::<Vec<_>>(),
            "Bluetooth scan from the panel done"
        );
        (
            200,
            BleActionAnswer {
                ok: true,
                cameras,
                ..Default::default()
            },
        )
    }

    /// `PUT /api/ble/name`: the operator's own name for a camera (empty = remove), written to the
    /// names file in a rw window of the root, so it survives a reboot.
    pub fn set_name(&self, req: &BleNameRequest) -> (u16, BleActionAnswer) {
        let address = req.address.trim();
        if !ble_address_ok(address) {
            return refuse(400, BleRefusal::BadAddress, "name: bad address");
        }
        let address = address.to_ascii_uppercase();
        let Some(name) = clean_name(&req.name) else {
            return refuse(
                400,
                BleRefusal::BadName,
                "name: too long or control characters",
            );
        };
        {
            let mut g = self.shared.lock();
            if g.busy {
                drop(g);
                return refuse(409, BleRefusal::Busy, "name: another action runs");
            }
            g.busy = true;
        }
        let busy = BusyGuard::new(&self.shared, "camera name");
        let old = self.names().clone();
        let new = names::with_name(&old, &address, &name);
        let path = self.names_file.clone();
        let (written, window) =
            with_rw_root(&*self.root, "camera name", self.timing.ro_retry, || {
                write_atomic(&path, &names::render(&new))
            });
        drop(busy);
        let before = old.get(&address).cloned();
        match (written, window) {
            (Some(Ok(())), w) => {
                *self.names() = new;
                tracing::info!(
                    %address,
                    before = ?before,
                    after = ?Some(&name).filter(|n| !n.is_empty()),
                    file = %path.display(),
                    "camera name changed from the panel"
                );
                match w {
                    Ok(()) => (200, BleActionAnswer::ok()),
                    Err(e) => {
                        tracing::error!(error = %e, "camera name written, root left rw");
                        (
                            200,
                            BleActionAnswer {
                                ok: true,
                                refusal: Some(BleRefusal::RootLeftRw),
                                ..Default::default()
                            },
                        )
                    }
                }
            }
            (Some(Err(e)), _) => {
                tracing::error!(error = %e, file = %path.display(), "camera name not written");
                (500, BleActionAnswer::refused(BleRefusal::NamesNotWritten))
            }
            (None, w) => {
                tracing::error!(window = ?w, "camera name: the root could not be made writable");
                (500, BleActionAnswer::refused(BleRefusal::RootNotWritable))
            }
        }
    }

    /// `PUT /api/transport`. Blocking (a scan, the rw window): run it in `spawn_blocking`. On a
    /// change the restart hook runs after the answer is built (it exits a moment later).
    pub fn switch_transport(&self, req: &TransportRequest) -> (u16, BleActionAnswer) {
        if let Err(answer) = self.reserve("transport: relay off or another action runs", |_| ()) {
            return answer;
        }
        // A panic in the scan or the env write must not leave the relay busy for good (`with_rw_root`
        // already closed its window before the panic left it).
        let busy = BusyGuard::new(&self.shared, "transport switch");
        let answer = self.switch_inner(req);
        if answer.1.restarting {
            // Stays busy: the process exits a moment later, and a pairing started in that gap
            // would be killed inside its rw window.
            busy.keep();
            (self.restart)();
        }
        answer
    }

    fn switch_inner(&self, req: &TransportRequest) -> (u16, BleActionAnswer) {
        let (transport, address) = match req.transport {
            RelayTransport::Rest => (RelayTransport::Rest, None),
            RelayTransport::Ble => {
                let Some(radio) = self.radio.clone() else {
                    return refuse(422, BleRefusal::NotSupported, "transport: no Bluetooth");
                };
                match req
                    .ble_address
                    .as_deref()
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                {
                    Some(a) if !ble_address_ok(a) => {
                        return refuse(400, BleRefusal::BadAddress, "transport: bad address")
                    }
                    Some(a) => (RelayTransport::Ble, Some(a.to_ascii_uppercase())),
                    None => match self.scan_one(&*radio) {
                        Ok(a) => (RelayTransport::Ble, Some(a)),
                        Err(answer) => return answer,
                    },
                }
            }
            RelayTransport::Unknown => {
                return refuse(400, BleRefusal::Other, "transport: unknown transport")
            }
        };
        if transport == self.transport && (address.is_none() || address == self.address) {
            tracing::info!(?transport, ?address, "transport switch: already running it");
            return (200, BleActionAnswer::ok());
        }
        self.write_transport(transport, address.as_deref())
    }

    fn scan_one(&self, radio: &dyn BleRadio) -> Result<String, (u16, BleActionAnswer)> {
        tracing::info!(
            secs = self.timing.scan_secs,
            "transport switch: scanning for Blackmagic cameras"
        );
        let found = radio.scan(self.timing.scan_secs).map_err(|e| {
            tracing::error!(error = %e, "Bluetooth scan failed");
            (500, BleActionAnswer::refused(BleRefusal::ScanFailed))
        })?;
        tracing::info!(cameras = ?found, "Bluetooth scan done");
        match found.as_slice() {
            [one] => Ok(one.address.to_ascii_uppercase()),
            [] => Err((200, BleActionAnswer::refused(BleRefusal::NoCameraFound))),
            _ => Err((
                200,
                BleActionAnswer {
                    ok: false,
                    refusal: Some(BleRefusal::SeveralCameras),
                    cameras: found,
                    restarting: false,
                },
            )),
        }
    }

    fn write_transport(
        &self,
        transport: RelayTransport,
        address: Option<&str>,
    ) -> (u16, BleActionAnswer) {
        let path = self.env_file.clone();
        let (written, window) = with_rw_root(
            &*self.root,
            "transport switch",
            self.timing.ro_retry,
            || write_env(&path, transport, address),
        );
        match (written, window) {
            (None, Err(e)) => {
                tracing::error!(error = %e, "transport switch: nothing written");
                (500, BleActionAnswer::refused(BleRefusal::RootNotWritable))
            }
            (Some(Err(e)), w) => {
                tracing::error!(error = %e, window = ?w, "transport switch: relay.env not written");
                let refusal = if matches!(w, Err(WindowError::LeftRw(_))) {
                    BleRefusal::RootLeftRw
                } else {
                    BleRefusal::Other
                };
                (500, BleActionAnswer::refused(refusal))
            }
            (Some(Ok(())), Err(e)) => {
                // Written, so the relay restarts into it; the operator must still know.
                tracing::error!(error = %e, "transport switch written, root left rw");
                (
                    200,
                    BleActionAnswer {
                        ok: true,
                        refusal: Some(BleRefusal::RootLeftRw),
                        cameras: Vec::new(),
                        restarting: true,
                    },
                )
            }
            (_, Ok(())) => {
                tracing::warn!(
                    from = ?self.transport,
                    to = ?transport,
                    ?address,
                    "transport switch from the panel: restarting the relay"
                );
                (
                    200,
                    BleActionAnswer {
                        ok: true,
                        restarting: true,
                        ..Default::default()
                    },
                )
            }
        }
    }
}

/// Writes `BKSHADING_TRANSPORT` (+ the address) into relay.env (the root must be writable).
fn write_env(
    path: &std::path::Path,
    transport: RelayTransport,
    address: Option<&str>,
) -> std::io::Result<()> {
    let old = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let new = env_with_transport(&old, transport.env_word(), address);
    write_atomic(path, &new)?;
    tracing::info!(
        file = %path.display(),
        old_transport = ?env_value(&old, "BKSHADING_TRANSPORT"),
        old_address = ?env_value(&old, "BKSHADING_BLE_ADDRESS"),
        new_transport = transport.env_word(),
        new_address = ?address,
        "relay.env updated"
    );
    Ok(())
}

fn refuse(status: u16, refusal: BleRefusal, why: &str) -> (u16, BleActionAnswer) {
    tracing::warn!(status, ?refusal, why, "Bluetooth action refused");
    (status, BleActionAnswer::refused(refusal))
}

#[cfg(test)]
#[path = "admin/pin_tests.rs"]
mod pin_tests;
