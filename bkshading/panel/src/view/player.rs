//! From the socket to the canvas. The decisions are `behave::view`'s.
//!
//! The browser calls back one thing at a time and never from inside a call made here, so the one
//! [`Player`] in a `RefCell` is borrowed for a callback's whole length.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use bkshading_picture::codec;
use bkshading_picture::message::{Ask, Message, PictureHead, State, WireError, PICTURE_HEAD};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use super::webcodecs::{self, object, Canvas2d, EncodedVideoChunk, VideoDecoder, VideoFrame};
use super::Shown;
use crate::behave::view::{
    is_silent, notice, Clock, Decoder, Drawn, Facts, Flow, Link, Recent, Step, CONNECT_MS,
};
use crate::store::conn::{reconnect_delay, socket_url};
use crate::store::net::perf_now;

const SOCKET_PATH: &str = "/api/view/ws";
/// The longest pause between two attempts to connect, ms.
const LONGEST_PAUSE_MS: u32 = 3000;
/// The numbers and the notice are looked at this often, ms.
const TICK_MS: u64 = 250;
/// The clock is asked at each tick at first, and then at each of so many.
const CLOCK_EVERY: u32 = 8;
/// So many failures of the hardware decoder and the software one gets the picture.
const HARDWARE_TRIES: u32 = 2;

pub type Shared = Rc<RefCell<Player>>;

pub struct Player {
    canvas: web_sys::HtmlCanvasElement,
    context: Canvas2d,
    shown: Shown,

    socket: Option<Socket>,
    link: Link,
    /// The socket is there and neither open nor closed yet.
    trying: bool,
    /// When the last message came, or the connection was begun.
    heard: f64,
    /// Questions about the clock since then.
    unanswered: u32,
    attempts: u32,
    state: State,
    other_format: bool,

    clock: Clock,
    flow: Flow,
    recent: Recent,
    ticks: u32,

    decoder: Option<Running>,
    /// Which decoder takes the stream of this kind.
    chosen: Option<(Stream, Decoder)>,
    /// The browser is being asked about it.
    choosing: bool,
    hardware_failures: u32,
    /// Counts up through all decoders; the browser gives it back with the picture.
    timestamp: u32,
}

/// What a decoder is set up for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stream {
    codec: String,
    width: u16,
    height: u16,
}

/// The open socket and its handlers (dropped with it).
struct Socket {
    ws: web_sys::WebSocket,
    _on_open: Closure<dyn FnMut()>,
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _on_close: Closure<dyn FnMut()>,
}

/// The decoder at work.
struct Running {
    decoder: VideoDecoder,
    stream: Stream,
    hardware: bool,
    /// What it has and has not given back: timestamp, head, size, when it came.
    waiting: VecDeque<(u32, PictureHead, usize, f64)>,
    _output: Closure<dyn FnMut(VideoFrame)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // one that failed is closed already
        let _ = self.decoder.close();
    }
}

/// Starts the page's work, for as long as the page lives.
pub fn start(canvas: web_sys::HtmlCanvasElement, shown: Shown) {
    let opaque = object(&[("alpha", false.into())]);
    let context = canvas.get_context_with_context_options("2d", &opaque);
    let Ok(Some(context)) = context else {
        leptos::logging::error!("[view] the canvas has no 2D context");
        return;
    };
    let player = Rc::new(RefCell::new(Player {
        canvas,
        context: context.unchecked_into(),
        shown,
        socket: None,
        link: Link::Connecting,
        trying: false,
        heard: 0.0,
        unanswered: 0,
        attempts: 0,
        state: State::Starting,
        other_format: false,
        clock: Clock::default(),
        flow: Flow::default(),
        recent: Recent::default(),
        ticks: 0,
        decoder: None,
        chosen: None,
        choosing: false,
        hardware_failures: 0,
        timestamp: 0,
    }));
    player.borrow_mut().tick();
    // a page that cannot decode does not make the card encode
    if shown.secure && webcodecs::available() {
        connect(&player);
    }
    set_interval(
        move || {
            player.borrow_mut().tick();
            leave_a_dead_connection(&player);
        },
        Duration::from_millis(TICK_MS),
    );
}

