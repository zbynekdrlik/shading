//! The fakes of the Bluetooth admin tests (shading#45): the root (a fake mount table), the BlueZ
//! radio (a fake camera that shows a PIN), the relay's own link and a rig around a real
//! `BleAdmin` with relay.env + the names file in a temp dir. Shared by `ble_admin_45.rs` and
//! `ble_connection_45.rs`.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bkshading_proto::bluetooth::{
    BleCamera, BlePinRequest, BleRefusal, PairingError, PairingPhase, RelayTransport,
};
use bkshading_relay::admin::rootfs::{RootFs, RootMode};
use bkshading_relay::admin::{AdminTiming, BleAdmin, BleRadio, LinkPause, PairFailure, PinGate};

pub const CAM: &str = "B4:E3:F9:4B:12:08";
pub const PIN: u32 = 123_456;

/// A mount table: the root's mode, what remount does, every call recorded.
#[derive(Default)]
pub struct FakeRoot {
    pub mode: Mutex<Option<RootMode>>,
    /// remount,rw fails.
    pub rw_fails: bool,
    /// How many remount,ro calls fail (busy) before one works; `u32::MAX` = never.
    pub ro_fails: AtomicU32,
    /// remount,rw panics (a bug inside an action's window).
    pub rw_panics: bool,
    pub calls: Mutex<Vec<String>>,
}

impl FakeRoot {
    pub fn ro() -> Arc<Self> {
        Arc::new(FakeRoot {
            mode: Mutex::new(Some(RootMode::Ro)),
            ..Default::default()
        })
    }
    pub fn now(&self) -> Option<RootMode> {
        *self.mode.lock().unwrap()
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl RootFs for FakeRoot {
    fn mode(&self) -> Result<RootMode, String> {
        self.now().ok_or_else(|| "unreadable".to_string())
    }
    fn remount(&self, mode: RootMode) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("{mode:?}"));
        if mode == RootMode::Rw && self.rw_panics {
            panic!("remount glue bug (test)");
        }
        match mode {
            RootMode::Rw if self.rw_fails => Err("read-only device".into()),
            RootMode::Ro if self.ro_fails.load(Ordering::SeqCst) > 0 => {
                let left = self.ro_fails.load(Ordering::SeqCst);
                if left != u32::MAX {
                    self.ro_fails.store(left - 1, Ordering::SeqCst);
                }
                Err("mount point is busy".into())
            }
            m => {
                *self.mode.lock().unwrap() = Some(m);
                Ok(())
            }
        }
    }
}

/// The camera: shows its PIN, takes only `PIN`; records the root mode and the link while pairing.
pub struct FakeRadio {
    pub root: Arc<FakeRoot>,
    pub link: Arc<FakeLink>,
    pub seen: bool,
    pub scan: Vec<BleCamera>,
    pub pairs: AtomicUsize,
    /// (root mode, link paused) at the PIN moment.
    pub during: Mutex<Vec<(Option<RootMode>, bool)>>,
    pub bond_on_disk: bool,
    /// The radio glue panics at the PIN moment (a bug in it).
    pub panics: bool,
    /// The scan panics.
    pub scan_panics: bool,
    /// How long BlueZ takes to give up after the PIN wait ran out.
    pub after_timeout: Duration,
    /// How long the camera checks a good PIN (the pairing sits in `checking`).
    pub check_delay: Duration,
    /// The scan fails (BlueZ error).
    pub scan_fails: bool,
    /// How long a scan takes (shading#54: an action in progress).
    pub scan_delay: Duration,
    /// Scans that reached the radio (the admin had set `busy` before).
    pub scans_started: AtomicUsize,
}

impl FakeRadio {
    pub fn new(root: Arc<FakeRoot>, link: Arc<FakeLink>) -> Arc<Self> {
        Arc::new(FakeRadio {
            root,
            link,
            seen: true,
            scan: vec![cam(CAM, "Pocket Cinema Camera 4K")],
            pairs: AtomicUsize::new(0),
            during: Mutex::new(Vec::new()),
            bond_on_disk: true,
            panics: false,
            scan_panics: false,
            after_timeout: Duration::ZERO,
            check_delay: Duration::ZERO,
            scan_fails: false,
            scan_delay: Duration::ZERO,
            scans_started: AtomicUsize::new(0),
        })
    }
}

