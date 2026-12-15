//! The relay's on/off and its status for dcontroller (rig-service contract v2, shading#54):
//! `GET /api/status`, `PUT /api/state`.
//!
//! Off = no camera traffic: the HTTP layer answers `/api/state` without a camera read
//! (`offlineReason: relay-off`), refuses writes and the Bluetooth actions that talk to the camera,
//! the Bluetooth link is paused (released), and the relay stops announcing itself to the shading
//! service. The API stays up and reports `off`.
//!
//! Persistence (the decision on shading#54): the Orange keeps the state in
//! [`RELAY_STATE_FILE`], written inside the same `remount,rw` .. `remount,ro` window the
//! transport switch and the camera names use ([`with_rw_root`]). A missing file = on. A cambox is
//! never switchable: its root and its relay lifecycle are camera-box's (`rig-mode.sh`, and the
//! machine service of camera-box#1602), and an off that a reboot forgets would break §3.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bkshading_proto::rig::{
    health_of, initial_state, resolve_machine, state_file_text, Change, ChangeError, Machine,
    PowerState, PowerSwitch, RigStatus, CONTRACT_VERSION, MACHINE_FILE,
};

use crate::admin::rootfs::{with_rw_root, write_atomic, RootFs, WindowError};
use crate::admin::LinkPause;

/// Where the Orange keeps its on/off (shading#54). Absent = on. A provisioning check must leave
/// it alone (like `ble-names.json`).
pub const RELAY_STATE_FILE: &str = "/etc/bkshading/relay-state.json";

/// The relay's app name in its status.
pub const APP: &str = "bkshading-relay";

/// Why a cambox relay is never switchable (the status and a refused `PUT /api/state` say it).
pub const CAMBOX_NOT_SWITCHABLE: &str = "a cambox relay: its read-only root and its lifecycle belong to camera-box (rig-mode, the box's machine service)";

/// Where a switchable relay persists its state: the file and the root it lives on.
pub struct StateStore {
    pub path: PathBuf,
    pub root: Arc<dyn RootFs>,
    pub ro_retry: Duration,
}

impl StateStore {
    /// Writes `state` inside a rw window. The window's own failure to make the root writable
    /// changes nothing (an error); a root that stayed rw after the write keeps the state (the
    /// window logged the ERROR) and is a problem in the status until the relay restarts.
    fn persist(&self, state: PowerState) -> Result<Option<String>, String> {
        let text = state_file_text(state);
        let (written, window) =
            with_rw_root(self.root.as_ref(), "relay on/off", self.ro_retry, || {
                write_atomic(&self.path, &text)
            });
        match (written, window) {
            (None, Err(e)) => Err(e.to_string()),
            (Some(Err(e)), _) => Err(format!("{}: {e}", self.path.display())),
            (Some(Ok(())), Err(WindowError::LeftRw(e))) => Ok(Some(format!(
                "the root stayed writable after saving the on/off: {e}"
            ))),
            (Some(Ok(())), _) => Ok(None),
            (None, Ok(())) => Err("the state was not written".into()),
        }
    }
}

/// Reads an optional file: `Ok(None)` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// The relay's on/off.
pub struct RelayPower {
    switch: PowerSwitch,
    store: Option<StateStore>,
    problems: Mutex<Vec<String>>,
    link: Mutex<Option<Arc<dyn LinkPause>>>,
}

impl RelayPower {
    /// Never switchable, always on: a cambox, or a router without a state store (tests of the
    /// older routes).
    pub fn fixed(reason: &str) -> Self {
        RelayPower {
            switch: PowerSwitch::new(PowerState::On, Some(reason.to_string())),
            store: None,
            problems: Mutex::new(Vec::new()),
            link: Mutex::new(None),
        }
    }

    /// A switchable relay whose state lives in `store`: started in the state the file says
    /// (missing = on; unusable = on, with a problem in the status).
    pub fn open(store: StateStore) -> Self {
        let (state, problem) = initial_state(
            &store.path.display().to_string(),
            read_optional(&store.path),
        );
        if let Some(p) = &problem {
            tracing::warn!("{p}");
        }
        tracing::info!(state = state.as_str(), file = %store.path.display(), "relay on/off at start");
        RelayPower {
            switch: PowerSwitch::new(state, None),
            store: Some(store),
            problems: Mutex::new(problem.into_iter().collect()),
            link: Mutex::new(None),
        }
    }