/// The browser itself notices only after minutes that the other machine is gone.
fn leave_a_dead_connection(player: &Shared) {
    let socket = {
        let mut p = player.borrow_mut();
        let ago = perf_now() - p.heard;
        let gone = p.link == Link::Open && is_silent(ago, p.unanswered);
        if !gone && !(p.trying && ago >= CONNECT_MS) {
            return;
        }
        p.socket.take()
    };
    leptos::logging::log!("[view] no answer from the service");
    if let Some(Socket { ws, .. }) = &socket {
        // its close would come as late, and this page does not wait for it
        ws.set_onopen(None);
        ws.set_onmessage(None);
        ws.set_onclose(None);
        // nothing is wrong when it is closing already
        let _ = ws.close();
    }
    closed(player);
}

fn connect(player: &Shared) {
    let Some(location) = web_sys::window().map(|w| w.location()) else {
        return;
    };
    let url = socket_url(
        &location.protocol().unwrap_or_default(),
        &location.host().unwrap_or_default(),
        SOCKET_PATH,
    );
    let ws = match web_sys::WebSocket::new(&url) {
        Ok(ws) => ws,
        Err(e) => {
            leptos::logging::log!("[view] cannot open {url}: {e:?}");
            return again(player);
        }
    };
    ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let on_open = Closure::<dyn FnMut()>::new({
        let player = player.clone();
        move || {
            let mut p = player.borrow_mut();
            leptos::logging::log!("[view] connected");
            p.link = Link::Open;
            p.ask(Ask::Seen(0));
            p.trying = false;
            p.heard = perf_now();
            p.unanswered = 0;
            p.attempts = 0;
            p.ticks = 0;
        }
    });
    let on_message = Closure::<dyn FnMut(_)>::new({
        let player = player.clone();
        move |event: web_sys::MessageEvent| {
            let came = perf_now();
            let bytes = js_sys::Uint8Array::new(&event.data());
            message(&player, &bytes, came);
        }
    });
    let on_close = Closure::<dyn FnMut()>::new({
        let player = player.clone();
        move || closed(&player)
    });
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    // the one before has closed, so nothing of it calls any more
    let mut p = player.borrow_mut();
    p.trying = true;
    p.heard = perf_now();
    p.socket = Some(Socket {
        ws,
        _on_open: on_open,
        _on_message: on_message,
        _on_close: on_close,
    });
}

/// The socket has closed, or never opened. The browser does not say why, so the service is asked.
fn closed(player: &Shared) {
    leptos::logging::log!("[view] not connected");
    let was_open = {
        let mut p = player.borrow_mut();
        p.trying = false;
        p.stop_decoder();
        std::mem::replace(&mut p.link, Link::Lost) == Link::Open
    };
    if was_open {
        return again(player);
    }
    let player = player.clone();
    spawn_local(async move {
        if super::service_answers().await {
            player.borrow_mut().link = Link::NotSetUp;
        }
        again(&player);
    });
}

fn again(player: &Shared) {
    let attempt = {
        let mut p = player.borrow_mut();
        p.attempts += 1;
        p.attempts - 1
    };
    let pause = reconnect_delay(attempt).min(LONGEST_PAUSE_MS);
    let player = player.clone();
    set_timeout(
        move || connect(&player),
        Duration::from_millis(u64::from(pause)),
    );
}

fn message(player: &Shared, bytes: &js_sys::Uint8Array, came: f64) {
    // a key picture is read whole, for its parameter sets; of the other pictures the head is enough
    let head = bytes.subarray(0, PICTURE_HEAD as u32).to_vec();
    let all = if Message::is_picture(&head) && !Message::is_key(&head) {
        head
    } else {
        bytes.to_vec()
    };
    let mut p = player.borrow_mut();
    p.heard = came;
    p.unanswered = 0;
    match Message::decode(&all) {
        Ok(Message::Picture(head, stream)) => {
            // at once, whatever becomes of it here: the service measures the way with it
            p.ask(Ask::Seen(head.number));
            p.picture(player, &head, stream, bytes, came);
        }
        Ok(Message::Status(state, detail)) => {
            if state != State::Live {
                leptos::logging::log!("[view] {state:?} {detail}");
            }
            p.state = state;
            p.shown.detail.set(detail.into());
            p.tick_notice();
        }
        Ok(Message::Clock { asked, unix_ns }) => {
            p.clock.answered(asked as f64 / 1000.0, came, unix_ns);
        }
        // only on the socket of the previews
        Ok(Message::Raw(..)) => {}
        Err(e @ WireError::OtherFormat(_)) => {
            if !p.other_format {
                leptos::logging::log!("[view] {e}");
            }
            p.other_format = true;
        }
        Err(e) => leptos::logging::log!("[view] {e}"),
    }
}

