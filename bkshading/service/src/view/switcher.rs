//! The layout of the shading picture between the page `/view` and vswitcher (shading#82).
//!
//! vswitcher's API refuses web pages from elsewhere, so the page asks this service: `GET
//! /api/view/layout` (WebSocket, [`ViewNews`]) tells it the layout, `POST /api/view/command` takes a
//! [`ViewRequest`]. Only the view `shading` goes through, and only what the editor offers
//! ([`ViewState::check`]). One connection to vswitcher serves all pages, for as long as one is open
//! and the service is on. Its rules are in vswitcher's `docs/API.md`, "WebSocket".
//!
//! The large picture of `/view-big` (shading#150) has all of this a second time, for its own view
//! ([`BIG`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::extract::State as Shared;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use bkshading_proto::view::{
    Away, Layout, Lut, Source, ViewAnswer, ViewNews, ViewRequest, ViewState,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::Message as Text;

use super::{while_wanted, Counted, Rest};
use crate::power::ServicePower;
use crate::preview::wall::{Places, Wall};

/// Where the page hears the layout, and where it sends its commands.
pub const LAYOUT_WS_URL: &str = "/api/view/layout";
pub const COMMAND_URL: &str = "/api/view/command";
pub const BIG_LAYOUT_WS_URL: &str = "/api/view-big/layout";
pub const BIG_COMMAND_URL: &str = "/api/view-big/command";

/// How vswitcher's log calls this service.
const CLIENT: &str = "shading";

/// A page's view of vswitcher, the only one that goes through there, and the page's routes.
pub(super) struct Which {
    view: &'static str,
    layout_url: &'static str,
    command_url: &'static str,
}

pub(super) const MULTIVIEW: Which = Which {
    view: "shading",
    layout_url: LAYOUT_WS_URL,
    command_url: COMMAND_URL,
};

/// Since vswitcher 1.13.0 (vswitcher#129).
pub(super) const BIG: Which = Which {
    view: "shading-big",
    layout_url: BIG_LAYOUT_WS_URL,
    command_url: BIG_COMMAND_URL,
};

/// vswitcher speaks every second. Nothing for so long and the connection is dead; it is also how
/// long a command waits for its answer.
const SILENCE: Duration = Duration::from_secs(3);
/// How often a page hears that the service lives.
const ALIVE: Duration = Duration::from_secs(1);
/// A page that takes nothing for so long is gone.
const DEAD: Duration = Duration::from_secs(10);
/// Commands on their way to vswitcher. There is one operator with one mouse.
const MOST_ORDERS: usize = 8;

/// A command for vswitcher, and where its answer goes.
type Order = (ViewRequest, oneshot::Sender<ViewAnswer>);

/// What the pages of one view share.
struct Hub {
    view: &'static str,
    news: watch::Sender<ViewNews>,
    pages: watch::Sender<usize>,
    /// The way into the present connection. What is sent there after its end fails at once, so no
    /// command waits for a later connection.
    orders: Mutex<Option<mpsc::Sender<Order>>>,
    /// Hears where the cameras are in the previews' picture (shading#109); of one view only.
    wall: Option<Arc<Wall>>,
}

impl Hub {
    fn places(&self, places: Option<Option<Places>>) {
        if let Some(wall) = &self.wall {
            wall.places(places);
        }
    }

    /// `detail` is for the log.
    fn say(&self, news: ViewNews, detail: &str) {
        self.news.send_if_modified(|last| {
            let differs = *last != news;
            if differs {
                match &news {
                    ViewNews::Away { why } => {
                        tracing::info!(view = self.view, ?why, detail, "no shading layout");
                    }
                    _ if matches!(last, ViewNews::Away { .. }) => {
                        tracing::info!(view = self.view, "vswitcher tells the shading layout");
                    }
                    _ => {}
                }
                *last = news;
            }
            differs
        });
    }
}

/// The routes for the page, and the task behind them.
pub(super) fn start(
    which: &Which,
    address: &str,
    power: Arc<ServicePower>,
    wall: Option<Arc<Wall>>,
) -> Router {
    let starting = ViewNews::Away {
        why: Away::Starting,
    };
    let hub = Arc::new(Hub {
        view: which.view,
        news: watch::channel(starting).0,
        pages: watch::channel(0).0,
        orders: Mutex::new(None),
        wall: wall.clone(),
    });
    if let Some(wall) = wall {
        tokio::spawn(follow_for_previews(hub.clone(), wall));
    }
    tokio::spawn(link(hub.clone(), socket_url(address), power));
    Router::new()
        .route(which.layout_url, get(upgrade))
        .route(which.command_url, post(command))
        .with_state(hub)
}

