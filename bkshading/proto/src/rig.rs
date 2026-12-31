//! The rig-service contract v2 (dcontroller `docs/rig-service-contract.md`, shading#54):
//! `GET /api/status` (§1.1 + §2 + §3) and `PUT /api/state` (§3), shared by the relay and the
//! service so both answer the same shape.
//!
//! Pure except for the atomics of [`PowerSwitch`]: the machine identity and the persisted state
//! come in as text, each crate reads and writes its own files (the relay inside its rw window on
//! a read-only root, the service next to its config).

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The contract version this crate speaks (`contract` in the status).
pub const CONTRACT_VERSION: u32 = 2;

/// The machine identity file mediabox writes on the boxes it sets up (camera-box#1602):
/// `{name, venue, addresses}`, written by root, read by every service on the box.
pub const MACHINE_FILE: &str = "/etc/mediabox/machine.json";

/// The service's own judgement of itself (§1.1). dcontroller never guesses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Ok,
    Warn,
    Bad,
}

/// The service's function, on or off (§3); never its process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerState {
    On,
    Off,
}

impl PowerState {
    pub fn as_str(self) -> &'static str {
        match self {
            PowerState::On => "on",
            PowerState::Off => "off",
        }
    }
}

/// The machine a service runs on (§2): its rig name and its IPv4 addresses on the rig networks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub name: String,
    pub addresses: Vec<String>,
}

/// `GET /api/status` (§1.1, §2, §3). A reader ignores fields it does not know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigStatus {
    pub app: String,
    pub version: String,
    /// Changes at every process start, so a reader sees a restart.
    pub run_id: String,
    pub contract: u32,
    pub health: Health,
    pub problems: Vec<String>,
    /// Left out when the service does not know its machine (never guessed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<Machine>,
    pub state: PowerState,
    /// `false`: this service never takes `PUT /api/state`.
    pub switchable: bool,
    /// The service's NAMED operator panels (shading#68, additive, contract stays 2): `{<name>:
    /// {live}}`. Always present on the service (`{}` when no panel is named), never on the
    /// relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panels: Option<std::collections::BTreeMap<String, crate::presence::NamedPanelStatus>>,
    /// Whether the panel can control each camera (shading#72, additive, contract stays 2):
    /// `{<camera id>: {control, problems}}`, the same word as `CameraView.control` in
    /// `GET /api/cameras`, and why not in one sentence (shading#155).
    /// Always present on the service (`{}` with no listed camera), never on the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cameras: Option<std::collections::BTreeMap<String, crate::control::CameraControl>>,
}

/// The run id of one process start: its start time (Unix ms) and pid, in hex. Pure.
pub fn run_id(start_unix_ms: u128, pid: u32) -> String {
    format!("{start_unix_ms:x}-{pid:x}")
}

/// `ok` with no problem, `warn` with any. A service with a fault that stops it working adds its
/// own `bad`; nothing here does.
pub fn health_of(problems: &[String]) -> Health {
    if problems.is_empty() {
        Health::Ok
    } else {
        Health::Warn
    }
}

/// One address of the machine: a dotted IPv4, neither loopback nor link-local (§2 leaves them
/// out). Pure.
pub fn rig_ipv4(raw: &str) -> Result<Ipv4Addr, String> {
    let ip: Ipv4Addr = raw
        .trim()
        .parse()
        .map_err(|_| format!("{raw:?} is not an IPv4 address"))?;
    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
        return Err(format!(
            "{ip} is loopback, link-local or unspecified, not a rig address"
        ));
    }
    Ok(ip)
}

/// [`rig_ipv4`] as text. Pure.
pub fn rig_address(raw: &str) -> Result<String, String> {
    rig_ipv4(raw).map(|ip| ip.to_string())
}

/// A [`Machine`] from a name and its addresses: the name trimmed and non-empty, every address a
/// [`rig_address`]. Pure.
pub fn machine(name: &str, addresses: &[String]) -> Result<Machine, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("the machine name is empty".into());
    }
    let addresses = addresses
        .iter()
        .map(|a| rig_address(a))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Machine {
        name: name.to_string(),
        addresses,
    })
}

#[derive(Deserialize)]
struct MachineFileDoc {
    name: String,
    #[serde(default)]
    addresses: Vec<String>,
}

/// `/etc/mediabox/machine.json` (`{name, venue, addresses}`; `venue` and unknown keys are not
/// needed here). Pure.
pub fn parse_machine_file(text: &str) -> Result<Machine, String> {
    let doc: MachineFileDoc = serde_json::from_str(text).map_err(|e| e.to_string())?;
    machine(&doc.name, &doc.addresses)
}

