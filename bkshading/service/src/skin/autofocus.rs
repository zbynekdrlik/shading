//! The faces from the autofocus service on the camera (shading#90): it finds them for itself anyway
//! and knows whom it follows, so for a camera with `autofocus` in the config the service asks it
//! (`GET <autofocus>/api/faces`) instead of looking a second time. `always=true` makes it look while
//! it is switched off too, as long as somebody asks (since autofocus 0.9.4, an older one ignores it).
//!
//! Each camera has its own task, which asks only while that camera is measured and leaves the answer
//! in the [`SkinWatch`]; the preview worker takes what lies there and never waits for the network.

use std::time::Duration;

use serde::Deserialize;

use crate::config::CameraConfig;
use crate::preview::frame::RawFrame;
use crate::preview::store::{wall_clock_ms, Demand, PreviewStore};
use crate::skin::detector::Face;
use crate::skin::watch::SkinWatch;

/// How often a camera's autofocus is asked. An answer that takes longer is given up, so one lost
/// answer does not make the last one too old.
pub const ASK_EVERY: Duration = Duration::from_millis(500);
/// Faces of an older picture are not used, and so long the first answer is waited for.
pub const MAX_AGE_MS: u64 = 1_500;
/// A number further out than this is no place in a picture.
const FAR: f64 = 100_000.0;

/// The clock may be read a little before the answer beside it is written.
const LEAD_MS: u64 = 1_000;

/// Whether `at_ms` is at most `within_ms` ago. A time far ahead is from before a step of the clock.
pub(super) fn recent(at_ms: u64, now_ms: u64, within_ms: u64) -> bool {
    at_ms <= now_ms + LEAD_MS && now_ms.saturating_sub(at_ms) <= within_ms
}

/// The picture the boxes are in, when the answer does not say.
const PICTURE: Size = Size {
    width: 1920.0,
    height: 1080.0,
};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct Size {
    width: f64,
    height: f64,
}

/// `x`, `y` is the top left corner.
#[derive(Debug, Deserialize)]
struct Corner {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// `GET /api/faces` (autofocus, `crates/af-service/src/faces.rs`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    activity: String,
    faces: Vec<Corner>,
    #[serde(default)]
    locked: Option<usize>,
    /// The locked square is a person turned away.
    #[serde(default)]
    back: bool,
    /// The locked square is where the face was a moment ago (since 0.9.4).
    #[serde(default)]
    held: bool,
    /// Since 0.9.4, always.
    #[serde(default)]
    picture: Option<Size>,
    /// Since 0.9.4: missing = nobody has looked lately.
    #[serde(default)]
    age_ms: Option<u64>,
}

/// Faces found by autofocus.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    faces: Vec<Face>,
    picture: Size,
    /// Which of the faces autofocus follows.
    pub locked: Option<usize>,
    /// The followed person shows no face now, so there is nothing to read.
    pub hidden: bool,
    age_ms: u64,
}

impl Found {
    /// The faces in the pixels of `frame`.
    pub fn on(&self, frame: &RawFrame) -> Vec<Face> {
        let across = f64::from(frame.width) / self.picture.width;
        let down = f64::from(frame.height) / self.picture.height;
        let scaled = |f: &Face| Face {
            x: f.x * across,
            y: f.y * down,
            width: f.width * across,
            height: f.height * down,
        };
        self.faces.iter().map(scaled).collect()
    }
}

/// What came of one question.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    Faces(Found),
    /// It answered, but not with faces to go by: switched off, without frames, or not understood.
    Useless(String),
    /// No answer. The last one counts until it is too old.
    Silent(String),
}

/// Reads the body of an answer.
pub fn parse(body: &[u8]) -> Heard {
    let answer: Answer = match serde_json::from_slice(body) {
        Ok(answer) => answer,
        Err(e) => return Heard::Useless(format!("answer not understood: {e}")),
    };
    // Whether an empty list is an empty stage, or nobody looked: switched off, no pictures, a fixed
    // area instead of a face. Before 0.9.4 only the activity tells.
    let looking = match answer.picture {
        Some(_) => answer.age_ms.is_some(),
        None => answer.activity == "noface",
    };
    if answer.faces.is_empty() && !looking {
        return Heard::Useless(format!("it is not looking ({:?})", answer.activity));
    }
    let picture = answer.picture.unwrap_or(PICTURE);
    let side = |v: f64| (1.0..=FAR).contains(&v);
    let near = |v: f64| v.abs() <= FAR;
    let sound = side(picture.width)
        && side(picture.height)
        && answer.locked.is_none_or(|i| i < answer.faces.len())
        && answer.faces.iter().all(|f| {
            let sized = (0.0..=FAR).contains(&f.width) && (0.0..=FAR).contains(&f.height);
            sized && near(f.x) && near(f.y)
        });
    if !sound {
        return Heard::Useless("answer with impossible numbers".into());
    }
    let middle = |f: &Corner| Face {
        x: f.x + f.width / 2.0,
        y: f.y + f.height / 2.0,
        width: f.width,
        height: f.height,
    };
    Heard::Faces(Found {
        faces: answer.faces.iter().map(middle).collect(),
        picture,
        locked: answer.locked,
        hidden: answer.locked.is_some() && (answer.back || answer.held),
        age_ms: answer.age_ms.unwrap_or(0),
    })
}

