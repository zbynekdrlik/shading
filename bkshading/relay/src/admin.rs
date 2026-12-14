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

pub mod rootfs;

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bkshading_proto::bluetooth::{
    ble_address_ok, parse_pin, BleActionAnswer, BleCamera, BlePairRequest, BlePairing,
    BlePinRequest, BleRefusal, PairingError, PairingPhase, RelayBluetooth, RelayTransport,
    TransportRequest,
};

use rootfs::{
    env_value, env_with_transport, with_rw_root, write_atomic, RootFs, RootMode, WindowError,
};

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
    /// The Blackmagic cameras in range after scanning `secs` seconds.
    fn scan(&self, secs: u64) -> Result<Vec<BleCamera>, String>;
}

/// The relay's own Bluetooth link to the camera (BLE transport only): paused during a pairing,
/// so it neither holds nor retries the connection BlueZ is re-pairing.
pub trait LinkPause: Send + Sync {
    fn pause(&self);
    fn resume(&self);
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
            pin_timeout: Duration::from_secs(120),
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
        })
        .collect()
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
        if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.gen) {
            p.phase = PairingPhase::WaitingForPin;
            p.error = None;
            p.since = Instant::now();
        }
        tracing::info!("the camera shows its Bluetooth PIN: waiting for it from the panel");
        loop {
            if let Some(pin) = g.pin.take() {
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
        }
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
    pub fn set_link(&self, link: Arc<dyn LinkPause>) {
        *self.link.lock().unwrap_or_else(|p| p.into_inner()) = Some(link);
    }

    fn link(&self) -> Option<Arc<dyn LinkPause>> {
        self.link.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// `RelayState.bluetooth`.
    pub fn view(&self) -> RelayBluetooth {
        let g = self.shared.lock();
        RelayBluetooth {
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
        let gen = {
            let mut g = self.shared.lock();
            if g.busy {
                drop(g);
                return refuse(409, BleRefusal::Busy, "pair: another action runs");
            }
            g.busy = true;
            g.gen += 1;
            g.pin = None;
            g.pairing = Some(PairingRec {
                gen: g.gen,
                phase: PairingPhase::Starting,
                address: address.clone(),
                error: None,
                since: Instant::now(),
            });
            g.gen
        };
        tracing::info!(%address, "Bluetooth pairing from the panel: starting");
        let job = PairJob {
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
        if !waiting {
            drop(g);
            return refuse(
                409,
                BleRefusal::NotWaitingForPin,
                "pin: no pairing waits for one",
            );
        }
        g.pin = Some(pin);
        drop(g);
        self.shared.cv.notify_all();
        tracing::info!("PIN from the panel handed to the pairing");
        (202, BleActionAnswer::ok())
    }

    /// `PUT /api/transport`. Blocking (a scan, the rw window): run it in `spawn_blocking`. On a
    /// change the restart hook runs after the answer is built (it exits a moment later).
    pub fn switch_transport(&self, req: &TransportRequest) -> (u16, BleActionAnswer) {
        {
            let mut g = self.shared.lock();
            if g.busy {
                drop(g);
                return refuse(409, BleRefusal::Busy, "transport: another action runs");
            }
            g.busy = true;
        }
        // A panic in the scan or the env write must not leave the relay busy for good (`with_rw_root`
        // already closed its window before the panic left it).
        let answer =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.switch_inner(req)))
            {
                Ok(a) => a,
                Err(p) => {
                    tracing::error!("the transport switch panicked: the relay takes actions again");
                    self.shared.lock().busy = false;
                    std::panic::resume_unwind(p);
                }
            };
        if answer.1.restarting {
            // Stays busy: the process exits a moment later, and a pairing started in that gap
            // would be killed inside its rw window.
            (self.restart)();
        } else {
            self.shared.lock().busy = false;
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
            (422, BleActionAnswer::refused(BleRefusal::NotSupported))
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
            || -> std::io::Result<()> {
                let old = match std::fs::read_to_string(&path) {
                    Ok(t) => t,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(e),
                };
                let new = env_with_transport(&old, transport.env_word(), address);
                write_atomic(&path, &new)?;
                tracing::info!(
                    file = %path.display(),
                    old_transport = ?env_value(&old, "BKSHADING_TRANSPORT"),
                    old_address = ?env_value(&old, "BKSHADING_BLE_ADDRESS"),
                    new_transport = transport.env_word(),
                    new_address = ?address,
                    "relay.env updated"
                );
                Ok(())
            },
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

fn refuse(status: u16, refusal: BleRefusal, why: &str) -> (u16, BleActionAnswer) {
    tracing::warn!(status, ?refusal, why, "Bluetooth action refused");
    (status, BleActionAnswer::refused(refusal))
}

/// One pairing, run on its own thread.
struct PairJob {
    shared: Arc<Shared>,
    gen: u64,
    address: String,
    radio: Arc<dyn BleRadio>,
    root: Arc<dyn RootFs>,
    link: Option<Arc<dyn LinkPause>>,
    timing: AdminTiming,
}

/// Puts the relay back if a pairing's thread unwinds (a panic in the radio glue): the link
/// resumes, the relay takes actions again and the pairing reads failed. (`with_rw_root` closes the
/// rw window itself before the panic leaves it.)
struct PairGuard<'a> {
    job: &'a PairJob,
    done: bool,
    /// The root's mode before the job (a root it found ro and left rw is named).
    root_before: Option<RootMode>,
}

impl Drop for PairGuard<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        tracing::error!(address = %self.job.address, "the pairing thread panicked: link resumed, pairing failed");
        if let Some(l) = &self.job.link {
            l.resume();
        }
        let left_rw =
            self.root_before == Some(RootMode::Ro) && self.job.root.mode() == Ok(RootMode::Rw);
        let error = if left_rw {
            tracing::error!("THE ROOT IS STILL READ-WRITE after the panicked pairing");
            PairingError::RootLeftRw
        } else {
            PairingError::Other
        };
        let mut g = self.job.shared.lock();
        if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.job.gen) {
            p.phase = PairingPhase::Failed;
            p.error = Some(error);
            p.since = Instant::now();
        }
        g.busy = false;
        g.pin = None;
    }
}