/// The machine a service reports, and the problems on the way (§2): the machine file when it is
/// there (`file` = its path and what reading it gave: `Ok(None)` = absent); else the service's
/// own config (`config`: `None` = it names no machine, `Some(Err)` = it names one badly). Neither
/// = no machine and a problem; the name is never derived from the hostname. Pure.
pub fn resolve_machine(
    file: (&str, Result<Option<String>, String>),
    config: Option<Result<Machine, String>>,
    config_where: &str,
) -> (Option<Machine>, Vec<String>) {
    let (path, read) = file;
    let mut problems = Vec::new();
    match read {
        Ok(Some(text)) => match parse_machine_file(&text) {
            Ok(m) => return (Some(m), problems),
            Err(e) => problems.push(format!("machine file {path} is not usable: {e}")),
        },
        Ok(None) => {}
        Err(e) => problems.push(format!("machine file {path} cannot be read: {e}")),
    }
    match config {
        Some(Ok(m)) => (Some(m), problems),
        Some(Err(e)) => {
            problems.push(format!("the machine in {config_where} is not usable: {e}"));
            (None, problems)
        }
        None => {
            if problems.is_empty() {
                problems.push(format!(
                    "this machine is not named: no {path} and no machine in {config_where}"
                ));
            }
            (None, problems)
        }
    }
}

/// The persisted on/off: `{"state": "on"|"off"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateRequest {
    pub state: PowerState,
}

/// The persisted state file's text for `state`. Pure.
pub fn state_file_text(state: PowerState) -> String {
    format!("{{\"state\":\"{}\"}}\n", state.as_str())
}

/// The state a persisted state file (or a `PUT /api/state` body) names. Pure.
pub fn parse_state(text: &[u8]) -> Result<PowerState, String> {
    serde_json::from_slice::<StateRequest>(text)
        .map(|r| r.state)
        .map_err(|e| format!("expected {{\"state\": \"on\"|\"off\"}}: {e}"))
}

/// The state a service starts in from its state file (`Ok(None)` = absent = on), and a problem
/// when the file is there but unusable (then it starts ON, said in the status: a service that
/// silently stays off is worse than one that says why it runs). Pure.
pub fn initial_state(
    path: &str,
    read: Result<Option<Vec<u8>>, String>,
) -> (PowerState, Option<String>) {
    match read {
        Ok(None) => (PowerState::On, None),
        Ok(Some(bytes)) => match parse_state(&bytes) {
            Ok(s) => (s, None),
            Err(e) => (
                PowerState::On,
                Some(format!("state file {path} is not usable ({e}): started on")),
            ),
        },
        Err(e) => (
            PowerState::On,
            Some(format!(
                "state file {path} cannot be read ({e}): started on"
            )),
        ),
    }
}

/// Why a `PUT /api/state` was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeError {
    /// The body is not `{"state": "on"|"off"}`.
    BadRequest(String),
    /// The service never takes the switch (the reason is the status's problem-free word).
    NotSwitchable(String),
    /// The service refuses this change now (e.g. a Bluetooth pairing runs).
    Refused(String),
    /// Another change runs; nothing queues.
    Busy,
    /// The state could not be persisted; nothing changed.
    Persist(String),
}

impl ChangeError {
    /// The HTTP status of the answer: 400 for a refusal, 409 while another change runs, 500 when
    /// the state could not be written.
    pub fn http_status(&self) -> u16 {
        match self {
            ChangeError::BadRequest(_)
            | ChangeError::NotSwitchable(_)
            | ChangeError::Refused(_) => 400,
            ChangeError::Busy => 409,
            ChangeError::Persist(_) => 500,
        }
    }

    /// The `{"error": <text>}` text.
    pub fn text(&self) -> String {
        match self {
            ChangeError::BadRequest(e) => e.clone(),
            ChangeError::NotSwitchable(e) => format!("this service is not switchable: {e}"),
            ChangeError::Refused(e) => e.clone(),
            ChangeError::Busy => "another state change is running".into(),
            ChangeError::Persist(e) => {
                format!("the state could not be saved, nothing changed: {e}")
            }
        }
    }
}

/// A change that was applied (or asked for the state already in force).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub from: PowerState,
    pub to: PowerState,
}

/// A service's on/off (§3): read lock-free by every loop, changed by one caller at a time.
pub struct PowerSwitch {
    on: AtomicBool,
    /// Counts the applied flips: a poller that samples `is_on` sees an off-and-on between two
    /// samples by this changing.
    flips: std::sync::atomic::AtomicU64,
    gate: Mutex<()>,
    /// `Some(reason)` = this service never takes `PUT /api/state`.
    not_switchable: Option<String>,
}

