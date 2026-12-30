//! vswitcher for the tests (shading#82): its WebSocket and its views `shading` and `shading-big`, as `vswitcher-sim`
//! 0.12.2 answers them (crates/vs-server/src/ws.rs and crates/vs-core/src/layouts.rs there), and
//! nothing else. The program of the same name in `examples/` runs it for the E2E.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::time::{interval, sleep_until, Instant};

const SILENCE: Duration = Duration::from_secs(3);

/// What it does wrong, for a test.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Well,
    /// It says nothing more and keeps the connections, as behind a network that stands still.
    Silent,
    /// It does what it is told and never sends the result.
    NoResults,
    /// It refuses every command.
    Refuses,
    /// Its engine does not answer: the command fails and the connection ends.
    Unavailable,
}

struct Inner {
    state: Value,
    mode: Mode,
    /// Every message of every client.
    said: Vec<Value>,
    connected: usize,
    /// How many listen to the program.
    listening: usize,
    /// Why there is no sound, as vswitcher says it; `None` = the tone.
    no_sound: Option<String>,
    /// A change got to nobody. The next `alive` gives it away.
    lost: bool,
}

#[derive(Clone)]
pub struct Fake {
    inner: Arc<Mutex<Inner>>,
    changes: broadcast::Sender<Value>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                state: state(),
                mode: Mode::Well,
                said: Vec::new(),
                connected: 0,
                listening: 0,
                no_sound: None,
                lost: false,
            })),
            changes: broadcast::channel(64).0,
        }
    }
}

fn area(x: u32, y: u32, split: u32, fields: &[&str]) -> Value {
    let fields: Vec<Value> = fields.iter().map(|s| field(Some(s))).collect();
    json!({"x": x, "y": y, "width": 1280, "height": 720, "cols": split, "rows": split, "fields": fields})
}

fn field(source: Option<&str>) -> Value {
    match source {
        Some(source) => json!({"source": source, "falseColor": "off"}),
        None => json!({"falseColor": "off"}),
    }
}

/// A fresh one's.
fn state() -> Value {
    let mut sources: Vec<Value> = (1..=7)
        .map(|n| {
            json!({"id": format!("cam{n}"), "name": format!("Cam {n}"), "kind": "camera",
                "signal": "ok", "zoom": 100})
        })
        .collect();
    sources[5]["signal"] = "lost".into();
    sources.push(
        json!({"id": "moderatori", "name": "Moderatori", "kind": "composition", "signal": "ok"}),
    );
    sources.push(
        json!({"id": "bible", "name": "Bible", "kind": "page", "signal": "ok",
        "address": "http://bible.example/", "zoom": 100, "reloads": 0}),
    );
    let mut with_false_color = area(1280, 0, 1, &["grading"]);
    with_false_color["fields"][0]["falseColor"] = "red-video".into();
    let nine = [
        "cam1", "cam2", "cam3", "cam4", "cam5", "cam6", "cam7", "program", "grading",
    ];
    json!({
        "api": 1, "version": "0.12.2", "box": "sim", "rev": 15, "program": "cam5",
        "preview": "cam2", "tally": {"program": ["cam5"], "preview": ["cam2"]},
        "grading": {"source": "cam3"}, "sources": sources,
        "views": {
            "crew": {"width": 1920, "height": 1080, "areas": []},
            "shading": {"width": 2560, "height": 1440, "areas": [
                area(0, 0, 1, &["grading"]),
                with_false_color,
                area(0, 720, 2, &["cam1", "cam2", "cam3", "program"]),
                area(1280, 720, 3, &nine),
            ]},
            "shading-big": {"width": 1920, "height": 1080, "areas": [
                {"x": 0, "y": 0, "width": 1920, "height": 1080, "cols": 1, "rows": 1,
                    "fields": [field(Some("grading"))]},
            ]},
        },
        "alerts": [{"code": "source_lost", "source": "cam6", "text": "Cam 6 nemá obraz"}]
    })
}

