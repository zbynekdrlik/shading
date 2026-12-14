//! The real Bluetooth LE link on BlueZ, through `bluer` (shading#45): connect to the paired
//! camera, subscribe to its Incoming Camera Control + Camera Status notifications, write the
//! Outgoing Camera Control characteristic. Plus the one-time pairing (`ble-pair`, a BlueZ agent
//! that answers the camera's 6-digit passkey) and `ble-scan`.
//!
//! Thin on purpose: every decision (packets, state, read-back) is in the pure modules and in
//! [`super::BleSession`], tested without a radio. What lives here is only the D-Bus calls.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use bkshading_proto::ccp;
use bluer::gatt::remote::Characteristic;
use bluer::{Address, DeviceEvent, DeviceProperty, Uuid};
use futures::{pin_mut, FutureExt, StreamExt};

use super::{BleLink, BleLinkError, BleSink};
use crate::admin::{BleRadio, LinkPause, PairFailure, PinGate};
use bkshading_proto::bluetooth::BleCamera;

/// One GATT write's bound; a camera that does not take a packet in 2 s is not answering.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// One connect attempt's bound (BlueZ's own LE connect gives up at about 20-40 s).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the services may take to resolve after a connect.
const SERVICES_TIMEOUT: Duration = Duration::from_secs(15);
/// The first pause between connect attempts; doubled per failed attempt up to
/// [`RECONNECT_DELAY_MAX`], back to the first after a connection that came up. The camera's radio
/// is weak (live Pocket 4K, shading#45 comment 7700327131: connections drop at about -85 dBm).
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const RECONNECT_DELAY_MAX: Duration = Duration::from_secs(30);
/// A link counts as "came up" (the backoff starts over) only after it stayed up this long; a link
/// that flaps at the edge of range keeps backing off.
const STABLE_LINK: Duration = Duration::from_secs(30);
/// One disconnect's bound (a planned reconnect, or a link BlueZ kept up from before).
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The short scan after a failed attempt that measures the camera's signal for the log (BlueZ
/// knows a device's RSSI only from a scan).
const RSSI_SCAN: Duration = Duration::from_secs(2);

fn uuid(s: &str) -> Uuid {
    Uuid::from_str(s).expect("a constant UUID")
}

/// Parses `AA:BB:CC:DD:EE:FF`.
pub fn parse_address(raw: &str) -> Result<Address> {
    Address::from_str(raw.trim()).map_err(|e| anyhow!("invalid Bluetooth address {raw:?}: {e}"))
}

/// The camera's 6-digit passkey from what the operator typed or wrote to the file: digits only
/// (spaces ignored), exactly six. Pure.
pub fn parse_passkey(raw: &str) -> Result<u32> {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_digit()) {
        bail!(
            "the camera's Bluetooth PIN is 6 digits, got {:?}",
            raw.trim()
        );
    }
    Ok(digits.parse()?)
}

/// The real link. Built with [`BluezLink::spawn`], which starts the connection loop on the
/// relay's tokio runtime.
pub struct BluezLink {
    handle: tokio::runtime::Handle,
    outgoing: Arc<Mutex<Option<Characteristic>>>,
    /// Wakes the connection loop to RECONNECT: the camera sends its whole state only on a new
    /// connection (live, shading#45 comment 7701821769; a re-subscribe sends nothing).
    refresh: Arc<tokio::sync::Notify>,
    /// True while a pairing from the panel runs (shading#45): the loop drops the link and waits.
    paused: tokio::sync::watch::Sender<bool>,
}

impl LinkPause for BluezLink {
    fn pause(&self) {
        self.paused.send_replace(true);
    }

    fn resume(&self) {
        self.paused.send_replace(false);
    }
}

impl BluezLink {
    /// Starts the connection loop to `address` (the paired camera) and returns the link.
    /// `device_name` is shown in the camera's Bluetooth Setup Menu.
    pub fn spawn(
        handle: tokio::runtime::Handle,
        address: Address,
        device_name: String,
        sink: BleSink,
    ) -> Self {
        let outgoing = Arc::new(Mutex::new(None));
        let refresh = Arc::new(tokio::sync::Notify::new());
        let (paused, paused_rx) = tokio::sync::watch::channel(false);
        handle.spawn(run(
            address,
            device_name,
            sink,
            outgoing.clone(),
            refresh.clone(),
            paused_rx,
        ));
        BluezLink {
            handle,
            outgoing,
            refresh,
            paused,
        }
    }
}