impl PowerSwitch {
    pub fn new(initial: PowerState, not_switchable: Option<String>) -> Self {
        PowerSwitch {
            on: AtomicBool::new(initial == PowerState::On),
            flips: std::sync::atomic::AtomicU64::new(0),
            gate: Mutex::new(()),
            not_switchable,
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// How many changes were applied since the start ([`Self::change`] flips).
    pub fn flips(&self) -> u64 {
        self.flips.load(Ordering::SeqCst)
    }

    pub fn state(&self) -> PowerState {
        if self.is_on() {
            PowerState::On
        } else {
            PowerState::Off
        }
    }

    pub fn switchable(&self) -> bool {
        self.not_switchable.is_none()
    }

    /// Switches to `want`. One change at a time (a second one is [`ChangeError::Busy`]). `check`
    /// may refuse it; then `persist` writes the new state (an error changes nothing), the flag
    /// flips and `apply` does what the new state means (stop or start the work). Asking for the
    /// state already in force writes nothing and applies nothing.
    pub fn change(
        &self,
        want: PowerState,
        check: impl FnOnce(PowerState) -> Result<(), String>,
        persist: impl FnOnce(PowerState) -> Result<(), String>,
        apply: impl FnOnce(PowerState),
    ) -> Result<Change, ChangeError> {
        if let Some(reason) = &self.not_switchable {
            return Err(ChangeError::NotSwitchable(reason.clone()));
        }
        let _gate = match self.gate.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::WouldBlock) => return Err(ChangeError::Busy),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        };
        let from = self.state();
        if from == want {
            return Ok(Change { from, to: want });
        }
        check(want).map_err(ChangeError::Refused)?;
        persist(want).map_err(ChangeError::Persist)?;
        self.on.store(want == PowerState::On, Ordering::SeqCst);
        self.flips.fetch_add(1, Ordering::SeqCst);
        apply(want);
        Ok(Change { from, to: want })
    }

    /// Runs `f` only while on, never across a change: `f` waits for a running change (then sees
    /// its outcome), and a change that starts during `f` is refused [`ChangeError::Busy`]. `None`
    /// = off, `f` not run. Keep `f` short: it only reserves work that a later change's `check`
    /// must see (a Bluetooth action sets the admin's `busy` flag in it, then runs outside). A PUT
    /// landing in those microseconds reads 409 like a running change; the caller retries.
    pub fn while_on<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let _gate = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        self.is_on().then(f)
    }
}

