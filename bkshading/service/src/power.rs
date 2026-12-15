//! The service's on/off and its status for dcontroller (rig-service contract v2, shading#54):
//! `GET /api/status`, `PUT /api/state`.
//!
//! Off = nothing sent to the rig and no device held: the pump and `GET /api/cameras` poll no relay
//! ([`crate::aggregator::Aggregator::snapshot_timed`]), the tally task polls nothing, every NDI
//! preview receiver disconnects ([`crate::preview::store::PreviewStore::set_suspended`]), and the
//! panel's writes and Bluetooth actions are refused before they reach a relay. The API and the
//! panel stay up and say off.
//!
//! Persistence (the decision on shading#54): [`DEFAULT_STATE_FILE`] next to `--config`, the same
//! rule as the panel layout (`--state-file` overrides). A service started without either has no
//! place for the state and is not switchable (an off would not survive a restart).

use std::path::{Path, PathBuf};

use bkshading_proto::rig::{
    health_of, initial_state, resolve_machine, state_file_text, Change, ChangeError, Machine,
    PowerState, PowerSwitch, RigStatus, CONTRACT_VERSION, MACHINE_FILE,
};
use serde::Deserialize;

use crate::layout::atomic_write;

/// The state file's name, next to the config file.
pub const DEFAULT_STATE_FILE: &str = "bkshading-state.json";

/// The service's app name in its status.
pub const APP: &str = "bkshading";

/// Where the state file goes: `explicit` when given, else [`DEFAULT_STATE_FILE`] in the config
/// file's directory, else `None` (not switchable).
pub fn state_path(explicit: Option<&Path>, config: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let config = config?;
    let dir = config.parent().unwrap_or_else(|| Path::new(""));
    Some(dir.join(DEFAULT_STATE_FILE))
}

/// The optional `[machine]` table (shading#54): the machine's rig name and its IPv4 addresses
/// on the rig networks, used when `/etc/mediabox/machine.json` does not name the machine.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConfig {
    pub name: String,
    #[serde(default)]
    pub addresses: Vec<String>,
}

impl MachineConfig {
    pub fn machine(&self) -> Result<Machine, String> {
        bkshading_proto::rig::machine(&self.name, &self.addresses)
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

/// The service's on/off.
pub struct ServicePower {
    switch: PowerSwitch,
    path: Option<PathBuf>,
    problem: Option<String>,
}

impl Default for ServicePower {
    fn default() -> Self {
        Self::open(None)
    }
}

impl ServicePower {
    /// The state from `path` (missing = on, unusable = on with a problem); `None` = no place to
    /// keep it: always on, not switchable.
    pub fn open(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return ServicePower {
                switch: PowerSwitch::new(
                    PowerState::On,
                    Some("the service runs without --config or --state-file: an off would not survive a restart".into()),
                ),
                path: None,
                problem: None,
            };
        };
        let (state, problem) = initial_state(&path.display().to_string(), read_optional(&path));
        if let Some(p) = &problem {
            tracing::warn!("{p}");
        }
        tracing::info!(state = state.as_str(), file = %path.display(), "service on/off at start");
        ServicePower {
            switch: PowerSwitch::new(state, None),
            path: Some(path),
            problem,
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

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// `PUT /api/state`: the file is written first (a failed write changes nothing), then `apply`
    /// does what the new state means. Blocking (a file write): run it off the runtime.
    pub fn change(
        &self,
        want: PowerState,
        apply: impl FnOnce(PowerState),
    ) -> Result<Change, ChangeError> {
        self.switch.change(
            want,
            |_| Ok(()),
            |s| {
                let path = self.path.as_ref().ok_or("no state file")?;
                atomic_write(path, &state_file_text(s))
                    .map_err(|e| format!("{}: {e}", path.display()))
            },
            apply,
        )
    }

    /// `GET /api/status`: the machine file is read at every call (mediabox may write it after the
    /// service started).
    pub fn status(
        &self,
        version: &str,
        run_id: &str,
        machine_file: &Path,
        machine_config: Option<&MachineConfig>,
    ) -> RigStatus {
        let path = machine_file.display().to_string();
        let file = read_optional(machine_file)
            .map(|o| o.map(|b| String::from_utf8_lossy(&b).into_owned()));
        let (machine, mut problems) = resolve_machine(
            (&path, file),
            machine_config.map(MachineConfig::machine),
            "the service config's [machine]",
        );
        problems.extend(self.problem.clone());
        RigStatus {
            app: APP.into(),
            version: version.into(),
            run_id: run_id.into(),
            contract: CONTRACT_VERSION,
            health: health_of(&problems),
            problems,
            machine,
            state: self.state(),
            switchable: self.switchable(),
        }
    }
}

/// The default machine file, `serde`'s default for [`crate::config::ServiceConfig::machine_file`].
pub fn default_machine_file() -> PathBuf {
    PathBuf::from(MACHINE_FILE)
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