/// The new state's parts that a command changes, or its error.
fn perform(state: &Value, name: &str, args: &Value) -> Result<Value, (&'static str, String)> {
    // Its own is only over HTTP: the page there gives it a LUT or takes one away.
    if name == "luts" {
        return Ok(json!({"luts": args["luts"]}));
    }
    // As if it were an older one, for a test.
    if name == "views" {
        return Ok(json!({"views": args["views"]}));
    }
    if name == "grading" {
        return Ok(json!({"grading": {"source": args["source"]}}));
    }
    let (Some(view), Some(area)) = (args["view"].as_str(), args["area"].as_u64()) else {
        return Err(("bad_request", "missing field".into()));
    };
    let mut views = state["views"].clone();
    let not_found = || {
        (
            "not_found",
            "vswitcher has no such field in this view".into(),
        )
    };
    let area = views[view]["areas"]
        .get_mut(area as usize)
        .ok_or_else(not_found)?;
    match name {
        "divide" => {
            let size = |name: &str| args[name].as_u64().filter(|n| (1..=8).contains(n));
            let (Some(cols), Some(rows)) = (size("cols"), size("rows")) else {
                return Err(("bad_request", "the area is not split into 1 to 8".into()));
            };
            let old_cols = area["cols"].as_u64().unwrap();
            let old = area["fields"].clone();
            let places = (0..rows).flat_map(|row| (0..cols).map(move |col| (row, col)));
            let fields = places.map(|(row, col)| {
                let kept = old.get((row * old_cols + col) as usize);
                kept.filter(|_| col < old_cols)
                    .cloned()
                    .unwrap_or(field(None))
            });
            area["fields"] = fields.collect();
            area["cols"] = cols.into();
            area["rows"] = rows.into();
        }
        "field" | "false-color" => {
            let number = args["field"].as_u64().ok_or_else(not_found)?;
            let field = area["fields"]
                .get_mut(number as usize)
                .ok_or_else(not_found)?;
            if name == "false-color" {
                field["falseColor"] = args["falseColor"].clone();
            } else {
                let source = args["source"].as_str().unwrap_or_default();
                let known = ["program", "preview", "grading", "cg"].contains(&source)
                    || state["sources"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|s| s["id"] == source);
                if !known {
                    return Err(("unknown_source", format!("no source '{source}'")));
                }
                field["source"] = source.into();
            }
        }
        _ => return Err(("bad_request", format!("unknown variant `{name}`"))),
    }
    Ok(json!({"views": views}))
}

impl Fake {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    pub fn router(&self) -> Router {
        #[derive(serde::Deserialize)]
        struct Order {
            name: String,
            args: Value,
        }
        Router::new()
            .route("/api/v1/ws", get(upgrade))
            .route(
                "/test/no-sound",
                post(|State(fake): State<Fake>, Json(why): Json<Option<String>>| async move {
                    fake.no_sound(why);
                }),
            )
            .route("/api/v1/listen/program", get(listen))
            .route(
                "/test/mode",
                post(|State(fake): State<Fake>, Json(mode): Json<Mode>| async move { fake.mode(mode) }),
            )
            .route(
                "/test/command",
                post(|State(fake): State<Fake>, Json(order): Json<Order>| async move {
                    fake.command(&order.name, order.args);
                }),
            )
            .route(
                "/test/said",
                get(|State(fake): State<Fake>| async move { Json(json!({
                    "said": fake.said(), "connected": fake.connected(), "layout": fake.layout(),
                    "big": fake.big_layout(), "listening": fake.listening(),
                })) }),
            )
            .with_state(self.clone())
    }

    pub async fn start() -> (Self, String) {
        let fake = Self::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let router = fake.router();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (fake, address)
    }

    pub fn mode(&self, mode: Mode) {
        self.lock().mode = mode;
    }

    /// Everything the clients said so far.
    pub fn said(&self) -> Vec<Value> {
        self.lock().said.clone()
    }

    pub fn connected(&self) -> usize {
        self.lock().connected
    }

    pub fn listening(&self) -> usize {
        self.lock().listening
    }

    pub fn no_sound(&self, why: Option<String>) {
        self.lock().no_sound = why;
    }

    pub fn layout(&self) -> Value {
        self.lock().state["views"]["shading"].clone()
    }

    pub fn big_layout(&self) -> Value {
        self.lock().state["views"]["shading-big"].clone()
    }

    /// A command of another client, such as the Stream Deck.
    pub fn command(&self, name: &str, args: Value) {
        self.run(name, &args).unwrap();
    }

    /// Changes parts of the state, whatever they are. One that is `lost` gets to nobody.
    pub fn change(&self, set: Value, lost: bool) -> u64 {
        let mut inner = self.lock();
        let rev = inner.state["rev"].as_u64().unwrap() + 1;
        inner.state["rev"] = rev.into();
        for (name, value) in set.as_object().unwrap() {
            inner.state[name] = value.clone();
        }
        if lost {
            inner.lost = true;
        } else {
            let _ = self
                .changes
                .send(json!({"type": "change", "rev": rev, "set": set}));
        }
        rev
    }

    fn run(&self, name: &str, args: &Value) -> Result<u64, (&'static str, String)> {
        let set = perform(&self.lock().state, name, args)?;
        Ok(self.change(set, false))
    }
}