/// vswitcher's WebSocket at `address`, which the config has checked.
fn socket_url(address: &str) -> String {
    let mut url = reqwest::Url::parse(address).expect("the config takes only http://<host>:<port>");
    url.set_path("/api/v1/ws");
    // the parser has written the scheme in small letters
    url.as_str().replacen("http", "ws", 1)
}

/// The previews count as one more page for as long as somebody asks for them.
async fn follow_for_previews(hub: Arc<Hub>, wall: Arc<Wall>) {
    let mut takers = wall.takers().subscribe();
    while takers.wait_for(|n| *n > 0).await.is_ok() {
        let _counted = Counted::new(&hub.pages);
        if takers.wait_for(|n| *n == 0).await.is_err() {
            return;
        }
    }
}

/// Keeps the connection to vswitcher while it is wanted.
async fn link(hub: Arc<Hub>, url: String, power: Arc<ServicePower>) {
    let say = |rest| {
        let nobody = matches!(rest, Rest::Nobody);
        hub.places((!nobody).then_some(None));
        let End(why, detail) = match rest {
            Rest::Nobody => End(Away::Starting, "nobody watches".into()),
            Rest::ServiceOff => End(Away::ServiceOff, String::new()),
            Rest::Lost(end) => end,
        };
        hub.say(ViewNews::Away { why }, &detail);
    };
    while_wanted(&hub.pages, &power, || talk(&hub, &url), say).await;
}

/// Why a connection ended: for the page, and for the log.
struct End(Away, String);

impl End {
    fn silent(detail: impl ToString) -> Self {
        Self(Away::NoAnswer, detail.to_string())
    }

    fn unreadable(detail: impl ToString) -> Self {
        Self(Away::Unreadable, detail.to_string())
    }
}

