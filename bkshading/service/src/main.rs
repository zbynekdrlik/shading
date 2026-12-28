//! `bkshading` — the shading-control aggregation service (issue 808, M1).
//!
//! Runs on the strih PC (Windows first, Linux after the frame-loss P0). Aggregates the
//! shading control of every configured camera (each reached through a `bkshading-relay` over
//! the LAN) into ONE operator web panel served at e.g. `strih.lan` — the 4+4 block layout
//! the owner specified (top: camera preview [placeholder in M1], bottom: shading parameters).
//! Multiplatform by design (pure axum/tokio/reqwest — no platform-specific deps).
//!
//! M1 scope: the service, its web panel skeleton, the config-driven camera list, and relay
//! aggregation. NDI preview (presenter tech) and cloudflare remote are M2+.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use bkshading::aggregator::Aggregator;
use bkshading::config::ServiceConfig;
use bkshading::http::{router, AppState};
use bkshading::preview::decimate::Decimator;
use bkshading::preview::wall::Wall;
use bkshading_proto::wire::FpsSync;
use clap::Parser;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How often the live-push pump snapshots the aggregate and publishes it to `/ws` clients
/// (issue 808 WS milestone). Matches the panel's former HTTP poll cadence (2 s) — shading is
/// about colour/exposure, not motion, so a couple of seconds is plenty.
const LIVE_PUSH_INTERVAL_MS: u64 = 2000;

/// How many pump cycles between reachability HEARTBEAT lines (issue 1309): 5 min / 2 s = 150. The
/// per-cycle `relay unreachable` WARN is gone (downgraded to `debug`); the pump instead logs ONE
/// line per reachability TRANSITION plus this periodic count, so a chronically-down relay stays
/// visible without the 365 KB/run spam.
const REACH_HEARTBEAT_CYCLES: u64 = 150;

#[derive(Parser, Debug)]
#[command(
    name = "bkshading",
    version,
    about = "Camera shading-control aggregation service (issue 808)"
)]
struct Args {
    /// Path to the camera-list TOML config. If omitted, starts with an empty camera list.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override the bind address from the config (host:port).
    #[arg(long)]
    bind: Option<String>,

    /// The panel layout file (shading#16: block order + hidden blocks, saved from the panel's
    /// ARRANGE mode). Default: `bkshading-layout.json` next to `--config`; without either the
    /// layout lives in memory only.
    #[arg(long, value_name = "FILE")]
    layout_file: Option<PathBuf>,

    /// Where the service keeps its on/off (`PUT /api/state`, rig-service contract v2,
    /// shading#54). Default: `bkshading-state.json` next to `--layout-file`, else next to
    /// `--config`; with none of the three the service is not switchable.
    #[arg(long, value_name = "FILE")]
    state_file: Option<PathBuf>,

    /// The panel's per-control usage log (shading#43, JSONL, kept 400 days). Default:
    /// `bkshading-usage.jsonl` next to `--layout-file`, else next to `--config`; with none of the
    /// three it lives in memory only.
    #[arg(long, value_name = "FILE")]
    usage_file: Option<PathBuf>,

    /// The venue's shading presets (shading#69, JSON). Default: `bkshading-presets.json` next to
    /// `--layout-file`, else next to `--config`; with none of the three they live in memory only.
    #[arg(long, value_name = "FILE")]
    presets_file: Option<PathBuf>,

    /// The venue's skin reference (shading#85, JSON). Default: `bkshading-skin.json` next to
    /// `--layout-file`, else next to `--config`; with none of the three it lives in memory only.
    #[arg(long, value_name = "FILE")]
    skin_file: Option<PathBuf>,

    /// The automatic grader's settings and looks (shading#90, JSON). Default: `bkshading-grade.json`
    /// next to `--layout-file`, else next to `--config`; with none of the three they live in memory
    /// only.
    #[arg(long, value_name = "FILE")]
    grade_file: Option<PathBuf>,

    /// The match of the cameras by the colour chart (shading#86, JSON). Default:
    /// `bkshading-chart.json` next to `--layout-file`, else next to `--config`; with none of the
    /// three it lives in memory only.
    #[arg(long, value_name = "FILE")]
    chart_file: Option<PathBuf>,