/// Whose faces the next measurement uses.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    Autofocus(Found),
    /// The own detector, and why.
    Own(String),
    /// The first answer is still under way. Not waited for: an autofocus that is switched off says at
    /// first that nobody looked, so one measurement is made here before its faces come.
    Wait,
}

/// What one camera's autofocus said last.
#[derive(Debug, Default)]
pub struct Ear {
    /// The last answer and when it was asked for.
    answer: Option<(u64, Result<Found, String>)>,
    /// When a question last stayed without an answer, and why.
    silence: Option<(u64, String)>,
}

impl Ear {
    /// `asked_ms`: when the question went out.
    pub fn hear(&mut self, asked_ms: u64, heard: Heard) {
        match heard {
            Heard::Faces(found) => self.answer = Some((asked_ms, Ok(found))),
            Heard::Useless(why) => self.answer = Some((asked_ms, Err(why))),
            Heard::Silent(why) => self.silence = Some((asked_ms, why)),
        }
    }

    /// `began_ms`: when the camera began to be measured.
    pub fn choose(&self, began_ms: u64, now_ms: u64) -> Choice {
        let recent = |at: u64| recent(at, now_ms, MAX_AGE_MS);
        let answer = self.answer.as_ref().filter(|(at, _)| recent(*at));
        let young = |at: u64, found: &Found| {
            now_ms.saturating_sub(at).saturating_add(found.age_ms) <= MAX_AGE_MS
        };
        match answer {
            Some((at, Ok(found))) if young(*at, found) => {
                return Choice::Autofocus(found.clone());
            }
            Some((_, Ok(_))) => return Choice::Own("its faces are from an old picture".into()),
            Some((_, Err(why))) => return Choice::Own(why.clone()),
            None => {}
        }
        match self.silence.as_ref().filter(|(at, _)| recent(*at)) {
            Some((_, why)) => Choice::Own(why.clone()),
            None if recent(began_ms) => Choice::Wait,
            None => Choice::Own("no answer".into()),
        }
    }
}

/// Starts the asking for every camera that has a preview and an `autofocus`.
pub fn start(cameras: &[CameraConfig], previews: &PreviewStore) -> reqwest::Result<()> {
    // On the rig LAN, like the relays: never through a proxy.
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(ASK_EVERY)
        .build()?;
    for cam in cameras.iter().filter(|c| c.ndi_preview.is_some()) {
        let Some(base) = &cam.autofocus else {
            continue;
        };
        let url = format!("{}/api/faces?always=true", base.trim_end_matches('/'));
        tracing::info!(camera = %cam.id, url, "skin: autofocus is asked for the faces");
        previews.skin().listen(&cam.id);
        tokio::spawn(ask(client.clone(), url, cam.id.clone(), previews.clone()));
    }
    Ok(())
}

/// Asks while `cam` is measured: somebody wants its skin and its frames come.
async fn ask(client: reqwest::Client, url: String, cam: String, previews: PreviewStore) {
    let watch: &SkinWatch = previews.skin();
    let mut ticker = tokio::time::interval(ASK_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let now = wall_clock_ms();
        if watch.wanted(&cam, now) && previews.demand(&cam, now) != Demand::Nobody {
            let heard = question(&client, &url).await;
            tracing::debug!(cam, ?heard, "skin: autofocus asked");
            watch.heard(&cam, now, heard);
        }
    }
}

async fn question(client: &reqwest::Client, url: &str) -> Heard {
    let answer = match client.get(url).send().await {
        Ok(answer) => answer,
        Err(e) => return Heard::Silent(format!("no answer: {e}")),
    };
    let status = answer.status();
    if !status.is_success() {
        return Heard::Useless(format!("it answered {status}"));
    }
    match answer.bytes().await {
        Ok(body) => parse(&body),
        Err(e) => Heard::Silent(format!("no whole answer: {e}")),
    }
}
