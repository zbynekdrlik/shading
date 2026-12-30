//! `/view` over a line that does not carry the whole stream (shading#118): a real service, the
//! program's two sockets without a card, and between the service and the page a line with a bit rate
//! and room for everything that waits.
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use bkshading::view::{self, VswitcherConfig};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as Frame;
use wstack_view::message::{Ask, Codec, Message, PictureHead, State};
use wstack_view::socket::Server;
use wstack_view::unix_ns;

/// The bytes of a picture at 60 Mbit/s, thirty a second.
const WHOLE: usize = 250_000;
/// The same at 16 Mbit/s, the most of the service's steps that a line of 20 Mbit/s carries.
const SMALL: usize = 16_000_000 / 8 / 30;

/// The program's end of one socket: thirty pictures a second in the bit rate it is asked for, a key picture
/// first and when one is asked for.
fn program(socket: &Path) {
    let server = Server::bind(socket, None).unwrap();
    std::thread::spawn(move || loop {
        let client = server.accept().unwrap();
        client.send(&Message::Status(State::Live, ""));
        let start = Instant::now();
        for n in 0u32.. {
            let due = start + Duration::from_secs(1) * n / 30;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            if client.gone() {
                break;
            }
            let now = unix_ns();
            let head = PictureHead {
                key: client.take_key_wish() || n == 0,
                codec: Codec::H264,
                width: 64,
                height: 64,
                number: u64::from(n) + 1,
                grid_ns: now,
                encoded_ns: now,
            };
            let size = client.rate().map_or(WHOLE, |bits| bits as usize / 8 / 30);
            client.send(&Message::Picture(head, &vec![0; size]));
        }
    });
}

async fn service(dir: &Path) -> SocketAddr {
    let config = VswitcherConfig {
        address: "http://127.0.0.1:9".into(),
        picture_socket: dir.join("picture.sock"),
        big_picture_socket: dir.join("big.sock"),
        previews_socket: dir.join("previews.sock"),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let period = Duration::from_millis(100);
    let app = view::start(&config, Default::default(), Default::default(), period);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// A line to `to` that carries so many bytes a second towards the page and keeps the rest.
async fn line(to: SocketAddr, bytes_a_second: f64) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (page, _) = listener.accept().await.unwrap();
        let (mut from_page, mut to_page) = page.into_split();
        let (mut from_service, mut to_service) = TcpStream::connect(to).await.unwrap().into_split();
        tokio::spawn(async move { tokio::io::copy(&mut from_page, &mut to_service).await });
        let (waits, mut waiting) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let mut free = tokio::time::Instant::now();
            while let Some(bytes) = waiting.recv().await {
                let took = Duration::from_secs_f64(bytes.len() as f64 / bytes_a_second);
                // a sleep that ended late is made up for
                let idle = tokio::time::Instant::now() - Duration::from_millis(20);
                free = free.max(idle) + took;
                tokio::time::sleep_until(free).await;
                if to_page.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        let mut buffer = vec![0; 16 << 10];
        while let Ok(n @ 1..) = from_service.read(&mut buffer).await {
            if waits.send(buffer[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    addr
}

/// One picture at the page: how old it was, its bytes, whether it follows the one before or is a key
/// picture.
struct Came {
    late: Duration,
    size: usize,
    fits: bool,
}

fn seen(number: u64) -> Vec<u8> {
    Ask::Seen(number).encode()
}

/// A page that answers each picture as the real one does. Gives the pictures of `length` that came
/// after `settled`.
async fn watch(addr: SocketAddr, settled: Duration, length: Duration) -> Vec<Came> {
    let url = format!("ws://{addr}{}", view::VIEW_WS_URL);
    let (mut page, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    page.send(Frame::Binary(seen(0))).await.unwrap();
    let start = Instant::now();
    let mut came = Vec::new();
    let mut last = None;
    while start.elapsed() < settled + length {
        let frame = tokio::time::timeout(Duration::from_secs(10), page.next()).await;
        let Frame::Binary(bytes) = frame.expect("in time").expect("open").unwrap() else {
            panic!("only binary messages");
        };
        let Message::Picture(head, stream) = Message::decode(&bytes).unwrap() else {
            continue;
        };
        let late = Duration::from_nanos((unix_ns() - head.encoded_ns).max(0) as u64);
        page.send(Frame::Binary(seen(head.number))).await.unwrap();
        if start.elapsed() >= settled {
            came.push(Came {
                late,
                size: stream.len(),
                fits: head.key || last.is_some_and(|last| last + 1 == head.number),
            });
        }
        last = Some(head.number);
    }
    came
}

fn p95(came: &[Came]) -> Duration {
    let mut late: Vec<_> = came.iter().map(|c| c.late).collect();
    late.sort_unstable();
    late[(late.len() - 1) * 95 / 100]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_too_narrow_gets_a_smaller_stream_in_time() {
    let dir = tempfile::tempdir().unwrap();
    program(&dir.path().join("picture.sock"));
    program(&dir.path().join("picture-small.sock"));
    let service = service(dir.path()).await;
    let narrow = line(service, 20e6 / 8.0).await;
    let (outside, hall) = tokio::join!(
        watch(narrow, Duration::from_secs(5), Duration::from_secs(4)),
        watch(service, Duration::from_secs(1), Duration::from_secs(8)),
    );
    let late = p95(&outside);
    assert!(late < Duration::from_millis(200), "{late:?} late");
    assert!(outside.len() >= 25 * 4, "{} in 4 s", outside.len());
    let sizes: std::collections::BTreeSet<_> = outside.iter().map(|c| c.size).collect();
    assert_eq!(sizes, [SMALL].into(), "bytes a picture");
    assert!(
        outside.iter().all(|c| c.fits),
        "a gap without a key picture"
    );
    // and who has the room sees nothing of it
    assert!(hall.len() >= 29 * 8, "{} in 8 s", hall.len());
    assert!(hall.iter().all(|c| c.size == WHOLE && c.fits));
    assert!(p95(&hall) < Duration::from_millis(100));
}
