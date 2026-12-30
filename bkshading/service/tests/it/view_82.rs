//! The shading picture's way through the service (shading#82): a program without a card at one end
//! (the real [`Server`]), pages at the other. And the service without `[vswitcher]`.
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading::power::ServicePower;
use bkshading::view::{self, VswitcherConfig};
use bkshading_proto::rig::PowerState;
use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as Frame;
use wstack_view::message::{Ask, Codec, Message, PictureHead, State};
use wstack_view::socket::{Client, Server};

const LIMIT: Duration = Duration::from_secs(20);

struct Place {
    dir: tempfile::TempDir,
    socket: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("picture.sock");
        Self { dir, socket }
    }

    /// The view's part of the service. Gives the address of its WebSocket.
    async fn service(&self, power: Arc<ServicePower>) -> String {
        let config = VswitcherConfig {
            address: "http://127.0.0.1:9".into(),
            picture_socket: self.socket.clone(),
            big_picture_socket: self.dir.path().join("big.sock"),
            previews_socket: self.dir.path().join("previews.sock"),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = view::start(
            &config,
            power,
            Default::default(),
            Duration::from_millis(100),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("ws://{addr}{}", view::VIEW_WS_URL)
    }
}

/// The next service that connects to the program.
async fn accept(server: &Arc<Server>) -> Client {
    let server = server.clone();
    let accepted = tokio::task::spawn_blocking(move || server.accept().unwrap());
    tokio::time::timeout(LIMIT, accepted)
        .await
        .expect("the service connects")
        .unwrap()
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn picture(client: &Client, number: u64, key: bool, size: usize) {
    let head = PictureHead {
        key,
        codec: Codec::H264,
        width: 64,
        height: 64,
        number,
        grid_ns: 1,
        encoded_ns: 2,
    };
    client.send(&Message::Picture(head, &vec![number as u8; size]));
}

/// An open page.
struct Page(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Page {
    async fn open(url: &str) -> Self {
        Self(tokio_tungstenite::connect_async(url).await.unwrap().0)
    }

    async fn next(&mut self) -> Vec<u8> {
        let frame = tokio::time::timeout(LIMIT, self.0.next()).await;
        match frame.expect("in time").expect("open").unwrap() {
            Frame::Binary(bytes) => bytes,
            other => panic!("{other:?}"),
        }
    }

    async fn state(&mut self, want: State) {
        loop {
            if let Message::Status(state, _) = Message::decode(&self.next().await).unwrap() {
                if state == want {
                    return;
                }
            }
        }
    }

    /// The next picture's number and whether it is a key picture.
    async fn picture(&mut self) -> (u64, bool) {
        loop {
            if let Message::Picture(head, _) = Message::decode(&self.next().await).unwrap() {
                return (head.number, head.key);
            }
        }
    }

    async fn ask(&mut self, ask: Ask) {
        self.0.send(Frame::Binary(ask.encode())).await.unwrap();
    }
}

#[tokio::test]
async fn the_program_works_only_while_a_page_is_open() {
    let place = Place::new();
    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let url = place.service(Default::default()).await;
    let connecting = accept(&server);
    tokio::pin!(connecting);
    let early = tokio::time::timeout(Duration::from_millis(1500), &mut connecting).await;
    assert!(early.is_err(), "nobody watches");

    let mut page = Page::open(&url).await;
    let program = connecting.await;
    page.state(State::Starting).await;
    until("a key picture is asked for", || program.take_key_wish()).await;
    program.send(&Message::Status(State::Live, ""));
    page.state(State::Live).await;
    picture(&program, 7, false, 10);
    picture(&program, 8, true, 10);
    picture(&program, 9, false, 10);
    assert_eq!(page.picture().await, (8, true), "a decoder can start");
    assert_eq!(page.picture().await, (9, false));

    // a second page begins at a key picture too, and the first is not disturbed
    let mut second = Page::open(&url).await;
    second.state(State::Live).await;
    until("another key picture", || program.take_key_wish()).await;
    picture(&program, 10, false, 10);
    picture(&program, 11, true, 10);
    assert_eq!(second.picture().await, (11, true));
    assert_eq!(page.picture().await, (10, false));
    assert_eq!(page.picture().await, (11, true));

    drop(page);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!program.gone(), "one still watches");
    drop(second);
    until("the program is let go", || program.gone()).await;
    // and again
    let _page = Page::open(&url).await;
    accept(&server).await;
}

#[tokio::test]
async fn a_page_is_told_what_is_wrong_and_goes_on_by_itself() {
    let place = Place::new();
    let url = place.service(Default::default()).await;
    let mut page = Page::open(&url).await;
    page.state(State::NoProgram).await;

    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let program = accept(&server).await;
    program.send(&Message::Status(State::NoWriter, "no share"));
    page.state(State::NoWriter).await;
    picture(&program, 1, true, 10);
    program.send(&Message::Status(State::Refused, "why"));
    assert_eq!(page.picture().await, (1, true));
    page.state(State::Refused).await;

    drop(program);
    page.state(State::NoProgram).await;
    accept(&server).await;
}

#[tokio::test]
async fn a_service_that_is_off_lets_the_card_alone() {
    let place = Place::new();
    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let file = place.dir.path().join("state.json");
    let power = Arc::new(ServicePower::open(Some(file)));
    let url = place.service(power.clone()).await;
    let mut page = Page::open(&url).await;
    let program = accept(&server).await;
    power.change(PowerState::Off, |_| ()).unwrap();
    until("the program is let go", || program.gone()).await;
    page.state(State::Off).await;
    power.change(PowerState::On, |_| ()).unwrap();
    accept(&server).await;
    page.state(State::Starting).await;
}

/// 100 pictures of 1 MB: far more than the buffers on the way hold, so the page that takes none
/// falls behind for certain.
#[tokio::test]
async fn a_slow_page_goes_on_at_a_key_picture_and_holds_up_nobody() {
    // the slow page is behind after a few; all have to go before the service gives it up (10 s)
    const COUNT: u64 = 100;
    let place = Place::new();
    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let url = place.service(Default::default()).await;
    let mut slow = Page::open(&url).await;
    let mut quick = Page::open(&url).await;
    let program = accept(&server).await;
    slow.state(State::Starting).await;
    quick.state(State::Starting).await;
    until("a key picture is asked for", || program.take_key_wish()).await;

    for number in 1..=COUNT {
        let sender = program.clone();
        tokio::task::spawn_blocking(move || picture(&sender, number, number == 1, 1 << 20))
            .await
            .unwrap();
        // in step with the quick page, so only the slow one can fall behind
        assert_eq!(quick.picture().await, (number, number == 1));
    }
    assert!(!program.gone(), "the program was never held up");

    // now it reads: what was on the way, without a gap, and then nothing it could not decode
    let mut last = 0;
    let behind = loop {
        let next = tokio::time::timeout(Duration::from_secs(1), slow.picture()).await;
        let Ok((number, _)) = next else { break last };
        assert_eq!(number, last + 1);
        last = number;
    };
    assert!(behind < COUNT, "it was behind");
    until("it asks for a key picture", || program.take_key_wish()).await;
    picture(&program, COUNT + 1, false, 10);
    picture(&program, COUNT + 2, true, 10);
    assert_eq!(slow.picture().await, (COUNT + 2, true));
    assert_eq!(quick.picture().await, (COUNT + 1, false));
}

#[tokio::test]
async fn a_page_learns_the_service_clock_and_can_ask_for_a_key_picture() {
    let place = Place::new();
    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let url = place.service(Default::default()).await;
    let mut page = Page::open(&url).await;
    let program = accept(&server).await;
    until("the first wish", || program.take_key_wish()).await;
    page.ask(Ask::Key).await;
    until("the page's own wish", || program.take_key_wish()).await;

    let before = bkshading::usage::now_ms() as i64;
    page.ask(Ask::Clock(77)).await;
    let unix_ns = loop {
        if let Message::Clock { asked, unix_ns } = Message::decode(&page.next().await).unwrap() {
            assert_eq!(asked, 77);
            break unix_ns;
        }
    };
    let after = bkshading::usage::now_ms() as i64;
    let clock = before * 1_000_000..=(after + 1) * 1_000_000;
    assert!(clock.contains(&unix_ns), "{unix_ns} in {clock:?}");

    page.0.send(Frame::Binary(b"?".to_vec())).await.unwrap();
    let end = tokio::time::timeout(LIMIT, async {
        while let Some(Ok(frame)) = page.0.next().await {
            if frame.is_close() {
                break;
            }
        }
    });
    end.await.expect("one that speaks something else is let go");
}

/// The whole program with a config. Killed at the end.
struct Service(Child, SocketAddr);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Service {
    async fn start(place: &Place, config: &str) -> Self {
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap();
        let file = place.dir.path().join("bkshading.toml");
        std::fs::write(&file, config).unwrap();
        let program = Command::new(env!("CARGO_BIN_EXE_bkshading"))
            .arg("--config")
            .arg(&file)
            .args(["--bind", &addr.to_string()])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let service = Self(program, addr);
        until("the service answers", || {
            std::net::TcpStream::connect(addr).is_ok()
        })
        .await;
        service
    }

    async fn get(&self, path: &str) -> (u16, String) {
        let url = format!("http://{}{path}", self.1);
        let answer = reqwest::get(url).await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }
}

#[tokio::test]
async fn without_the_config_key_there_is_no_view() {
    let place = Place::new();
    // the program listens, and the service without the key does not touch it
    let server = Arc::new(Server::bind(&place.socket, None).unwrap());
    let service = Service::start(&place, "").await;
    assert_eq!(service.get(view::VIEW_WS_URL).await.0, 404);
    let url = format!("ws://{}{}", service.1, view::VIEW_WS_URL);
    assert!(tokio_tungstenite::connect_async(url).await.is_err());
    assert_eq!(service.get(view::switcher::LAYOUT_WS_URL).await.0, 404);
    assert_eq!(service.get(view::switcher::COMMAND_URL).await.0, 404);
    assert!(!service.get("/api/cameras").await.1.contains("\"view\""));
    assert_eq!(service.get("/api/cameras").await.0, 200);
    assert_eq!(service.get("/view").await, service.get("/").await);
    drop(service);

    let config = format!(
        "[vswitcher]\naddress = \"http://127.0.0.1:9\"\npicture_socket = {:?}\n",
        place.socket
    );
    let service = Service::start(&place, &config).await;
    let url = format!("ws://{}{}", service.1, view::VIEW_WS_URL);
    let mut page = Page::open(&url).await;
    let program = accept(&server).await;
    picture(&program, 1, true, 10);
    assert_eq!(page.picture().await, (1, true));
    let (status, cameras) = service.get("/api/cameras").await;
    assert_eq!(status, 200);
    assert!(
        cameras.contains(r#""view":{"secureUrl":null}"#),
        "{cameras}"
    );
}

#[test]
fn the_config_key_is_checked() {
    use bkshading::config::ServiceConfig;
    let load = |text: &str| ServiceConfig::from_toml_str(text).map(|c| c.vswitcher);
    let good = load("[vswitcher]\naddress = \"http://strih.lan:8780\"\n").unwrap();
    assert_eq!(
        good.unwrap().picture_socket.to_str(),
        Some(bkshading_picture::DEFAULT_SOCKET)
    );
    assert!(load("").unwrap().is_none());
    for bad in [
        "[vswitcher]\n",
        "[vswitcher]\naddress = \"strih.lan\"\n",
        "[vswitcher]\naddress = \"http://strih.lan:8780\"\nsocket = \"/x\"\n",
    ] {
        assert!(load(bad).is_err(), "{bad}");
    }
}
