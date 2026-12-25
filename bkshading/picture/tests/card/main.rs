//! The program on a real card: its test picture in one process, the encoder in another, and this
//! test in the service's place. Needs an NVIDIA card and ffmpeg and fails without them; CI has no
//! card and does not run it (`.claude/rules/bkshading-picture.md`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use bkshading_picture::message::{Codec, Message, PictureHead, RawHead, State};
use bkshading_picture::pattern::{PANEL_AT, SQUARE, SQUARES_AT};
use bkshading_picture::reader::{connect, Asks, Messages};

const LIMIT: Duration = Duration::from_secs(20);

/// Killed at the end, also when a test fails.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bkshading-picture"));
    command.args(args).stdin(Stdio::null());
    command
}

/// The directory of one test: its shares and its socket.
struct Place(tempfile::TempDir);

impl Place {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("test directory"))
    }

    fn base(&self) -> &str {
        self.0.path().to_str().expect("a path")
    }

    fn socket(&self) -> PathBuf {
        self.0.path().join("picture.sock")
    }

    fn drawing(&self, width: u32, height: u32) -> Program {
        let (width, height) = (width.to_string(), height.to_string());
        let args = [
            "test-picture",
            "--share-base",
            self.base(),
            "--width",
            &width,
            "--height",
            &height,
        ];
        Program(program(&args).spawn().expect("start the test picture"))
    }

    fn serving(&self, more: &[&str]) -> Program {
        let socket = self.socket();
        let args = [
            "serve",
            "--share",
            "bkshading/test",
            "--share-base",
            self.base(),
            "--socket",
            socket.to_str().expect("a path"),
            "--previews-share",
            "bkshading/test",
        ];
        let program = program(&[&args[..], more].concat()).spawn();
        Program(program.expect("start the encoder"))
    }

    async fn watch(&self) -> Watching {
        self.watch_at(self.socket()).await
    }

    async fn watch_at(&self, socket: PathBuf) -> Watching {
        let end = Instant::now() + LIMIT;
        loop {
            match connect(&socket).await {
                Ok((messages, asks)) => return Watching { messages, asks },
                Err(e) if Instant::now() > end => panic!("the encoder does not listen: {e}"),
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    }
}

/// The service's place.
struct Watching {
    messages: Messages,
    asks: Asks,
}

impl Watching {
    async fn next(&mut self) -> Result<(PictureHead, Vec<u8>), State> {
        let message = tokio::time::timeout(LIMIT, self.messages.next()).await;
        let message = message.expect("in time").expect("the encoder lives");
        match Message::decode(&message).expect("a message") {
            Message::Picture(head, stream) => Ok((head, stream.to_vec())),
            Message::Status(state, _) => Err(state),
            other => panic!("{other:?}"),
        }
    }

    async fn state(&mut self, want: State) {
        while self.next().await != Err(want) {}
    }

    async fn pictures(&mut self, count: usize) -> Vec<(PictureHead, Vec<u8>)> {
        let mut out = Vec::new();
        while out.len() < count {
            out.extend(self.next().await.ok());
        }
        out
    }
}

/// The numbers the squares show in each picture of a stream, decoded by ffmpeg.
fn shown(codec: Codec, size: (usize, usize), stream: &[u8]) -> Vec<u32> {
    let mut file = tempfile::NamedTempFile::new().expect("a file");
    file.write_all(stream).expect("write it");
    let demuxer = match codec {
        Codec::H264 => "h264",
        Codec::H265 => "hevc",
    };
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-f", demuxer, "-i"])
        .arg(file.path())
        .args(["-fps_mode", "passthrough", "-pix_fmt", "gray"])
        .args(["-f", "rawvideo", "-"])
        .output()
        .expect("ffmpeg");
    let words = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && words.is_empty(), "{words}");
    let square = |picture: &[u8], bit: usize| {
        let x = PANEL_AT.0 + SQUARES_AT.0 + bit * SQUARE + SQUARE / 2;
        let y = PANEL_AT.1 + SQUARES_AT.1 + SQUARE / 2;
        u32::from(picture[y * size.0 + x] > 127)
    };
    out.stdout
        .chunks_exact(size.0 * size.1)
        .map(|picture| (0..32).fold(0, |n, bit| n << 1 | square(picture, bit)))
        .collect()
}

