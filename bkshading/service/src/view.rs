//! The shading picture for the page `/view` (shading#82): from the socket of `bkshading-picture` to
//! `GET /api/view/ws`. Exists only with `[vswitcher]` in the config. Its layout is [`switcher`]'s.
//!
//! The connection to the program lasts while somebody watches and the service is on, because the
//! program works on the graphics card for as long as it lasts. Every viewer reads the same ring of
//! the last [`RING`] pictures. One that falls out of it goes on at the next key picture, so it costs
//! the others nothing and the service no memory.

mod previews;
pub mod switcher;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::extract::State as Shared;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use bkshading_picture::message::{Ask, Message, State};
use bkshading_picture::unix_ns;
use bytes::Bytes;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, watch, Notify};

use crate::power::ServicePower;
use crate::preview::wall::Wall;

/// Where the page's WebSocket is.
pub const VIEW_WS_URL: &str = "/api/view/ws";

/// How many pictures a viewer may be behind: about a quarter of a second.
const RING: usize = 8;
/// From a lost program to the next attempt, and how often the service's on/off is looked at.
const AGAIN: Duration = Duration::from_secs(1);
/// A viewer that takes nothing for so long is gone.
const DEAD: Duration = Duration::from_secs(10);
/// The page's questions are nine bytes at most.
const LONGEST_QUESTION: usize = 64;

/// `[vswitcher]`: the video switcher of this venue. Absent = no shading picture.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VswitcherConfig {
    /// Its API, `http://<host>:<port>`: the layout of the picture is kept there.
    pub address: String,
    /// The socket of `bkshading-picture` on this machine.
    #[serde(default = "default_socket")]
    pub picture_socket: PathBuf,
    /// Its socket for the previews (shading#109).
    #[serde(default = "default_previews_socket")]
    pub previews_socket: PathBuf,
}

fn default_socket() -> PathBuf {
    bkshading_picture::DEFAULT_SOCKET.into()
}

fn default_previews_socket() -> PathBuf {
    bkshading_picture::DEFAULT_PREVIEWS_SOCKET.into()
}

/// What the viewers share.
struct Hub {
    /// Whole messages, as they came from the program.
    pictures: broadcast::Sender<Bytes>,
    /// The last word on how the way stands, encoded.
    status: watch::Sender<Bytes>,
    viewers: watch::Sender<usize>,
    /// Somebody needs a key picture.
    key: Notify,
}

impl Hub {
    fn say(&self, state: State, detail: &str) {
        let message = Bytes::from(Message::Status(state, detail).encode());
        self.status.send_if_modified(|last| {
            let news = *last != message;
            if news {
                tracing::info!(?state, detail, "shading picture");
                *last = message;
            }
            news
        });
    }
}

/// The route for the page, and the task behind it. `wall` gets the previews' picture, one in
/// `period` at most (shading#109).
pub fn start(
    config: &VswitcherConfig,
    power: Arc<ServicePower>,
    wall: Arc<Wall>,
    period: Duration,
) -> Router {
    let starting = Message::Status(State::Starting, "").encode();
    let hub = Arc::new(Hub {
        pictures: broadcast::channel(RING).0,
        status: watch::channel(starting.into()).0,
        viewers: watch::channel(0).0,
        key: Notify::new(),
    });
    tracing::info!(vswitcher = %config.address, socket = %config.picture_socket.display(),
        "shading picture: on, at /view");
    tokio::spawn(link(
        hub.clone(),
        config.picture_socket.clone(),
        power.clone(),
    ));
    previews::start(
        wall.clone(),
        config.previews_socket.clone(),
        period,
        power.clone(),
    );
    Router::new()
        .route(VIEW_WS_URL, get(upgrade))
        .with_state(hub)
        .merge(switcher::start(&config.address, power, wall))
}

/// Why there is no connection now.
enum Rest<T> {
    Nobody,
    ServiceOff,
    /// It ended, or was never made.
    Lost(T),
}