/// What of vswitcher's messages matters here. It may add more to them at any time.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Said {
    State {
        state: Whole,
    },
    Change {
        rev: u64,
        set: Parts,
    },
    Result {
        id: String,
        ok: bool,
        error: Option<Value>,
    },
    Alive {
        rev: u64,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Whole {
    rev: u64,
    #[serde(flatten)]
    parts: Parts,
}

/// The parts of its state that this service follows. A change has only those that changed, each whole.
#[derive(Deserialize)]
struct Parts {
    /// By name. Only the page's own is read: another one says nothing about it.
    views: Option<HashMap<String, Value>>,
    sources: Option<Vec<Source>>,
    grading: Option<Grading>,
    /// Since vswitcher 1.9.0 (shading#132).
    luts: Option<Vec<Lut>>,
    /// Since vswitcher 0.13 (vswitcher#41). Never changed by a command.
    previews: Option<Layout>,
}

#[derive(Deserialize)]
struct Grading {
    source: String,
}

/// The state as vswitcher last told it.
struct Followed {
    rev: u64,
    /// Without a layout the pages have nothing to show; the previews go on.
    layout: Option<Layout>,
    sources: Vec<Source>,
    grading: Option<String>,
    luts: Vec<Lut>,
    previews: Option<Layout>,
}

impl Followed {
    /// What the editor shows, if it can.
    fn view(&self) -> Result<ViewState, (Away, &'static str)> {
        let bad = |detail| (Away::Unreadable, detail);
        let layout = self.layout.clone();
        let layout = layout.ok_or((Away::NoView, "vswitcher does not have it"))?;
        if !layout.is_sound() {
            return Err(bad("a layout that does not hold together"));
        }
        Ok(ViewState {
            layout,
            sources: self.sources.clone(),
            grading: self.grading.clone().ok_or(bad("no grading"))?,
            luts: self.luts.clone(),
        })
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// One connection to vswitcher.
struct Talk<'a> {
    hub: &'a Hub,
    socket: Socket,
    followed: Option<Followed>,
    /// Since when the whole state is on its way: from the beginning, or after a missed change.
    owed: Option<Instant>,
    /// The commands without an answer.
    waiting: HashMap<String, oneshot::Sender<ViewAnswer>>,
    commands: u64,
}

/// Connects, and follows vswitcher until the connection ends; says why it did.
async fn talk(hub: &Hub, url: &str) -> End {
    let socket = match timeout(SILENCE, tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((socket, _))) => socket,
        Ok(Err(e)) => return End::silent(e),
        Err(_) => return End::silent("no answer to the connection"),
    };
    let talk = Talk {
        hub,
        socket,
        followed: None,
        owed: Some(Instant::now()),
        waiting: HashMap::new(),
        commands: 0,
    };
    let Err(end) = talk.run().await;
    end
}

impl Talk<'_> {
    async fn run(mut self) -> Result<std::convert::Infallible, End> {
        self.send(json!({"type": "hello", "client": CLIENT}))
            .await?;
        let (sender, mut orders) = mpsc::channel(MOST_ORDERS);
        *self.hub.orders.lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                message = timeout_at(heard + SILENCE, self.socket.next()) => {
                    let message = message.map_err(|_| End::silent("it is silent"))?;
                    let message = message.ok_or_else(|| End::silent("it closed"))?;
                    // its pings are answered by the library
                    if let Text::Text(text) = message.map_err(End::silent)? {
                        self.hear(&text).await?;
                    }
                    heard = Instant::now();
                }
                // this function holds no sender, but the hub does until the next connection
                Some(order) = orders.recv() => self.order(order).await?,
            }
        }
    }

    async fn send(&mut self, message: Value) -> Result<(), End> {
        let sent = timeout(SILENCE, self.socket.send(Text::Text(message.to_string()))).await;
        sent.map_err(|_| End::silent("it takes nothing"))?
            .map_err(End::silent)
    }

    /// The layout of this view, `None` when vswitcher does not have it.
    fn layout(&self, mut views: HashMap<String, Value>) -> Result<Option<Layout>, End> {
        let own = views.remove(self.hub.view);
        own.map(serde_json::from_value)
            .transpose()
            .map_err(End::unreadable)
    }

    async fn hear(&mut self, text: &str) -> Result<(), End> {
        match serde_json::from_str(text).map_err(End::unreadable)? {
            Said::State { state } => {
                let parts = state.parts;
                self.followed = Some(Followed {
                    rev: state.rev,
                    layout: self.layout(parts.views.unwrap_or_default())?,
                    sources: parts
                        .sources
                        .ok_or_else(|| End::unreadable("a state without sources"))?,
                    grading: parts.grading.map(|g| g.source),
                    luts: parts.luts.unwrap_or_default(),
                    previews: parts.previews,
                });
                self.owed = None;
                self.tell()
            }
            Said::Change { rev, set } => {
                let layout = set.views.map(|views| self.layout(views)).transpose()?;
                let Some(followed) = self.followed.as_mut().filter(|_| self.owed.is_none()) else {
                    return Ok(());
                };
                if rev != followed.rev + 1 {
                    return self.ask_again(rev).await;
                }
                followed.rev = rev;
                if let Some(layout) = layout {
                    followed.layout = layout;
                }
                if let Some(sources) = set.sources {
                    followed.sources = sources;
                }
                if let Some(grading) = set.grading {
                    followed.grading = Some(grading.source);
                }
                if let Some(luts) = set.luts {
                    followed.luts = luts;
                }
                if set.previews.is_some() {
                    followed.previews = set.previews;
                }
                self.tell()
            }
            Said::Alive { rev } => {
                let missed = match self.owed {
                    // it may be lost; this word may also have been on its way before the question
                    Some(since) => since.elapsed() >= ALIVE,
                    None => self.followed.as_ref().is_some_and(|f| f.rev != rev),
                };
                if missed {
                    return self.ask_again(rev).await;
                }
                Ok(())
            }
            Said::Result { id, ok, error } => {
                if let Some(answer) = self.waiting.remove(&id) {
                    // the change came before its result, so the pages have it already
                    let _ = answer.send(answer_of(ok, error.unwrap_or_default()));
                }
                Ok(())
            }
            Said::Other => Ok(()),
        }
    }

    /// Something was missed: `rev` does not follow, or the whole state did not come.
    async fn ask_again(&mut self, rev: u64) -> Result<(), End> {
        let have = self.followed.as_ref().map(|f| f.rev);
        tracing::warn!(
            ?have,
            rev,
            "missed something of vswitcher, asking for its state"
        );
        self.owed = Some(Instant::now());
        self.send(json!({"type": "state"})).await
    }

    fn tell(&self) -> Result<(), End> {
        if let Some(followed) = &self.followed {
            let previews = followed.previews.as_ref();
            let places = previews.and_then(|layout| Places::of(layout, &followed.sources));
            self.hub.places(Some(places));
            match followed.view() {
                Ok(state) => self.hub.say(ViewNews::State(state), ""),
                Err((why, detail)) => {
                    self.hub.say(ViewNews::Away { why }, detail);
                }
            }
        }
        Ok(())
    }

    /// Checks the command against the newest layout, and sends it.
    async fn order(&mut self, (request, answer): Order) -> Result<(), End> {
        if answer.is_closed() {
            // the page has been told that it was not answered, so it must not be done later
            return Ok(());
        }
        // the page may be gone; then nobody hears the answer
        let Some(Ok(state)) = self.followed.as_ref().map(Followed::view) else {
            let _ = answer.send(ViewAnswer::NotSent);
            return Ok(());
        };
        if let Err(detail) = state.check(&request) {
            tracing::warn!(?request, detail, "not passed on to vswitcher");
            let _ = answer.send(ViewAnswer::NotAllowed { detail });
            return Ok(());
        }
        let command = request.command;
        tracing::info!(view = self.hub.view, ?command, "shading layout");
        self.waiting.retain(|_, answer| !answer.is_closed());
        self.commands += 1;
        let id = self.commands.to_string();
        let mut message = json!(command);
        message["type"] = "command".into();
        message["id"] = id.as_str().into();
        message["args"]["view"] = self.hub.view.into();
        self.waiting.insert(id, answer);
        self.send(message).await
    }
}