impl Player {
    fn ask(&self, ask: Ask) {
        if let Some(socket) = &self.socket {
            // one that is not open is asked nothing
            let _ = socket.ws.send_with_u8_array(&ask.encode());
        }
    }

    fn picture(
        &mut self,
        shared: &Shared,
        head: &PictureHead,
        stream: &[u8],
        bytes: &js_sys::Uint8Array,
        came: f64,
    ) {
        let waiting = self.decoder.as_ref().map_or(0, |d| d.waiting.len());
        match self.flow.came(head, waiting, came) {
            Step::Decode => {}
            Step::Skip => return,
            Step::Drain => return self.drain(),
            Step::StartAnew => {
                return self.failed(&"it gives no picture back".into());
            }
        }
        if head.key {
            let codec = codec::string(head.codec, stream).unwrap_or_default();
            let wanted = Stream {
                codec,
                width: head.width,
                height: head.height,
            };
            if self.decoder.as_ref().is_none_or(|d| d.stream != wanted)
                && !self.set_up(shared, wanted)
            {
                // this one goes too
                self.flow.begin_again(1);
                return;
            }
        }
        let Some(running) = &mut self.decoder else {
            return;
        };
        self.timestamp = self.timestamp.wrapping_add(1);
        let data = bytes.subarray(PICTURE_HEAD as u32, bytes.length());
        let kind = if head.key { "key" } else { "delta" };
        let chunk = EncodedVideoChunk::new(&object(&[
            ("type", kind.into()),
            ("timestamp", self.timestamp.into()),
            ("data", data.into()),
        ]));
        let size = bytes.length() as usize;
        running
            .waiting
            .push_back((self.timestamp, *head, size, came));
        if let Err(e) = chunk.and_then(|chunk| running.decoder.decode(&chunk)) {
            self.failed(&e);
        }
    }

    /// Makes the decoder for `stream`; `false` while the browser is asked which it has, or when it
    /// has none.
    fn set_up(&mut self, shared: &Shared, stream: Stream) -> bool {
        // the key picture that asks for this one has come, so what follows can be decoded
        let left = self.take_decoder();
        self.flow.new_decoder(left);
        let hardware = match &self.chosen {
            Some((of, Decoder::Hardware)) if *of == stream => {
                self.hardware_failures < HARDWARE_TRIES
            }
            Some((of, Decoder::Software)) if *of == stream => false,
            Some((of, _)) if *of == stream => return false,
            _ => {
                self.choose(shared, stream);
                return false;
            }
        };
        let output = Closure::<dyn FnMut(_)>::new({
            let player = shared.clone();
            move |frame: VideoFrame| player.borrow_mut().draw(&frame)
        });
        let error = Closure::<dyn FnMut(_)>::new({
            let player = shared.clone();
            move |e: JsValue| player.borrow_mut().failed(&e)
        });
        let init = object(&[
            ("output", output.as_ref().clone()),
            ("error", error.as_ref().clone()),
        ]);
        let made = VideoDecoder::new(&init).and_then(|decoder| {
            decoder.configure(&config(&stream, hardware))?;
            Ok(decoder)
        });
        match made {
            Ok(decoder) => {
                let which = if hardware {
                    Decoder::Hardware
                } else {
                    Decoder::Software
                };
                leptos::logging::log!("[view] {stream:?}, decoder: {which:?}");
                self.shown.decoder.set(which);
                self.shown.stream.set(format!(
                    "{}×{} · {}",
                    stream.width, stream.height, stream.codec
                ));
                self.decoder = Some(Running {
                    decoder,
                    stream,
                    hardware,
                    waiting: VecDeque::new(),
                    _output: output,
                    _error: error,
                });
                true
            }
            Err(e) => {
                self.failed(&e);
                false
            }
        }
    }

    /// Asks the browser what it has for `stream`, and then for a key picture.
    fn choose(&mut self, shared: &Shared, stream: Stream) {
        if std::mem::replace(&mut self.choosing, true) {
            return;
        }
        let player = shared.clone();
        spawn_local(async move {
            let found = if supported(&stream, true).await {
                Decoder::Hardware
            } else if supported(&stream, false).await {
                Decoder::Software
            } else {
                leptos::logging::log!("[view] no decoder for {stream:?}");
                Decoder::Unsupported
            };
            let mut p = player.borrow_mut();
            p.choosing = false;
            p.hardware_failures = 0;
            p.shown.decoder.set(found);
            p.chosen = Some((stream, found));
            p.ask(Ask::Key);
        });
    }