/// Makes a connection again and again for as long as somebody watches and the service is on, and
/// lets go of it at once when that ends.
async fn while_wanted<T, F: Future<Output = T>>(
    viewers: &watch::Sender<usize>,
    power: &ServicePower,
    connect: impl Fn() -> F,
    say: impl Fn(Rest<T>),
) {
    let mut viewers = viewers.subscribe();
    loop {
        if *viewers.borrow_and_update() == 0 {
            // the next one shall not hear why the last connection ended
            say(Rest::Nobody);
        }
        if viewers.wait_for(|n| *n > 0).await.is_err() {
            return;
        }
        if power.is_on() {
            tokio::select! {
                why = connect() => say(Rest::Lost(why)),
                _ = viewers.wait_for(|n| *n == 0) => continue,
                () = off(power) => continue,
            }
        } else {
            say(Rest::ServiceOff);
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// Keeps the connection to the program while it is wanted.
async fn link(hub: Arc<Hub>, socket: PathBuf, power: Arc<ServicePower>) {
    let say = |rest| match rest {
        Rest::Nobody => hub.say(State::Starting, ""),
        Rest::ServiceOff => hub.say(State::ServiceOff, ""),
        Rest::Lost((state, why)) => {
            let why: String = why;
            hub.say(state, &why);
        }
    };
    while_wanted(&hub.viewers, &power, || take(&hub, &socket), say).await;
}

async fn off(power: &ServicePower) {
    while power.is_on() {
        tokio::time::sleep(AGAIN).await;
    }
}

/// One connection to the program: gives its messages to the viewers until it ends, and says why.
#[cfg(unix)]
async fn take(hub: &Hub, socket: &Path) -> (State, String) {
    let lost = |e: std::io::Error| (State::NoProgram, format!("{}: {e}", socket.display()));
    let (mut messages, mut asks) = match bkshading_picture::reader::connect(socket).await {
        Ok(connected) => connected,
        Err(e) => return lost(e),
    };
    hub.say(State::Starting, "");
    loop {
        let message = tokio::select! {
            message = messages.next() => message,
            () = hub.key.notified() => match asks.key().await {
                Ok(()) => continue,
                Err(e) => Err(e),
            },
        };
        let message = match message {
            Ok(message) => message,
            Err(e) => return lost(e),
        };
        match Message::decode(&message) {
            Ok(Message::Picture(..)) => {
                // no receiver: the last viewer is just going
                let _ = hub.pictures.send(message);
            }
            Ok(Message::Status(state, detail)) => hub.say(state, detail),
            // the program has no clock of its own to tell, and the reader has checked the rest
            Ok(Message::Clock { .. } | Message::Raw(..)) | Err(_) => {}
        }
    }
}

#[cfg(not(unix))]
async fn take(_: &Hub, _: &Path) -> (State, String) {
    (State::NoProgram, "bkshading-picture runs on Linux".into())
}

async fn upgrade(Shared(hub): Shared<Arc<Hub>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(LONGEST_QUESTION)
        .on_upgrade(move |socket| async move {
            let viewer = Viewer {
                hub: &hub,
                _counted: Counted::new(&hub.viewers),
            };
            tracing::info!(viewers = *hub.viewers.borrow(), "a viewer of /view came");
            let why = viewer.serve(socket).await;
            tracing::info!(why, "a viewer of /view went");
        })
}

/// An open page, counted for as long as this lives.
struct Counted<'a>(&'a watch::Sender<usize>);

impl<'a> Counted<'a> {
    fn new(pages: &'a watch::Sender<usize>) -> Self {
        pages.send_modify(|n| *n += 1);
        Self(pages)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

struct Viewer<'a> {
    hub: &'a Hub,
    _counted: Counted<'a>,
}

impl Viewer<'_> {
    /// Until the page goes; says why it did.
    async fn serve(&self, mut socket: WebSocket) -> &'static str {
        let hub = self.hub;
        let mut pictures = hub.pictures.subscribe();
        let mut status = hub.status.subscribe();
        status.mark_changed();
        // a decoder starts at a key picture, here and after a gap
        let mut wait_for_key = true;
        hub.key.notify_one();
        loop {
            let message = tokio::select! {
                // the order matters: the status that ends the pictures comes after the last one
                biased;
                question = socket.recv() => match question {
                    Some(Ok(Frame::Binary(question))) => match Ask::decode(&question) {
                        Ok(Ask::Key) => {
                            hub.key.notify_one();
                            continue;
                        }
                        Ok(Ask::Clock(asked)) => Message::Clock { asked, unix_ns: unix_ns() }.encode(),
                        Err(_) => return "it asked something unknown",
                    },
                    Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => return "closed",
                    Some(Ok(_)) => continue,
                },
                picture = pictures.recv() => match picture {
                    Ok(picture) if wait_for_key && !Message::is_key(&picture) => continue,
                    Ok(picture) => {
                        wait_for_key = false;
                        picture.into()
                    }
                    Err(RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "a viewer of /view is behind");
                        pictures = pictures.resubscribe();
                        wait_for_key = true;
                        hub.key.notify_one();
                        continue;
                    }
                    Err(RecvError::Closed) => return "the service ends",
                },
                changed = status.changed() => match changed {
                    Ok(()) => status.borrow_and_update().to_vec(),
                    Err(_) => return "the service ends",
                },
            };
            match tokio::time::timeout(DEAD, socket.send(Frame::Binary(message))).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return "closed",
                Err(_) => return "it takes nothing",
            }
        }
    }
}
