//! `bkshading-relay` — the cambox/SBC camera relay (issue 808, shading#6).
//!
//! Runs ON the box the camera's USB-C cable is plugged into (a cambox such as cam1, or a
//! mini SBC on a handheld cage). Drives the local Blackmagic camera through the official
//! Blackmagic REST API over the camera's own USB CDC-NCM network link (shading#6; it used the
//! `gphoto2` CLI over PTP before) and exposes its shading over a small HTTP API that the
//! `bkshading` aggregation service polls. It cross-builds for the arm64 SBC.
//!
//! `--transport ble` (shading#45; owner exception 14.12.2026, the gimbal handheld only) drives the
//! camera over Bluetooth LE instead, because the gimbal holds the camera's USB-C; the HTTP API is
//! the same. `bkshading-relay ble-pair --ble-address <MAC>` pairs the camera once (the PIN the
//! camera shows), `bkshading-relay ble-scan` lists Blackmagic cameras in range.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use bkshading_proto::bluetooth::RelayTransport;
use bkshading_relay::admin::{rootfs::SystemRoot, BleAdmin, BleRadio, LinkPause};
use bkshading_relay::http::Backend;
use bkshading_relay::power::{machine_from_env, GatedLink, RelayPower, RigInfo, StateStore};
use bkshading_relay::transport::{
    parse_camera_addr, parse_capture_fps_env, parse_min_read_interval_env, CameraLocator,
    CameraSession, DEFAULT_MIN_READ_INTERVAL_MS,
};
use bkshading_relay::{http, register};
use clap::{Parser, Subcommand, ValueEnum};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser, Debug)]
#[command(
    name = "bkshading-relay",
    version,
    about = "Cambox/SBC USB relay for Blackmagic shading (issue 808)"
)]
struct Args {
    /// Address:port to bind the relay HTTP API on.
    #[arg(long, default_value = "0.0.0.0:8771")]
    bind: String,

    /// The camera's REST address, `host[:port]` (shading#6). Unset: the relay finds the camera
    /// itself — the DHCP server on its `cdc_ncm` USB network link (systemd-networkd's lease).
    /// Also read from `BKSHADING_CAMERA`.
    #[arg(long, env = "BKSHADING_CAMERA")]
    camera: Option<String>,

    /// Announce this relay to the venue shading service at this URL (issue 808), e.g.
    /// `http://strih.lan:8770/api/relays/register`. A handheld SBC on venue WiFi uses it so the
    /// service never needs the SBC's DHCP address; a cambox relay runs without it. Also read from
    /// `BKSHADING_REGISTER_URL`.
    #[arg(long, env = "BKSHADING_REGISTER_URL")]
    register_url: Option<String>,

    /// The id announced with `--register-url` (default: this box's hostname, e.g. handheld-1).
    #[arg(long, env = "BKSHADING_RELAY_ID")]
    relay_id: Option<String>,

    /// How the relay reaches the camera: `rest` (the camera's USB-C link, the default) or `ble`
    /// (Bluetooth LE, shading#45: the gimbal handheld, whose USB-C the gimbal holds; needs
    /// `--ble-address` and a one-time `ble-pair`). Also read from `BKSHADING_TRANSPORT`.
    #[arg(long, value_enum, env = "BKSHADING_TRANSPORT", default_value_t = TransportArg::Rest)]
    transport: TransportArg,

    /// The camera's Bluetooth address (`AA:BB:CC:DD:EE:FF`) for `--transport ble`. Also read from
    /// `BKSHADING_BLE_ADDRESS`.
    #[arg(long, env = "BKSHADING_BLE_ADDRESS")]
    ble_address: Option<String>,

    /// The machine identity file mediabox writes (rig-service contract v2, shading#54). When it is
    /// there it names the machine in `GET /api/status`; else `--machine-name`.
    #[arg(long, default_value = bkshading_proto::rig::MACHINE_FILE)]
    machine_file: std::path::PathBuf,

