//! shading#103: the relay keeps its connection to the camera and uses it again. A Pocket 4K's web
//! server stopped after about a million of them.

use crate::focus_74::{found, session};
use crate::support::{Cam, FakeCamera};

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use bkshading_relay::transport::rest::{CameraAddr, RestClient};

fn client(addr: SocketAddr, timeout_ms: u64) -> RestClient {
    let addr = CameraAddr {
        host: addr.ip().to_string(),
        port: addr.port(),
    };
    RestClient::new(addr, Duration::from_millis(timeout_ms))
}

/// What a scripted camera does after it read a request.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// Answers and keeps the connection.
    Keep,
    /// Answers, says `Connection: close`, and leaves the connection open.
    SayClose,
    /// Answers and closes without a word.
    Close,
    /// Closes instead of answering.
    Hang,
    /// Never answers.
    Silent,
    /// Answers, and sends bytes nobody asked for a moment later.
    Extra,
}

/// `(connection, method)` of every request a scripted camera read.
type Got = Arc<Mutex<Vec<(usize, String)>>>;

/// A camera whose connection `c` handles its request `n` (both from 0) as `script(c, n)` says.
fn scripted(script: fn(usize, usize) -> Then) -> (SocketAddr, Got) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let got = Got::default();
    let log = got.clone();
    std::thread::spawn(move || {
        for (c, stream) in listener.incoming().enumerate() {
            let (log, stream) = (log.clone(), stream.unwrap());
            std::thread::spawn(move || serve(stream, c, script, &log));
        }
    });
    (addr, got)
}

fn serve(mut stream: TcpStream, c: usize, script: fn(usize, usize) -> Then, log: &Got) {
    for n in 0.. {
        // The requests here have no body.
        let mut raw = Vec::new();
        while !raw.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8];
            match stream.read(&mut byte) {
                Ok(1) => raw.push(byte[0]),
                _ => return,
            }
        }
        let text = String::from_utf8(raw).unwrap();
        let method = text.split(' ').next().unwrap().to_string();
        log.lock().unwrap().push((c, method));
        let then = script(c, n);
        let close = if then == Then::SayClose {
            "Connection: close\r\n"
        } else {
            ""
        };
        match then {
            Then::Hang => return,
            Then::Silent => continue,
            _ => write!(
                stream,
                "HTTP/1.1 200 OK\r\n{close}Content-Length: 2\r\n\r\n{{}}"
            )
            .unwrap(),
        }
        match then {
            Then::Close => return,
            Then::Extra => {
                std::thread::sleep(Duration::from_millis(50));
                stream.write_all(b"HTTP/1.1 500 Late\r\n\r\n").unwrap();
            }
            _ => {}
        }
    }
}

fn ask(c: &RestClient, method: &str) -> Result<u16, String> {
    c.request(method, "/x", None).map(|r| r.status)
}

fn seen(got: &Got) -> Vec<(usize, String)> {
    got.lock().unwrap().clone()
}

fn requests(list: &[(usize, &str)]) -> Vec<(usize, String)> {
    list.iter().map(|(c, m)| (*c, m.to_string())).collect()
}

#[tokio::test]
async fn every_lane_of_a_camera_uses_the_same_connection_103() {
    let cam = FakeCamera::start(Cam::default());
    let s = found(&cam, session(&cam));
    for i in 0..20 {
        s.focus().read().await.unwrap();
        s.focus().put(f64::from(i) / 20.0).await.unwrap();
        let _ = s.focus().read_assist().await;
        let s = s.clone();
        let read = tokio::task::spawn_blocking(move || s.read_state());
        assert!(read.await.unwrap().online);
    }
    assert!(cam.seen().len() > 80, "{}", cam.seen().len());
    assert_eq!(cam.connections(), 1);
}

#[test]
fn a_connection_the_camera_ended_is_replaced_without_a_failed_request_103() {
    for then in [Then::Close, Then::SayClose] {
        let (addr, got) = match then {
            Then::Close => scripted(|_, _| Then::Close),
            _ => scripted(|_, _| Then::SayClose),
        };
        let c = client(addr, 2000);
        for _ in 0..3 {
            assert_eq!(ask(&c, "GET"), Ok(200));
        }
        assert_eq!(seen(&got), requests(&[(0, "GET"), (1, "GET"), (2, "GET")]));
    }
}