impl BleRadio for FakeRadio {
    fn pair(&self, address: &str, pin: Arc<PinGate>, timeout: Duration) -> Result<(), PairFailure> {
        self.pairs.fetch_add(1, Ordering::SeqCst);
        assert_eq!(address, CAM);
        if !self.seen {
            return Err(PairFailure::CameraNotFound("not seen".into()));
        }
        self.during
            .lock()
            .unwrap()
            .push((self.root.now(), self.link.paused()));
        if self.panics {
            panic!("radio glue bug (test)");
        }
        match pin.wait(timeout) {
            None => {
                std::thread::sleep(self.after_timeout);
                Err(PairFailure::PinTimeout)
            }
            Some(p) if p != PIN => Err(PairFailure::Rejected("AuthenticationFailed".into())),
            Some(_) if !self.bond_on_disk => Err(PairFailure::BondNotStored("no key".into())),
            Some(_) => {
                std::thread::sleep(self.check_delay);
                Ok(())
            }
        }
    }
    fn scan(&self, _secs: u64) -> Result<Vec<BleCamera>, String> {
        self.scans_started.fetch_add(1, Ordering::SeqCst);
        if self.scan_panics {
            panic!("scan glue bug (test)");
        }
        if self.scan_fails {
            return Err("org.bluez.Error.NotReady".into());
        }
        std::thread::sleep(self.scan_delay);
        Ok(self.scan.clone())
    }
    fn advertised_name(&self, address: &str) -> Option<String> {
        self.scan
            .iter()
            .find(|c| c.address == address)
            .map(|c| c.name.clone())
    }
}

#[derive(Default)]
pub struct FakeLink {
    pub events: Mutex<Vec<&'static str>>,
}

impl FakeLink {
    pub fn paused(&self) -> bool {
        self.events.lock().unwrap().last() == Some(&"pause")
    }
    pub fn events(&self) -> Vec<&'static str> {
        self.events.lock().unwrap().clone()
    }
}

impl LinkPause for FakeLink {
    fn pause(&self) {
        self.events.lock().unwrap().push("pause");
    }
    fn resume(&self) {
        self.events.lock().unwrap().push("resume");
    }
}

pub fn cam(a: &str, n: &str) -> BleCamera {
    BleCamera {
        address: a.into(),
        name: n.into(),
        ..Default::default()
    }
}

pub fn env_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "bkshading-admin-45-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub struct Rig {
    pub admin: Arc<BleAdmin>,
    pub root: Arc<FakeRoot>,
    pub link: Arc<FakeLink>,
    pub radio: Arc<FakeRadio>,
    pub env: PathBuf,
    pub names: PathBuf,
    pub restarts: Arc<AtomicUsize>,
}

pub fn timing() -> AdminTiming {
    AdminTiming {
        pin_timeout: Duration::from_secs(5),
        scan_secs: 0,
        ro_retry: Duration::from_millis(1),
    }
}

pub fn rig_with(
    transport: RelayTransport,
    address: Option<&str>,
    root: Arc<FakeRoot>,
    tweak: impl FnOnce(&mut FakeRadio),
) -> Rig {
    let link = Arc::new(FakeLink::default());
    let mut radio = Arc::try_unwrap(FakeRadio::new(root.clone(), link.clone()))
        .ok()
        .unwrap();
    tweak(&mut radio);
    let radio = Arc::new(radio);
    let dir = env_dir();
    let env = dir.join("relay.env");
    let names = dir.join("ble-names.json");
    let restarts = Arc::new(AtomicUsize::new(0));
    let r = restarts.clone();
    let admin = BleAdmin::new(
        transport,
        address.map(str::to_string),
        Some(radio.clone() as Arc<dyn BleRadio>),
        root.clone(),
    )
    .with_env_file(&env)
    .with_names_file(&names)
    .with_restart(Arc::new(move || {
        r.fetch_add(1, Ordering::SeqCst);
    }))
    .with_timing(timing());
    admin.set_link(link.clone());
    Rig {
        admin: Arc::new(admin),
        root,
        link,
        radio,
        env,
        names,
        restarts,
    }
}

pub fn rig(transport: RelayTransport) -> Rig {
    rig_with(transport, Some(CAM), FakeRoot::ro(), |_| {})
}

pub fn phase(r: &Rig) -> Option<(PairingPhase, Option<PairingError>)> {
    r.admin.view().pairing.map(|p| (p.phase, p.error))
}

pub fn wait_phase(r: &Rig, want: PairingPhase) -> (PairingPhase, Option<PairingError>) {
    let t0 = Instant::now();
    loop {
        if let Some(p) = phase(r).filter(|p| p.0 == want) {
            return p;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "no {want:?}, last {:?}",
            phase(r)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn wait_done(r: &Rig) -> (PairingPhase, Option<PairingError>) {
    let t0 = Instant::now();
    loop {
        if let Some(p) = r.admin.view().pairing.filter(|p| !p.running()) {
            // `busy` drops right after the phase: let the job finish.
            std::thread::sleep(Duration::from_millis(5));
            return (p.phase, p.error);
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", phase(r));
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn pin(r: &Rig, p: &str) -> (u16, Option<BleRefusal>) {
    let (s, a) = r.admin.pin(&BlePinRequest { pin: p.into() });
    (s, a.refusal)
}
