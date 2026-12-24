//! The previews' picture from the program to the [`Wall`] (shading#109), one for each wish.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bkshading_picture::message::{Message, State};
use tokio::time::{sleep_until, timeout, Instant};

use super::{while_wanted, Rest};
use crate::power::ServicePower;
use crate::preview::wall::Wall;

/// The workers thin the pictures to their period again, and one that came a moment too soon would
/// be left out.
const SPARE: Duration = Duration::from_millis(20);
/// A program that was asked and has a share answers within the writer's step, a fifth of a second.
const ANSWER: Duration = Duration::from_secs(3);

pub(super) fn start(wall: Arc<Wall>, socket: PathBuf, period: Duration, power: Arc<ServicePower>) {
    let idle = wall.clone();
    tokio::spawn(async move { idle.watch_idle().await });
    tokio::spawn(async move {
        let say = |rest| match rest {
            Rest::Nobody => wall.no_picture(None),
            Rest::ServiceOff => wall.no_picture(Some("the service is off")),
            Rest::Lost(why) => {
                let why: String = why;
                wall.no_picture(Some(&why));
            }
        };
        let connect = || take(&wall, &socket, period);
        while_wanted(wall.takers(), &power, connect, say).await;
    });
}

/// One connection to the program, until it ends; says why it did.
#[cfg(unix)]
async fn take(wall: &Wall, socket: &Path, period: Duration) -> String {
    let lost = |e: std::io::Error| format!("{}: {e}", socket.display());
    let (mut messages, mut asks) = match bkshading_picture::reader::connect(socket).await {
        Ok(connected) => connected,
        Err(e) => return lost(e),
    };
    let mut next = Instant::now();
    // whether there is a share, as far as the program has said
    let mut live = true;
    loop {
        wall.wished().await;
        sleep_until(next).await;
        if let Err(e) = asks.key().await {
            return lost(e);
        }
        loop {
            let message = if live {
                match timeout(ANSWER, messages.next()).await {
                    Ok(message) => message,
                    Err(_) => return "the program does not answer".into(),
                }
            } else {
                // it answers when there is a share again
                messages.next().await
            };
            let message = match message {
                Ok(message) => message,
                Err(e) => return lost(e),
            };
            match Message::decode(&message) {
                Ok(Message::Raw(head, _)) => {
                    next = Instant::now() + period + SPARE;
                    wall.show(head, message);
                    break;
                }
                Ok(Message::Status(state, detail)) => {
                    live = matches!(state, State::Live | State::Starting);
                    if !live {
                        wall.no_picture(Some(detail));
                    }
                }
                // not of this socket
                Ok(Message::Picture(..) | Message::Clock { .. }) | Err(_) => {}
            }
        }
    }
}

#[cfg(not(unix))]
async fn take(_: &Wall, _: &Path, _: Duration) -> String {
    "bkshading-picture runs on Linux".into()
}
