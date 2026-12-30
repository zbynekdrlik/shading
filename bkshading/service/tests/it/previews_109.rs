//! The previews from the switcher's picture (shading#109): vswitcher ([`Fake`]) and the program with
//! the pictures (the real [`Server`]) at one end, a camera's source at the other. What stands for NDI
//! here is the stub, which is 320 x 180.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bkshading::config::ServiceConfig;
use bkshading::power::ServicePower;
use bkshading::preview::frame::RawFrame;
use bkshading::preview::source::{beside_the_switcher, PreviewSource, StubSource};
use bkshading::preview::store::wall_clock_ms;
use bkshading::preview::switcher_source::SwitcherSource;
use bkshading::preview::wall::Wall;
use bkshading::view::{self, VswitcherConfig};
use bkshading_picture::raw::{Answer as Told, RawHead};
use bkshading_picture::server::{Client, Server};
use serde_json::{json, Value};
use wstack_view::message::State;

use crate::fake_vswitcher::Fake;

const LIMIT: Duration = Duration::from_secs(20);
const PERIOD: Duration = Duration::from_millis(100);
/// Of one camera in the pictures here.
const FIELD: (u32, u32) = (48, 27);
const STUB: (u32, u32) = (320, 180);

/// vswitcher's part `previews`: `cameras` in two rows of four.
fn layout(cameras: &[&str]) -> Value {
    let field = |n: usize| match cameras.get(n) {
        Some(id) => json!({"source": id, "falseColor": "off"}),
        None => json!({"falseColor": "off"}),
    };
    let fields: Vec<Value> = (0..8).map(field).collect();
    let (width, height) = (FIELD.0 * 4, FIELD.1 * 2);
    json!({"previews": {"width": width, "height": height, "areas": [
        {"x": 0, "y": 0, "width": width, "height": height, "cols": 4, "rows": 2, "fields": fields}
    ]}})
}

const SEVEN: [&str; 7] = ["cam1", "cam2", "cam3", "cam4", "cam5", "cam6", "cam7"];

/// The colour of field `n` in picture `number`: another one in each.
fn color(n: u32, number: u64) -> [u8; 3] {
    [n as u8 * 20 + 10, number as u8, 200]
}

/// A picture of the switcher. The outermost pixels of a field are white, so a cut beside it shows.
fn picture(number: u64) -> (RawHead, Vec<u8>) {
    let (width, height) = (FIELD.0 * 4, FIELD.1 * 2);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (across, down) = (x % FIELD.0, y % FIELD.1);
            let edge = across == 0 || down == 0 || across == FIELD.0 - 1 || down == FIELD.1 - 1;
            let n = y / FIELD.1 * 4 + x / FIELD.0;
            let [r, g, b] = if edge { [255; 3] } else { color(n, number) };
            pixels.extend([r, g, b, 7]);
        }
    }
    let head = RawHead {
        width: width as u16,
        height: height as u16,
        number,
        grid_ns: wstack_view::unix_ns(),
    };
    (head, pixels)
}

/// The program: it answers each question with the next picture while `serving` lives.
struct Program {
    server: Arc<Server>,
}

impl Program {
    fn start(socket: &Path) -> Self {
        Self {
            server: Arc::new(Server::bind(socket).unwrap()),
        }
    }

    async fn accept(&self) -> Client {
        let server = self.server.clone();
        let accepted = tokio::task::spawn_blocking(move || server.accept().unwrap());
        tokio::time::timeout(LIMIT, accepted)
            .await
            .expect("the service connects")
            .unwrap()
    }