impl BleLink for BluezLink {
    fn request_state(&self) -> std::result::Result<(), BleLinkError> {
        if self
            .outgoing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_none()
        {
            return Err(BleLinkError::NotConnected);
        }
        self.refresh.notify_one();
        Ok(())
    }

    fn write_control(&self, packet: &[u8]) -> std::result::Result<(), BleLinkError> {
        let ch = self
            .outgoing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(BleLinkError::NotConnected)?;
        let packet = packet.to_vec();
        // Callers run in `spawn_blocking` (http.rs: every `submit`), where blocking on the handle is
        // allowed. Called from async code this would panic, so keep it out of async paths.
        self.handle.block_on(async move {
            match tokio::time::timeout(
                WRITE_TIMEOUT,
                ch.write_ext(&packet, &control_write_request()),
            )
            .await
            {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(BleLinkError::Write(e.to_string())),
                Err(_) => Err(BleLinkError::Write(format!(
                    "no answer in {} ms",
                    WRITE_TIMEOUT.as_millis()
                ))),
            }
        })
    }
}

/// The next pause after a failed attempt (pure): doubled, capped.
pub fn next_reconnect_delay(current: Duration) -> Duration {
    (current * 2).min(RECONNECT_DELAY_MAX)
}

/// How one connection ended.
enum LinkEnd {
    /// The session asked for a state dump: the link was dropped on purpose to reconnect at once.
    Reconnect,
    /// The link was lost (or never came up), with the reason.
    Lost(String),
    /// A pairing from the panel paused the link (shading#45).
    Paused,
}

/// Waits while the link is paused (a pairing runs). True when it waited.
async fn wait_unpaused(paused: &mut tokio::sync::watch::Receiver<bool>) -> bool {
    let mut waited = false;
    while *paused.borrow_and_update() {
        waited = true;
        if paused.changed().await.is_err() {
            // The link was dropped: nothing will resume it.
            std::future::pending::<()>().await;
        }
    }
    waited
}

async fn run(
    address: Address,
    device_name: String,
    sink: BleSink,
    outgoing: Arc<Mutex<Option<Characteristic>>>,
    refresh: Arc<tokio::sync::Notify>,
    mut paused: tokio::sync::watch::Receiver<bool>,
) {
    let mut last_error: Option<String> = None;
    let mut delay = RECONNECT_DELAY;
    let mut attempts: u64 = 0;
    // When the planned reconnect in progress started (for the log line at link up).
    let mut reconnect_from: Option<std::time::Instant> = None;
    loop {
        if wait_unpaused(&mut paused).await {
            tracing::info!(%address, "Bluetooth link resumed after the pairing: connecting");
            delay = RECONNECT_DELAY;
            last_error = None;
            attempts = 0;
        }
        attempts += 1;
        let mut up_at: Option<std::time::Instant> = None;
        let end = connect_once(
            address,
            &device_name,
            &sink,
            &mut Wakers {
                outgoing: &outgoing,
                refresh: &refresh,
                paused: &mut paused,
            },
            &mut up_at,
            reconnect_from.take(),
        )
        .await;
        *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let why = match end {
            Ok(LinkEnd::Reconnect) => {
                // No backoff, no RSSI scan, and no "link down" to the session: it keeps the last
                // values while the new connection brings the dump.
                reconnect_from = Some(std::time::Instant::now());
                continue;
            }
            Ok(LinkEnd::Paused) => {
                tracing::info!(%address, "Bluetooth link paused for a pairing from the panel");
                sink.disconnected("paused for a Bluetooth pairing from the panel");
                continue;
            }
            Ok(LinkEnd::Lost(why)) => why,
            Err(_) if *paused.borrow() => {
                // The pairing removed the bond under a connect attempt: no backoff, wait.
                sink.disconnected("paused for a Bluetooth pairing from the panel");
                continue;
            }
            Err(e) => format!("{e:#}"),
        };
        sink.disconnected(&why);
        let up_for = up_at.map(|t| t.elapsed());
        let stable = up_for.is_some_and(|d| d >= STABLE_LINK);
        let rssi = rssi_text(scan_rssi(address).await);
        if stable {
            delay = RECONNECT_DELAY;
            tracing::warn!(
                %address, why = %why, rssi = %rssi, up_s = up_for.map(|d| d.as_secs()),
                "Bluetooth link to the camera lost"
            );
            last_error = None;
            attempts = 0;
        } else if last_error.as_deref() != Some(why.as_str()) {
            // One line per new reason, not one per retry; the attempt count tells how long. A
            // link that came up but dropped within STABLE_LINK counts as a failed attempt.
            tracing::warn!(
                %address, why = %why, rssi = %rssi, attempts, retry_s = delay.as_secs(),
                up_s = up_for.map(|d| d.as_secs()),
                "Bluetooth camera not connected; retrying with backoff"
            );
            last_error = Some(why);
        } else {
            tracing::debug!(%address, attempts, rssi = %rssi, "Bluetooth connect attempt failed again");
        }
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            // A pause (or a resume) ends the wait: the loop top decides.
            _ = paused.changed() => {}
        }
        if !stable {
            delay = next_reconnect_delay(delay);
        }
    }
}

