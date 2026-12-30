//! The sound of the program for the page `/view` (shading#148): vswitcher at one end ([`Fake`]), the
//! page at the other.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading::power::ServicePower;
use bkshading::view::{self, listen::LISTEN_URL, VswitcherConfig};
use bkshading_proto::rig::PowerState;
use futures::StreamExt;
use tokio_tungstenite::tungstenite::Message;

use crate::fake_vswitcher::{tone, Fake};

const LIMIT: Duration = Duration::from_secs(10);

async fn service(vswitcher: &str, power: Arc<ServicePower>) -> SocketAddr {
    let config = VswitcherConfig {
        address: vswitcher.into(),
        picture_socket: "/nowhere/picture.sock".into(),
        big_picture_socket: "/nowhere/big.sock".into(),
        previews_socket: "/nowhere/previews.sock".into(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = view::start(&config, power, Default::default(), Duration::from_secs(1));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

/// A page that listens.
struct Page(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Page {
    async fn open(service: SocketAddr) -> Self {
        let url = format!("ws://{service}{LISTEN_URL}");
        Self(tokio_tungstenite::connect_async(url).await.unwrap().0)
    }

    async fn next(&mut self) -> Message {
        let next = tokio::time::timeout(LIMIT, self.0.next()).await;
        next.expect("in time").expect("open").unwrap()
    }

    async fn packet(&mut self) -> Vec<u8> {
        loop {
            if let Message::Binary(packet) = self.next().await {
                return packet;
            }
        }
    }

    async fn told(&mut self, wanted: &str) {
        while self.next().await != Message::Text(wanted.into()) {}
    }
}

async fn until_listening(fake: &Fake, wanted: usize) {
    let end = Instant::now() + LIMIT;
    while fake.listening() != wanted {
        assert!(Instant::now() < end, "{} listen", fake.listening());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn the_packets_go_through_over_one_connection_only_while_a_page_listens() {
    let (fake, address) = Fake::start().await;
    let service = service(&address, Default::default()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.listening(), 0, "nobody listens");

    let tone = tone();
    assert_eq!(tone.len(), 50);
    let mut one = Page::open(service).await;
    let first = one.packet().await;
    let at = tone.iter().position(|p| *p == first).expect("as it came");
    for n in 1..60 {
        assert_eq!(one.packet().await, tone[(at + n) % 50], "in their order");
    }
    let mut two = Page::open(service).await;
    two.packet().await;
    assert_eq!(fake.listening(), 1, "one connection for all pages");
    drop(one);
    for _ in 0..50 {
        two.packet().await;
    }
    drop(two);
    until_listening(&fake, 0).await;
}

#[tokio::test]
async fn a_page_hears_why_there_is_no_sound() {
    let (fake, address) = Fake::start().await;
    let dir = tempfile::tempdir().unwrap();
    let power = Arc::new(ServicePower::open(Some(dir.path().join("state.json"))));
    let service = service(&address, power.clone()).await;
    fake.no_sound(Some("Z mixu nič neprichádza".into()));
    let mut page = Page::open(service).await;
    page.told("Z mixu nič neprichádza").await;
    // and again each second, for a page that shows how it is now
    page.told("Z mixu nič neprichádza").await;
    fake.no_sound(None);
    page.packet().await;

    power.change(PowerState::Off, |_| ()).unwrap();
    page.told("Shading je vypnutý, preto nejde ani zvuk.").await;
    until_listening(&fake, 0).await;
    power.change(PowerState::On, |_| ()).unwrap();
    page.packet().await;
}

#[tokio::test]
async fn a_vswitcher_that_is_away_or_older_is_told_apart() {
    let nobody = service("http://127.0.0.1:9", Default::default()).await;
    let mut page = Page::open(nobody).await;
    page.told("Zvuk neprichádza, vswitcher neodpovedá.").await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, axum::Router::new()).await.unwrap() });
    let older = service(&address, Default::default()).await;
    let mut page = Page::open(older).await;
    page.told("Tento vswitcher zvuk neposiela, treba jeho novšiu verziu.")
        .await;
}
