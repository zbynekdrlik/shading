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
use futures::{pin_mut, StreamExt};

use super::{BleLink, BleLinkError, BleSink};

/// One GATT write's bound; a camera that does not take a packet in 2 s is not answering.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// One connect attempt's bound (BlueZ's own LE connect gives up at about 20-40 s).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the services may take to resolve after a connect.
const SERVICES_TIMEOUT: Duration = Duration::from_secs(15);
/// The pause between connect attempts while the camera is off or out of range.
const RECONNECT_DELAY: Duration = Duration::from_secs(3);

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
        handle.spawn(run(address, device_name, sink, outgoing.clone()));
        BluezLink { handle, outgoing }
    }
}

impl BleLink for BluezLink {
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
            match tokio::time::timeout(WRITE_TIMEOUT, ch.write(&packet)).await {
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

async fn run(
    address: Address,
    device_name: String,
    sink: BleSink,
    outgoing: Arc<Mutex<Option<Characteristic>>>,
) {
    let mut last_error: Option<String> = None;
    loop {
        let why = match connect_once(address, &device_name, &sink, &outgoing).await {
            Ok(why) => why,
            Err(e) => format!("{e:#}"),
        };
        *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = None;
        sink.disconnected(&why);
        // One line per new reason, not one per retry every 3 s.
        if last_error.as_deref() != Some(why.as_str()) {
            tracing::warn!(%address, why = %why, "Bluetooth camera not connected; retrying every {} s", RECONNECT_DELAY.as_secs());
            last_error = Some(why);
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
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

/// One connection: until the link drops. `Ok(reason)` = it was up and ended.
async fn connect_once(
    address: Address,
    device_name: &str,
    sink: &BleSink,
    outgoing: &Arc<Mutex<Option<Characteristic>>>,
) -> Result<String> {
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
    if !device.is_connected().await? {
        tokio::time::timeout(CONNECT_TIMEOUT, device.connect())
            .await
            .map_err(|_| anyhow!("connect timed out after {} s", CONNECT_TIMEOUT.as_secs()))?
            .context("connect failed (camera off, out of range or Bluetooth off on the camera)")?;
    }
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
    let incoming = chars
        .incoming
        .notify()
        .await
        .context("cannot subscribe to Incoming Camera Control")?;
    let status: Option<_> = match &chars.status {
        Some(ch) => Some(
            ch.notify()
                .await
                .context("cannot subscribe to Camera Status")?,
        ),
        None => None,
    };
    *outgoing.lock().unwrap_or_else(|p| p.into_inner()) = Some(chars.outgoing.clone());
    sink.connected(model);
    pin_mut!(events, incoming);
    let status = futures::stream::iter(status).flatten();
    pin_mut!(status);
    loop {
        tokio::select! {
            ev = events.next() => match ev {
                Some(DeviceEvent::PropertyChanged(DeviceProperty::Connected(false))) | None => {
                    return Ok("the camera disconnected".into());
                }
                Some(_) => {}
            },
            v = incoming.next() => match v {
                Some(bytes) => sink.incoming(&bytes),
                None => return Ok("the camera's notifications ended".into()),
            },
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

/// The one-time pairing: find the camera, pair (BlueZ asks this agent for the passkey the camera
/// shows), trust it so the relay reconnects without asking, connect once and read its model.
pub async fn pair(address: Address, pin: PinSource, timeout: Duration) -> Result<String> {
    let (session, adapter) = adapter().await?;
    let pin_timeout = timeout;
    let agent = bluer::agent::Agent {
        request_default: true,
        request_passkey: Some(Box::new(move |req| {
            let pin = pin.clone();
            Box::pin(async move {
                if req.device != address {
                    // Only the camera being paired gets an answer, never another device in range.
                    tracing::warn!(device = %req.device, "refused a PIN request from another device");
                    return Err(bluer::agent::ReqError::Rejected);
                }
                tracing::info!(device = %req.device, "the camera asks for its PIN");
                match tokio::time::timeout(pin_timeout, read_pin(pin, pin_timeout)).await {
                    Ok(Ok(pin)) => Ok(pin),
                    Ok(Err(e)) => {
                        eprintln!("{e:#}");
                        Err(bluer::agent::ReqError::Rejected)
                    }
                    Err(_) => {
                        eprintln!("no PIN within {} s", pin_timeout.as_secs());
                        Err(bluer::agent::ReqError::Canceled)
                    }
                }
            })
        })),
        ..Default::default()
    };
    let _agent = session.register_agent(agent).await?;
    find_device(&adapter, address, timeout).await?;
    let device = adapter.device(address)?;
    if device.is_paired().await? {
        eprintln!("{address} is already paired");
    } else {
        // BlueZ's own pairing timeout is long; bound it by the PIN wait plus a connect.
        tokio::time::timeout(timeout + CONNECT_TIMEOUT, device.pair())
            .await
            .map_err(|_| {
                anyhow!(
                    "pairing did not finish in {} s",
                    (timeout + CONNECT_TIMEOUT).as_secs()
                )
            })?
            .context("pairing failed (wrong PIN, or the camera's Bluetooth menu closed)")?;
    }
    device.set_trusted(true).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