/// The signal for a log line: `-85 dBm`, or why there is no number.
fn rssi_text(rssi: Option<i16>) -> String {
    match rssi {
        Some(r) => format!("{r} dBm"),
        None => "unknown (camera not heard in a 2 s scan)".into(),
    }
}

/// Scans [`RSSI_SCAN`] and returns the camera's advertised signal strength (dBm), for the logs.
/// Best effort and bounded: any BlueZ error is "unknown".
async fn scan_rssi(address: Address) -> Option<i16> {
    let probe = async {
        let session = bluer::Session::new().await.ok()?;
        let adapter = session.default_adapter().await.ok()?;
        let events = adapter.discover_devices().await.ok()?;
        pin_mut!(events);
        let _ =
            tokio::time::timeout(RSSI_SCAN, async { while events.next().await.is_some() {} }).await;
        adapter.device(address).ok()?.rssi().await.ok().flatten()
    };
    tokio::time::timeout(RSSI_SCAN * 2, probe)
        .await
        .ok()
        .flatten()
}

struct CameraChars {
    outgoing: Characteristic,
    incoming: Characteristic,
    status: Option<Characteristic>,
    device_name: Option<Characteristic>,
    model: Option<Characteristic>,
}

async fn camera_chars(device: &bluer::Device) -> Result<CameraChars> {
    let (svc, out, inc, st, name, model) = (
        uuid(ccp::BLE_SERVICE_UUID),
        uuid(ccp::BLE_OUTGOING_CONTROL_UUID),
        uuid(ccp::BLE_INCOMING_CONTROL_UUID),
        uuid(ccp::BLE_CAMERA_STATUS_UUID),
        uuid(ccp::BLE_DEVICE_NAME_UUID),
        uuid(ccp::BLE_CAMERA_MODEL_UUID),
    );
    let (mut outgoing, mut incoming, mut status, mut device_name, mut model_ch) =
        (None, None, None, None, None);
    let mut found_service = false;
    for service in device.services().await? {
        let s = service.uuid().await?;
        for ch in service.characteristics().await? {
            let u = ch.uuid().await?;
            if s == svc {
                found_service = true;
                match u {
                    u if u == out => outgoing = Some(ch),
                    u if u == inc => incoming = Some(ch),
                    u if u == st => status = Some(ch),
                    u if u == name => device_name = Some(ch),
                    _ => {}
                }
            } else if u == model {
                model_ch = Some(ch);
            }
        }
    }
    if !found_service {
        bail!("the device has no Blackmagic Camera Service (is it a Blackmagic camera?)");
    }
    Ok(CameraChars {
        outgoing: outgoing.context("no Outgoing Camera Control characteristic")?,
        incoming: incoming.context("no Incoming Camera Control characteristic")?,
        status,
        device_name,
        model: model_ch,
    })
}

async fn adapter() -> Result<(bluer::Session, bluer::Adapter)> {
    let session = bluer::Session::new()
        .await
        .context("cannot reach BlueZ on the system D-Bus (is bluetoothd running?)")?;
    let adapter = session
        .default_adapter()
        .await
        .context("no Bluetooth adapter")?;
    adapter
        .set_powered(true)
        .await
        .context("cannot power the Bluetooth adapter on")?;
    Ok((session, adapter))
}

