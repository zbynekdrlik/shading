//! The service's on/off and its status for dcontroller (rig-service contract v2, shading#54):
//! `GET /api/status`, `PUT /api/state`.
//!
//! Off = nothing sent to the rig and no device held: the pump and `GET /api/cameras` poll no relay
//! ([`crate::aggregator::Aggregator::snapshot_timed`]), the tally task polls nothing, every NDI
//! preview receiver disconnects ([`crate::preview::store::PreviewStore::set_suspended`]), and the
//! panel's writes and Bluetooth actions are refused before they reach a relay. The API and the
//! panel stay up and say off.
//!
//! Persistence (the decision on shading#54): [`DEFAULT_STATE_FILE`] next to `--layout-file`, else
//! next to `--config` (`--state-file` overrides). A strih unit runs as a non-root user with a
//! root-owned config and its layout in the StateDirectory, so the layout's directory is the one it
//! can write (live strih-pp 15.12.2026). A service started without any of the three has no place
//! for the state and is not switchable (an off would not survive a restart).

use std::path::{Path, PathBuf};

use bkshading_proto::rig::{
    health_of, initial_state, resolve_machine, state_file_text, Change, ChangeError, Machine,
    PowerState, PowerSwitch, RigStatus, CONTRACT_VERSION, MACHINE_FILE,
};
use serde::Deserialize;
use tokio::sync::watch;

use crate::layout::atomic_write;

/// The state file's name, next to the config file.
pub const DEFAULT_STATE_FILE: &str = "bkshading-state.json";

/// The service's app name in its status.
pub const APP: &str = "bkshading";

/// Where the state file goes: `explicit` when given, else [`DEFAULT_STATE_FILE`] in the layout
/// file's directory, else in the config file's, else `None` (not switchable).
pub fn state_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
) -> Option<PathBuf> {
    service_file_path(explicit, layout_file, config, DEFAULT_STATE_FILE)
}

/// Where one of the service's own writable files goes: `explicit` when given, else `name` in the
/// layout file's directory, else in the config file's, else `None`. The state file (shading#54)
/// and the usage log (shading#43) follow it.
pub fn service_file_path(
    explicit: Option<&Path>,
    layout_file: Option<&Path>,
    config: Option<&Path>,
    name: &str,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    // The service's own writable files live together: a strih unit runs as a non-root user with
    // a root-owned config and `--layout-file` in its StateDirectory (live strih-pp 15.12.2026).
    let beside = layout_file.or(config)?;
    let dir = beside.parent().unwrap_or_else(|| Path::new(""));
    Some(dir.join(name))
}

/// The optional `[machine]` table (shading#54): the machine's rig name and its IPv4 addresses
/// on the rig networks, used when `/etc/mediabox/machine.json` does not name the machine.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineConfig {
    pub name: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    /// mediabox's machine.json carries the venue too; accepted so a table copied from it loads
    /// (a typo in any other key still refuses the config at load). Not reported.
    #[serde(default)]
    pub venue: Option<String>,
}

impl MachineConfig {
    pub fn machine(&self) -> Result<Machine, String> {
        bkshading_proto::rig::machine(&self.name, &self.addresses)
    }
}

/// The service's on/off.
pub struct ServicePower {
    switch: PowerSwitch,
    path: Option<PathBuf>,
    problem: Option<String>,
    /// The state for who waits for a change of it.
    on: watch::Sender<bool>,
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
                on: watch::channel(true).0,
            };
        };
        let (state, problem) = initial_state(
            &path.display().to_string(),
            bkshading_proto::rig::read_optional(&path),
        );
        if let Some(p) = &problem {
            tracing::warn!("{p}");
        }
        tracing::info!(state = state.as_str(), file = %path.display(), "service on/off at start");
        ServicePower {
            switch: PowerSwitch::new(state, None),
            path: Some(path),
            problem,
            on: watch::channel(state == PowerState::On).0,
        }
    }

    /// The preview receivers follow the state (shading#54): an off service holds none. Called at
    /// boot (a service that starts off never connects one) and by every change.
    pub fn apply_to_previews(&self, previews: &crate::preview::store::PreviewStore) {
        previews.set_suspended(!self.is_on());
    }

    pub fn is_on(&self) -> bool {
        self.switch.is_on()
    }

    /// Whether it is on, to wait for a change of it.
    pub fn watch(&self) -> watch::Receiver<bool> {
        self.on.subscribe()
    }

    /// [`PowerSwitch::flips`]: changes since the start.
    pub fn flips(&self) -> u64 {
        self.switch.flips()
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
            |state| {
                self.on.send_replace(state == PowerState::On);
                apply(state);
            },
        )
    }

    /// `GET /api/status`: the machine file is read at every call (mediabox may write it after the
    /// service started). `config_problems` are the config's own (shading#47: an unarmed shutter
    /// check), listed after the machine and state-file problems.
    pub fn status(
        &self,
        version: &str,
        run_id: &str,
        machine_file: &Path,
        machine_config: Option<&MachineConfig>,
        config_problems: &[String],
    ) -> RigStatus {
        let path = machine_file.display().to_string();
        let file = bkshading_proto::rig::read_optional(machine_file)
            .map(|o| o.map(|b| String::from_utf8_lossy(&b).into_owned()));
        let (machine, mut problems) = resolve_machine(
            (&path, file),
            machine_config.map(MachineConfig::machine),
            "the service config's [machine]",
        );
        problems.extend(self.problem.clone());
        problems.extend(config_problems.iter().cloned());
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
            panels: None,
            cameras: None,
        }
    }
}

/// The default machine file, `serde`'s default for [`crate::config::ServiceConfig::machine_file`].
pub fn default_machine_file() -> PathBuf {
    PathBuf::from(MACHINE_FILE)
}