    /// The machine's rig name when no machine file names it (`cam2`, `cam3-shading`), never
    /// derived from the hostname. Also read from `BKSHADING_MACHINE_NAME`.
    #[arg(long, env = "BKSHADING_MACHINE_NAME")]
    machine_name: Option<String>,

    /// The machine's IPv4 addresses on the rig networks, comma-separated, with
    /// `--machine-name`. Also read from `BKSHADING_MACHINE_ADDRESSES`.
    #[arg(long, env = "BKSHADING_MACHINE_ADDRESSES")]
    machine_addresses: Option<String>,

    /// The one IPv4 address besides this box itself that may use `/api/focus` and
    /// `/api/focus-assist` (shading#94): the cambox autofocus runs on while the relay runs on the
    /// Orange. Unset or not a rig address: this box only. Also read from `BKSHADING_FOCUS_PEER`.
    #[arg(long, env = "BKSHADING_FOCUS_PEER")]
    focus_peer: Option<String>,

    /// Where a handheld keeps its on/off (`PUT /api/state`, shading#54), written in a rw window
    /// of the read-only root. A cambox is never switchable.
    #[arg(long, default_value = bkshading_relay::power::RELAY_STATE_FILE)]
    state_file: std::path::PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum TransportArg {
    Rest,
    Ble,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Pair the camera over Bluetooth once (shading#45). Turn Bluetooth on in the camera's Setup
    /// menu; the camera then shows a 6-digit PIN, typed here or written to `--pin-file`.
    BlePair {
        /// The camera's Bluetooth address (see `ble-scan`).
        #[arg(long, env = "BKSHADING_BLE_ADDRESS")]
        ble_address: String,
        /// Read the PIN from this file (polled) instead of stdin, for a pairing without a
        /// terminal: write the 6 digits into it when the camera shows them.
        #[arg(long)]
        pin_file: Option<std::path::PathBuf>,
        /// Give up after this many seconds (scan + waiting for the PIN).
        #[arg(long, default_value_t = 120)]
        timeout_s: u64,
    },
    /// List Blackmagic cameras in Bluetooth range (their address and name).
    BleScan {
        /// How long to scan.
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    if let Some(cmd) = args.command {
        return run_command(cmd).await;
    }
    let addr: SocketAddr = args.bind.parse()?;

    // issue 809: report the box's actual capture-mode fps to the service. The relay runs on the
    // cambox, so it reads the SAME CAMERA_BOX_CAPTURE_FPS the appliance uses to request its grab
    // rate — no appliance change. Unset -> None -> the service falls back to the static config.
    let capture_fps = parse_capture_fps_env(std::env::var("CAMERA_BOX_CAPTURE_FPS").ok());

    // issue 1229: the read floor keeps the relay quiet on the camera's USB link: `/api/state` is
    // served from a cache between real reads (the default is bus-friendly; env only tunes it).
    let min_read_interval_ms =
        parse_min_read_interval_env(std::env::var("BKSHADING_RELAY_MIN_READ_INTERVAL_MS").ok())
            .unwrap_or(DEFAULT_MIN_READ_INTERVAL_MS);

    tracing::info!(
        version = VERSION,
        %addr,
        ?capture_fps,
        min_read_interval_ms,
        transport = ?args.transport,
        "bkshading-relay starting"
    );
    // shading#54: the on/off. A handheld keeps it in its state file; a cambox is never switchable
    // (its root and its relay lifecycle are camera-box's).
    let handheld = bkshading_relay::admin::admin_allowed(std::path::Path::new(
        bkshading_relay::admin::CAMBOX_MARKER,
    ));
    let power = Arc::new(if handheld {
        RelayPower::open(StateStore {
            path: args.state_file.clone(),
            root: Arc::new(SystemRoot),
            ro_retry: bkshading_relay::admin::rootfs::ro_retry(),
        })
    } else {
        RelayPower::fixed(bkshading_relay::power::CAMBOX_NOT_SWITCHABLE)
    });
    let rig = RigInfo {
        machine_file: args.machine_file.clone(),
        machine_config: machine_from_env(
            args.machine_name.as_deref(),
            args.machine_addresses.as_deref(),
        ),
        ..RigInfo::new(VERSION)
    };
    let mut link: Option<Arc<dyn LinkPause>> = None;
    let backend: Backend = match args.transport {
        TransportArg::Rest => {
            // shading#6: a fixed camera address when given, else discovery on the cdc_ncm link.
            let locator = match args.camera.as_deref().filter(|c| !c.trim().is_empty()) {
                Some(raw) => {
                    CameraLocator::Fixed(parse_camera_addr(raw).map_err(anyhow::Error::msg)?)
                }
                None => CameraLocator::discover(),
            };
            tracing::info!(?locator, "camera locator");
            Arc::new(
                CameraSession::new(locator, VERSION)
                    .with_capture_fps(capture_fps)
                    .with_min_read_interval_ms(min_read_interval_ms),
            )
            .into()
        }
        TransportArg::Ble => {
            let raw = args
                .ble_address
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("--transport ble needs --ble-address"))?;
            if args.camera.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                tracing::warn!("--camera / BKSHADING_CAMERA is ignored with --transport ble");
            }
            let (backend, l) = ble_backend(raw, capture_fps)?;
            link = Some(l);
            backend
        }
    };
    // shading#45: the Bluetooth controls of the panel (pairing by the web PIN, the transport
    // switch). The configured address counts in REST mode too (a switch back to Bluetooth).
    let admin = BleAdmin::new(
        match args.transport {
            TransportArg::Rest => RelayTransport::Rest,
            TransportArg::Ble => RelayTransport::Ble,
        },
        args.ble_address
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string),
        ble_radio(),
        Arc::new(SystemRoot),
    );
    if let Some(l) = link {
        // An off relay never connects: the link is paused before it comes up, and a pairing's
        // resume leaves it paused while off (shading#54).
        power.set_link(l.clone());
        admin.set_link(Arc::new(GatedLink {
            inner: l,
            power: power.clone(),
        }));
    }
    // A cambox serves no Bluetooth controls (no routes, `bluetooth: null`).
    let admin = if handheld {
        let admin = Arc::new(admin);
        // The configured camera's advertised name for the panel's connection line (BlueZ's
        // cache; blocking, so on its own thread, never delaying the start).
        let a = admin.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("ble-name".into())
            .spawn(move || a.learn_advertised_name())
        {
            // Cosmetic (the panel then names the camera by its address): never a reason to stop.
            tracing::warn!(error = %e, "cannot start the thread reading the camera's Bluetooth name");
        }
        Some(admin)
    } else {
        tracing::info!(
            marker = bkshading_relay::admin::CAMBOX_MARKER,
            "a cambox: the Bluetooth controls are off (handheld only)"
        );
        None
    };
    // issue 1309: log the startup camera-detect result so the journal records, at boot, whether a
    // camera answers — the relay logs every write + online/offline transition from here on. (A
    // BLE link is still connecting at this point; it logs its own "link up".)
    // An off relay reads nothing from its camera (shading#54).
    if power.is_on() {
        let b = backend.clone();
        let detected = tokio::task::spawn_blocking(move || b.detect())
            .await
            .unwrap_or(None);
        tracing::info!(camera = ?detected, "startup camera detect");
    } else {
        tracing::info!("the relay is switched off: no startup camera detect");
    }
    // issue 808 (owner 28.10.2026): a handheld announces itself to the shading service instead of
    // the service dialling a fixed SBC address. A bad flag fails the start by name.
    if let Some(url) = args
        .register_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
    {
        let target = register::parse_register_url(url.trim()).map_err(anyhow::Error::msg)?;
        let id = match args.relay_id.filter(|i| !i.trim().is_empty()) {
            Some(id) => id.trim().to_string(),
            None => std::fs::read_to_string("/etc/hostname")
                .map(|h| h.trim().to_string())
                .unwrap_or_default(),
        };
        if !register::valid_relay_id(&id) {
            anyhow::bail!("invalid relay id {id:?} for --register-url (set --relay-id)");
        }
        tracing::info!(id = %id, host = %target.host, port = target.port, "announcing to the shading service");
        let p = power.clone();
        tokio::spawn(register::run(target, id, addr.port(), move || p.is_on()));
    }
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let mut api = http::RelayApi::new(backend)
        .with_power(power)
        .with_rig(rig)
        .with_focus_peer(http::focus::focus_peer(args.focus_peer.as_deref()));
    if let Some(admin) = admin {
        api = api.with_admin(admin);
    }
    // ConnectInfo: `PUT /api/state` logs its caller (shading#54), and `/api/focus` answers only
    // this box itself and the focus peer, so without it every focus request is refused (shading#74).
    axum::serve(
        listener,
        api.router()
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("bkshading-relay shutting down");
}

/// The Bluetooth session and its link (shading#45). The name the camera shows in its Bluetooth
/// menu is `shading <hostname>`.
#[cfg(all(feature = "ble", target_os = "linux"))]
fn ble_backend(
    raw_address: &str,
    capture_fps: Option<i64>,
) -> Result<(Backend, Arc<dyn LinkPause>)> {
    use bkshading_relay::transport::ble::bluez::{parse_address, BluezLink};
    use bkshading_relay::transport::ble::BleSession;
    let address = parse_address(raw_address)?;
    let host = std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_string())
        .unwrap_or_default();
    let session = Arc::new(BleSession::new(VERSION).with_capture_fps(capture_fps));
    let link = BluezLink::spawn(
        tokio::runtime::Handle::current(),
        address,
        format!("shading {host}").trim().to_string(),
        session.sink(),
    );
    let link = Arc::new(link);
    session.set_link(link.clone());
    // The session's clock: reconnect-dumps after a write burst, periodic, after a link up with no
    // values (the camera sends its state only on a new connection, shading#45).
    let clock = session.clone();
    std::thread::Builder::new()
        .name("ble-maintain".into())
        .spawn(move || loop {
            clock.maintain();
            std::thread::sleep(std::time::Duration::from_millis(250));
        })?;
    tracing::info!(%address, "camera over Bluetooth LE (shading#45)");
    Ok((session.into(), link))
}