async fn wait_services(device: &bluer::Device) -> Result<()> {
    let deadline = tokio::time::Instant::now() + SERVICES_TIMEOUT;
    while !device.is_services_resolved().await? {
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "the camera's services did not resolve in {} s",
                SERVICES_TIMEOUT.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

/// Disconnects, bounded; a failure is logged (the next connect attempt tells the rest).
async fn disconnect(device: &bluer::Device, why: &str) {
    let t0 = std::time::Instant::now();
    match tokio::time::timeout(DISCONNECT_TIMEOUT, device.disconnect()).await {
        Ok(Ok(())) => tracing::info!(
            why,
            ms = t0.elapsed().as_millis() as u64,
            "Bluetooth link to the camera disconnected"
        ),
        Ok(Err(e)) => tracing::warn!(why, error = %e, "Bluetooth disconnect failed"),
        Err(_) => tracing::warn!(
            why,
            timeout_s = DISCONNECT_TIMEOUT.as_secs(),
            "Bluetooth disconnect timed out"
        ),
    }
}

/// What a connection shares with the link: the write characteristic it publishes, and the two
/// wake-ups that end it on purpose (a state dump = reconnect; a pairing = pause).
struct Wakers<'a> {
    outgoing: &'a Arc<Mutex<Option<Characteristic>>>,
    refresh: &'a tokio::sync::Notify,
    paused: &'a mut tokio::sync::watch::Receiver<bool>,
}

/// One connection: until the link drops or a reconnect is asked for. `reconnect_from` = when the
/// planned reconnect that leads here started.
async fn connect_once(
    address: Address,
    device_name: &str,
    sink: &BleSink,
    w: &mut Wakers<'_>,
    up_at: &mut Option<std::time::Instant>,
    reconnect_from: Option<std::time::Instant>,
) -> Result<LinkEnd> {
    let (outgoing, refresh) = (w.outgoing, w.refresh);
    let paused = &mut *w.paused;
    let (_session, adapter) = adapter().await?;
    let device = adapter
        .device(address)
        .with_context(|| format!("BlueZ does not know {address}"))?;
    if !device.is_paired().await.unwrap_or(false) {
        bail!(
            "camera {address} is not paired with this box: run `bkshading-relay ble-pair \
             --ble-address {address}` once (PIN from the camera's screen)"
        );
    }
    if device.is_connected().await? {
        // BlueZ keeps a link up after the relay exits (a restart, a crash): on that old link the
        // camera never sends its state again, so start a new connection (comment 7701821769).
        disconnect(
            &device,
            "BlueZ still held the link: reconnect for the camera's state",
        )
        .await;
        if device.is_connected().await? {
            // A connect now would return on the old link, which brings no state.
            bail!("BlueZ did not drop the old link to the camera; retrying");
        }
    }
    tokio::time::timeout(CONNECT_TIMEOUT, device.connect())
        .await
        .map_err(|_| anyhow!("connect timed out after {} s", CONNECT_TIMEOUT.as_secs()))?
        .context("connect failed (camera off, out of range or Bluetooth off on the camera)")?;
    wait_services(&device).await?;
    let chars = camera_chars(&device).await?;
    let model = match &chars.model {
        Some(ch) => ch
            .read()
            .await
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .map(|s| s.trim_matches(char::from(0)).trim().to_string())
            .filter(|s| !s.is_empty()),
        None => None,
    };
    if let Some(ch) = &chars.device_name {
        if let Err(e) = ch.write(&ccp::device_name_bytes(device_name)).await {
            tracing::info!(error = %e, "could not write the device name to the camera");
        }
    }
    let events = device.events().await?;
    // On a new connection, subscribing makes the camera send its whole state (op 2, comments
    // 7700327131, 7701821769).
    let incoming = chars
        .incoming
        .notify()
        .await
        .context("cannot subscribe to Incoming Camera Control")?;
    pin_mut!(incoming);
    let status: Option<_> = match &chars.status {
        Some(ch) => Some(
            ch.notify()
                .await
                .context("cannot subscribe to Camera Status")?,
        ),
        None => None,
    };
    *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = Some(chars.outgoing.clone());
    let rssi = device.rssi().await.ok().flatten();
    tracing::info!(
        %address, rssi = %rssi.map_or_else(|| "unknown (no scan)".into(), |r| format!("{r} dBm")),
        reconnect_ms = reconnect_from.map(|t| t.elapsed().as_millis() as u64),
        "Bluetooth link to the camera up, subscribed"
    );
    *up_at = Some(std::time::Instant::now());
    // A dump request left over from the last link would cut off this link's first dump.
    while refresh.notified().now_or_never().is_some() {}
    sink.connected(model);
    pin_mut!(events);
    let status = futures::stream::iter(status).flatten();
    pin_mut!(status);
    loop {
        tokio::select! {
            ev = events.next() => match ev {
                Some(DeviceEvent::PropertyChanged(DeviceProperty::Connected(false))) | None => {
                    return Ok(LinkEnd::Lost("the camera disconnected".into()));
                }
                Some(_) => {}
            },
            v = incoming.next() => match v {
                Some(bytes) => sink.incoming(&bytes),
                None => return Ok(LinkEnd::Lost("the camera's notifications ended".into())),
            },
            Ok(()) = paused.changed() => {
                if *paused.borrow_and_update() {
                    *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    disconnect(&device, "paused for a Bluetooth pairing from the panel").await;
                    return Ok(LinkEnd::Paused);
                }
            }
            _ = refresh.notified() => {
                // A state dump = a new connection (a re-subscribe gets nothing, comment
                // 7701821769): stop writes, disconnect, and the loop connects again at once.
                *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = None;
                disconnect(&device, "reconnect for a state dump").await;
                return Ok(LinkEnd::Reconnect);
            }
            Some(v) = status.next() => {
                if let Some(&flags) = v.first() {
                    sink.status(flags);
                }
            }
        }
    }
}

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
        match tokio::time::timeout(bound, device.pair()).await {
            Err(_) => {
                return Err(PairFailure::Other(format!(
                    "pairing did not finish in {} s",
                    bound.as_secs()
                )))
            }
            Ok(Err(_)) if asked_none.load(std::sync::atomic::Ordering::SeqCst) => {
                return Err(PairFailure::PinTimeout)
            }
            Ok(Err(e)) => {
                return Err(PairFailure::Rejected(format!(
                    "{e} (wrong PIN, or the camera's Bluetooth menu closed)"
                )))
            }
            Ok(Ok(())) => tracing::info!(%address, "BlueZ pairing done"),
        }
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
        let ask: AskPin = Arc::new(move || {
            let pin = pin.clone();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || pin.wait(timeout))
                    .await
                    .ok()
                    .flatten()
            })
        });
        self.handle
            .block_on(pair_device(address, ask, timeout, true))
            .map(|_| ())
    }

    fn scan(&self, secs: u64) -> std::result::Result<Vec<BleCamera>, String> {
        self.handle
            .block_on(scan(secs))
            .map(|found| {
                found
                    .into_iter()
                    .map(|(a, name)| BleCamera {
                        address: a.to_string(),
                        name,
                    })
                    .collect()
            })
            .map_err(|e| format!("{e:#}"))
    }
}