    /// Answers until the service goes; gives how many it answered.
    fn answer(client: Client) -> std::thread::JoinHandle<u64> {
        std::thread::spawn(move || {
            let mut number = 0;
            while !client.gone() {
                if client.take_wish() {
                    number += 1;
                    let (head, pixels) = picture(number);
                    client.send(&Told::Picture(head, &pixels));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            number
        })
    }
}

struct Place {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    fake: Fake,
    wall: Arc<Wall>,
}

impl Place {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("previews.sock");
        let (fake, address) = Fake::start().await;
        let config = VswitcherConfig {
            address,
            picture_socket: dir.path().join("picture.sock"),
            big_picture_socket: dir.path().join("big.sock"),
            previews_socket: socket.clone(),
        };
        let wall = Arc::<Wall>::default();
        let _routes = view::start(
            &config,
            Arc::<ServicePower>::default(),
            wall.clone(),
            PERIOD,
        );
        Self {
            _dir: dir,
            socket,
            fake,
            wall,
        }
    }

    fn camera(&self, name: &str) -> SwitcherSource {
        let stub = || Ok(Box::new(StubSource::new("ndi")) as Box<dyn PreviewSource>);
        SwitcherSource::new(self.wall.clone(), name, Box::new(stub))
    }
}

/// Asks a camera, as its worker does, until a frame is as wanted.
async fn frame(
    mut camera: SwitcherSource,
    wanted: impl Fn(&RawFrame) -> bool + Send + 'static,
) -> (SwitcherSource, RawFrame) {
    let asking = tokio::task::spawn_blocking(move || {
        let end = Instant::now() + LIMIT;
        loop {
            assert!(Instant::now() < end, "no such frame");
            let next = camera.next_frame(Duration::from_millis(200), &mut || true);
            if let Some(frame) = next.unwrap().filter(&wanted) {
                return (camera, frame);
            }
        }
    });
    asking.await.unwrap()
}

fn size(frame: &RawFrame) -> (u32, u32) {
    (frame.width, frame.height)
}

/// How many frames of the switcher a camera gives in `time`; one over NDI is an error.
async fn count(mut camera: SwitcherSource, time: Duration) -> (SwitcherSource, usize) {
    let asking = tokio::task::spawn_blocking(move || {
        let end = Instant::now() + time;
        let mut frames = 0;
        while Instant::now() < end {
            let next = camera.next_frame(Duration::from_millis(100), &mut || true);
            if let Some(frame) = next.unwrap() {
                assert_eq!(size(&frame), FIELD, "not over NDI");
                frames += 1;
            }
        }
        (camera, frames)
    });
    asking.await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_camera_gets_its_own_field_whole_and_nothing_beside_it() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let cameras = [("CAM5 (usb)", 4), ("CAM2 (usb)", 1), ("CAM7", 6)];
    let asking = cameras.map(|(name, n)| (n, place.camera(name)));
    let connecting = async { Program::answer(program.accept().await) };
    let frames = async {
        for (n, camera) in asking {
            let (_, frame) = frame(camera, |f| size(f) == FIELD).await;
            let pixel = |x: u32, y: u32| {
                let at = ((y * FIELD.0 + x) * 3) as usize;
                [frame.rgb[at], frame.rgb[at + 1], frame.rgb[at + 2]]
            };
            let (right, bottom) = (FIELD.0 - 1, FIELD.1 - 1);
            for (x, y) in [(0, 0), (right, 0), (0, bottom), (right, bottom)] {
                assert_eq!(pixel(x, y), [255; 3], "the edge of field {n}");
            }
            for (x, y) in [(1, 1), (right - 1, bottom - 1)] {
                let [r, _, b] = pixel(x, y);
                assert_eq!([r, b], [color(n, 0)[0], 200], "field {n}");
            }
        }
    };
    tokio::join!(connecting, frames);
}

/// Seven cameras ask, the picture is fetched once for all, and no faster than the previews run.
#[tokio::test(flavor = "multi_thread")]
async fn one_picture_serves_all_cameras_and_not_more_often_than_needed() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let first = place.camera("CAM1 (usb)");
    let (client, (first, _)) = tokio::join!(
        async { Program::answer(program.accept().await) },
        frame(first, |f| { size(f) == FIELD })
    );
    let time = Duration::from_secs(2);
    let second = place.camera("CAM2 (usb)");
    let ((first, a), (second, b)) = tokio::join!(count(first, time), count(second, time));
    for frames in [a, b] {
        assert!((8..=20).contains(&frames), "{frames} in {time:?}");
    }
    drop((first, second));
    // nobody asks any more: both connections end
    let end = Instant::now() + LIMIT;
    while !client.is_finished() || place.fake.connected() > 0 {
        assert!(Instant::now() < end, "it lets go");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let answered = client.join().unwrap();
    assert!(
        answered as usize <= a.max(b) + 5,
        "{answered} for {a} and {b}"
    );
    // and it comes back
    let again = place.camera("CAM1 (usb)");
    let connecting = async { Program::answer(program.accept().await) };
    tokio::join!(connecting, frame(again, |f| size(f) == FIELD));
}

/// A camera whose signal is lost has a black field. It must look stopped, not black and alive.
#[tokio::test(flavor = "multi_thread")]
async fn a_camera_without_a_signal_gives_nothing_until_it_is_back() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let lost = place.camera("CAM6 (usb)");
    let there = place.camera("CAM5 (usb)");
    let connecting = async { Program::answer(program.accept().await) };
    let (_, (there, _)) = tokio::join!(connecting, frame(there, |f| size(f) == FIELD));
    let time = Duration::from_secs(1);
    let ((lost, none), (_, some)) = tokio::join!(count(lost, time), count(there, time));
    assert_eq!(none, 0, "cam6 is lost in the fake's fresh state");
    assert!(some > 0, "the others go on");
    // a word that this release does not know is no lost signal
    let mut lost = lost;
    for signal in ["late", "new-word"] {
        let sources: Vec<Value> = SEVEN
            .map(|id| json!({"id": id, "name": id, "kind": "camera", "signal": signal}))
            .into();
        place.fake.change(json!({"sources": sources}), false);
        (lost, _) = frame(lost, |f| size(f) == FIELD).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_switchers_picture_the_cameras_come_over_ndi_and_back_by_themselves() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    // no program at all: at once, not after a time
    let from = Instant::now();
    let (camera, _) = frame(place.camera("CAM5 (usb)"), |f| size(f) == STUB).await;
    assert!(
        from.elapsed() < Duration::from_secs(2),
        "{:?}",
        from.elapsed()
    );

    let program = Program::start(&place.socket);
    let asking = frame(camera, |f| size(f) == FIELD);
    let shared = Arc::new(AtomicBool::new(true));
    let connecting = async {
        let client = program.accept().await;
        let shared = shared.clone();
        std::thread::spawn(move || {
            let mut number = 0;
            while shared.load(Ordering::Relaxed) {
                if client.take_wish() {
                    number += 1;
                    let (head, pixels) = picture(number);
                    client.send(&Told::Picture(head, &pixels));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            client
        })
    };
    let (answering, (camera, _)) = tokio::join!(connecting, asking);
    // OBS cuts again: the program says that nobody writes the share, and has no picture after that
    shared.store(false, Ordering::Relaxed);
    let client = answering.join().unwrap();
    client.send(&Told::Status(State::NoWriter, "no share"));
    frame(camera, |f| size(f) == STUB).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_that_is_not_in_the_picture_comes_over_ndi() {
    let place = Place::new().await;
    let program = Program::start(&place.socket);
    let connecting = async { Program::answer(program.accept().await) };
    // an older vswitcher has no `previews`
    let (_, (camera, _)) = tokio::join!(
        connecting,
        frame(place.camera("CAM5 (usb)"), |f| size(f) == STUB)
    );
    place.fake.change(layout(&["cam1", "cam2"]), false);
    let (other, _) = frame(place.camera("CAM2 (usb)"), |f| size(f) == FIELD).await;
    let (camera, _) = frame(camera, |f| size(f) == STUB).await;
    drop(other);
    place.fake.change(layout(&SEVEN), false);
    frame(camera, |f| size(f) == FIELD).await;
}

/// One camera alone, as with the automatic grader and no panel: nobody else's wish is left over.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_starts_again_brings_the_picture_back_each_time() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let mut camera = place.camera("CAM5 (usb)");
    for _ in 0..3 {
        let connecting = async {
            let client = program.accept().await;
            // the connection ends with its last clone, after one picture
            std::thread::spawn(move || {
                while !client.take_wish() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                let (head, pixels) = picture(1);
                client.send(&Told::Picture(head, &pixels));
            });
        };
        (_, (camera, _)) = tokio::join!(connecting, frame(camera, |f| size(f) == FIELD));
        (camera, _) = frame(camera, |f| size(f) == STUB).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_picture_is_not_given() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let camera = place.camera("CAM5 (usb)");
    let connecting = async {
        let client = program.accept().await;
        std::thread::spawn(move || {
            for number in 1..=2 {
                while !client.take_wish() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                let (mut head, pixels) = picture(number);
                if number == 1 {
                    head.grid_ns -= 900_000_000;
                }
                client.send(&Told::Picture(head, &pixels));
            }
            std::thread::sleep(Duration::from_secs(1));
        });
    };
    let asking = frame(camera, |f| size(f) == FIELD);
    let (_, (_, frame)) = tokio::join!(connecting, asking);
    let middle = ((13 * FIELD.0 + 24) * 3) as usize;
    assert_eq!(frame.rgb[middle..][..3], color(4, 2), "the second one");
}

/// The view of the page `/view` has nothing to do with the previews.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_that_cannot_be_read_costs_the_previews_nothing() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    place.fake.change(json!({"views": {}}), false);
    let program = Program::start(&place.socket);
    let camera = place.camera("CAM5 (usb)");
    let connecting = async { Program::answer(program.accept().await) };
    let (_, (camera, _)) = tokio::join!(connecting, frame(camera, |f| size(f) == FIELD));
    let (_, frames) = count(camera, Duration::from_secs(2)).await;
    assert!(frames > 5, "{frames}");
}

/// The colour chart is read in the switcher's picture as everything else is (shading#116): the
/// cameras may send no NDI at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_chart_reading_stays_in_the_switchers_picture() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let camera = place.camera("CAM5 (usb)");
    let connecting = async { Program::answer(program.accept().await) };
    let (_, (mut camera, _)) = tokio::join!(connecting, frame(camera, |f| size(f) == FIELD));
    camera.full(true);
    let (_, frames) = count(camera, Duration::from_secs(1)).await;
    assert!(frames > 3, "{frames}");
}

/// A source that remembers whether it was asked for its full size.
struct Asked(Arc<AtomicBool>);

impl PreviewSource for Asked {
    fn name(&self) -> &str {
        "asked"
    }

    fn next_frame(
        &mut self,
        _: Duration,
        _: &mut dyn FnMut() -> bool,
    ) -> anyhow::Result<Option<RawFrame>> {
        Ok(None)
    }

    fn full(&mut self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }
}

/// Where the switcher has no such picture the chart is still read over NDI in full size.
#[test]
fn without_the_switchers_picture_a_chart_reading_asks_ndi_for_the_full_size() {
    let asked = Arc::new(AtomicBool::new(false));
    let seen = asked.clone();
    let ndi = move || Ok(Box::new(Asked(asked.clone())) as Box<dyn PreviewSource>);
    let mut camera = SwitcherSource::new(Arc::default(), "CAM5 (usb)", Box::new(ndi));
    let mut ask = |on: bool| {
        camera.full(on);
        // nothing is known of the switcher for its first two seconds
        let end = Instant::now() + Duration::from_secs(5);
        while seen.load(Ordering::Relaxed) != on && Instant::now() < end {
            let next = camera.next_frame(Duration::from_millis(100), &mut || true);
            assert_eq!(next.unwrap(), None);
        }
        assert_eq!(seen.load(Ordering::Relaxed), on);
    };
    ask(true);
    ask(false);
}

fn one_camera(preview: &str) -> ServiceConfig {
    ServiceConfig::from_toml_str(&format!(
        "[preview]\n{preview}\n[vswitcher]\naddress = \"http://127.0.0.1:9\"\n[[camera]]\nid = \"kamera\"\nlabel = \"K\"\nndi_preview = \"CAM3 (usb)\"\ntransport = \"cambox-relay\"\naddress = \"http://127.0.0.1:9\"\n",
    ))
    .unwrap()
}

/// Cameras that send no NDI (`[preview] ndi = false`, shading#116): nobody looks for it, not even
/// while the switcher has no picture.
#[tokio::test(flavor = "multi_thread")]
async fn with_ndi_off_a_camera_comes_from_the_switcher_or_not_at_all() {
    let config = one_camera("fps = 10.0\nndi = false");
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let store = bkshading::preview::start_all(&config, Some(&place.wall));
    let picture = |within: Duration| {
        let store = store.clone();
        async move {
            let end = Instant::now() + within;
            while store.get("kamera").is_none() && Instant::now() < end {
                store.viewer_seen(wall_clock_ms());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            store.get("kamera").is_some()
        }
    };
    assert!(!picture(Duration::from_secs(4)).await);
    // and when the switcher is back, so is the picture
    let program = Program::start(&place.socket);
    let connecting = async { Program::answer(program.accept().await) };
    let (_, there) = tokio::join!(connecting, picture(LIMIT));
    assert!(there);
}

/// In the build with NDI as well as in the one without: CI has no camera that sends it.
#[test]
fn the_config_says_whether_there_is_ndi_beside_the_switcher() {
    for (preview, ndi) in [
        ("fps = 10.0", true),
        ("ndi = true", true),
        ("ndi = false", false),
    ] {
        let config = one_camera(preview);
        // a name that no camera has: this machine may see the real ones
        let source = beside_the_switcher("nobody (test)", &config.preview);
        let none = source.is_ok_and(|s| s.name() == "none");
        assert_eq!(none, !ndi, "{preview}");
        let link = config.view_link().unwrap();
        assert_eq!(link.only_previews, !ndi, "the panel is told: {preview}");
    }
}

#[test]
fn ndi_off_needs_the_switcher() {
    let error = ServiceConfig::from_toml_str("[preview]\nndi = false\n").unwrap_err();
    assert!(format!("{error:#}").contains("[vswitcher]"), "{error:#}");
}

/// The whole way of the service: worker, JPEG, store.
#[tokio::test(flavor = "multi_thread")]
async fn the_panels_picture_comes_from_the_switcher() {
    let place = Place::new().await;
    place.fake.change(layout(&SEVEN), false);
    let program = Program::start(&place.socket);
    let config = ServiceConfig::from_toml_str(
        "[preview]\nfps = 10.0\n[[camera]]\nid = \"kamera\"\nlabel = \"K\"\nndi_preview = \"CAM3 (usb)\"\ntransport = \"cambox-relay\"\naddress = \"http://127.0.0.1:9\"\n",
    )
    .unwrap();
    let store = bkshading::preview::start_all(&config, Some(&place.wall));
    store.viewer_seen(wall_clock_ms());
    let _answering = Program::answer(program.accept().await);
    let end = Instant::now() + LIMIT;
    let jpeg = loop {
        assert!(Instant::now() < end, "a picture");
        if let Some(frame) = store.get("kamera") {
            break frame.jpeg;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // the frame header (SOF0): height and width
    let at = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    let side = |at: usize| u32::from(u16::from_be_bytes([jpeg[at], jpeg[at + 1]]));
    assert_eq!((side(at + 7), side(at + 5)), FIELD);

    // the worker thins the pictures to 10 a second once more; were they a moment too quick for it,
    // it would keep only every other one
    let seq = || store.get("kamera").unwrap().seq;
    let before = seq();
    let time = Instant::now();
    while time.elapsed() < Duration::from_secs(3) {
        store.viewer_seen(wall_clock_ms());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let kept = seq() - before;
    assert!((18..=30).contains(&kept), "{kept} in 3 s");
}