    pub fn is_on(&self) -> bool {
        self.switch.is_on()
    }

    pub fn state(&self) -> PowerState {
        self.switch.state()
    }

    pub fn switchable(&self) -> bool {
        self.switch.switchable()
    }

    /// The relay's own Bluetooth link: paused at once when the relay is off (it then never
    /// connects), resumed by an `on`.
    pub fn set_link(&self, link: Arc<dyn LinkPause>) {
        if !self.is_on() {
            link.pause();
        }
        *self.link.lock().unwrap_or_else(|p| p.into_inner()) = Some(link);
    }

    /// The problems the status reports beyond the machine (a state file it could not use).
    pub fn problems(&self) -> Vec<String> {
        self.problems
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// `PUT /api/state`: `check` may refuse (a Bluetooth action runs), the state is written first,
    /// then the link is paused / resumed. Blocking (the rw window): run it off the runtime.
    pub fn change(
        &self,
        want: PowerState,
        check: impl FnOnce(PowerState) -> Result<(), String>,
    ) -> Result<Change, ChangeError> {
        let mut left_rw = None;
        let out = self.switch.change(
            want,
            check,
            |s| {
                let store = self
                    .store
                    .as_ref()
                    .ok_or_else(|| "no state store".to_string())?;
                left_rw = store.persist(s)?;
                Ok(())
            },
            |s| {
                if let Some(link) = self.link.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                    match s {
                        PowerState::Off => link.pause(),
                        PowerState::On => link.resume(),
                    }
                }
            },
        );
        if let Some(p) = left_rw {
            self.problems
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(p);
        }
        out
    }
}

/// The link the Bluetooth admin pauses and resumes around a pairing: a resume while the relay is
/// off leaves the link paused (shading#54), so a pairing that ends never reconnects an off relay.
pub struct GatedLink {
    pub inner: Arc<dyn LinkPause>,
    pub power: Arc<RelayPower>,
}

impl LinkPause for GatedLink {
    fn pause(&self) {
        self.inner.pause();
    }

    fn resume(&self) {
        if self.power.is_on() {
            self.inner.resume();
        }
    }
}

/// What the status reports about the relay itself: its version, its run and where its machine
/// comes from.
pub struct RigInfo {
    pub version: String,
    pub run_id: String,
    pub machine_file: PathBuf,
    /// The machine named by relay.env (`BKSHADING_MACHINE_NAME` + `BKSHADING_MACHINE_ADDRESSES`);
    /// `None` = it names none.
    pub machine_config: Option<Result<Machine, String>>,
}

impl RigInfo {
    /// The machine file at its standard place, no machine in relay.env.
    pub fn new(version: impl Into<String>) -> Self {
        RigInfo {
            version: version.into(),
            run_id: process_run_id(),
            machine_file: PathBuf::from(MACHINE_FILE),
            machine_config: None,
        }
    }

    /// The status now: the machine file is read at every call (mediabox may write it after the
    /// relay started).
    pub fn status(&self, power: &RelayPower) -> RigStatus {
        let path = self.machine_file.display().to_string();
        let file = read_optional(&self.machine_file)
            .map(|o| o.map(|b| String::from_utf8_lossy(&b).into_owned()));
        let (machine, mut problems) =
            resolve_machine((&path, file), self.machine_config.clone(), "relay.env");
        problems.extend(power.problems());
        RigStatus {
            app: APP.into(),
            version: self.version.clone(),
            run_id: self.run_id.clone(),
            contract: CONTRACT_VERSION,
            health: health_of(&problems),
            problems,
            machine,
            state: power.state(),
            switchable: power.switchable(),
        }
    }
}

/// This process's run id (its start time and pid), the same for every call.
pub fn process_run_id() -> String {
    static RUN_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUN_ID
        .get_or_init(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            bkshading_proto::rig::run_id(ms, std::process::id())
        })
        .clone()
}

/// The machine relay.env names: `BKSHADING_MACHINE_NAME` and the comma-separated
/// `BKSHADING_MACHINE_ADDRESSES`. No name = none. Pure.
pub fn machine_from_env(
    name: Option<&str>,
    addresses: Option<&str>,
) -> Option<Result<Machine, String>> {
    let name = name.map(str::trim).filter(|n| !n.is_empty())?;
    let addresses: Vec<String> = addresses
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .collect();
    Some(bkshading_proto::rig::machine(name, &addresses))
}