/// Reads an optional file: `Ok(None)` when it does not exist, the error text otherwise.
pub fn read_optional(path: &std::path::Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// This process's run id (its start time and pid, [`run_id`]), the same for every call.
pub fn process_run_id() -> String {
    static RUN_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUN_ID
        .get_or_init(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            run_id(ms, std::process::id())
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_file_names_the_machine_and_drops_nothing_valid_54() {
        let m = parse_machine_file(
            r#"{"name":"strih-snv","venue":"snv","addresses":["10.77.8.10","192.168.50.4"]}"#,
        )
        .unwrap();
        assert_eq!(m.name, "strih-snv");
        assert_eq!(m.addresses, vec!["10.77.8.10", "192.168.50.4"]);
    }

    #[test]
    fn loopback_link_local_and_garbage_are_not_rig_addresses_54() {
        assert!(rig_address("127.0.0.1").is_err());
        assert!(rig_address("169.254.3.4").is_err());
        assert!(rig_address("0.0.0.0").is_err());
        assert!(rig_address("cam2.lan").is_err());
        assert_eq!(rig_address(" 10.77.9.197 ").unwrap(), "10.77.9.197");
        assert!(machine("  ", &[]).is_err());
    }

    #[test]
    fn the_file_wins_over_the_config_and_a_broken_file_falls_back_54() {
        let cfg = || Some(machine("cfg-name", &["10.0.0.2".into()]));
        let (m, p) = resolve_machine(
            (
                "/m.json",
                Ok(Some(r#"{"name":"file-name","addresses":[]}"#.into())),
            ),
            cfg(),
            "the config",
        );
        assert_eq!(m.unwrap().name, "file-name");
        assert!(p.is_empty());

        let (m, p) = resolve_machine(("/m.json", Ok(Some("{".into()))), cfg(), "the config");
        assert_eq!(m.unwrap().name, "cfg-name");
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("/m.json"), "{p:?}");

        let (m, p) = resolve_machine(("/m.json", Ok(None)), cfg(), "the config");
        assert_eq!(m.unwrap().name, "cfg-name");
        assert!(p.is_empty());
    }

    #[test]
    fn no_source_means_no_machine_and_a_warning_54() {
        let (m, p) = resolve_machine(("/m.json", Ok(None)), None, "relay.env");
        assert!(m.is_none());
        assert_eq!(p.len(), 1);
        assert!(
            p[0].contains("/m.json") && p[0].contains("relay.env"),
            "{p:?}"
        );
        assert_eq!(health_of(&p), Health::Warn);
        assert_eq!(health_of(&[]), Health::Ok);

        let (m, p) = resolve_machine(
            ("/m.json", Err("permission denied".into())),
            Some(Err("the machine name is empty".into())),
            "relay.env",
        );
        assert!(m.is_none());
        assert_eq!(p.len(), 2, "{p:?}");
    }

    #[test]
    fn the_status_leaves_out_an_unknown_machine_54() {
        let st = RigStatus {
            app: "bkshading".into(),
            version: "0.2.28".into(),
            run_id: run_id(0x10, 7),
            contract: CONTRACT_VERSION,
            health: Health::Ok,
            problems: vec![],
            machine: None,
            state: PowerState::Off,
            switchable: true,
            panels: None,
            cameras: None,
        };
        let v = serde_json::to_value(&st).unwrap();
        assert!(v.get("machine").is_none(), "{v}");
        assert_eq!(v["state"], "off");
        assert_eq!(v["health"], "ok");
        assert_eq!(v["contract"], 2);
        assert_eq!(v["run_id"], "10-7");
    }

    #[test]
    fn the_state_file_round_trips_and_a_bad_one_starts_on_54() {
        for s in [PowerState::On, PowerState::Off] {
            assert_eq!(parse_state(state_file_text(s).as_bytes()).unwrap(), s);
        }
        assert_eq!(initial_state("/s", Ok(None)), (PowerState::On, None));
        assert_eq!(
            initial_state("/s", Ok(Some(b"{\"state\":\"off\"}".to_vec()))),
            (PowerState::Off, None)
        );
        let (s, p) = initial_state("/s", Ok(Some(b"off".to_vec())));
        assert_eq!(s, PowerState::On);
        assert!(p.unwrap().contains("/s"));
        assert!(parse_state(br#"{"state":"standby"}"#).is_err());
    }

    #[test]
    fn a_change_persists_before_it_applies_and_a_failed_write_changes_nothing_54() {
        let sw = PowerSwitch::new(PowerState::On, None);
        let applied = std::cell::Cell::new(None);
        let err = sw
            .change(
                PowerState::Off,
                |_| Ok(()),
                |_| Err("read-only".into()),
                |s| applied.set(Some(s)),
            )
            .unwrap_err();
        assert_eq!(err.http_status(), 500);
        assert!(sw.is_on());
        assert_eq!(applied.get(), None);

        let c = sw
            .change(
                PowerState::Off,
                |_| Ok(()),
                |_| Ok(()),
                |s| applied.set(Some(s)),
            )
            .unwrap();
        assert_eq!(
            c,
            Change {
                from: PowerState::On,
                to: PowerState::Off
            }
        );
        assert_eq!(sw.state(), PowerState::Off);
        assert_eq!(applied.get(), Some(PowerState::Off));

        // The state already in force: nothing written, nothing applied.
        applied.set(None);
        let c = sw
            .change(
                PowerState::Off,
                |_| Ok(()),
                |_| panic!("no write"),
                |s| applied.set(Some(s)),
            )
            .unwrap();
        assert_eq!(c.from, c.to);
        assert_eq!(applied.get(), None);
    }

    #[test]
    fn refusals_are_400_and_a_concurrent_change_is_409_54() {
        let fixed = PowerSwitch::new(PowerState::On, Some("a cambox".into()));
        let e = fixed
            .change(PowerState::Off, |_| Ok(()), |_| Ok(()), |_| {})
            .unwrap_err();
        assert_eq!(e.http_status(), 400);
        assert!(e.text().contains("a cambox"));
        assert!(!fixed.switchable());

        let sw = PowerSwitch::new(PowerState::On, None);
        let e = sw
            .change(
                PowerState::Off,
                |_| Err("pairing".into()),
                |_| Ok(()),
                |_| {},
            )
            .unwrap_err();
        assert_eq!(e.http_status(), 400);
        assert!(sw.is_on());

        let inner = sw.change(
            PowerState::Off,
            |_| Ok(()),
            |_| {
                let nested = sw.change(PowerState::Off, |_| Ok(()), |_| Ok(()), |_| {});
                assert_eq!(nested.unwrap_err(), ChangeError::Busy);
                assert_eq!(ChangeError::Busy.http_status(), 409);
                Ok(())
            },
            |_| {},
        );
        assert!(inner.is_ok());
        assert!(!sw.is_on());
    }
}