async fn upgrade(
    State(fake): State<Fake>,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> axum::response::Response {
    // a web page from elsewhere
    if headers.contains_key("origin") {
        return axum::response::IntoResponse::into_response(axum::http::StatusCode::FORBIDDEN);
    }
    ws.on_upgrade(move |socket| async move {
        fake.lock().connected += 1;
        let _ = session(&fake, socket).await;
        fake.lock().connected -= 1;
    })
}

/// One second of the tone that vswitcher's simulator gives: 50 packets of Opus, each after its
/// length in two bytes.
pub fn tone() -> Vec<Vec<u8>> {
    let mut rest: &[u8] = include_bytes!("tone.packets");
    let mut packets = Vec::new();
    while let Some((length, more)) = rest.split_first_chunk::<2>() {
        let (packet, more) = more.split_at(u16::from_le_bytes(*length).into());
        packets.push(packet.to_vec());
        rest = more;
    }
    packets
}

/// The sound of the program: the tone round and round, or every second why there is none.
async fn listen(State(fake): State<Fake>, ws: WebSocketUpgrade) -> axum::response::Response {
    ws.on_upgrade(move |mut socket| async move {
        fake.lock().listening += 1;
        let mut slot = interval(Duration::from_millis(20));
        for (n, packet) in tone().into_iter().cycle().enumerate() {
            slot.tick().await;
            let message = match fake.lock().no_sound.clone() {
                None => Message::Binary(packet.into()),
                Some(_) if n % 50 != 0 => continue,
                Some(why) => Message::Text(why.into()),
            };
            if socket.send(message).await.is_err() {
                break;
            }
        }
        fake.lock().listening -= 1;
    })
}

struct Gone;

async fn say(fake: &Fake, socket: &mut WebSocket, message: Value) -> Result<(), Gone> {
    if fake.lock().mode == Mode::Silent {
        return Ok(());
    }
    let sent = socket.send(Message::Text(message.to_string().into())).await;
    sent.map_err(|_| Gone)
}

async fn session(fake: &Fake, mut socket: WebSocket) -> Result<(), Gone> {
    let mut changes = fake.changes.subscribe();
    let whole = || {
        let state = fake.lock().state.clone();
        json!({"type": "state", "state": state})
    };
    say(fake, &mut socket, whole()).await?;
    let mut alive = interval(Duration::from_secs(1));
    let mut heard = Instant::now();
    let mut rev = fake.lock().state["rev"].clone();
    loop {
        tokio::select! {
            () = sleep_until(heard + SILENCE) => return Err(Gone),
            change = changes.recv() => {
                let change = change.map_err(|_| Gone)?;
                rev = change["rev"].clone();
                say(fake, &mut socket, change).await?;
            }
            _ = alive.tick() => {
                let told = {
                    let inner = fake.lock();
                    if inner.lost { inner.state["rev"].clone() } else { rev.clone() }
                };
                say(fake, &mut socket, json!({"type": "alive", "rev": told})).await?;
                let silent = fake.lock().mode == Mode::Silent;
                if silent {
                    heard = Instant::now();
                } else {
                    socket.send(Message::Ping(Default::default())).await.map_err(|_| Gone)?;
                }
            }
            message = socket.recv() => {
                heard = Instant::now();
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(Gone),
                    Some(Ok(_)) => continue,
                };
                let message: Value = serde_json::from_str(&text).unwrap();
                fake.lock().said.push(message.clone());
                match message["type"].as_str() {
                    Some("state") => {
                        changes = fake.changes.subscribe();
                        fake.lock().lost = false;
                        let whole = whole();
                        rev = whole["state"]["rev"].clone();
                        say(fake, &mut socket, whole).await?;
                    }
                    Some("command") => {
                        let mode = fake.lock().mode;
                        let failed = |code: &str, text: &str| json!({"type": "result", "id": message["id"],
                            "ok": false, "error": {"code": code, "message": text}});
                        let result = match mode {
                            Mode::Refuses => failed("not_possible", "not now"),
                            Mode::Unavailable => {
                                say(fake, &mut socket, failed("unavailable", "vswitcher does not answer")).await?;
                                return Err(Gone);
                            }
                            _ => match fake.run(message["name"].as_str().unwrap_or_default(), &message["args"]) {
                                Ok(done) => {
                                    // the change comes before its result
                                    while rev.as_u64() < Some(done) {
                                        let change = changes.recv().await.map_err(|_| Gone)?;
                                        rev = change["rev"].clone();
                                        say(fake, &mut socket, change).await?;
                                    }
                                    json!({"type": "result", "id": message["id"], "ok": true, "rev": done})
                                }
                                Err((code, text)) => failed(code, &text),
                            },
                        };
                        if mode != Mode::NoResults {
                            say(fake, &mut socket, result).await?;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
