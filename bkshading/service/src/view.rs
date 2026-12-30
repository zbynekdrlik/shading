//! The shading picture for the page `/view` (shading#82): from the socket of `bkshading-picture` to
//! `GET /api/view/ws`, by `wstack-view` (shading#126). Exists only with `[vswitcher]` in the config.
//! Its layout is [`switcher`]'s, and the previews' picture is `previews`'. The page `/view-big`
//! (shading#150) has one source large: another picture on a socket of its own, the same way. The sound of
//! the multiview is [`listen`]'s.

pub mod listen;
mod previews;
pub mod switcher;

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use tokio::sync::watch;
use wstack_view::{Rates, Upgrade, View};

use crate::power::ServicePower;
use crate::preview::wall::Wall;

/// Where the page's WebSocket is.
pub const VIEW_WS_URL: &str = "/api/view/ws";
pub const BIG_WS_URL: &str = "/api/view-big/ws";

/// From a lost connection to the next attempt.
const AGAIN: Duration = Duration::from_secs(1);

/// `[vswitcher]`: the video switcher of this venue. Absent = no shading picture.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VswitcherConfig {
    /// Its API, `http://<host>:<port>`: the layout of the picture is kept there.
    pub address: String,
    /// The socket of `bkshading-picture` on this machine.
    #[serde(default = "default_socket")]
    pub picture_socket: PathBuf,
    /// Its socket for the large picture of one source (shading#150).
    #[serde(default = "default_big_picture_socket")]
    pub big_picture_socket: PathBuf,
    /// Its socket for the previews (shading#109).
    #[serde(default = "default_previews_socket")]
    pub previews_socket: PathBuf,
}

fn default_socket() -> PathBuf {
    bkshading_picture::DEFAULT_SOCKET.into()
}

fn default_big_picture_socket() -> PathBuf {
    bkshading_picture::DEFAULT_BIG_SOCKET.into()
}

fn default_previews_socket() -> PathBuf {
    bkshading_picture::DEFAULT_PREVIEWS_SOCKET.into()
}

/// The routes for the two pages, and the tasks behind them. `wall` gets the previews' picture, one in
/// `period` at most (shading#109).
pub fn start(
    config: &VswitcherConfig,
    power: Arc<ServicePower>,
    wall: Arc<Wall>,
    period: Duration,
) -> Router {
    tracing::info!(vswitcher = %config.address, socket = %config.picture_socket.display(),
        big = %config.big_picture_socket.display(), "shading picture: on, at /view and /view-big");
    let picture = |socket| {
        let view = View::only_while(power.watch(), socket, &Rates::default());
        // nobody logs in here, so a page stays until it goes
        get(move |page: Upgrade| async move { view.answer(page, std::future::pending()) })
    };
    let multiview = picture(&config.picture_socket);
    let big = picture(&config.big_picture_socket);
    let socket = config.previews_socket.clone();
    previews::start(wall.clone(), socket, period, power.clone());
    Router::new()
        .route(VIEW_WS_URL, multiview)
        .route(BIG_WS_URL, big)
        .merge(listen::start(
            vswitcher_url(&config.address, "/api/v1/listen/program"),
            power.clone(),
        ))
        .merge(switcher::start(
            &switcher::MULTIVIEW,
            &config.address,
            power.clone(),
            Some(wall),
        ))
        .merge(switcher::start(
            &switcher::BIG,
            &config.address,
            power,
            None,
        ))
}

/// A WebSocket of vswitcher at `address`, which the config has checked.
fn vswitcher_url(address: &str, path: &str) -> String {
    let mut url = reqwest::Url::parse(address).expect("the config takes only http://<host>:<port>");
    url.set_path(path);
    // the parser has written the scheme in small letters
    url.as_str().replacen("http", "ws", 1)
}

/// Why there is no connection now.
enum Rest<T> {
    Nobody,
    ServiceOff,
    /// It ended, or was never made.
    Lost(T),
}

/// Makes a connection again and again for as long as somebody wants it and the service is on, and
/// lets go of it at once when that ends. For good: the callers hold what `wanted` and `power` are in.
async fn while_wanted<T, F: Future<Output = T>>(
    wanted: &watch::Sender<usize>,
    power: &ServicePower,
    connect: impl Fn() -> F,
    say: impl Fn(Rest<T>),
) {
    let mut wanted = wanted.subscribe();
    let mut on = power.watch();
    loop {
        if *wanted.borrow_and_update() == 0 {
            // the next one shall not hear why the last connection ended
            say(Rest::Nobody);
        }
        if wanted.wait_for(|n| *n > 0).await.is_err() {
            return;
        }
        if !*on.borrow_and_update() {
            say(Rest::ServiceOff);
            tokio::select! {
                _ = on.wait_for(|on| *on) => {}
                _ = wanted.wait_for(|n| *n == 0) => {}
            }
            continue;
        }
        tokio::select! {
            why = connect() => say(Rest::Lost(why)),
            _ = wanted.wait_for(|n| *n == 0) => continue,
            _ = on.wait_for(|on| !*on) => continue,
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Somebody who wants a connection, counted for as long as this lives.
struct Counted<'a>(&'a watch::Sender<usize>);

impl<'a> Counted<'a> {
    fn new(wanted: &'a watch::Sender<usize>) -> Self {
        wanted.send_modify(|n| *n += 1);
        Self(wanted)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}
