//! The pairing half of the BlueZ link (shading#45): the terminal `ble-pair`, the web pairing's
//! radio (`BluezRadio`) and the scan. Split out of `bluez.rs` (it neared 1000 lines).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use bkshading_proto::bluetooth::BleCamera;
use bluer::Address;
use futures::{pin_mut, StreamExt};

use super::{
    adapter, bond_info_path, bond_stored, camera_chars, ensure_bond_storage_writable,
    parse_address, parse_passkey, uuid, wait_services, BLUEZ_STORAGE, CONNECT_TIMEOUT,
};
use crate::admin::{
    cameras_in_range, pair_outcome, BleRadio, PairAttempt, PairFailure, PinGate, ScannedDevice,
};
use bkshading_proto::ccp;

/// How often a web pairing checks whether the panel canceled it.
const CANCEL_POLL: Duration = Duration::from_millis(200);
/// The bound of reading the configured camera's name from BlueZ's cache.
const NAME_READ: Duration = Duration::from_secs(3);

/// Where the pairing passkey comes from.
#[derive(Debug, Clone)]
pub enum PinSource {
    /// Typed on the relay's stdin when the camera shows it.
    Stdin,
    /// Read from a file someone writes when the camera shows it (polled).
    File(PathBuf),
}

async fn read_pin(source: PinSource, timeout: Duration) -> Result<u32> {
    match source {
        PinSource::Stdin => {
            eprintln!("Enter the 6-digit PIN the camera shows (Setup > Bluetooth): ");
            let line = tokio::task::spawn_blocking(|| {
                let mut s = String::new();
                std::io::stdin().read_line(&mut s).map(|_| s)
            })
            .await??;
            parse_passkey(&line)
        }
        PinSource::File(path) => {
            eprintln!(
                "Waiting up to {} s for the camera's 6-digit PIN in {}",
                timeout.as_secs(),
                path.display()
            );
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if !text.trim().is_empty() {
                        return parse_passkey(&text);
                    }
                }
                if tokio::time::Instant::now() >= deadline {
                    bail!(
                        "no PIN in {} within {} s",
                        path.display(),
                        timeout.as_secs()
                    );
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}

async fn find_device(adapter: &bluer::Adapter, address: Address, timeout: Duration) -> Result<()> {
    if adapter.device_addresses().await?.contains(&address) {
        return Ok(());
    }
    eprintln!("Scanning for {address} (camera Bluetooth on, in range)...");
    let events = adapter.discover_devices().await?;
    pin_mut!(events);
    let found = tokio::time::timeout(timeout, async {
        while let Some(ev) = events.next().await {
            if let bluer::AdapterEvent::DeviceAdded(a) = ev {
                if a == address {
                    return true;
                }
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    if !found {
        bail!("{address} not seen in {} s", timeout.as_secs());
    }
    Ok(())
}

/// Where a pairing gets the camera's passkey: `None` = none in time (the pairing is canceled).
type AskPin = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<u32>> + Send>>
        + Send
        + Sync,
>;

/// Pairs `address`: a BlueZ agent answers the camera's passkey request from `ask` (only for this
/// camera, never another device in range), then trusts the camera and checks the long term key is
/// on disk (`bond_stored`). `fresh` = remove any old bond first and always pair (the web pairing,
/// shading#45); otherwise an already paired camera is only trusted (`ble-pair`).
async fn pair_device(
    address: Address,
    ask: AskPin,
    timeout: Duration,
    fresh: bool,
) -> std::result::Result<(bluer::Session, bluer::Adapter), PairFailure> {
    let (session, adapter) = adapter()
        .await
        .map_err(|e| PairFailure::NoBluetooth(format!("{e:#}")))?;
    let asked_none = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = asked_none.clone();
    let agent = bluer::agent::Agent {
        request_default: true,
        request_passkey: Some(Box::new(move |req| {
            let ask = ask.clone();
            let flag = flag.clone();
            Box::pin(async move {
                if req.device != address {
                    tracing::warn!(device = %req.device, "refused a PIN request from another device");
                    return Err(bluer::agent::ReqError::Rejected);
                }
                tracing::info!(device = %req.device, "the camera asks for its PIN");
                match ask().await {
                    Some(pin) => Ok(pin),
                    None => {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        Err(bluer::agent::ReqError::Canceled)
                    }
                }
            })
        })),
        ..Default::default()
    };
    let _agent = session
        .register_agent(agent)
        .await
        .map_err(|e| PairFailure::NoBluetooth(format!("cannot register the pairing agent: {e}")))?;
    let adapter_addr = adapter
        .address()
        .await
        .map_err(|e| PairFailure::NoBluetooth(e.to_string()))?
        .to_string();
    let adapter_dir = std::path::Path::new(BLUEZ_STORAGE).join(&adapter_addr);
    ensure_bond_storage_writable(&adapter_dir)
        .map_err(|e| PairFailure::BondNotStored(format!("{e:#}")))?;
    if fresh
        && adapter
            .device_addresses()
            .await
            .map_err(|e| PairFailure::Other(e.to_string()))?
            .contains(&address)
    {
        match adapter.remove_device(address).await {
            Ok(()) => tracing::info!(%address, "old Bluetooth bond removed"),
            Err(e) => tracing::warn!(%address, error = %e, "could not remove the old bond"),
        }
    }
    find_device(&adapter, address, timeout)
        .await
        .map_err(|e| PairFailure::CameraNotFound(format!("{e:#}")))?;
    let device = adapter
        .device(address)
        .map_err(|e| PairFailure::CameraNotFound(e.to_string()))?;
    if !fresh && device.is_paired().await.unwrap_or(false) {
        eprintln!("{address} is already paired");
    } else {
        // BlueZ's own pairing timeout is long; bound it by the PIN wait plus a connect.
        let bound = timeout + CONNECT_TIMEOUT;
        let attempt = match tokio::time::timeout(bound, device.pair()).await {
            Err(_) => PairAttempt::TimedOut(bound.as_secs()),
            Ok(Err(e)) => PairAttempt::Failed(e.to_string()),
            Ok(Ok(())) => PairAttempt::Done,
        };
        pair_outcome(
            attempt,
            asked_none.load(std::sync::atomic::Ordering::SeqCst),
        )?;
        tracing::info!(%address, "BlueZ pairing done");
    }
    device
        .set_trusted(true)
        .await
        .map_err(|e| PairFailure::Other(format!("cannot trust the camera: {e}")))?;
    let info = bond_info_path(
        std::path::Path::new(BLUEZ_STORAGE),
        &adapter_addr,
        &address.to_string(),
    );
    let text = std::fs::read_to_string(&info).unwrap_or_default();
    if !bond_stored(&text) {
        return Err(PairFailure::BondNotStored(format!(
            "{} has no long term key: it is lost at the next reboot",
            info.display()
        )));
    }
    tracing::info!(file = %info.display(), "bond stored on disk");
    Ok((session, adapter))
}

/// The one-time pairing from a terminal (`ble-pair`): find the camera, pair (BlueZ asks this
/// agent for the passkey the camera shows), trust it, check the bond is on disk, connect once and
/// read its model.
pub async fn pair(address: Address, pin: PinSource, timeout: Duration) -> Result<String> {
    let ask: AskPin = Arc::new(move || {
        let pin = pin.clone();
        Box::pin(async move {
            match tokio::time::timeout(timeout, read_pin(pin, timeout)).await {
                Ok(Ok(pin)) => Some(pin),
                Ok(Err(e)) => {
                    eprintln!("{e:#}");
                    None
                }
                Err(_) => {
                    eprintln!("no PIN within {} s", timeout.as_secs());
                    None
                }
            }
        })
    });
    let (_session, adapter) =
        pair_device(address, ask, timeout, false)
            .await
            .map_err(|f| match f {
                PairFailure::BondNotStored(e) => anyhow!(
                "{e}. `bluetoothctl remove {address}`, `mount -o remount,rw /`, pair again, then \
                 `mount -o remount,ro /`"
            ),
                other => anyhow!("{other}"),
            })?;
    let device = adapter.device(address)?;
    if !device.is_connected().await? {
        tokio::time::timeout(CONNECT_TIMEOUT, device.connect())
            .await
            .map_err(|_| anyhow!("connect timed out"))??;
    }
    wait_services(&device).await?;
    let chars = camera_chars(&device).await?;
    // Reading an encrypted characteristic proves the bond works.
    if let Some(st) = &chars.status {
        let flags = st
            .read()
            .await
            .context("reading Camera Status (encrypted) failed")?;
        eprintln!("camera status flags: {:?}", flags.first());
    }
    let model = match &chars.model {
        Some(ch) => String::from_utf8_lossy(&ch.read().await?)
            .trim()
            .to_string(),
        None => "Blackmagic camera".into(),
    };
    Ok(model)
}

/// The radio of the web pairing and the transport switch (shading#45): BlueZ through `bluer` on
/// the relay's runtime. Its calls block (the admin runs them on its own threads).
pub struct BluezRadio {
    handle: tokio::runtime::Handle,
}

impl BluezRadio {
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        BluezRadio { handle }
    }
}

impl BleRadio for BluezRadio {
    fn pair(
        &self,
        address: &str,
        pin: Arc<PinGate>,
        timeout: Duration,
    ) -> std::result::Result<(), PairFailure> {
        let address = parse_address(address).map_err(|e| PairFailure::Other(format!("{e:#}")))?;
        let gate = pin.clone();
        let ask: AskPin = Arc::new(move || {
            let pin = pin.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || pin.wait(timeout))
                    .await
                    .ok()
                    .flatten()
            })
        });
        // "Zrušiť" in the panel: stop looking for the camera / waiting on BlueZ at once (dropping
        // the pairing future unregisters its agent, and bluer's `Device::pair` sends BlueZ
        // `CancelPairing` when its future is dropped: bluer-0.17.4 src/device.rs `pair`), so the
        // rw window closes now with no pairing left running in bluetoothd.
        let canceled = async move {
            loop {
                if gate.canceled() {
                    return;
                }
                tokio::time::sleep(CANCEL_POLL).await;
            }
        };
        self.handle.block_on(async move {
            tokio::select! {
                r = pair_device(address, ask, timeout, true) => r.map(|_| ()),
                () = canceled => {
                    tracing::info!(%address, "pairing canceled from the panel: stopped");
                    Err(PairFailure::Canceled)
                }
            }
        })
    }

    fn advertised_name(&self, address: &str) -> Option<String> {
        let address = parse_address(address).ok()?;
        self.handle.block_on(async move {
            let probe = async {
                let (_session, adapter) = adapter().await.ok()?;
                let d = adapter.device(address).ok()?;
                match d.name().await.ok().flatten() {
                    Some(n) => Some(n),
                    None => d.alias().await.ok(),
                }
            };
            tokio::time::timeout(NAME_READ, probe).await.ok().flatten()
        })
    }

    fn scan(&self, secs: u64) -> std::result::Result<Vec<BleCamera>, String> {
        self.handle
            .block_on(scan_devices(secs))
            .map(cameras_in_range)
            .map_err(|e| format!("{e:#}"))
    }
}

/// Every device BlueZ knows, read WHILE the discovery still runs (BlueZ reports an RSSI only for
/// a device heard during a running discovery: `cameras_in_range` keeps those).
async fn scan_devices(secs: u64) -> Result<Vec<ScannedDevice>> {
    let (_session, adapter) = adapter().await?;
    let svc = uuid(ccp::BLE_SERVICE_UUID);
    let events = adapter.discover_devices().await?;
    pin_mut!(events);
    let _ = tokio::time::timeout(Duration::from_secs(secs), async {
        while events.next().await.is_some() {}
    })
    .await;
    let mut out = Vec::new();
    for a in adapter.device_addresses().await? {
        // A device that vanishes mid-read is skipped, never the end of the scan.
        let Ok(d) = adapter.device(a) else { continue };
        let uuids = match d.uuids().await {
            Ok(u) => u.unwrap_or_default(),
            Err(e) => {
                tracing::info!(device = %a, error = %e, "scan: device gone while read, skipped");
                continue;
            }
        };
        out.push(ScannedDevice {
            address: a.to_string(),
            name: d.alias().await.unwrap_or_default(),
            camera_service: uuids.contains(&svc),
            rssi: d.rssi().await.ok().flatten(),
            connected: d.is_connected().await.unwrap_or(false),
            paired: d.is_paired().await.unwrap_or(false),
        });
    }
    // The discovery stops when `events` drops, after the list is read.
    Ok(out)
}

/// The Blackmagic cameras heard in a `secs` scan, strongest first (`ble-scan`).
pub async fn scan(secs: u64) -> Result<Vec<(Address, String)>> {
    cameras_in_range(scan_devices(secs).await?)
        .into_iter()
        .map(|c| Ok((parse_address(&c.address)?, c.name)))
        .collect()
}