#[test]
fn a_kept_connection_that_breaks_costs_one_new_try_103() {
    // It takes the second request and closes: a camera that was switched off and on.
    let (addr, got) = scripted(|c, n| {
        if (c, n) == (0, 1) {
            Then::Hang
        } else {
            Then::Keep
        }
    });
    let c = client(addr, 2000);
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert_eq!(ask(&c, "PUT"), Ok(200));
    assert_eq!(seen(&got), requests(&[(0, "GET"), (0, "PUT"), (1, "PUT")]));
    // A new connection that breaks is a camera that does not answer.
    let (addr, got) = scripted(|_, _| Then::Hang);
    assert!(ask(&client(addr, 2000), "GET").is_err());
    assert_eq!(seen(&got).len(), 1);
}

#[test]
fn a_request_without_an_answer_is_not_sent_again_and_its_connection_is_left_103() {
    let (addr, got) = scripted(|c, n| {
        if (c, n) == (0, 1) {
            Then::Silent
        } else {
            Then::Keep
        }
    });
    let c = client(addr, 200);
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert!(ask(&c, "PUT").is_err());
    // A late answer to it must not be read as the answer to this one.
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert_eq!(seen(&got), requests(&[(0, "GET"), (0, "PUT"), (1, "GET")]));
}

#[test]
fn a_record_press_gets_its_own_connection_and_is_never_repeated_103() {
    let (addr, got) = scripted(|c, _| if c == 1 { Then::Hang } else { Then::Keep });
    let c = client(addr, 2000);
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert!(ask(&c, "POST").is_err());
    assert_eq!(seen(&got), requests(&[(0, "GET"), (1, "POST")]));
}

#[test]
fn clients_of_one_camera_share_its_connection_103() {
    let (addr, got) = scripted(|_, _| Then::Keep);
    let c = client(addr, 2000);
    let quick = c.with_timeout(Duration::from_millis(300));
    assert_eq!(quick.timeout.as_millis(), 300);
    assert_eq!((ask(&c, "GET"), ask(&quick, "GET")), (Ok(200), Ok(200)));
    assert_eq!(seen(&got), requests(&[(0, "GET"), (0, "GET")]));
    assert_eq!(c.traffic(), (1, 2), "connections and requests");
}

#[test]
fn a_connection_with_bytes_nobody_asked_for_is_left_103() {
    let (addr, got) = scripted(|c, _| if c == 0 { Then::Extra } else { Then::Keep });
    let c = client(addr, 2000);
    assert_eq!(ask(&c, "GET"), Ok(200));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert_eq!(seen(&got), requests(&[(0, "GET"), (1, "GET")]));
}

#[test]
fn one_dead_connection_takes_the_other_idle_ones_with_it_103() {
    // Two requests at once, so there are two connections; then neither answers any more.
    static BOTH: Barrier = Barrier::new(2);
    let (addr, got) = scripted(|c, n| match (c, n) {
        (0 | 1, 0) => {
            BOTH.wait();
            Then::Keep
        }
        (0 | 1, _) => Then::Silent,
        _ => Then::Keep,
    });
    let c = client(addr, 500);
    std::thread::scope(|s| {
        let other = s.spawn(|| ask(&c, "GET"));
        assert_eq!(ask(&c, "GET"), Ok(200));
        assert_eq!(other.join().unwrap(), Ok(200));
    });
    assert!(ask(&c, "GET").is_err());
    assert_eq!(ask(&c, "GET"), Ok(200));
    assert_eq!(seen(&got).last().unwrap().0, 2);
}

#[test]
fn a_command_that_failed_does_not_arrive_later_103() {
    // A plain close would let the kernel send what still waits when the link is back, after a newer
    // command. A reset drops it, and the camera sees the reset.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = client(listener.local_addr().unwrap(), 200);
    let camera = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        assert!(stream.read(&mut buf).unwrap() > 0);
        stream.read(&mut buf).map_err(|e| e.kind())
    });
    assert!(ask(&c, "PUT").is_err());
    assert_eq!(camera.join().unwrap(), Err(ErrorKind::ConnectionReset));
}