async fn becomes_a_stream(codec: Codec, name: &str) {
    let place = Place::new();
    let _drawing = place.drawing(1280, 720);
    let _serving = place.serving(&["--codec", name]);
    let pictures = place.watch().await.pictures(60).await;
    let (first, begin) = &pictures[0];
    assert!(first.key, "a decoder can start");
    assert!(!pictures[1].0.key, "and no other key picture comes");
    assert_eq!((first.codec, first.width, first.height), (codec, 1280, 720));
    println!(
        "{}",
        bkshading_picture::codec::string(codec, begin).expect("the codec's string")
    );
    let stream: Vec<u8> = pictures.iter().flat_map(|(_, s)| s.clone()).collect();
    let numbers: Vec<u32> = pictures.iter().map(|(h, _)| h.number as u32).collect();
    assert_eq!(shown(codec, (1280, 720), &stream), numbers);
    for (head, _) in &pictures {
        assert!(head.grid_ns < head.encoded_ns, "{head:?}");
        assert!(head.encoded_ns - head.grid_ns < 1_000_000_000, "{head:?}");
    }
}

#[tokio::test]
async fn a_share_becomes_a_stream_of_h264() {
    becomes_a_stream(Codec::H264, "h264").await;
}

#[tokio::test]
async fn a_share_becomes_a_stream_of_hevc() {
    becomes_a_stream(Codec::H265, "hevc").await;
}

#[tokio::test]
async fn a_key_picture_comes_when_it_is_asked_for_and_at_most_twice_a_second() {
    let place = Place::new();
    let _drawing = place.drawing(1280, 720);
    let _serving = place.serving(&[]);
    let mut watching = place.watch().await;
    let quiet = watching.pictures(45).await;
    assert_eq!(quiet.iter().filter(|(h, _)| h.key).count(), 1);
    // as many viewers that come and lose pictures ask: with every one of 60 pictures, 2 s
    let mut keys = Vec::new();
    for _ in 0..60 {
        watching.asks.key().await.expect("ask");
        let (head, _) = watching.pictures(1).await.remove(0);
        if head.key {
            keys.push(head.grid_ns);
        }
    }
    assert!(keys.len() >= 3, "{keys:?}");
    for pair in keys.windows(2) {
        let pause = Duration::from_nanos((pair[1] - pair[0]) as u64);
        assert!(pause > Duration::from_millis(400), "{pause:?}");
    }
}

/// The same picture on both sockets at once; the rate of the small one is set while it runs.
#[tokio::test]
async fn a_small_stream_beside_the_whole_one_takes_the_rate_it_is_asked_for() {
    let place = Place::new();
    let _drawing = place.drawing(2560, 1440);
    let _serving = place.serving(&[]);
    let mut whole = place.watch().await;
    let small = bkshading_picture::small_socket(&place.socket());
    let mut small = place.watch_at(small).await;
    // the first second belongs to the key picture and to the change
    let mbit = |pictures: &[(PictureHead, Vec<u8>)]| {
        let bytes: usize = pictures[30..].iter().map(|(_, s)| s.len()).sum();
        (bytes * 8) as f64 / 1e6 / (pictures.len() - 30) as f64 * 30.0
    };
    let mut stream = Vec::new();
    let mut numbers = Vec::new();
    for want in [24.0, 10.0, 6.0, 16.0] {
        small.asks.rate((want * 1e6) as u32).await.expect("ask");
        let (large, few) = tokio::join!(whole.pictures(90), small.pictures(90));
        if numbers.is_empty() {
            let kind = |of: &[(PictureHead, Vec<u8>)]| {
                bkshading_picture::codec::string(Codec::H264, &of[0].1).expect("the codec's string")
            };
            assert_eq!(kind(&large), kind(&few), "a page keeps its decoder");
        }
        let (large, got) = (mbit(&large), mbit(&few));
        println!("whole {large:.1}, asked {want}: {got:.1} Mbit/s");
        assert!((want * 0.6..want * 1.15).contains(&got), "{got} for {want}");
        assert!(large > 40.0, "{large}");
        for (head, bytes) in few {
            assert_eq!(head.key, numbers.is_empty(), "no key picture for a rate");
            numbers.push(head.number as u32);
            stream.extend(bytes);
        }
    }
    assert_eq!(shown(Codec::H264, (2560, 1440), &stream), numbers);
}

fn sockets(of: &Program) -> usize {
    let open = std::fs::read_dir(format!("/proc/{}/fd", of.0.id())).expect("its descriptors");
    open.flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter(|to| to.to_string_lossy().starts_with("socket:"))
        .count()
}