    /// Which cameras were asked to record on their cards (shading#87, JSON). Default:
    /// `bkshading-record.json` next to `--layout-file`, else next to `--config`; with none of the
    /// three it lives in memory only.
    #[arg(long, value_name = "FILE")]
    record_file: Option<PathBuf>,

    /// The venue's settings chosen in the panel (shading#98, JSON). Default:
    /// `bkshading-settings.json` next to `--layout-file`, else next to `--config`; with none of the
    /// three they live in memory only.
    #[arg(long, value_name = "FILE")]
    settings_file: Option<PathBuf>,

    /// Each camera's last colours (shading#100, JSON). Default: `bkshading-colors.json` next to
    /// `--layout-file`, else next to `--config`; with none of the three they live in memory only.
    #[arg(long, value_name = "FILE")]
    colors_file: Option<PathBuf>,

    /// mediabox's machine identity file (shading#54): when it is there it names the machine in
    /// `GET /api/status`; else the config's `[machine]` table.
    #[arg(long, value_name = "FILE", default_value = bkshading_proto::rig::MACHINE_FILE)]
    machine_file: PathBuf,

    /// Load this config file, print `ok: <N> cameras` and exit 0, or exit non-zero naming the
    /// file and the reason. Starts nothing and binds no port: camera-box runs it from the pinned
    /// release on its generated strih seed (shading#1, docs/CONTRACT.md).
    #[arg(long, value_name = "FILE", conflicts_with_all = ["config", "bind", "layout_file", "state_file", "usage_file", "presets_file", "skin_file", "grade_file", "chart_file", "record_file", "settings_file", "colors_file"])]
    check_config: Option<PathBuf>,
}