fn answer_of(ok: bool, error: Value) -> ViewAnswer {
    if ok {
        return ViewAnswer::Done;
    }
    let word = |name: &str| error[name].as_str().unwrap_or_default().to_owned();
    let (code, text) = (word("code"), word("message"));
    tracing::warn!(code, text, "vswitcher refused a command");
    // it was too late for the command and has left it out, or does not know
    if code == "unavailable" {
        return ViewAnswer::Unanswered;
    }
    ViewAnswer::Refused {
        detail: format!("{code}: {text}"),
    }
}

/// `POST /api/view/command`: 200 with a [`ViewAnswer`], also for a refusal (a browser writes every
/// other status into its console).
async fn command(
    Shared(hub): Shared<Arc<Hub>>,
    Json(request): Json<ViewRequest>,
) -> Json<ViewAnswer> {
    let orders = hub.orders.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (answer, answered) = oneshot::channel();
    let sent = orders.is_some_and(|orders| orders.try_send((request, answer)).is_ok());
    if !sent {
        return Json(ViewAnswer::NotSent);
    }
    // the connection that ends takes the answer with it
    let answer = timeout(SILENCE, answered).await;
    Json(match answer {
        Ok(Ok(answer)) => answer,
        _ => ViewAnswer::Unanswered,
    })
}

async fn upgrade(Shared(hub): Shared<Arc<Hub>>, ws: WebSocketUpgrade) -> Response {
    // the page says nothing here
    ws.max_message_size(64)
        .on_upgrade(move |socket| async move {
            let _counted = Counted::new(&hub.pages);
            serve(&hub, socket).await;
        })
}

/// Tells one page the news until it goes.
async fn serve(hub: &Hub, mut socket: WebSocket) {
    let mut news = hub.news.subscribe();
    news.mark_changed();
    let mut alive = tokio::time::interval(ALIVE);
    loop {
        let message = tokio::select! {
            changed = news.changed() => match changed {
                Ok(()) => news.borrow_and_update().clone(),
                Err(_) => return,
            },
            _ = alive.tick() => ViewNews::Alive,
            said = socket.recv() => match said {
                Some(Ok(Frame::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
        };
        let text = json!(message).to_string();
        match timeout(DEAD, socket.send(Frame::Text(text.into()))).await {
            Ok(Ok(())) => {}
            _ => return,
        }
    }
}