    fn draw(&mut self, frame: &VideoFrame) {
        let at = frame.timestamp() as u32;
        let (width, height) = (frame.display_width(), frame.display_height());
        // setting the size clears the canvas
        if (self.canvas.width(), self.canvas.height()) != (width, height) {
            self.canvas.set_width(width);
            self.canvas.set_height(height);
            self.shown.picture.set(Some((width, height)));
        }
        let drawn = self.context.draw(frame, 0.0, 0.0);
        frame.close();
        if let Err(e) = drawn {
            return leptos::logging::log!("[view] not drawn: {e:?}");
        }
        let Some(running) = &mut self.decoder else {
            return;
        };
        while let Some((timestamp, head, size, came)) = running.waiting.pop_front() {
            if timestamp == at {
                let drawn = Drawn::new(&head, size, came, perf_now(), &self.clock);
                self.recent.drew(drawn);
                break;
            }
        }
        let is_hardware = running.hardware;
        let left = running.waiting.len();
        if self.flow.gave_back(left) {
            self.ask(Ask::Key);
        }
        if is_hardware && self.flow.works() {
            self.hardware_failures = 0;
        }
    }

    /// The decoder is behind: it is to give back all it has.
    fn drain(&mut self) {
        leptos::logging::log!("[view] the decoder is behind, pictures are left out");
        let Some(running) = &self.decoder else {
            return;
        };
        match running.decoder.flush() {
            // it fails only with the decoder, which is told by its own callback or closed here
            Ok(done) => spawn_local(async move {
                let _ = JsFuture::from(done).await;
            }),
            Err(e) => self.failed(&e),
        }
    }

    /// Closes the decoder; gives how many pictures were in it.
    fn take_decoder(&mut self) -> usize {
        self.decoder.take().map_or(0, |d| d.waiting.len())
    }

    fn stop_decoder(&mut self) {
        let left = self.take_decoder();
        self.flow.begin_again(left);
    }

    fn failed(&mut self, e: &JsValue) {
        leptos::logging::log!("[view] the decoder failed: {e:?}");
        if matches!(self.chosen, Some((_, Decoder::Hardware))) {
            self.hardware_failures += 1;
        }
        self.stop_decoder();
        self.ask(Ask::Key);
    }

    fn tick_notice(&self) {
        let facts = Facts {
            secure: self.shown.secure,
            webcodecs: webcodecs::available(),
            other_format: self.other_format,
            link: self.link,
            state: self.state,
            decoder: self.shown.decoder.get_untracked(),
            drawn_ago: self.recent.last_at().map(|at| perf_now() - at),
        };
        let now = notice(&facts);
        if self.shown.notice.get_untracked() != now {
            self.shown.notice.set(now);
        }
    }

    fn tick(&mut self) {
        self.tick_notice();
        if self.link == Link::Open
            && (self.ticks < CLOCK_EVERY || self.ticks.is_multiple_of(CLOCK_EVERY))
        {
            self.ask(Ask::Clock((perf_now() * 1000.0) as u64));
            self.unanswered += 1;
        }
        self.ticks = self.ticks.wrapping_add(1);
        if self.shown.open.get_untracked() {
            self.shown.numbers.set(self.recent.numbers());
            self.shown.lost.set(self.flow.lost());
            self.shown.clock_error.set(self.clock.error_ms());
        }
    }
}

fn config(stream: &Stream, hardware: bool) -> JsValue {
    let acceleration = if hardware {
        "prefer-hardware"
    } else {
        "prefer-software"
    };
    object(&[
        ("codec", stream.codec.as_str().into()),
        ("codedWidth", stream.width.into()),
        ("codedHeight", stream.height.into()),
        ("hardwareAcceleration", acceleration.into()),
        ("optimizeForLatency", true.into()),
    ])
}

async fn supported(stream: &Stream, hardware: bool) -> bool {
    let Ok(asked) = VideoDecoder::is_config_supported(&config(stream, hardware)) else {
        return false;
    };
    let answer = JsFuture::from(asked).await;
    answer
        .and_then(|a| js_sys::Reflect::get(&a, &"supported".into()))
        .is_ok_and(|yes| yes.is_truthy())
}