/// Lists Bluetooth LE devices that offer the Blackmagic Camera Service, scanning `secs` seconds.
pub async fn scan(secs: u64) -> Result<Vec<(Address, String)>> {
    let (_session, adapter) = adapter().await?;
    let svc = uuid(ccp::BLE_SERVICE_UUID);
    {
        let events = adapter.discover_devices().await?;
        pin_mut!(events);
        let _ = tokio::time::timeout(Duration::from_secs(secs), async {
            while events.next().await.is_some() {}
        })
        .await;
    }
    let mut out = Vec::new();
    for a in adapter.device_addresses().await? {
        let d = adapter.device(a)?;
        let uuids = d.uuids().await?.unwrap_or_default();
        if uuids.contains(&svc) {
            let name = d.alias().await.unwrap_or_default();
            out.push((a, name));
        }
    }
    Ok(out)
}

/// How a control packet is written to the Outgoing Camera Control characteristic.
/// A write REQUEST (with response): the Pocket silently drops a write without response
/// (bluer's default `WriteOp::Command`), live 14.12.2026, shading#45.
fn control_write_request() -> bluer::gatt::remote::CharacteristicWriteRequest {
    bluer::gatt::remote::CharacteristicWriteRequest {
        op_type: bluer::gatt::WriteOp::Request,
        ..Default::default()
    }
}

/// Where BlueZ keeps its bonds (`StorageDirectory` of bluetoothd).
pub const BLUEZ_STORAGE: &str = "/var/lib/bluetooth";

/// True when a BlueZ device `info` file holds a long term key, i.e. the bond survives a
/// bluetoothd restart or a reboot. BlueZ writes the key only at the moment of pairing
/// (`store_longtermkey`), never later, so a pairing on a read-only root is lost at reboot.
pub fn bond_stored(info: &str) -> bool {
    let mut in_ltk = false;
    for line in info.lines().map(str::trim) {
        if line.starts_with('[') {
            in_ltk = matches!(
                line,
                "[LongTermKey]" | "[PeripheralLongTermKey]" | "[SlaveLongTermKey]"
            );
        } else if in_ltk && line.strip_prefix("Key=").is_some_and(|k| !k.is_empty()) {
            return true;
        }
    }
    false
}

