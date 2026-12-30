//! The sound of the program for the page `/view` (shading#148): from vswitcher's
//! `/api/v1/listen/program` to `GET /api/view/listen`. The packets go through as they came, in the form
//! of `wstack-listen`, whose player the page has. One connection to vswitcher serves all pages, only
//! while one listens and the service is on: vswitcher encodes only then.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use futures::StreamExt;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, watch};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{Error, Message};
use wstack_listen::send::{newest, within, Beat, Line};

use super::{while_wanted, Counted, Rest};
use crate::power::ServicePower;

pub const LISTEN_URL: &str = "/api/view/listen";

/// vswitcher says something at least every second.
const SILENCE: Duration = Duration::from_secs(3);
/// Half a second. A page that is behind goes on with the newest ones long before.
const KEPT: usize = 25;
/// A page only answers pings and says goodbye.
const LONGEST: usize = 1024;

const NO_ANSWER: &str = "Zvuk neprichádza, vswitcher neodpovedá.";
const TOO_OLD: &str = "Tento vswitcher zvuk neposiela, treba jeho novšiu verziu.";
const SERVICE_OFF: &str = "Shading je vypnutý, preto nejde ani zvuk.";

struct Sound {
    pages: watch::Sender<usize>,
    packets: broadcast::Sender<Bytes>,
    /// Why there is none, in Slovak; empty while there is, or while it only begins.
    why: watch::Sender<String>,
}

impl Sound {
    fn say(&self, why: &str) {
        self.why.send_if_modified(|now| {
            let is_new = now != why;
            if is_new {
                tracing::info!(why, "sound of the program");
                why.clone_into(now);
            }
            is_new
        });
    }

    /// One connection to vswitcher, until it ends. Gives what a page is told then.
    async fn follow(&self, url: &str) -> &'static str {
        let connected = timeout(SILENCE, tokio_tungstenite::connect_async(url)).await;
        let mut vswitcher = match connected {
            Ok(Ok((socket, _))) => socket,
            Ok(Err(Error::Http(answer))) if answer.status().as_u16() == 404 => return TOO_OLD,
            Ok(Err(e)) => {
                tracing::debug!("no sound of vswitcher: {e}");
                return NO_ANSWER;
            }
            Err(_) => return NO_ANSWER,
        };
        while let Ok(Some(Ok(message))) = timeout(SILENCE, vswitcher.next()).await {
            match message {
                Message::Binary(packet) => {
                    self.say("");
                    // nobody has it when the last page has just gone
                    let _ = self.packets.send(packet.into());
                }
                // an empty one says only that vswitcher is there
                Message::Text(why) if !why.is_empty() => self.say(&why),
                _ => {}
            }
        }
        NO_ANSWER
    }
}

/// The route for the page, and the task behind it. `url` is vswitcher's.
pub(super) fn start(url: String, power: Arc<ServicePower>) -> Router {
    let sound = Arc::new(Sound {
        pages: watch::channel(0).0,
        packets: broadcast::channel(KEPT).0,
        why: watch::channel(String::new()).0,
    });
    let link = sound.clone();
    tokio::spawn(async move {
        let say = |rest| {
            link.say(match rest {
                Rest::Nobody => "",
                Rest::ServiceOff => SERVICE_OFF,
                Rest::Lost(why) => why,
            });
        };
        while_wanted(&link.pages, &power, || link.follow(&url), say).await;
    });
    Router::new()
        .route(LISTEN_URL, get(upgrade))
        .with_state(sound)
}

async fn upgrade(State(sound): State<Arc<Sound>>, page: WebSocketUpgrade) -> Response {
    page.max_message_size(LONGEST)
        .on_upgrade(move |page| async move {
            let _counted = Counted::new(&sound.pages);
            // it ends with the page, which is no fault
            let _ = serve(&sound, page).await;
        })
}

/// Gives one page the sound until it goes.
async fn serve(sound: &Sound, mut page: WebSocket) -> Result<(), axum::Error> {
    let mut packets = sound.packets.subscribe();
    let mut why = sound.why.subscribe();
    why.mark_changed();
    let mut line = Line::new();
    loop {
        let next = tokio::select! {
            packet = newest(&mut packets) => match packet {
                Ok(packet) if line.takes() => Frame::Binary(packet),
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return Ok(()),
            },
            Ok(()) = why.changed() => {
                let now = why.borrow_and_update().clone();
                line.silent((!now.is_empty()).then(|| now.clone()));
                Frame::Text(now.into())
            }
            beat = line.beat() => match beat {
                Beat::Ping(number) => Frame::Ping(number.into()),
                Beat::Say(why) => Frame::Text(why.into()),
                Beat::Gone => return Ok(()),
            },
            said = page.recv() => {
                match said.transpose()? {
                    Some(Frame::Pong(number)) => line.pong(&number),
                    Some(Frame::Close(_)) | None => return Ok(()),
                    Some(_) => line.heard(),
                }
                continue;
            }
        };
        if !within(page.send(next)).await {
            return Ok(());
        }
    }
}