/// `--check-config`: load the file exactly as a service start would, then report.
fn check_config(path: &std::path::Path) -> Result<()> {
    let config = ServiceConfig::from_path(path)
        .map_err(|e| anyhow::anyhow!("config {} does not load: {e:#}", path.display()))?;
    println!("ok: {} cameras", config.cameras.len());
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    bkshading::memory::give_back_big_blocks();

    let args = Args::parse();
    if let Some(path) = &args.check_config {
        return check_config(path);
    }
    let mut config = match &args.config {
        Some(path) => ServiceConfig::from_path(path)?,
        None => {
            tracing::warn!("no --config given; starting with an empty camera list");
            ServiceConfig::empty()
        }
    };
    if let Some(bind) = args.bind {
        config.bind = bind;
    }
    config.machine_file = args.machine_file.clone();

    let addr: SocketAddr = config.bind.parse()?;

    let config = Arc::new(config);
    // issue 808: relays that announce themselves (a handheld SBC on venue WiFi).
    let registry = bkshading::registry::RelayRegistry::new();
    // shading#54: the on/off, next to the config unless --state-file says otherwise.
    let power = Arc::new(bkshading::power::ServicePower::open(
        bkshading::power::state_path(
            args.state_file.as_deref(),
            args.layout_file.as_deref(),
            args.config.as_deref(),
        ),
    ));
    // shading#87: before the first snapshot, so a camera that should record is judged from it on.
    let record = Arc::new(bkshading::record::RecordBook::open(
        bkshading::record::record_path(
            args.record_file.as_deref(),
            args.layout_file.as_deref(),
            args.config.as_deref(),
        ),
    ));
    // shading#98: the venue's settings chosen in the panel, before the first snapshot too.
    let settings = bkshading::settings::SettingsStore::open(
        bkshading::settings::settings_path(
            args.settings_file.as_deref(),
            args.layout_file.as_deref(),
            args.config.as_deref(),
        ),
        &config,
    );
    // shading#100: what each camera's corrector had last.
    let keep = bkshading::keep::ColorKeep::open(bkshading::keep::colors_path(
        args.colors_file.as_deref(),
        args.layout_file.as_deref(),
        args.config.as_deref(),
    ));
    let agg = Arc::new(
        Aggregator::with_registry(VERSION, registry.clone())?
            .with_power(power.clone())
            .with_record(record)
            .with_settings(settings)
            .with_keep(keep),
    );
    // shading#41: the HTTPS state exists before the first snapshot, so every push (the first
    // included) carries `tls`; its listener starts below, once the router exists.
    let tls_state = config.tls.as_ref().map(|tls| {
        let state = Arc::new(bkshading::tls::TlsState::new(&tls.name));
        agg.set_tls(Arc::clone(&state));
        state
    });

    // Start one preview worker per camera that has an NDI preview source (M2). Returns the
    // shared store the `preview.jpg` HTTP handler reads. Cameras without a preview name get
    // no worker (params-only blocks).
    // shading#109: on a strih with the switcher they come from its picture.
    let wall = config.vswitcher.as_ref().map(|_| Arc::<Wall>::default());
    let previews = bkshading::preview::start_all(&config, wall.as_ref());
    // An off service never connects a preview receiver (shading#54).
    power.apply_to_previews(&previews);
    // shading#90: the faces of the cameras whose autofocus finds them anyway.
    bkshading::skin::autofocus::start(&config.cameras, &previews)?;
    let preview_workers = config
        .cameras
        .iter()
        .filter(|c| c.ndi_preview.is_some())
        .count();

    // Live-push pump (issue 808 WS milestone): ONE background task snapshots the aggregate on a
    // fixed cadence and publishes it on a `watch` channel. Every `/ws` client fans out from this
    // single snapshot, so the relays are polled once per interval no matter how many panels are
    // open — the single-source-of-truth push the owner asked for. Seed the channel with an
    // initial snapshot so a client connecting before the first tick still gets current state.
    let initial = Arc::new(agg.snapshot(&config, &previews).await);
    let (live_tx, live_rx) = tokio::sync::watch::channel(initial);
    // issue 1337: share the publish handle so `set_params` can push an immediate confirmation over
    // the WS after a write (the pump also holds a clone for its ~2 s cadence snapshots).
    let live_tx = Arc::new(live_tx);
    // shading#25: the PGM/PVW tally from the strih tally service, only with a `[tally] url`.
    match config.tally.poll_url() {
        Some(url) => {
            tokio::spawn(bkshading::tally::run(
                url.to_string(),
                bkshading::tally::TALLY_POLL_INTERVAL,
                agg.clone(),
                live_tx.clone(),
            ));
        }
        None => tracing::info!("tally: off (no [tally] url in the config)"),
    }
    // shading#47: the expected shutter each camera is checked against (absent = no check).
    for (id, expected) in agg.settings().expected_shutters() {
        match expected {
            Some(s) => tracing::info!(camera = %id, "shutter check: expected 1/{s}"),
            None => tracing::warn!(camera = %id, source = ?agg.settings().current().source,
                "shutter check: off (no expected_shutter)"),
        }
    }
    for cam in &config.cameras {
        // shading#47: absent = a /api/status problem + WARN; a deliberate `{}` = off by choice.
        match cam.expected_display_lut.as_ref() {
            Some(t) if !t.is_empty() => {
                tracing::info!(camera = %cam.id, expected = ?t, "display LUT check: on")
            }
            Some(_) => {
                tracing::info!(camera = %cam.id, "display LUT check: off (expected_display_lut = {{}})")
            }
            None => {
                tracing::warn!(camera = %cam.id, "display LUT check: off (no expected_display_lut)")
            }
        }
    }
    {
        let agg = agg.clone();
        let config = config.clone();
        let live_tx = live_tx.clone();
        let previews = previews.clone();
        tokio::spawn(async move {
            let mut ticker =
                tokio::time::interval(std::time::Duration::from_millis(LIVE_PUSH_INTERVAL_MS));
            // issue 809: per-camera fps-sync alert state, so a mismatch / grab-config desync is
            // logged ONCE on transition (not every ~2 s pump cycle).
            let mut fps_alert_state: std::collections::HashMap<String, (FpsSync, bool)> =
                std::collections::HashMap::new();
            // issue 1309: per-camera reachability state, so the pump logs ONE line per reachability
            // transition + a periodic heartbeat (replacing the per-poll `relay unreachable` spam).
            let mut reach_state: std::collections::HashMap<String, bool> =
                std::collections::HashMap::new();
            let mut refused_relays = std::collections::HashSet::new();
            // issue 808: per-camera preview liveness, so a feed that stops (or comes back) is
            // logged ONCE per transition.
            let mut preview_state: std::collections::HashMap<String, bool> =
                std::collections::HashMap::new();
            let mut shutter_alerts: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut lut_alerts = bkshading::monitor::LutAlerts::default();
            let mut record_alarms = std::collections::HashMap::new();
            let mut cycle: u64 = 0;
            ticker.tick().await; // consume the immediate first tick (channel is already seeded)
            loop {
                ticker.tick().await;
                // shading#54: a switched-off service polls no relay; `PUT /api/state` published
                // the off view, and the pump resumes at the first tick after `on`.
                if !agg.power().is_on() {
                    continue;
                }
                cycle = cycle.wrapping_add(1);
                let (fresh, polled_from) = agg.snapshot_timed(&config, &previews).await;
                let snapshot = Arc::new(fresh);
                // issue 809: telemetry — surface a camera fps mismatch or a config-vs-capture
                // grab desync in the log (with the cross-reference to capture_rate_health), on
                // transition only.
                for line in bkshading::monitor::fps_alert_transitions(
                    &mut fps_alert_state,
                    &snapshot.cameras,
                ) {
                    tracing::warn!("{line}");
                }
                // shading#47: a camera's shutter against the configured expected one, on
                // transition only.
                for (alert, line) in bkshading::monitor::shutter_alert_transitions(
                    &mut shutter_alerts,
                    &snapshot.cameras,
                ) {
                    if alert {
                        tracing::warn!("{line}");
                    } else {
                        tracing::info!("{line}");
                    }
                }
                // shading#47: a camera's display LUT state against the configured one, on
                // transition only.
                for (alert, line) in
                    bkshading::monitor::lut_alert_transitions(&mut lut_alerts, &snapshot.cameras)
                {
                    if alert {
                        tracing::warn!("{line}");
                    } else {
                        tracing::info!("{line}");
                    }
                }
                // issue 1309: relay reachability — one info line per transition, plus a heartbeat.
                for line in
                    bkshading::monitor::reach_transitions(&mut reach_state, &snapshot.cameras)
                {
                    tracing::info!("{line}");
                }
                // shading#39: one info line when a relay port starts or stops refusing.
                for line in
                    bkshading::monitor::refusal_transitions(&mut refused_relays, &snapshot.cameras)
                {
                    tracing::info!("{line}");
                }
                // issue 808: preview liveness — one info line per live/stale flip.
                for line in
                    bkshading::monitor::preview_transitions(&mut preview_state, &snapshot.cameras)
                {
                    tracing::info!("{line}");
                }
                if cycle.is_multiple_of(REACH_HEARTBEAT_CYCLES) {
                    tracing::info!(
                        "{}",
                        bkshading::monitor::reach_heartbeat_line(&snapshot.cameras)
                    );
                }
                // shading#27 + shading#25: merged with the view it replaces, the write stamps and
                // the tally, all read under the channel's lock (`send_modify` also notifies with
                // no receivers; the AppState keeps one alive anyway).
                agg.publish_snapshot(&live_tx, (*snapshot).clone(), polled_from);
                // shading#87: judged at the publish, so read from what was published.
                let live = live_tx.borrow().clone();
                for (alert, line) in
                    bkshading::monitor::record_transitions(&mut record_alarms, &live.cameras)
                {
                    if alert {
                        tracing::warn!("{line}");
                    } else {
                        tracing::info!("{line}");
                    }
                }
                agg.record().save_soon().await;
            }
        });
    }

    // shading#16: the venue's panel layout, next to the config unless --layout-file says otherwise.
    let layout_path =
        bkshading::layout::layout_path(args.layout_file.as_deref(), args.config.as_deref());
    let layout = bkshading::layout::LayoutStore::open(layout_path);

    // shading#43: the panel's usage log, beside the layout file unless --usage-file says otherwise.
    let usage = bkshading::usage::UsageStore::open(
        bkshading::usage::usage_path(
            args.usage_file.as_deref(),
            args.layout_file.as_deref(),
            args.config.as_deref(),
        ),
        bkshading::usage::now_ms(),
    );

    // shading#69: the venue's presets, beside the layout file unless --presets-file says otherwise.
    let presets = bkshading::presets::PresetStore::open(bkshading::presets::presets_path(
        args.presets_file.as_deref(),
        args.layout_file.as_deref(),
        args.config.as_deref(),
    ));

    // shading#85: the venue's skin reference, beside the presets.
    let skin_reference =
        bkshading::skin::reference::ReferenceStore::open(bkshading::skin::reference::skin_path(
            args.skin_file.as_deref(),
            args.layout_file.as_deref(),
            args.config.as_deref(),
        ));

    // shading#90: the automatic grader, beside the presets.
    let grade_file = bkshading::grade::store::grade_path(
        args.grade_file.as_deref(),
        args.layout_file.as_deref(),
        args.config.as_deref(),
    );
    // shading#136: the record of the situation lies beside its file.
    let situation = grade_file
        .as_ref()
        .map(|f| f.with_file_name(bkshading::grade::situation::DEFAULT_SITUATION_FILE));
    let grade =
        bkshading::grade::run::Grader::new(bkshading::grade::store::GradeStore::open(grade_file))
            .with_situation(bkshading::grade::situation::Situation::open(situation));

    // shading#86: the match of the cameras, beside the presets.
    let chart = bkshading::chart::store::ChartStore::open(bkshading::chart::store::chart_path(
        args.chart_file.as_deref(),
        args.layout_file.as_deref(),
        args.config.as_deref(),
    ));

    // shading#68: the named panels' machine OBS, read over obs-websocket.
    let obs = bkshading::obs::ObsWatch::new(&config.panels);
    bkshading::obs::start(&config.panels, obs.clone());

    let state = AppState {
        agg,
        config,
        previews,
        live: live_rx,
        live_tx,
        registry,
        layout,
        usage,
        lifecycle: bkshading::lifecycle::LifecycleLog::new(),
        presets,
        skin_reference,
        grade,
        chart,
        presence: bkshading::presence::PresenceTable::new(),
        obs,
    };

    // shading#129: while the venue is live the automatic writes nothing by itself.
    bkshading::grade::venue::start(
        &state.config.venue,
        &state.grade.venue,
        state.agg.power(),
        bkshading::grade::venue::POLL_INTERVAL,
    );
    bkshading::grade::situation::start(&state);
    bkshading::grade::run::start(&state);
    bkshading::keep::start(
        state.agg.clone(),
        state.config.clone(),
        state.live_tx.clone(),
    );

    tracing::info!(
        version = VERSION,
        %addr,
        cameras = state.config.cameras.len(),
        preview_workers,
        layout_file = %state
            .layout
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(memory)".into()),
        "bkshading service starting"
    );
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let mut app = router(state.clone());
    // shading#82: the page /view's picture, only with `[vswitcher]`.
    match state.config.vswitcher.as_ref().zip(wall) {
        Some((v, wall)) => {
            let period = Decimator::new(state.config.preview.fps).min_interval_ms();
            let period = std::time::Duration::from_millis(period);
            app = app.merge(bkshading::view::start(v, power, wall, period));
        }
        None => tracing::info!("shading picture: off (no [vswitcher] in the config)"),
    }
    // shading#41: with `[tls]`, the same router also over HTTPS on the `[tls]` port, its
    // certificate kept by ACME. Without it nothing below runs and nothing changes.
    match (&state.config.tls, &tls_state) {
        (Some(tls), Some(tls_state)) => {
            bkshading::tls::start(tls, app.clone(), addr.ip(), Arc::clone(tls_state));
        }
        _ => tracing::info!("HTTPS: off (no [tls] in the config)"),
    }
    // ConnectInfo: the relay registration keeps the announcing peer's address (issue 808).
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    bkshading::https::stop_listener(
        tls_state.as_ref().and_then(|tls| tls.https()),
        std::time::Duration::from_secs(1),
        std::time::Duration::from_secs(3),
    )
    .await;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("bkshading service shutting down");
}