#[cfg(not(all(feature = "ble", target_os = "linux")))]
fn ble_backend(
    _raw_address: &str,
    _capture_fps: Option<i64>,
) -> Result<(Backend, Arc<dyn LinkPause>)> {
    anyhow::bail!("this relay was built without Bluetooth LE (the `ble` feature, Linux only)")
}

/// The radio of the panel's pairing and transport switch (shading#45).
#[cfg(all(feature = "ble", target_os = "linux"))]
fn ble_radio() -> Option<Arc<dyn BleRadio>> {
    use bkshading_relay::transport::ble::bluez::BluezRadio;
    Some(Arc::new(BluezRadio::new(tokio::runtime::Handle::current())))
}

#[cfg(not(all(feature = "ble", target_os = "linux")))]
fn ble_radio() -> Option<Arc<dyn BleRadio>> {
    None
}

#[cfg(all(feature = "ble", target_os = "linux"))]
async fn run_command(cmd: Command) -> Result<()> {
    use bkshading_relay::transport::ble::bluez::{pair, parse_address, scan, PinSource};
    match cmd {
        Command::BlePair {
            ble_address,
            pin_file,
            timeout_s,
        } => {
            let address = parse_address(&ble_address)?;
            let pin = pin_file.map_or(PinSource::Stdin, PinSource::File);
            let model = pair(address, pin, std::time::Duration::from_secs(timeout_s)).await?;
            println!("paired {address}: {model}");
        }
        Command::BleScan { seconds } => {
            let found = scan(seconds).await?;
            if found.is_empty() {
                println!("no Blackmagic camera in Bluetooth range (Bluetooth on in the camera's Setup menu?)");
            }
            for (a, name) in found {
                println!("{a}  {name}");
            }
        }
    }
    Ok(())
}

#[cfg(not(all(feature = "ble", target_os = "linux")))]
async fn run_command(_cmd: Command) -> Result<()> {
    anyhow::bail!("this relay was built without Bluetooth LE (the `ble` feature, Linux only)")
}
