//! The memory of the whole program while the previews come from the switcher's picture
//! (shading#114). The picture has the size of the real one, 16.6 MB, and comes thirty times a second
//! instead of three, so that seconds show what took minutes.
#![cfg(all(target_os = "linux", target_env = "gnu"))]

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading_picture::message::{Message, RawHead};
use bkshading_picture::server::Server;
use serde_json::{json, Value};

use crate::fake_vswitcher::Fake;

const LIMIT: Duration = Duration::from_secs(20);
const SIZE: (u16, u16) = (3840, 1080);
/// Enough for some pictures at one time beside what the program needs.
const MOST_KB: u64 = 120_000;

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Service {
    /// What the program has for itself, without the files it is made of.
    fn memory_kb(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.0.id())).unwrap();
        let line = status.lines().find(|l| l.starts_with("RssAnon:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }
}

fn layout() -> Value {
    let fields: Vec<Value> = (1..=8)
        .map(|n| json!({"source": format!("cam{n}"), "falseColor": "off"}))
        .collect();
    let (width, height) = SIZE;
    json!({"previews": {"width": width, "height": height, "areas": [
        {"x": 0, "y": 0, "width": width, "height": height, "cols": 4, "rows": 2, "fields": fields}
    ]}})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switchers_pictures_do_not_pile_up_in_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("previews.sock");
    let (fake, address) = Fake::start().await;
    fake.change(layout(), false);
    let server = Arc::new(Server::bind(&socket).unwrap());

    let bind = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap();
    let mut config = format!(
        "[preview]\nfps = 30.0\n[vswitcher]\naddress = \"{address}\"\npicture_socket = {:?}\n\
         previews_socket = {socket:?}\n",
        dir.path().join("picture.sock")
    );
    for n in 1..=5 {
        config += &format!(
            "[[camera]]\nid = \"cam{n}\"\nlabel = \"Cam {n}\"\naddress = \"127.0.0.1:9\"\n\
             transport = \"cambox-relay\"\nndi_preview = \"CAM{n} (usb)\"\n"
        );
    }
    let file = dir.path().join("bkshading.toml");
    std::fs::write(&file, config).unwrap();
    let program = Command::new(env!("CARGO_BIN_EXE_bkshading"))
        .arg("--config")
        .arg(&file)
        .args(["--bind", &bind.to_string()])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let service = Service(program);

    let answered = std::thread::spawn({
        let server = server.clone();
        move || {
            let client = server.accept().unwrap();
            let pixels = vec![90; usize::from(SIZE.0) * usize::from(SIZE.1) * 4];
            let mut number = 0;
            while !client.gone() {
                if client.take_key_wish() {
                    number += 1;
                    let head = RawHead {
                        width: SIZE.0,
                        height: SIZE.1,
                        number,
                        grid_ns: bkshading_picture::unix_ns(),
                    };
                    client.send(&Message::Raw(head, &pixels));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            number
        }
    });

    let preview = format!("http://{bind}/api/cameras/cam5/preview.jpg");
    let is_there = || async {
        let answer = reqwest::get(&preview).await;
        answer.is_ok_and(|a| a.status().as_u16() == 200)
    };
    let end = Instant::now() + LIMIT;
    while !is_there().await {
        assert!(Instant::now() < end, "a preview comes");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut most = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        is_there().await;
        most = most.max(service.memory_kb());
    }
    drop(service);
    let pictures = answered.join().unwrap();
    assert!(pictures > 20, "only {pictures} pictures came");
    assert!(most < MOST_KB, "{most} KB after {pictures} pictures");
}