/// While nobody watches it is not even a reader of the share.
#[tokio::test]
async fn nothing_is_taken_while_nobody_watches() {
    let place = Place::new();
    let _drawing = place.drawing(1280, 720);
    let serving = place.serving(&[]);
    let until = |what: &str, done: &dyn Fn() -> bool| {
        let end = Instant::now() + LIMIT;
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    until("it listens", &|| place.socket().exists());
    // the driver has some of its own
    let idle = sockets(&serving);
    let mut watching = place.watch().await;
    watching.pictures(5).await;
    assert!(sockets(&serving) > idle, "it reads the share");
    drop(watching);
    until("it lets the share go", &|| sockets(&serving) == idle);
    assert!(place.watch().await.pictures(5).await[0].0.key, "and again");
}

#[tokio::test]
async fn another_writer_with_another_size_goes_on_with_a_key_picture() {
    let place = Place::new();
    let _serving = place.serving(&[]);
    let mut watching = place.watch().await;
    watching.state(State::NoWriter).await;
    let drawing = place.drawing(1280, 720);
    watching.state(State::Live).await;
    watching.pictures(10).await;
    drop(drawing);
    watching.state(State::NoWriter).await;
    let _drawing = place.drawing(1920, 1080);
    watching.state(State::Live).await;
    let (head, _) = watching.pictures(1).await.remove(0);
    assert!(head.key);
    assert_eq!((head.width, head.height), (1920, 1080));
}

#[tokio::test]
async fn a_killed_encoder_leaves_nothing_that_stops_the_next() {
    let place = Place::new();
    let _drawing = place.drawing(1280, 720);
    let serving = place.serving(&[]);
    place.watch().await.pictures(5).await;
    drop(serving);
    assert!(place.socket().exists(), "killed, so its socket stays");
    let _serving = place.serving(&[]);
    place.watch().await.pictures(5).await;
}

/// The number in the squares of a raw picture.
fn squares(head: RawHead, pixels: &[u8]) -> u64 {
    let y = PANEL_AT.1 + SQUARES_AT.1 + SQUARE / 2;
    let on = |bit: usize| {
        let x = PANEL_AT.0 + SQUARES_AT.0 + bit * SQUARE + SQUARE / 2;
        u64::from(pixels[(y * usize::from(head.width) + x) * 4] > 127)
    };
    (0..32).fold(0, |n, bit| n << 1 | on(bit))
}

/// The size the previews have with seven cameras, beside somebody who watches the large picture.
#[tokio::test]
async fn the_previews_come_raw_and_only_when_asked_for() {
    let place = Place::new();
    let _drawing = place.drawing(3840, 1080);
    let _serving = place.serving(&[]);
    let mut large = place.watch().await;
    large.pictures(3).await;
    let mut small = place
        .watch_at(place.socket().with_file_name("previews.sock"))
        .await;
    assert_eq!(small.next().await, Err(State::Live));
    let quiet = tokio::time::timeout(Duration::from_millis(500), small.messages.next()).await;
    assert!(quiet.is_err(), "nothing was asked for");

    let mut last = 0;
    for _ in 0..10 {
        let from = Instant::now();
        small.asks.key().await.expect("ask");
        let message = tokio::time::timeout(LIMIT, small.messages.next()).await;
        let message = message.expect("in time").expect("the program lives");
        let Message::Raw(head, pixels) = Message::decode(&message).expect("a message") else {
            panic!("not a raw picture");
        };
        println!("picture {} in {:?}", head.number, from.elapsed());
        assert_eq!((head.width, head.height), (3840, 1080));
        assert!(head.number > last);
        last = head.number;
        assert_eq!(
            squares(head, pixels),
            head.number,
            "whole and the one it says"
        );
        // the bars and their grain, not only the panel
        let end = &pixels[pixels.len() - 4..];
        assert!(end[3] == 255 && end[..3].iter().any(|c| *c > 0), "{end:?}");
        assert!(bkshading_picture::unix_ns() - head.grid_ns < 1_000_000_000);
    }
    large.pictures(30).await;
}

#[tokio::test]
async fn a_question_before_there_is_a_share_is_answered_later() {
    let place = Place::new();
    let _serving = place.serving(&[]);
    let mut small = place
        .watch_at(place.socket().with_file_name("previews.sock"))
        .await;
    assert_eq!(small.next().await, Err(State::NoWriter));
    small.asks.key().await.expect("ask");
    let _drawing = place.drawing(1280, 720);
    small.state(State::Live).await;
    let message = tokio::time::timeout(LIMIT, small.messages.next()).await;
    let message = message.expect("in time").expect("the program lives");
    assert!(matches!(Message::decode(&message), Ok(Message::Raw(..))));
}

#[test]
fn without_a_usable_card_it_ends_and_says_so() {
    let place = Place::new();
    let socket = place.socket();
    let args = ["serve", "--socket", socket.to_str().expect("a path")];
    let out = program(&args)
        .env("VK_DRIVER_FILES", "/nonexistent.json")
        .output()
        .expect("start it");
    let words = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{words}");
    assert!(
        words.contains("the graphics card cannot be used"),
        "{words}"
    );
    assert!(!Path::new(&socket).exists());
}
