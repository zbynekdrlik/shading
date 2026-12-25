//! The two ends of the socket together, as the program and the service use them.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use bkshading_picture::message::{Codec, Message, PictureHead, State, MAX_MESSAGE};
use bkshading_picture::reader::{connect, Messages};
use bkshading_picture::server::Server;
use tokio::io::AsyncWriteExt;

const HEAD: PictureHead = PictureHead {
    key: true,
    codec: Codec::H264,
    width: 64,
    height: 64,
    number: 1,
    grid_ns: 2,
    encoded_ns: 3,
};

fn place() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("picture.sock");
    (dir, socket)
}

async fn within<T>(what: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), what)
        .await
        .expect("in time")
}

fn until(what: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < end, "in time");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[tokio::test]
async fn messages_come_whole_and_in_order_and_a_wish_goes_back() {
    let (_dir, socket) = place();
    let server = Server::bind(&socket).unwrap();
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o660, "for the user and the group only");
    let program = std::thread::spawn(move || {
        let client = server.accept().unwrap();
        assert!(!client.take_key_wish());
        assert_eq!(client.rate(), None);
        client.send(&Message::Status(State::Live, ""));
        until(|| client.take_key_wish());
        assert!(!client.take_key_wish(), "it is asked for once");
        until(|| client.rate() == Some(16_000_000));
        // larger than any buffer of the socket
        let large = vec![7; 3 << 20];
        client.send(&Message::Picture(HEAD, &large));
        client.send(&Message::Status(State::NoWriter, "gone"));
        until(|| client.gone());
    });
    let (mut messages, mut asks) = connect(&socket).await.unwrap();
    let first = within(messages.next()).await.unwrap();
    assert_eq!(
        Message::decode(&first),
        Ok(Message::Status(State::Live, ""))
    );
    asks.key().await.unwrap();
    asks.rate(16_000_000).await.unwrap();
    let second = within(messages.next()).await.unwrap();
    let Ok(Message::Picture(head, stream)) = Message::decode(&second) else {
        panic!("a picture");
    };
    assert_eq!((head, stream.len()), (HEAD, 3 << 20));
    let third = within(messages.next()).await.unwrap();
    assert_eq!(
        Message::decode(&third),
        Ok(Message::Status(State::NoWriter, "gone"))
    );
    drop((messages, asks));
    program.join().unwrap();
}

/// Waiting with a limit, as the service does, must not cut a message in two.
#[tokio::test]
async fn a_wait_that_is_given_up_loses_nothing() {
    let (_dir, socket) = place();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (mut messages, _asks) = connect(&socket).await.unwrap();
    let (mut program, _) = listener.accept().await.unwrap();
    let body = Message::Picture(HEAD, &[5; 100]).encode();
    let bytes = [&(body.len() as u32).to_le_bytes()[..], &body].concat();
    for part in bytes.chunks(50) {
        program.write_all(part).await.unwrap();
        if part.len() == 50 {
            let wait = tokio::time::timeout(Duration::from_millis(30), messages.next());
            assert!(wait.await.is_err(), "it is not whole yet");
        }
    }
    assert_eq!(within(messages.next()).await.unwrap(), body);
}

async fn refused(bytes: &[u8]) -> ErrorKind {
    let (_dir, socket) = place();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (mut messages, _asks): (Messages, _) = connect(&socket).await.unwrap();
    let (mut program, _) = listener.accept().await.unwrap();
    program.write_all(bytes).await.unwrap();
    drop(program);
    within(messages.next()).await.unwrap_err().kind()
}

#[tokio::test]
async fn what_is_no_message_ends_the_connection() {
    let long = (MAX_MESSAGE as u32 + 1).to_le_bytes();
    assert_eq!(refused(&long).await, ErrorKind::InvalidData);
    let other_release = [2, 0, 0, 0, 2, 200];
    assert_eq!(refused(&other_release).await, ErrorKind::InvalidData);
    assert_eq!(
        refused(&[9, 0, 0, 0, 1]).await,
        ErrorKind::UnexpectedEof,
        "cut off"
    );
}

#[tokio::test]
async fn a_dead_programs_socket_is_replaced_and_a_living_ones_is_not() {
    let (_dir, socket) = place();
    // as a killed program leaves it
    drop(UnixListener::bind(&socket).unwrap());
    let server = Server::bind(&socket).unwrap();
    let second = Server::bind(&socket).unwrap_err();
    assert_eq!(second.kind(), ErrorKind::AddrInUse);
    connect(&socket).await.expect("the first one still listens");
    drop(server);
    assert!(!socket.exists(), "nothing stays behind");
}

/// A stopped service must not stop the program's work on the card.
#[test]
fn a_service_that_takes_nothing_is_let_go() {
    let (_dir, socket) = place();
    let server = Server::bind(&socket).unwrap();
    let silent = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    let client = server.accept().unwrap();
    let start = Instant::now();
    while !client.gone() {
        client.send(&Message::Picture(HEAD, &[0; 1 << 20]));
        assert!(start.elapsed() < Duration::from_secs(20), "it holds on");
    }
    let _still_there = silent;
    client.send(&Message::Status(State::Live, ""));
    assert!(client.gone(), "for good");
}
