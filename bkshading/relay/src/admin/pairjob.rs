//! One web pairing, run on its own thread (shading#45): pause the relay's link, pair inside a rw
//! window of the root, optionally switch relay.env to the paired camera ("Spárovať a pripojiť")
//! in the same window, then restart. Split out of `admin.rs` (it passed 1000 lines).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use bkshading_proto::bluetooth::{PairingError, PairingPhase, RelayTransport};

use super::rootfs::{with_rw_root, RootFs, RootMode, WindowError};
use super::{write_env, AdminTiming, BleRadio, LinkPause, PairFailure, PinGate, Shared};

/// "Spárovať a pripojiť": after a stored bond, the relay switches to Bluetooth with the paired
/// camera (relay.env in the same rw window, then the restart).
pub(super) struct ConnectAfter {
    pub(super) env_file: PathBuf,
    pub(super) restart: Arc<dyn Fn() + Send + Sync>,
    /// What this process runs now: no switch (and no restart) when it already runs the camera.
    pub(super) running: (RelayTransport, Option<String>),
}

/// What the pairing's rw window did.
enum Paired {
    /// Paired; relay.env untouched (no connect asked, or already running this camera).
    Only,
    /// Paired and relay.env now names this camera: the relay restarts.
    Switched,
    /// Paired, but relay.env could not be written.
    SwitchFailed(std::io::Error),
    /// Paired, but the operator canceled while the code was checked: no switch, no restart.
    CanceledBeforeSwitch,
}

/// One pairing, run on its own thread.
pub(super) struct PairJob {
    pub(super) connect: Option<ConnectAfter>,
    pub(super) shared: Arc<Shared>,
    pub(super) gen: u64,
    pub(super) address: String,
    pub(super) radio: Arc<dyn BleRadio>,
    pub(super) root: Arc<dyn RootFs>,
    pub(super) link: Option<Arc<dyn LinkPause>>,
    pub(super) timing: AdminTiming,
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
        g.cancel = false;
    }
}

impl PairJob {
    pub(super) fn run(self) {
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
                let paired = self
                    .radio
                    .pair(&self.address, gate.clone(), self.timing.pin_timeout);
                // A cancel that raced the radio wins: the operator asked to stop.
                let paired = match paired {
                    Err(_) if gate.canceled() => Err(PairFailure::Canceled),
                    other => other,
                };
                paired.map(|()| self.switch_after_pairing(&gate))
            },
        );
        if let Some(l) = &self.link {
            tracing::info!("resuming the relay's Bluetooth link");
            l.resume();
        }
        guard.done = true;
        let mut restart = None;
        let mut not_switched = None;
        let paired = paired.map(|r| {
            r.map(|done| match done {
                Paired::Only => {}
                Paired::Switched => restart = self.connect.as_ref().map(|c| c.restart.clone()),
                Paired::SwitchFailed(e) => {
                    not_switched = Some(PairingError::NotSwitched);
                    tracing::error!(error = %e, "paired, but relay.env not written: not switched")
                }
                Paired::CanceledBeforeSwitch => not_switched = Some(PairingError::Canceled),
            })
        });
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
            (Some(Ok(())), Ok(())) if not_switched.is_some() => {
                (PairingPhase::Paired, not_switched)
            }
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
        g.pin = None;
        g.cancel = false;
        match restart {
            // Stays busy: the process exits a moment later (the transport switch's rule).
            Some(restart) => {
                drop(g);
                tracing::warn!(address = %self.address, "paired from the panel: restarting the relay on Bluetooth with this camera");
                restart();
            }
            None => g.busy = false,
        }
    }

    /// Inside the rw window, after a stored bond: switch relay.env to this camera when asked.
    fn switch_after_pairing(&self, gate: &PinGate) -> Paired {
        let Some(c) = &self.connect else {
            return Paired::Only;
        };
        if gate.canceled() {
            tracing::warn!(address = %self.address, "paired, but the panel canceled: the relay stays on its connection");
            return Paired::CanceledBeforeSwitch;
        }
        if c.running.0 == RelayTransport::Ble
            && c.running.1.as_deref() == Some(self.address.as_str())
        {
            tracing::info!(address = %self.address, "paired the camera the relay already runs: no switch");
            return Paired::Only;
        }
        match write_env(&c.env_file, RelayTransport::Ble, Some(&self.address)) {
            Ok(()) => Paired::Switched,
            Err(e) => Paired::SwitchFailed(e),
        }
    }
}