/// The BlueZ `info` file of `device` paired through `adapter` (both `AA:BB:..` upper case).
pub fn bond_info_path(root: &std::path::Path, adapter: &str, device: &str) -> std::path::PathBuf {
    root.join(adapter).join(device).join("info")
}

/// Refuses a pairing whose bond BlueZ could not write: the PIN would be spent on a bond that
/// a reboot loses (the handheld's root is read-only).
fn ensure_bond_storage_writable(dir: &std::path::Path) -> Result<()> {
    let probe = dir.join(".bkshading-write-probe");
    std::fs::write(&probe, b"")
        .and_then(|()| std::fs::remove_file(&probe))
        .with_context(|| {
            format!(
                "{} is not writable, so the bond would live only until a reboot: \
                 `mount -o remount,rw /` first, pair, then `mount -o remount,ro /`",
                dir.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live 14.12.2026 (shading#45): the Pocket 4K silently drops a write WITHOUT response
    /// (bluer's default `WriteOp::Command`); the same packet as a write request
    /// (`bluetoothctl gatt.write`) changed the camera. The control write must be a request.
    /// Live 14.12.2026 (shading#45): pairing on the Orange's read-only root left the bond only
    /// in bluetoothd's memory (`/var/lib/bluetooth/<adapter>/` held just `settings`), and
    /// `ble-pair` still said "paired". A bond is on disk only with its long term key.
    #[test]
    fn a_bond_is_stored_only_with_a_long_term_key_45() {
        let stored = "[General]\nName=Pocket Cinema Camera 4K\nTrusted=true\n\n[LongTermKey]\nKey=00112233445566778899AABBCCDDEEFF\nAuthenticated=2\nEncSize=16\n";
        assert!(bond_stored(stored));
        let peripheral = "[General]\nTrusted=true\n[PeripheralLongTermKey]\nKey=00112233445566778899AABBCCDDEEFF\n";
        assert!(bond_stored(peripheral));
        assert!(!bond_stored(
            "[General]\nName=Pocket Cinema Camera 4K\nTrusted=true\n"
        ));
        assert!(!bond_stored("[LongTermKey]\nAuthenticated=2\n"));
        assert!(!bond_stored(""));
        assert_eq!(
            bond_info_path(
                std::path::Path::new("/var/lib/bluetooth"),
                "65:67:B1:2D:5E:1B",
                "B4:E3:F9:4B:12:08"
            ),
            std::path::PathBuf::from("/var/lib/bluetooth/65:67:B1:2D:5E:1B/B4:E3:F9:4B:12:08/info")
        );
    }

    #[test]
    fn the_control_write_is_a_write_request_45() {
        let req = control_write_request();
        assert!(
            matches!(req.op_type, bluer::gatt::WriteOp::Request),
            "{:?}",
            req.op_type
        );
        assert_eq!(req.offset, 0);
    }

    #[test]
    fn the_reconnect_backoff_doubles_up_to_30_s_45() {
        let mut d = RECONNECT_DELAY;
        let mut seen = vec![d.as_secs()];
        for _ in 0..6 {
            d = next_reconnect_delay(d);
            seen.push(d.as_secs());
        }
        assert_eq!(seen, vec![3, 6, 12, 24, 30, 30, 30]);
    }

    #[test]
    fn the_pin_is_six_digits_45() {
        assert_eq!(parse_passkey("123456\n").unwrap(), 123_456);
        assert_eq!(parse_passkey(" 012 345 ").unwrap(), 12_345);
        for bad in ["12345", "1234567", "12a456", "", "-12345"] {
            assert!(parse_passkey(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_address_is_the_colon_form_45() {
        assert_eq!(
            parse_address(" AA:BB:CC:DD:EE:0F ").unwrap().to_string(),
            "AA:BB:CC:DD:EE:0F"
        );
        assert!(parse_address("AA:BB:CC").is_err());
    }

    #[test]
    fn every_ble_uuid_constant_parses_45() {
        for u in [
            ccp::BLE_SERVICE_UUID,
            ccp::BLE_OUTGOING_CONTROL_UUID,
            ccp::BLE_INCOMING_CONTROL_UUID,
            ccp::BLE_CAMERA_STATUS_UUID,
            ccp::BLE_DEVICE_NAME_UUID,
            ccp::BLE_CAMERA_MODEL_UUID,
        ] {
            assert_eq!(uuid(u).to_string(), u);
        }
    }
}