impl PairJob {
    fn run(self) {
        let started = Instant::now();
        let mut guard = PairGuard {
            job: &self,
            done: false,
            root_before: self.root.mode().ok(),
        };
        if let Some(l) = &self.link {
            tracing::info!("pausing the relay's Bluetooth link for the pairing");
            l.pause();
        }
        let gate = Arc::new(PinGate {
            shared: self.shared.clone(),
            gen: self.gen,
        });
        let (paired, window) = with_rw_root(
            &*self.root,
            "Bluetooth pairing",
            self.timing.ro_retry,
            || {
                self.radio
                    .pair(&self.address, gate.clone(), self.timing.pin_timeout)
            },
        );
        if let Some(l) = &self.link {
            tracing::info!("resuming the relay's Bluetooth link");
            l.resume();
        }
        guard.done = true;
        let (phase, error) = match (&paired, &window) {
            (None, _) => (PairingPhase::Failed, Some(PairingError::RootNotWritable)),
            (Some(Err(f)), Err(WindowError::LeftRw(_))) => {
                tracing::error!(error = %f, "pairing failed and the root stayed rw");
                (PairingPhase::Failed, Some(PairingError::RootLeftRw))
            }
            (Some(Err(f)), _) => {
                tracing::warn!(address = %self.address, error = %f, "Bluetooth pairing failed");
                (PairingPhase::Failed, Some(f.wire()))
            }
            (Some(Ok(())), Err(_)) => (PairingPhase::Paired, Some(PairingError::RootLeftRw)),
            (Some(Ok(())), Ok(())) => (PairingPhase::Paired, None),
        };
        tracing::info!(
            address = %self.address,
            ?phase,
            ?error,
            ms = started.elapsed().as_millis() as u64,
            "Bluetooth pairing from the panel finished"
        );
        let mut g = self.shared.lock();
        if let Some(p) = g.pairing.as_mut().filter(|p| p.gen == self.gen) {
            p.phase = phase;
            p.error = error;
            p.since = Instant::now();
        }
        g.busy = false;
        g.pin = None;
    }
}
